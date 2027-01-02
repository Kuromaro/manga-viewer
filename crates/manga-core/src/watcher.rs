//! 本棚フォルダ内のファイル変更をデバウンス付きで監視するモジュール。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;
use notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{new_debouncer, DebouncedEvent, Debouncer};

use crate::archive::SupportedFormat;
use crate::error::{CoreError, CoreResult};

/// 一括リネーム処理が作成する一時ファイル接頭辞（監視・スキャンから除外する）
pub const BATCH_RENAME_TMP_PREFIX: &str = ".__mv_batch_";

/// 一括リネーム一時ファイルかどうかを判定する
pub fn is_batch_rename_temp_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(BATCH_RENAME_TMP_PREFIX))
}

/// 本棚フォルダ内の変更イベント
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShelfChangeEvent {
    /// 対応ファイルが追加または更新された（取得済み `(file_size, modified_time)` を同梱可能）
    Upserted {
        /// 変更されたファイルパス
        path: PathBuf,
        /// 取得済みの `(file_size, modified_time)`（未取得時は `None`）
        metadata: Option<(u64, u64)>,
    },
    /// 対応ファイルが削除された
    Removed(PathBuf),
    /// 大量変更やエラー等によりフォルダ全体の再スキャンが必要
    RescanRequired,
}

fn extract_size_mtime(meta: &std::fs::Metadata) -> (u64, u64) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (meta.len(), mtime)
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
                        // サポート対象の書籍・動画ファイル（一括リネーム一時ファイルは除外）を監視対象とする
                        if !is_batch_rename_temp_path(&path)
                            && SupportedFormat::is_supported_path(&path)
                        {
                            match path.symlink_metadata() {
                                Ok(meta) if meta.file_type().is_file() => {
                                    let metadata = Some(extract_size_mtime(&meta));
                                    shelf_events.push(ShelfChangeEvent::Upserted {
                                        path,
                                        metadata,
                                    });
                                }
                                Ok(meta) if meta.file_type().is_symlink() => {
                                    if let Ok(target_meta) = std::fs::metadata(&path) {
                                        if target_meta.is_file() {
                                            let metadata = Some(extract_size_mtime(&target_meta));
                                            shelf_events.push(ShelfChangeEvent::Upserted {
                                                path,
                                                metadata,
                                            });
                                        }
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
    use std::time::Instant;
    use tempfile::tempdir;

    fn wait_until_events(
        watcher: &ShelfWatcher,
        timeout: Duration,
        mut pred: impl FnMut(&[ShelfChangeEvent]) -> bool,
    ) -> Vec<ShelfChangeEvent> {
        let deadline = Instant::now() + timeout;
        let mut collected = Vec::new();
        while Instant::now() < deadline {
            if pred(&collected) {
                return collected;
            }
            let remain = deadline.saturating_duration_since(Instant::now());
            let step = remain.min(Duration::from_millis(200));
            match watcher.receiver().recv_timeout(step) {
                Ok(batch) => {
                    collected.extend(batch);
                    collected.extend(watcher.poll_events());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        collected.extend(watcher.poll_events());
        collected
    }

    #[test]
    fn test_shelf_watcher_detects_supported_creation_and_removal() {
        let dir = tempdir().unwrap();
        let watch_dir = dir.path().to_path_buf();

        // 50ms の短いデバウンスで監視開始
        let watcher = ShelfWatcher::watch_with_delay(&watch_dir, Duration::from_millis(50)).unwrap();
        assert_eq!(watcher.watched_path(), watch_dir.as_path());

        // 1. サポート対象の全形式（zip, cbz, 7z, cb7, epub, pdf, webm, mp4）のファイルを作成
        let targets = [
            watch_dir.join("new_book.zip"),
            watch_dir.join("new_comic.cbz"),
            watch_dir.join("new_arch.7z"),
            watch_dir.join("new_comic.cb7"),
            watch_dir.join("new_ebook.epub"),
            watch_dir.join("new_scan.pdf"),
            watch_dir.join("new_clip.webm"),
            watch_dir.join("new_movie.mp4"),
        ];
        for path in &targets {
            File::create(path).unwrap();
        }

        // 2. 非対応ファイルを作成（無視されるべき）
        let txt_path = watch_dir.join("ignored.txt");
        File::create(&txt_path).unwrap();

        let events = wait_until_events(&watcher, Duration::from_secs(3), |evs| {
            targets
                .iter()
                .all(|t| evs.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted { path: p, .. } if p == t)))
        });
        for t in &targets {
            assert!(
                events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted { path: p, .. } if p == t)),
                "Upserted event missing for {t:?}; got {events:?}"
            );
        }
        assert!(!events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted { path: p, .. } if p == &txt_path)));

        // 3. サポート対象ファイルを削除
        for path in &targets {
            std::fs::remove_file(path).unwrap();
        }

        let remove_events = wait_until_events(&watcher, Duration::from_secs(3), |evs| {
            targets
                .iter()
                .all(|t| evs.iter().any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == t)))
        });
        for t in &targets {
            assert!(
                remove_events
                    .iter()
                    .any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == t)),
                "Removed event missing for {t:?}; got {remove_events:?}"
            );
        }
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

        // まず対応ファイルを作成し、そのイベントが届くまで待つ（txt_path 単体のイベントが届いていれば同時に排除できる）
        let old_zip = watch_dir.join("before.zip");
        let new_zip = watch_dir.join("after.zip");
        File::create(&old_zip).unwrap();
        let create_events = wait_until_events(&watcher, Duration::from_secs(3), |evs| {
            evs.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted { path: p, .. } if p == &old_zip))
        });
        assert!(
            create_events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted { path: p, .. } if p == &old_zip)),
            "Expected Upserted for before.zip; got {create_events:?}"
        );
        assert!(
            !create_events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted { path: p, .. } if p == &txt_path)),
            "Unsupported note.txt should be ignored; got {create_events:?}"
        );

        std::fs::rename(&old_zip, &new_zip).unwrap();
        let events = wait_until_events(&watcher, Duration::from_secs(3), |evs| {
            evs.iter().any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == &old_zip))
                && evs.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted { path: p, .. } if p == &new_zip))
        });
        assert!(
            events.iter().any(|e| matches!(e, ShelfChangeEvent::Removed(p) if p == &old_zip)),
            "Expected Removed for before.zip; got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, ShelfChangeEvent::Upserted { path: p, .. } if p == &new_zip)),
            "Expected Upserted for after.zip; got {events:?}"
        );
    }

    #[test]
    fn test_is_batch_rename_temp_path() {
        assert!(is_batch_rename_temp_path(Path::new(".__mv_batch_0_abc.zip")));
        assert!(is_batch_rename_temp_path(Path::new("books/.__mv_batch_tmp")));
        assert!(!is_batch_rename_temp_path(Path::new("normal_book.zip")));
        assert!(!is_batch_rename_temp_path(Path::new("books/volume_01.cbz")));
    }
}
