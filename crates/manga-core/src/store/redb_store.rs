//! `redb` ベースのフォルダ単位永続化ストア（[`FolderRedbStore`]）

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use redb::{Builder, Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::layout::{FrontMatterSpec, ViewMode};

/// 各本棚 KVS の内部ページキャッシュ上限（デフォルト 1GB から 32MB に適正化しメモリ肥大化を防止）
const DEFAULT_REDB_CACHE_SIZE: usize = 32 * 1024 * 1024; // 32MB

/// 既存 DB ファイルを削除し、ロック等で削除できない場合はバックアップ名へ退避する
fn remove_or_backup_db_file(db_path: &Path, label: &str) -> std::io::Result<()> {
    if let Err(remove_err) = fs::remove_file(db_path) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let backup = db_path.with_extension(format!("redb.{label}.{ts}.bak"));
        if let Err(rename_err) = fs::rename(db_path, backup) {
            return Err(std::io::Error::new(
                remove_err.kind(),
                format!(
                    "failed to reset DB ({db_path:?}): remove={remove_err}, rename={rename_err}"
                ),
            ));
        }
    }
    Ok(())
}

/// 指定パスに 32MB キャッシュ上限を設定して redb Database を作成・オープンする共通ヘルパー。
/// 旧形式（`redb 2.x` など）で `UpgradeRequired` が返った場合は自動リセットして新規作成する（案 A-1）。
fn open_or_create_db(db_path: &Path) -> CoreResult<Database> {
    match Builder::new()
        .set_cache_size(DEFAULT_REDB_CACHE_SIZE)
        .create(db_path)
    {
        Ok(db) => Ok(db),
        Err(redb::DatabaseError::UpgradeRequired(_)) => {
            remove_or_backup_db_file(db_path, "legacy")?;
            Builder::new()
                .set_cache_size(DEFAULT_REDB_CACHE_SIZE)
                .create(db_path)
                .map_err(to_io_err)
        }
        Err(err) => Err(to_io_err(err)),
    }
}

/// JPEG サムネイル画像バイナリ本体を格納するテーブル (key -> thumb_bytes)
const THUMBS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("thumbs");
/// メタデータを格納するテーブル (key -> (file_size, modified_time, page_count, media_type))
/// 起動時はこのメタテーブルのみを走査するため、画像データ本体に一切触れず数ミリ秒でオンメモリ索引を構築可能
const META_TABLE: TableDefinition<&str, (u64, u64, u32, u8)> = TableDefinition::new("meta");
/// 表紙サムネイルの 64-bit dHash (知覚ハッシュ) を格納するテーブル (key -> dhash)
/// 既存の META_TABLE スキーマを変更せず後方互換性を100%維持したままビジュアル類似検知を実現
/// 単色無地画像（dHash = None）が毎スキャン時に再デコードされるのを防ぐため、センチネル値 0 を記録する
const DHASH_TABLE: TableDefinition<&str, u64> = TableDefinition::new("dhash");
pub(crate) const DHASH_SOLID_SENTINEL: u64 = 0;
/// 書籍ごとの個別設定・事前解析キャッシュを格納するテーブル (key: thumb_key -> value: TOML bytes [BookSettings])
const BOOK_SETTINGS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("book_settings");

fn to_io_err(e: impl std::fmt::Display) -> CoreError {
    CoreError::Io(std::io::Error::other(e.to_string()))
}

/// 書籍ごとの個別設定・事前解析キャッシュ
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BookSettings {
    /// 個別表示モードの3状態:
    /// - Some(ViewMode::Spread) => 見開き表示に固定
    /// - Some(ViewMode::Single) => 単ページ表示に固定
    /// - None                   => 未設定（本棚フォルダ設定または全体設定に従う）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_mode: Option<ViewMode>,

    /// 冒頭ページ判定結果（未判定時は None）
    /// 2回目以降の冒頭解析・画像解凍をスキップしてザッピングを高速化
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front_matter: Option<FrontMatterSpec>,

    /// 外部リネーム時の自動引き継ぎ用ファイルサイズ（未保存時は None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,

    /// 外部リネーム時の自動引き継ぎ用最終更新日時（UNIX秒、未保存時は None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_time: Option<u64>,
}

