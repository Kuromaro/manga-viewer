//! 本棚フォルダ内のファイル変更をデバウンス付きで監視するモジュール。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;
use notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{new_debouncer, DebouncedEvent, Debouncer};

use crate::archive::SupportedFormat;
use crate::error::{CoreError, CoreResult};

/// 本棚フォルダ内の変更イベント
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShelfChangeEvent {
    /// ZIPファイルが追加または更新された
    Upserted(PathBuf),
    /// ZIPファイルが削除された
    Removed(PathBuf),
    /// 大量変更やエラー等によりフォルダ全体の再スキャンが必要
    RescanRequired,
}

/// 本棚フォルダの常時変更監視（デバウンス集約機能付き）
pub struct ShelfWatcher {
    _debouncer: Debouncer<RecommendedWatcher>,
    receiver: Receiver<Vec<ShelfChangeEvent>>,
    watched_path: PathBuf,
}

impl ShelfWatcher {
    /// 指定されたフォルダの監視を開始する（デフォルトデバウンス: 300ms）
    pub fn watch(folder: impl AsRef<Path>) -> CoreResult<Self> {
        Self::watch_with_delay(folder, Duration::from_millis(300))
    }

    /// デバウンス時間を指定してフォルダ監視を開始する
    pub fn watch_with_delay(folder: impl AsRef<Path>, delay: Duration) -> CoreResult<Self> {
        let watched_path = folder.as_ref().to_path_buf();
        if !watched_path.is_dir() {
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("監視対象がディレクトリではありません: {:?}", watched_path),
            )));
        }

        let (tx, rx) = channel();

        let mut debouncer = new_debouncer(delay, move |res: Result<Vec<DebouncedEvent>, _>| {
            match res {
                Ok(events) => {
                    let mut shelf_events = Vec::new();
                    for event in events {
                        let path = event.path;
                        // サポート対象の書籍アーカイブファイル（.zip, .cbz, .epub）を監視対象とする
                        if SupportedFormat::is_supported_path(&path) {
                            match path.symlink_metadata() {
                                Ok(meta) if meta.file_type().is_file() => {
                                    shelf_events.push(ShelfChangeEvent::Upserted(path));
                                }
                                Ok(meta) if meta.file_type().is_symlink() => {
                                    if path.is_file() {
                                        shelf_events.push(ShelfChangeEvent::Upserted(path));
                                    }
                                }
                                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                                    shelf_events.push(ShelfChangeEvent::Removed(path));
                                }
                                Err(_) => {
                                    // ネットワーク瞬断・アクセス拒否など一時エラーは誤削除しない
                                }
                                _ => {}
                            }
                        }
                    }

                    if !shelf_events.is_empty() {
                        let _ = tx.send(shelf_events);
                    }
                }
                Err(_) => {
                    // エラー発生（OSバッファ溢れ等）時は全体再スキャンを要求
                    let _ = tx.send(vec![ShelfChangeEvent::RescanRequired]);
                }
            }
        })
        .map_err(|e| CoreError::Io(std::io::Error::other(e.to_string())))?;

        // ディレクトリ直下を監視（非再帰）
        debouncer
            .watcher()
            .watch(&watched_path, RecursiveMode::NonRecursive)
            .map_err(|e| CoreError::Io(std::io::Error::other(e.to_string())))?;

        Ok(Self {
            _debouncer: debouncer,
            receiver: rx,
            watched_path,
        })
    }

    /// 現在監視中のディレクトリパスを取得
    pub fn watched_path(&self) -> &Path {
        &self.watched_path
    }

    /// ノンブロッキングで蓄積された変更イベントを取り出す
    pub fn poll_events(&self) -> Vec<ShelfChangeEvent> {
        let mut all_events = Vec::new();
        while let Ok(events) = self.receiver.try_recv() {
            all_events.extend(events);
        }
        all_events
    }

    /// イベント受信用レシーバーの参照を取得（ブロッキング待機用）
    pub fn receiver(&self) -> &Receiver<Vec<ShelfChangeEvent>> {
        &self.receiver
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::thread::sleep;
    use tempfile::tempdir;

    #[test]
    fn test_shelf_watcher_detects_zip_creation_and_removal() {
        let dir = tempdir().unwrap();
        let watch_dir = dir.path().to_path_buf();

        // 50ms の短いデバウンスで監視開始
        let watcher = ShelfWatcher::watch_with_delay(&watch_dir, Duration::from_millis(50)).unwrap();
        assert_eq!(watcher.watched_path(), watch_dir.as_path());

        // 1. サポート対象の全形式（.zip, .cbz, .epub, .pdf）のファイルを作成
        let zip_path = watch_dir.join("new_book.zip");
        let cbz_path = watch_dir.join("new_comic.cbz");
        let epub_path = watch_dir.join("new_ebook.epub");
        let pdf_path = watch_dir.join("new_scan.pdf");
        File::create(&zip_path).unwrap();
        File::create(&cbz_path).unwrap();
        File::create(&epub_path).unwrap();
        File::create(&pdf_path).unwrap();

        // 2. 非対応ファイルを作成（無視されるべき）
        let txt_path = watch_dir.join("ignored.txt");
        File::create(&txt_path).unwrap();

        // デバウンス待機 (50ms + マージン)
        sleep(Duration::from_millis(200));

        let events = watcher.poll_events();
        // サポート対象の全形式（ZIP / CBZ / EPUB / PDF）の作成イベントが検知され、txt は無視されること
        assert!(events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted(p) if p == &zip_path)));
        assert!(events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted(p) if p == &cbz_path)));
        assert!(events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted(p) if p == &epub_path)));
        assert!(events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted(p) if p == &pdf_path)));
        assert!(!events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted(p) if p == &txt_path)));

        // 3. サポート対象の全形式ファイルを削除
        std::fs::remove_file(&zip_path).unwrap();
        std::fs::remove_file(&cbz_path).unwrap();
        std::fs::remove_file(&epub_path).unwrap();
        std::fs::remove_file(&pdf_path).unwrap();
        sleep(Duration::from_millis(200));

        let remove_events = watcher.poll_events();
        assert!(remove_events.iter().any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == &zip_path)));
        assert!(remove_events.iter().any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == &cbz_path)));
        assert!(remove_events.iter().any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == &epub_path)));
        assert!(remove_events.iter().any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == &pdf_path)));
    }

    #[test]
    fn test_shelf_watcher_rejects_non_directory() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("does_not_exist");
        assert!(ShelfWatcher::watch_with_delay(&missing, Duration::from_millis(50)).is_err());
    }

    #[test]
    fn test_shelf_watcher_ignores_unsupported_only_and_detects_rename() {
        let dir = tempdir().unwrap();
        let watch_dir = dir.path().to_path_buf();
        let watcher = ShelfWatcher::watch_with_delay(&watch_dir, Duration::from_millis(50)).unwrap();

        let txt_path = watch_dir.join("note.txt");
        File::create(&txt_path).unwrap();
        sleep(Duration::from_millis(180));
        assert!(watcher.poll_events().is_empty());

        let old_zip = watch_dir.join("before.zip");
        let new_zip = watch_dir.join("after.zip");
        File::create(&old_zip).unwrap();
        sleep(Duration::from_millis(180));
        let _ = watcher.poll_events();

        std::fs::rename(&old_zip, &new_zip).unwrap();
        sleep(Duration::from_millis(200));
        let events = watcher.poll_events();
        assert!(events.iter().any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == &old_zip)));
        assert!(events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted(p) if p == &new_zip)));
    }
}