/// キャッシュされた書籍メタデータ
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachedBookMeta {
    /// 書籍ファイルのサイズ（バイト）
    pub file_size: u64,
    /// 書籍ファイルの最終更新日時（UNIX エポック秒）
    pub modified_time: u64,
    /// 解析済みページ数
    pub page_count: u32,
    /// メディア種別（[`crate::MediaType`] の `u8` 表現）
    pub media_type: u8,
    /// 表紙サムネイルの 64-bit 知覚ハッシュ（dHash、未算出または単色画像時は `None`）
    pub cover_dhash: Option<u64>,
    /// dHash の算出済みフラグ（単色画像の再デコードループを防ぐため使用）
    pub dhash_checked: bool,
}

/// 一括保存用のサムネイルレコード（所有データ版）
#[derive(Debug, Clone)]
pub struct ThumbnailBatchEntry {
    /// キャッシュ識別キー
    pub key: String,
    /// 書籍ファイルのサイズ（バイト）
    pub file_size: u64,
    /// 書籍ファイルの最終更新日時（UNIX エポック秒）
    pub modified_time: u64,
    /// 解析済みページ数
    pub page_count: u32,
    /// メディア種別（[`crate::MediaType`] の `u8` 表現）
    pub media_type: u8,
    /// サムネイル JPEG バイナリ
    pub data: Vec<u8>,
    /// 事前計算済み dHash（未算出または単色画像時は `None`）
    pub dhash: Option<u64>,
}

/// 1件保存用のサムネイルレコード（借用スライス版）
#[derive(Debug, Clone, Copy)]
pub struct ThumbnailPutRecord<'a> {
    /// キャッシュ識別キー
    pub key: &'a str,
    /// 書籍ファイルのサイズ（バイト）
    pub file_size: u64,
    /// 書籍ファイルの最終更新日時（UNIX エポック秒）
    pub modified_time: u64,
    /// 解析済みページ数
    pub page_count: u32,
    /// メディア種別（[`crate::MediaType`] の `u8` 表現）
    pub media_type: u8,
    /// サムネイル JPEG バイナリ
    pub data: &'a [u8],
    /// 事前計算済み dHash（未算出または単色画像時は `None`）
    pub dhash: Option<u64>,
}

/// フォルダ単位の単一ファイル KVS (`<cache_dir>/<folder_hash>.redb`) 管理構造体
/// `redb::Database` 自身が MVCC により `Send + Sync` であるため、
/// `manga-thumb://` プロトコルからの並列読み取りは Mutex ロック待ちゼロで動作します。
pub struct FolderRedbStore {
    db: Database,
    /// 実ファイルシステム上の元パス（小文字正規化キーではなく実パスで削除を行うため保持）
    pub(super) db_path: PathBuf,
    /// 書き込みトランザクション直列化ロック (MV-065)
    pub(super) write_lock: Mutex<()>,
    /// オンメモリ索引: thumb_key -> CachedBookMeta
    entries: RwLock<HashMap<String, CachedBookMeta>>,
}

impl FolderRedbStore {
    /// 指定された `.redb` ファイルを開き（存在しなければ新規作成し）、オンメモリ索引を構築する
    ///
    /// # Errors
    ///
    /// 親ディレクトリの作成やデータベースのオープン、テーブル初期化に失敗した場合に [`CoreError`] を返します。
    pub fn open(db_path: &Path) -> CoreResult<Self> {
        if let Some(parent) = db_path.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent)?;
            }
        }

        let mut db = open_or_create_db(db_path)?;
        let mut entries = HashMap::new();
        let mut needs_reset = false;

        if let Ok(read_txn) = db.begin_read() {
            match read_txn.open_table(META_TABLE) {
                Ok(table) => {
                    if let Ok(iter) = table.iter() {
                        for item in iter {
                            match item {
                                Ok((k, v)) => {
                                    let key = k.value().to_string();
                                    let (size, mtime, page_count, media_type) = v.value();
                                    entries.insert(
                                        key,
                                        CachedBookMeta {
                                            file_size: size,
                                            modified_time: mtime,
                                            page_count,
                                            media_type,
                                            cover_dhash: None,
                                            dhash_checked: false,
                                        },
                                    );
                                }
                                Err(_) => {
                                    needs_reset = true;
                                    break;
                                }
                            }
                        }
                    } else {
                        needs_reset = true;
                    }
                }
                Err(redb::TableError::TableDoesNotExist(_)) => {
                    // サムネイル保存前に BOOK_SETTINGS_TABLE のみが先に作成された場合など、
                    // META_TABLE が未作成である状態は正常なためリセットしない
                }
                Err(_) => {
                    needs_reset = true;
                }
            }

            if !needs_reset && !entries.is_empty() {
                if let Ok(dhash_table) = read_txn.open_table(DHASH_TABLE) {
                    if let Ok(iter) = dhash_table.iter() {
                        let mut skipped_errors = 0usize;
                        for item in iter {
                            match item {
                                Ok((k, v)) => {
                                    let key = k.value();
                                    let dhash = v.value();
                                    if let Some(meta) = entries.get_mut(key) {
                                        meta.dhash_checked = true;
                                        meta.cover_dhash = if dhash == DHASH_SOLID_SENTINEL {
                                            None
                                        } else {
                                            Some(dhash)
                                        };
                                    }
                                }
                                Err(_) => skipped_errors += 1,
                            }
                        }
                        if skipped_errors > 0 {
                            eprintln!(
                                "[store] Skipped {skipped_errors} corrupt DHASH_TABLE record(s) in {}",
                                db_path.display()
                            );
                        }
                    }
                }
            }
        } else {
            needs_reset = true;
        }

        if needs_reset {
            // リセット前に可能な限り BOOK_SETTINGS_TABLE の書籍個別設定を救出する (MV-066)
            let mut rescued_settings: Vec<(String, Vec<u8>)> = Vec::new();
            if let Ok(read_txn) = db.begin_read() {
                if let Ok(settings_table) = read_txn.open_table(BOOK_SETTINGS_TABLE) {
                    if let Ok(iter) = settings_table.iter() {
                        let mut skipped_errors = 0usize;
                        for item in iter {
                            match item {
                                Ok((k, v)) => {
                                    rescued_settings
                                        .push((k.value().to_string(), v.value().to_vec()));
                                }
                                Err(_) => skipped_errors += 1,
                            }
                        }
                        if skipped_errors > 0 {
                            eprintln!(
                                "[store] Skipped {skipped_errors} corrupt BOOK_SETTINGS_TABLE record(s) while rescuing {}",
                                db_path.display()
                            );
                        }
                    }
                }
            }
            drop(db);
            remove_or_backup_db_file(db_path, "corrupt")?;
            db = open_or_create_db(db_path)?;
            if !rescued_settings.is_empty() {
                if let Ok(write_txn) = db.begin_write() {
                    if let Ok(mut settings_table) = write_txn.open_table(BOOK_SETTINGS_TABLE) {
                        for (k, v) in &rescued_settings {
                            let _ = settings_table.insert(k.as_str(), v.as_slice());
                        }
                    }
                    let _ = write_txn.commit();
                }
            }
            entries.clear();
        }

        Ok(Self {
            db,
            db_path: db_path.to_path_buf(),
            write_lock: Mutex::new(()),
            entries: RwLock::new(entries),
        })
    }

    /// 指定キーのメタデータがオンメモリ索引に存在するか判定する
    pub fn contains_key(&self, key: &str) -> bool {
        self.entries
            .read()
            .map(|map| map.contains_key(key))
            .unwrap_or(false)
    }

    /// 指定キーに対応する [`CachedBookMeta`] をオンメモリ索引から取得する
    pub fn get_meta(&self, key: &str) -> Option<CachedBookMeta> {
        self.entries.read().ok()?.get(key).copied()
    }

    /// 1件のサムネイルJPEGとメタデータを ACID トランザクションで保存（差分B-Treeページのみ更新）
    pub fn put(
        &self,
        key: &str,
        file_size: u64,
        modified_time: u64,
        page_count: u32,
        media_type: u8,
        data: &[u8],
    ) -> CoreResult<()> {
        let cover_dhash = crate::archive::MangaArchive::compute_dhash_from_image_bytes(data)
            .filter(|&h| h != DHASH_SOLID_SENTINEL);
        self.put_with_dhash(ThumbnailPutRecord {
            key,
            file_size,
            modified_time,
            page_count,
            media_type,
            data,
            dhash: cover_dhash,
        })
    }

    /// 事前計算済み dHash 付きで 1件のサムネイルJPEGとメタデータを保存する
    pub fn put_with_dhash(&self, record: ThumbnailPutRecord<'_>) -> CoreResult<()> {
        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let cover_dhash = record.dhash.filter(|&h| h != DHASH_SOLID_SENTINEL);
        let write_txn = self.db.begin_write().map_err(to_io_err)?;
        {
            let mut thumbs = write_txn.open_table(THUMBS_TABLE).map_err(to_io_err)?;
            let mut meta = write_txn.open_table(META_TABLE).map_err(to_io_err)?;
            let mut dhashes = write_txn.open_table(DHASH_TABLE).map_err(to_io_err)?;
            thumbs.insert(record.key, record.data).map_err(to_io_err)?;
            meta.insert(
                record.key,
                (
                    record.file_size,
                    record.modified_time,
                    record.page_count,
                    record.media_type,
                ),
            )
            .map_err(to_io_err)?;
            dhashes
                .insert(record.key, cover_dhash.unwrap_or(DHASH_SOLID_SENTINEL))
                .map_err(to_io_err)?;
        }
        write_txn.commit().map_err(to_io_err)?;

        let mut map = self.entries.write().unwrap_or_else(|e| e.into_inner());
        map.insert(
            record.key.to_string(),
            CachedBookMeta {
                file_size: record.file_size,
                modified_time: record.modified_time,
                page_count: record.page_count,
                media_type: record.media_type,
                cover_dhash,
                dhash_checked: true,
            },
        );
        Ok(())
    }

    /// 複数件のサムネイルJPEGとメタデータを単一 ACID トランザクションで一括保存（HDD fsync 回数を劇的に削減）
    pub fn put_many(&self, items: &[ThumbnailBatchEntry]) -> CoreResult<()> {
        if items.is_empty() {
            return Ok(());
        }
        let items_with_dhashes: Vec<ThumbnailBatchEntry> = items
            .iter()
            .map(|entry| {
                let dhash = crate::archive::MangaArchive::compute_dhash_from_image_bytes(&entry.data)
                    .filter(|&h| h != DHASH_SOLID_SENTINEL);
                ThumbnailBatchEntry {
                    key: entry.key.clone(),
                    file_size: entry.file_size,
                    modified_time: entry.modified_time,
                    page_count: entry.page_count,
                    media_type: entry.media_type,
                    data: entry.data.clone(),
                    dhash,
                }
            })
            .collect();
        self.put_many_with_dhashes(&items_with_dhashes)
    }

    /// 事前計算済み dHash を伴う複数件のサムネイルJPEGとメタデータを単一 ACID トランザクションで一括保存（二重デコード防止）
    pub fn put_many_with_dhashes(&self, items: &[ThumbnailBatchEntry]) -> CoreResult<()> {
        if items.is_empty() {
            return Ok(());
        }

        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let write_txn = self.db.begin_write().map_err(to_io_err)?;
        {
            let mut thumbs = write_txn.open_table(THUMBS_TABLE).map_err(to_io_err)?;
            let mut meta = write_txn.open_table(META_TABLE).map_err(to_io_err)?;
            let mut dhashes = write_txn.open_table(DHASH_TABLE).map_err(to_io_err)?;
            for entry in items {
                let sanitized_dhash = entry.dhash.filter(|&h| h != DHASH_SOLID_SENTINEL);
                thumbs
                    .insert(entry.key.as_str(), entry.data.as_slice())
                    .map_err(to_io_err)?;
                meta.insert(
                    entry.key.as_str(),
                    (
                        entry.file_size,
                        entry.modified_time,
                        entry.page_count,
                        entry.media_type,
                    ),
                )
                .map_err(to_io_err)?;
                dhashes
                    .insert(
                        entry.key.as_str(),
                        sanitized_dhash.unwrap_or(DHASH_SOLID_SENTINEL),
                    )
                    .map_err(to_io_err)?;
            }
        }
        write_txn.commit().map_err(to_io_err)?;

        let mut map = self.entries.write().unwrap_or_else(|e| e.into_inner());
        for entry in items {
            map.insert(
                entry.key.clone(),
                CachedBookMeta {
                    file_size: entry.file_size,
                    modified_time: entry.modified_time,
                    page_count: entry.page_count,
                    media_type: entry.media_type,
                    cover_dhash: entry.dhash.filter(|&h| h != DHASH_SOLID_SENTINEL),
                    dhash_checked: true,
                },
            );
        }
        Ok(())
    }

    /// 既存キャッシュで dHash が未計算のキー群について、THUMBS_TABLE 内のサムネイル JPEG から一括計算して保存する
    pub fn backfill_missing_dhashes(&self, keys: &[String]) -> HashMap<String, u64> {
        let mut results = HashMap::new();
        if keys.is_empty() {
            return results;
        }

        let unchecked_keys: Vec<String> = if let Ok(map) = self.entries.read() {
            keys.iter()
                .filter(|k| map.get(*k).map(|m| !m.dhash_checked).unwrap_or(false))
                .cloned()
                .collect()
        } else {
            return results;
        };

        if unchecked_keys.is_empty() {
            return results;
        }

        let mut to_store: Vec<(String, Option<u64>)> = Vec::with_capacity(unchecked_keys.len());
        if let Ok(read_txn) = self.db.begin_read() {
            if let Ok(thumbs) = read_txn.open_table(THUMBS_TABLE) {
                for key in &unchecked_keys {
                    if let Ok(Some(guard)) = thumbs.get(key.as_str()) {
                        let computed =
                            crate::archive::MangaArchive::compute_dhash_from_image_bytes(
                                guard.value(),
                            )
                            .filter(|&h| h != DHASH_SOLID_SENTINEL);
                        to_store.push((key.clone(), computed));
                    }
                }
            }
        }

        if to_store.is_empty() {
            return results;
        }

        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let to_store: Vec<(String, Option<u64>)> = if let Ok(map) = self.entries.read() {
            to_store
                .into_iter()
                .filter(|(k, _)| map.get(k).is_some_and(|m| !m.dhash_checked))
                .collect()
        } else {
            return results;
        };
        if to_store.is_empty() {
            return results;
        }
        if let Ok(write_txn) = self.db.begin_write() {
            let ok = if let Ok(mut dhashes) = write_txn.open_table(DHASH_TABLE) {
                let mut all_inserted = true;
                for (k, opt_h) in &to_store {
                    if dhashes
                        .insert(k.as_str(), opt_h.unwrap_or(DHASH_SOLID_SENTINEL))
                        .is_err()
                    {
                        all_inserted = false;
                        break;
                    }
                }
                all_inserted
            } else {
                false
            };
            if ok && write_txn.commit().is_ok() {
                let mut map_guard = self.entries.write().ok();
                for (k, opt_h) in to_store {
                    if let Some(ref mut map) = map_guard {
                        if let Some(meta) = map.get_mut(&k) {
                            meta.dhash_checked = true;
                            meta.cover_dhash = opt_h;
                        }
                    }
                    if let Some(h) = opt_h {
                        results.insert(k, h);
                    }
                }
            }
        }

        results
    }

    /// 複数キーを一括トランザクションで削除（削除された領域は redb が自動的に再利用）
    pub fn remove_many(&self, keys: &[String]) -> CoreResult<usize> {
        if keys.is_empty() {
            return Ok(0);
        }
        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let write_txn = self.db.begin_write().map_err(to_io_err)?;
        let mut removed_count = 0;
        {
            let mut thumbs = write_txn.open_table(THUMBS_TABLE).map_err(to_io_err)?;
            let mut meta = write_txn.open_table(META_TABLE).map_err(to_io_err)?;
            let mut dhashes = write_txn.open_table(DHASH_TABLE).map_err(to_io_err)?;
            let mut settings_table = write_txn.open_table(BOOK_SETTINGS_TABLE).map_err(to_io_err)?;
            for key in keys {
                if thumbs.remove(key.as_str()).map_err(to_io_err)?.is_some() {
                    removed_count += 1;
                }
                let _ = meta.remove(key.as_str());
                let _ = dhashes.remove(key.as_str());
                let _ = settings_table.remove(key.as_str());
            }
        }
        write_txn.commit().map_err(to_io_err)?;

        if let Ok(mut map) = self.entries.write() {
            for key in keys {
                map.remove(key);
            }
        }
        Ok(removed_count)
    }

    /// リネーム時にZIPを再解凍せず DB 内のキーだけを高速付け替え
    pub fn alias(&self, old_key: &str, new_key: &str) -> CoreResult<bool> {
        if old_key == new_key {
            return Ok(self.contains_key(new_key));
        }
        let moved = self.alias_many(&[(old_key.to_string(), new_key.to_string())])?;
        Ok(!moved.is_empty())
    }

    /// 複数のリネームペアを単一トランザクションで一括付け替え（外部エクスプローラー一括リネーム用）
    pub fn alias_many(&self, pairs: &[(String, String)]) -> CoreResult<Vec<String>> {
        if pairs.is_empty() {
            return Ok(Vec::new());
        }

        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let write_txn = self.db.begin_write().map_err(to_io_err)?;
        let mut moved_entries = Vec::with_capacity(pairs.len());
        let mut removed_old_only: Vec<String> = Vec::new();
        let mut moved_keys = Vec::with_capacity(pairs.len());
        {
            let mut thumbs = write_txn.open_table(THUMBS_TABLE).map_err(to_io_err)?;
            let mut meta = write_txn.open_table(META_TABLE).map_err(to_io_err)?;
            let mut dhashes = write_txn.open_table(DHASH_TABLE).map_err(to_io_err)?;
            let mut settings_table = write_txn.open_table(BOOK_SETTINGS_TABLE).map_err(to_io_err)?;

            // スワップ（a↔b）やチェーン（a→b→c）時に未読の old_key を上書き破壊しないよう、
            // 第1段階で全 old_key を取り出して退避し、第2段階で全 new_key へ書き込む。
            struct StagedThumbMeta {
                bytes: Vec<u8>,
                meta: (u64, u64, u32, u8),
                dhash: Option<u64>,
            }
            struct StagedAlias {
                old_key: String,
                new_key: String,
                thumb_meta: Option<StagedThumbMeta>,
                settings: Option<Vec<u8>>,
            }
            let mut staged = Vec::with_capacity(pairs.len());
            for (old_key, new_key) in pairs {
                if old_key == new_key {
                    continue;
                }
                let data_opt = thumbs
                    .remove(old_key.as_str())
                    .map_err(to_io_err)?
                    .map(|g| g.value().to_vec());
                let meta_opt = meta
                    .remove(old_key.as_str())
                    .map_err(to_io_err)?
                    .map(|g| g.value());
                let dhash_opt = dhashes
                    .remove(old_key.as_str())
                    .map_err(to_io_err)?
                    .map(|g| g.value());
                let settings_opt = settings_table
                    .remove(old_key.as_str())
                    .map_err(to_io_err)?
                    .map(|g| g.value().to_vec());

                let thumb_meta = match (data_opt, meta_opt) {
                    (Some(bytes), Some(meta_val)) => Some(StagedThumbMeta {
                        bytes,
                        meta: meta_val,
                        dhash: dhash_opt,
                    }),
                    _ => None,
                };
                staged.push(StagedAlias {
                    old_key: old_key.clone(),
                    new_key: new_key.clone(),
                    thumb_meta,
                    settings: settings_opt,
                });
            }

            for item in staged {
                let mut moved_any = false;
                if let Some(StagedThumbMeta {
                    bytes,
                    meta: meta_val,
                    dhash: dhash_opt,
                }) = item.thumb_meta
                {
                    thumbs
                        .insert(item.new_key.as_str(), bytes.as_slice())
                        .map_err(to_io_err)?;
                    meta.insert(item.new_key.as_str(), meta_val)
                        .map_err(to_io_err)?;
                    let resolved_dhash = match dhash_opt {
                        Some(DHASH_SOLID_SENTINEL) => None,
                        Some(h) => Some(h),
                        None => crate::archive::MangaArchive::compute_dhash_from_image_bytes(&bytes)
                            .filter(|&h| h != DHASH_SOLID_SENTINEL),
                    };
                    dhashes
                        .insert(
                            item.new_key.as_str(),
                            resolved_dhash.unwrap_or(DHASH_SOLID_SENTINEL),
                        )
                        .map_err(to_io_err)?;
                    let cached = CachedBookMeta {
                        file_size: meta_val.0,
                        modified_time: meta_val.1,
                        page_count: meta_val.2,
                        media_type: meta_val.3,
                        cover_dhash: resolved_dhash,
                        dhash_checked: true,
                    };
                    moved_entries.push((item.old_key.clone(), item.new_key.clone(), cached));
                    moved_any = true;
                } else {
                    // 片側欠損時は旧キーの幽霊エントリを self.entries からも除去 (MV-067)
                    removed_old_only.push(item.old_key.clone());
                }

                if let Some(settings_bytes) = item.settings {
                    settings_table
                        .insert(item.new_key.as_str(), settings_bytes.as_slice())
                        .map_err(to_io_err)?;
                    moved_any = true;
                }

                if moved_any {
                    moved_keys.push(item.new_key);
                }
            }
        }
        write_txn.commit().map_err(to_io_err)?;

        if !moved_entries.is_empty() || !removed_old_only.is_empty() {
            let mut map = self.entries.write().unwrap_or_else(|e| e.into_inner());
            for old_key in &removed_old_only {
                map.remove(old_key);
            }
            // スワップ・チェーン時に挿入済み new_key を後続 remove で消さないよう 2 段階で更新する
            for (old_key, _, _) in &moved_entries {
                map.remove(old_key);
            }
            for (_, new_key, cached) in &moved_entries {
                map.insert(new_key.clone(), *cached);
            }
        }

        Ok(moved_keys)
    }

    /// 完全ロックフリー（MVCC Read Transaction）でサムネイルバイト列を高速取得
    pub fn read_bytes(&self, key: &str) -> CoreResult<Vec<u8>> {
        let read_txn = self.db.begin_read().map_err(to_io_err)?;
        let table = read_txn.open_table(THUMBS_TABLE).map_err(to_io_err)?;
        let guard = table.get(key).map_err(to_io_err)?.ok_or_else(|| {
            CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Thumbnail key not found in redb",
            ))
        })?;
        Ok(guard.value().to_vec())
    }

    /// サムネイルメタデータおよび書籍個別設定の双方が空であるかを返す
    pub fn is_empty(&self) -> bool {
        let map = self.entries.read().unwrap_or_else(|e| e.into_inner());
        if !map.is_empty() {
            return false;
        }
        drop(map);
        let Ok(read_txn) = self.db.begin_read() else {
            return false;
        };
        match read_txn.open_table(BOOK_SETTINGS_TABLE) {
            Ok(table) => match table.iter() {
                Ok(mut iter) => iter.next().is_none(),
                Err(_) => false,
            },
            Err(redb::TableError::TableDoesNotExist(_)) => true,
            Err(_) => false,
        }
    }

    /// BOOK_SETTINGS_TABLE に保存されている全キー一覧を取得
    pub fn book_settings_keys(&self) -> Vec<String> {
        let Ok(read_txn) = self.db.begin_read() else {
            return Vec::new();
        };
        let Ok(table) = read_txn.open_table(BOOK_SETTINGS_TABLE) else {
            return Vec::new();
        };
        let Ok(iter) = table.iter() else {
            return Vec::new();
        };
        iter.flatten()
            .map(|item| item.0.value().to_string())
            .collect()
    }

    /// `BOOK_SETTINGS_TABLE` の全エントリ（キーと設定値）を返す
    pub fn book_settings_entries(&self) -> Vec<(String, BookSettings)> {
        let Ok(read_txn) = self.db.begin_read() else {
            return Vec::new();
        };
        let Ok(table) = read_txn.open_table(BOOK_SETTINGS_TABLE) else {
            return Vec::new();
        };
        let Ok(iter) = table.iter() else {
            return Vec::new();
        };
        iter.flatten()
            .filter_map(|item| {
                let key = item.0.value().to_string();
                let text = std::str::from_utf8(item.1.value()).ok()?;
                let settings: BookSettings = toml::from_str(text).ok()?;
                Some((key, settings))
            })
            .collect()
    }

    /// オンメモリ索引（`thumb_key -> CachedBookMeta`）への参照を返す
    pub fn entries(&self) -> &RwLock<HashMap<String, CachedBookMeta>> {
        &self.entries
    }

    /// 書籍固有の設定・解析キャッシュを取得
    pub fn get_book_settings(&self, thumb_key: &str) -> Option<BookSettings> {
        let read_txn = self.db.begin_read().ok()?;
        let table = read_txn.open_table(BOOK_SETTINGS_TABLE).ok()?;
        let bytes = table.get(thumb_key).ok()??.value().to_vec();
        let text = std::str::from_utf8(&bytes).ok()?;
        toml::from_str(text).ok()
    }

    /// 書籍固有の設定・解析キャッシュを保存
    pub fn set_book_settings(&self, thumb_key: &str, settings: &BookSettings) -> CoreResult<()> {
        let text = toml::to_string(settings).map_err(to_io_err)?;
        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let write_txn = self.db.begin_write().map_err(to_io_err)?;
        {
            let mut table = write_txn.open_table(BOOK_SETTINGS_TABLE).map_err(to_io_err)?;
            table.insert(thumb_key, text.as_bytes()).map_err(to_io_err)?;
        }
        write_txn.commit().map_err(to_io_err)?;
        Ok(())
    }

    /// 書籍固有の設定・解析キャッシュをアトミックに部分更新
    pub fn update_book_settings<F>(&self, thumb_key: &str, f: F) -> CoreResult<BookSettings>
    where
        F: FnOnce(&mut BookSettings),
    {
        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let write_txn = self.db.begin_write().map_err(to_io_err)?;
        let mut settings = {
            let table = write_txn.open_table(BOOK_SETTINGS_TABLE).map_err(to_io_err)?;
            let existing = table
                .get(thumb_key)
                .map_err(to_io_err)?
                .and_then(|g| std::str::from_utf8(g.value()).ok().and_then(|s| toml::from_str(s).ok()));
            existing.unwrap_or_default()
        };

        f(&mut settings);

        let text = toml::to_string(&settings).map_err(to_io_err)?;
        {
            let mut table = write_txn.open_table(BOOK_SETTINGS_TABLE).map_err(to_io_err)?;
            table.insert(thumb_key, text.as_bytes()).map_err(to_io_err)?;
        }
        write_txn.commit().map_err(to_io_err)?;
        Ok(settings)
    }

    /// 書籍固有の表示モードを取得 (Some(Spread) / Some(Single) / None: フォルダ設定に従う)
    pub fn get_book_view_mode(&self, thumb_key: &str) -> Option<ViewMode> {
        self.get_book_settings(thumb_key).and_then(|s| s.view_mode)
    }

    /// 書籍固有の表示モードを保存（既存の袖判定キャッシュ等を保持したまま更新）
    pub fn set_book_view_mode(&self, thumb_key: &str, mode: impl Into<Option<ViewMode>>) -> CoreResult<()> {
        let mode_opt = mode.into();
        self.update_book_settings(thumb_key, |s| s.view_mode = mode_opt)?;
        Ok(())
    }

    /// 冒頭ページ構成キャッシュを取得
    pub fn get_book_front_matter(&self, thumb_key: &str) -> Option<FrontMatterSpec> {
        self.get_book_settings(thumb_key).and_then(|s| s.front_matter)
    }

    /// 冒頭ページ構成キャッシュを保存（既存の表示モード設定を保持したまま更新）
    pub fn set_book_front_matter(&self, thumb_key: &str, spec: FrontMatterSpec) -> CoreResult<()> {
        self.update_book_settings(thumb_key, |s| s.front_matter = Some(spec))?;
        Ok(())
    }
}
