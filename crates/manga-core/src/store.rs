//! `redb` を用いた本棚フォルダ単位のサムネイル・メタデータ・書籍個別設定の永続化ストア。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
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
    db_path: PathBuf,
    /// 書き込みトランザクション直列化ロック (MV-065)
    write_lock: Mutex<()>,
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
                        for item in iter.flatten() {
                            let key = item.0.value().to_string();
                            let (size, mtime, page_count, media_type) = item.1.value();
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
                        for item in iter.flatten() {
                            let key = item.0.value();
                            let dhash = item.1.value();
                            if let Some(meta) = entries.get_mut(key) {
                                meta.dhash_checked = true;
                                meta.cover_dhash = if dhash == DHASH_SOLID_SENTINEL {
                                    None
                                } else {
                                    Some(dhash)
                                };
                            }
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
                        for item in iter.flatten() {
                            rescued_settings.push((item.0.value().to_string(), item.1.value().to_vec()));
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
                .filter(|(k, _)| map.contains_key(k))
                .collect()
        } else {
            return results;
        };
        if to_store.is_empty() {
            return results;
        }
        if let Ok(write_txn) = self.db.begin_write() {
            let ok = if let Ok(mut dhashes) = write_txn.open_table(DHASH_TABLE) {
                for (k, opt_h) in &to_store {
                    let _ = dhashes.insert(k.as_str(), opt_h.unwrap_or(DHASH_SOLID_SENTINEL));
                }
                true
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

/// オンメモリに強参照保持する FolderRedbStore の上限数
/// （1 ストアあたり最大 32MB の内部キャッシュを保持するため、多数フォルダ切替時の肥大化を防止）
const MAX_OPEN_REDB_STORES: usize = 8;

/// 簡易 LRU で上限管理する `FolderRedbStore` レジストリ
struct StoreRegistry {
    map: HashMap<PathBuf, Arc<FolderRedbStore>>,
    order: std::collections::VecDeque<PathBuf>,
    capacity: usize,
}

impl StoreRegistry {
    fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: std::collections::VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    fn get(&self, key: &Path) -> Option<Arc<FolderRedbStore>> {
        self.map.get(key).map(Arc::clone)
    }

    fn touch(&mut self, key: &Path) {
        if !self.map.contains_key(key) {
            return;
        }
        if self.order.back().is_some_and(|back| back == key) {
            return;
        }
        self.order.retain(|k| k != key);
        self.order.push_back(key.to_path_buf());
    }

    fn insert(&mut self, key: PathBuf, store: Arc<FolderRedbStore>) {
        if self.map.insert(key.clone(), store).is_some() {
            self.order.retain(|k| k != &key);
            self.order.push_back(key);
            return;
        }
        self.order.push_back(key);
        while self.map.len() > self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
    }

    fn remove(&mut self, key: &Path) {
        if self.map.remove(key).is_some() {
            self.order.retain(|k| k != key);
        }
    }

    fn retain(&mut self, mut predicate: impl FnMut(&PathBuf, &mut Arc<FolderRedbStore>) -> bool) {
        self.map.retain(&mut predicate);
        self.order.retain(|k| self.map.contains_key(k));
    }

    fn find_by_file_name(&self, expected_file: &str) -> Vec<(PathBuf, Arc<FolderRedbStore>)> {
        self.map
            .iter()
            .filter(|(k, _)| k.file_name().and_then(|n| n.to_str()) == Some(expected_file))
            .map(|(k, s)| (k.clone(), Arc::clone(s)))
            .collect()
    }
}

/// プロセス全体で共有するオンメモリ・redbストアレジストリ（高頻度な読み出しを並列化するため RwLock を使用）
static REDB_STORES: OnceLock<RwLock<StoreRegistry>> = OnceLock::new();
/// アンロード後も他スレッドが保持中の `Arc<FolderRedbStore>` を追跡し、二重オープン (`DatabaseAlreadyOpen`) を防ぐ
static REDB_WEAK_STORES: OnceLock<RwLock<HashMap<PathBuf, std::sync::Weak<FolderRedbStore>>>> =
    OnceLock::new();

/// 同一 `.redb` ファイルの同時オープン競合のみを直列化するためのパス単位ロック
static REDB_OPEN_LOCKS: OnceLock<Mutex<HashMap<PathBuf, std::sync::Weak<Mutex<()>>>>> =
    OnceLock::new();

fn get_path_open_lock(key: &Path) -> Arc<Mutex<()>> {
    let locks = REDB_OPEN_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = locks.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(weak) = map.get(key) {
        if let Some(arc) = weak.upgrade() {
            return arc;
        }
    }
    let arc = Arc::new(Mutex::new(()));
    map.insert(key.to_path_buf(), Arc::downgrade(&arc));
    if map.len() > 256 {
        map.retain(|_, w| w.strong_count() > 0);
    }
    arc
}

fn register_store(key: PathBuf, store: Arc<FolderRedbStore>) {
    let weak_reg = REDB_WEAK_STORES.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut wmap) = weak_reg.write() {
        wmap.insert(key.clone(), Arc::downgrade(&store));
        if wmap.len() > 256 {
            wmap.retain(|_, w| w.strong_count() > 0);
        }
    }
    let registry = REDB_STORES.get_or_init(|| RwLock::new(StoreRegistry::new(MAX_OPEN_REDB_STORES)));
    if let Ok(mut reg) = registry.write() {
        reg.insert(key, store);
    }
}

fn try_upgrade_weak_store(key: &Path) -> Option<Arc<FolderRedbStore>> {
    let weak_reg = REDB_WEAK_STORES.get_or_init(|| RwLock::new(HashMap::new()));
    let wmap = weak_reg.read().ok()?;
    wmap.get(key).and_then(|w| w.upgrade())
}

#[inline]
fn normalize_store_key(path: &Path) -> PathBuf {
    PathBuf::from(crate::normalize_folder_path(path))
}

/// 既にディスク上に .redb ファイルが存在する場合のみオープンする（存在しない場合は空ファイルを作らず None を返す）
pub fn get_existing_redb_store(db_path: &Path) -> Option<Arc<FolderRedbStore>> {
    let registry = REDB_STORES.get_or_init(|| RwLock::new(StoreRegistry::new(MAX_OPEN_REDB_STORES)));
    let key = normalize_store_key(db_path);

    // 1. 共有ロックでの高速キャッシュヒット確認
    if let Some(store) = registry.read().ok().and_then(|reg| reg.get(&key)) {
        if let Ok(mut reg) = registry.try_write() {
            reg.touch(&key);
        }
        return Some(store);
    }

    // 2. キャッシュミス時はパス単位ロックのみ取得し、グローバルロック外で FolderRedbStore::open を実行
    let path_lock = get_path_open_lock(&key);
    let _open_guard = path_lock.lock().ok()?;

    if let Some(store) = registry.read().ok().and_then(|reg| reg.get(&key)) {
        return Some(store);
    }

    if !db_path.exists() {
        if let Ok(mut reg) = registry.write() {
            reg.remove(&key);
        }
        return None;
    }

    if let Some(alive) = try_upgrade_weak_store(&key) {
        if let Ok(mut reg) = registry.write() {
            reg.insert(key, Arc::clone(&alive));
        }
        return Some(alive);
    }

    let store = Arc::new(FolderRedbStore::open(db_path).ok()?);
    register_store(key, Arc::clone(&store));
    Some(store)
}

/// 実際にサムネイルを書き込む際にのみ .redb ファイルをオープン（未作成なら新規作成）する
pub fn get_or_create_redb_store(db_path: &Path) -> CoreResult<Arc<FolderRedbStore>> {
    let registry = REDB_STORES.get_or_init(|| RwLock::new(StoreRegistry::new(MAX_OPEN_REDB_STORES)));
    let key = normalize_store_key(db_path);

    if let Some(store) = registry.read().ok().and_then(|reg| reg.get(&key)) {
        if let Ok(mut reg) = registry.try_write() {
            reg.touch(&key);
        }
        return Ok(store);
    }

    let path_lock = get_path_open_lock(&key);
    let _open_guard = path_lock.lock().map_err(|_| {
        CoreError::Io(std::io::Error::other("Failed to lock redb path open mutex"))
    })?;

    if let Some(store) = registry.read().ok().and_then(|reg| reg.get(&key)) {
        return Ok(store);
    }

    if let Some(alive) = try_upgrade_weak_store(&key) {
        let mut reg = registry.write().map_err(|_| {
            CoreError::Io(std::io::Error::other("Failed to lock redb store registry"))
        })?;
        reg.insert(key, Arc::clone(&alive));
        return Ok(alive);
    }

    let store = Arc::new(FolderRedbStore::open(db_path)?);
    register_store(key, Arc::clone(&store));
    Ok(store)
}

fn has_live_weak_store(key: &Path) -> bool {
    let Some(weak_reg) = REDB_WEAK_STORES.get() else {
        return false;
    };
    weak_reg
        .read()
        .ok()
        .and_then(|wmap| wmap.get(key).map(|w| w.strong_count() > 0))
        .unwrap_or(false)
}

fn remove_dead_weak_store(key: &Path) {
    if let Some(weak_reg) = REDB_WEAK_STORES.get() {
        if let Ok(mut wmap) = weak_reg.write() {
            if wmap.get(key).is_some_and(|w| w.strong_count() == 0) {
                wmap.remove(key);
            }
        }
    }
}

/// 呼び出し元が既に `path_open_lock` を保持した状態で、空判定・残存参照確認・レジストリ解除・削除を原子的に行う。
fn remove_redb_store_if_empty_locked(key: &Path, store: Arc<FolderRedbStore>) -> bool {
    let is_empty = {
        let _write_guard = store.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let empty = store.is_empty();
        if !empty {
            return false;
        }
        // `write_lock` 保持中に強参照レジストリから外すことで、書き込みと削除の TOCTOU 競合を防ぐ
        if let Some(registry) = REDB_STORES.get() {
            if let Ok(mut reg) = registry.write() {
                reg.remove(key);
            }
        }
        empty
    };
    let _ = is_empty;
    let real_path = store.db_path.clone();
    // 呼び出し元の `store` 以外に保持者がいる場合は `REDB_WEAK_STORES` を維持して `DatabaseAlreadyOpen` を防ぐ
    if Arc::strong_count(&store) > 1 {
        drop(store);
        return false;
    }
    drop(store);
    if has_live_weak_store(key) {
        return false;
    }
    if real_path.exists() && fs::remove_file(&real_path).is_err() {
        return false;
    }
    remove_dead_weak_store(key);
    true
}

/// ストアが空かつ他スレッドからの参照が残っていない場合のみ、レジストリ解除と DB ファイル削除を原子的に行う。
/// 他スレッドが `Arc<FolderRedbStore>` を保持している場合は `REDB_WEAK_STORES` を維持して二重オープンを防ぐ。
pub fn remove_redb_store_if_empty(db_path: &Path, store: Arc<FolderRedbStore>) -> bool {
    let key = normalize_store_key(db_path);
    let path_lock = get_path_open_lock(&key);
    let _open_guard = path_lock.lock().unwrap_or_else(|e| e.into_inner());
    remove_redb_store_if_empty_locked(&key, store)
}

/// 指定された .redb ファイルをオンメモリレジストリから解放し、ディスクからも削除する。
/// 他スレッドが `Arc<FolderRedbStore>` を保持中の場合は `REDB_WEAK_STORES` と DB ファイルを維持して `DatabaseAlreadyOpen` を防ぐ。
pub fn remove_redb_file(db_path: &Path) {
    let key = normalize_store_key(db_path);
    let path_lock = get_path_open_lock(&key);
    let _open_guard = path_lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(registry) = REDB_STORES.get() {
        if let Ok(mut reg) = registry.write() {
            reg.remove(&key);
        }
    }
    if has_live_weak_store(&key) {
        return;
    }
    if db_path.exists() && fs::remove_file(db_path).is_err() {
        return;
    }
    remove_dead_weak_store(&key);
}

/// キャッシュディレクトリ内の全 redb ファイルをレジストリからアンロードする。
/// 他スレッドが保持中の `Weak<FolderRedbStore>` は残して二重オープン (`DatabaseAlreadyOpen`) を防ぐ。
pub fn clear_cache_stores(cache_dir: &Path) -> CoreResult<()> {
    let norm_cache = normalize_store_key(cache_dir);
    let registry = REDB_STORES.get_or_init(|| RwLock::new(StoreRegistry::new(MAX_OPEN_REDB_STORES)));
    let mut reg = registry.write().map_err(|_| {
        CoreError::Io(std::io::Error::other(
            "Failed to lock redb store registry for clear_cache",
        ))
    })?;
    reg.retain(|k, _| !k.starts_with(&norm_cache));
    drop(reg);
    if let Some(weak_reg) = REDB_WEAK_STORES.get() {
        if let Ok(mut wmap) = weak_reg.write() {
            wmap.retain(|k, w| !k.starts_with(&norm_cache) || w.strong_count() > 0);
        }
    }
    Ok(())
}

/// 指定した folder_hash に一致するストアをレジストリ（必要なら `cache_dir` 配下の未ロード `.redb` も開いて）から検索し、指定キー群を一括削除。空になった場合は実パスでファイルを削除する
pub fn remove_keys_by_folder_hash_in_cache(
    cache_dir: Option<&Path>,
    folder_hash: &str,
    keys: &[String],
) {
    if keys.is_empty() {
        return;
    }
    let expected_file = format!("{}.redb", folder_hash);
    let mut targets: Vec<(PathBuf, Arc<FolderRedbStore>)> = if let Some(registry) = REDB_STORES.get()
    {
        if let Ok(reg) = registry.read() {
            reg.find_by_file_name(&expected_file)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    if targets.is_empty() {
        if let Some(cd) = cache_dir {
            let db_path = cd.join(&expected_file);
            if let Some(store) = get_existing_redb_store(&db_path) {
                targets.push((normalize_store_key(&db_path), store));
            }
        }
    }

    for (p, store) in targets {
        let path_lock = get_path_open_lock(&p);
        let _guard = path_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = store.remove_many(keys);
        remove_redb_store_if_empty_locked(&p, store);
    }
}

/// 指定した folder_hash に一致するストアをオンメモリレジストリから検索し、指定キー群を一括削除。空になった場合はファイルを削除する
pub fn remove_keys_by_folder_hash(folder_hash: &str, keys: &[String]) {
    remove_keys_by_folder_hash_in_cache(None, folder_hash, keys);
}

/// 挿入順（FIFO）で上限管理する汎用オンメモリ一時キャッシュ
struct FifoCache<V> {
    map: HashMap<String, V>,
    order: std::collections::VecDeque<String>,
    capacity: usize,
}

impl<V: Clone> FifoCache<V> {
    fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: std::collections::VecDeque::new(),
            capacity,
        }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.map.get(key)
    }

    fn insert(&mut self, key: String, value: V) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.map.entry(key.clone()) {
            e.insert(value);
            return;
        }
        while self.map.len() >= self.capacity {
            if let Some(oldest_key) = self.order.pop_front() {
                if self.map.remove(&oldest_key).is_some() {
                    break;
                }
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }

    fn remove(&mut self, key: &str) {
        if self.map.remove(key).is_some() {
            self.order.retain(|k| k != key);
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

/// 生成中バッチの未コミットサムネイル生バイト列を一時保持するオンメモリバッファ（トークン -> JPEGバイト列）
static PENDING_THUMBNAIL_BYTES: OnceLock<RwLock<FifoCache<Vec<u8>>>> = OnceLock::new();
/// ペンディングキャッシュの最大保持件数（チャンクコミット併用で溢れを防止）
const MAX_PENDING_THUMBNAILS: usize = 1024;

/// 動画キャプチャ待ち書籍の確定メタデータを一時保持するオンメモリバッファ（thumb_key -> (page_count, media_type)）
static PENDING_BOOK_META: OnceLock<RwLock<FifoCache<(u32, u8)>>> = OnceLock::new();

/// バッチコミット待ちのサムネイル JPEG バイト列をオンメモリバッファから取得する
pub fn get_pending_thumbnail_bytes(token: &str) -> Option<Vec<u8>> {
    let registry = PENDING_THUMBNAIL_BYTES.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    registry.read().ok()?.get(token).cloned()
}

/// バッチコミット待ちのサムネイル JPEG バイト列をオンメモリバッファへ登録する
pub fn insert_pending_thumbnail_bytes(token: String, bytes: Vec<u8>) {
    let registry = PENDING_THUMBNAIL_BYTES.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    if let Ok(mut cache) = registry.write() {
        cache.insert(token, bytes);
    }
}

/// コミット完了またはキャンセルされたトークン群をオンメモリバッファから削除する
pub fn remove_pending_thumbnail_bytes(tokens: &[String]) {
    let registry = PENDING_THUMBNAIL_BYTES.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    if let Ok(mut cache) = registry.write() {
        for t in tokens {
            cache.remove(t);
        }
    }
}

/// 動画キャプチャ待ち書籍の確定メタデータ `(page_count, media_type)` を取得する
pub fn get_pending_book_meta(thumb_key: &str) -> Option<(u32, u8)> {
    let registry = PENDING_BOOK_META.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    registry.read().ok()?.get(thumb_key).copied()
}

/// 動画キャプチャ待ち書籍の確定メタデータ `(page_count, media_type)` を一時登録する
pub fn insert_pending_book_meta(thumb_key: String, page_count: u32, media_type: u8) {
    let registry = PENDING_BOOK_META.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    if let Ok(mut cache) = registry.write() {
        cache.insert(thumb_key, (page_count, media_type));
    }
}

/// コミット完了した書籍の確定メタデータを一時バッファから削除する
pub fn remove_pending_book_meta(keys: &[&str]) {
    let registry = PENDING_BOOK_META.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    if let Ok(mut cache) = registry.write() {
        for k in keys {
            cache.remove(k);
        }
    }
}

/// 現在のアクティブな本棚 DB 以外の古い FolderRedbStore をオンメモリレジストリから解放する（フォルダ遷移時のメモリ解放）
pub fn retain_active_store(active_db_path: &Path) {
    if let Some(registry) = REDB_STORES.get() {
        if let Ok(mut reg) = registry.write() {
            let norm_active = normalize_store_key(active_db_path);
            reg.retain(|p, _| p == &norm_active);
        }
    }
}

/// 保留中のサムネイル一時バッファおよび未コミットメタデータを全クリアする（フォルダ遷移時のメモリ解放）
pub fn clear_all_pending_thumbnails() {
    if let Some(registry) = PENDING_THUMBNAIL_BYTES.get() {
        if let Ok(mut map) = registry.write() {
            map.clear();
        }
    }
    if let Some(registry) = PENDING_BOOK_META.get() {
        if let Ok(mut map) = registry.write() {
            map.clear();
        }
    }
}

/// 診断用: オンメモリ redb ストアレジストリおよびペンディングバッファの保持状況を返す。
/// 戻り値: `(strong_stores, alive_weak_stores, pending_thumb_count, pending_thumb_bytes, pending_thumb_map_cap)`
pub fn store_registry_stats() -> (usize, usize, usize, usize, usize) {
    let strong_stores = REDB_STORES
        .get()
        .and_then(|r| r.read().ok().map(|reg| reg.map.len()))
        .unwrap_or(0);
    let alive_weak_stores = REDB_WEAK_STORES
        .get()
        .and_then(|r| {
            r.read()
                .ok()
                .map(|wmap| wmap.values().filter(|w| w.strong_count() > 0).count())
        })
        .unwrap_or(0);
    let (pending_thumb_count, pending_thumb_bytes, pending_thumb_map_cap) = PENDING_THUMBNAIL_BYTES
        .get()
        .and_then(|r| {
            r.read().ok().map(|cache| {
                let bytes = cache.map.values().map(Vec::len).sum();
                (cache.map.len(), bytes, cache.map.capacity())
            })
        })
        .unwrap_or((0, 0, 0));
    (
        strong_stores,
        alive_weak_stores,
        pending_thumb_count,
        pending_thumb_bytes,
        pending_thumb_map_cap,
    )
}

#[cfg(test)]
pub(crate) static PENDING_META_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_unified_redb_keys_and_lifecycle() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("test_unified.redb");
        let store = FolderRedbStore::open(&db_path).unwrap();

        let old_key = "thumb_key_book1_hash_abc123";
        let new_key = "thumb_key_book1_renamed_xyz789";
        let thumb_data = b"dummy_jpeg_bytes_12345";

        let spec_body = FrontMatterSpec {
            body_start: 1,
            pair_prev_with_body: false,
        };

        // 1. 初期状態: 未設定（view_mode = None, front_matter = None）
        assert_eq!(store.get_book_settings(old_key), None);
        assert_eq!(store.get_book_view_mode(old_key), None);
        assert_eq!(store.get_book_front_matter(old_key), None);

        // 2. 冒頭判定結果のみをキャッシュ保存
        store.set_book_front_matter(old_key, spec_body).unwrap();

        // 表示モードは未設定（None: フォルダ設定に従う）が維持され、冒頭判定のみ取得できること
        assert_eq!(store.get_book_view_mode(old_key), None);
        assert_eq!(store.get_book_front_matter(old_key), Some(spec_body));

        // 3. 後からユーザーが個別表示モードを Single に固定
        store.set_book_view_mode(old_key, ViewMode::Single).unwrap();

        // 既存の冒頭判定キャッシュを保持したまま、表示モードが Single に更新されていること
        assert_eq!(store.get_book_view_mode(old_key), Some(ViewMode::Single));
        assert_eq!(store.get_book_front_matter(old_key), Some(spec_body));

        // 表示モードを None（未設定・フォルダ準拠）に戻せること
        store.set_book_view_mode(old_key, None).unwrap();
        assert_eq!(store.get_book_view_mode(old_key), None);
        assert_eq!(store.get_book_front_matter(old_key), Some(spec_body));

        // 再度 Single に設定してリネームテストへ
        store.set_book_view_mode(old_key, ViewMode::Single).unwrap();
        store.put(old_key, 1024, 1700000000, 100, 0, thumb_data).unwrap();

        // 4. alias_many を実行（リネーム連動）
        let moved = store.alias_many(&[(old_key.to_string(), new_key.to_string())]).unwrap();
        assert_eq!(moved, vec![new_key.to_string()]);

        // 旧キーは消去され、新キーへサムネイル・表示モード・冒頭判定のすべてがアトミックに引き継がれていること
        assert_eq!(store.get_book_settings(old_key), None);
        assert!(store.read_bytes(old_key).is_err());
        assert_eq!(store.get_book_view_mode(new_key), Some(ViewMode::Single));
        assert_eq!(store.get_book_front_matter(new_key), Some(spec_body));
        assert_eq!(store.read_bytes(new_key).unwrap(), thumb_data);

        // 設定を持たない本の alias_many も問題なく動作すること
        let book2_old = "thumb_key_book2_old";
        let book2_new = "thumb_key_book2_new";
        store.put(book2_old, 2048, 1700000100, 50, 0, b"thumb2").unwrap();
        store.alias_many(&[(book2_old.to_string(), book2_new.to_string())]).unwrap();
        assert_eq!(store.get_book_settings(book2_new), None);
        assert_eq!(store.read_bytes(book2_new).unwrap(), b"thumb2");

        // 5. remove_many を実行（削除連動）
        let removed = store.remove_many(&[new_key.to_string(), book2_new.to_string()]).unwrap();
        assert_eq!(removed, 2);

        // BookSettings を含む全データが完全消去されていること
        assert_eq!(store.get_book_settings(new_key), None);
        assert!(store.read_bytes(new_key).is_err());
        assert!(store.is_empty());
    }

    #[test]
    fn test_book_settings_persists_before_meta_table_creation() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("settings_first.redb");
        let thumb_key = "book_before_thumb_key_001";

        let spec_flap = FrontMatterSpec {
            body_start: 2,
            pair_prev_with_body: true,
        };
        {
            let store = FolderRedbStore::open(&db_path).unwrap();
            assert!(store.is_empty());
            // サムネイル(META_TABLE)未作成の状態で、冒頭判定と表示モードのみ先に保存
            store.set_book_front_matter(thumb_key, spec_flap).unwrap();
            store.set_book_view_mode(thumb_key, ViewMode::Single).unwrap();
            // META_TABLE は空だが BOOK_SETTINGS_TABLE にエントリがあるため空ではない
            assert!(!store.is_empty());
            assert_eq!(store.book_settings_keys(), vec![thumb_key.to_string()]);
        }

        // DB を再オープンしても TableDoesNotExist でリセットされず、設定が保持されていること
        let reopened = FolderRedbStore::open(&db_path).unwrap();
        assert!(!reopened.is_empty());
        assert_eq!(reopened.get_book_front_matter(thumb_key), Some(spec_flap));
        assert_eq!(reopened.get_book_view_mode(thumb_key), Some(ViewMode::Single));
    }

    #[test]
    fn test_pending_book_meta_lifecycle() {
        let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let key = "test_pending_meta_key_123";
        assert_eq!(get_pending_book_meta(key), None);

        insert_pending_book_meta(key.to_string(), 42, 0);
        assert_eq!(get_pending_book_meta(key), Some((42, 0)));

        remove_pending_book_meta(&[key]);
        assert_eq!(get_pending_book_meta(key), None);
    }

    #[test]
    fn test_pending_thumbnail_bytes_lifecycle() {
        let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let token = "test_pending_thumb_token_456";
        assert_eq!(get_pending_thumbnail_bytes(token), None);

        insert_pending_thumbnail_bytes(token.to_string(), vec![1, 2, 3, 4]);
        assert_eq!(get_pending_thumbnail_bytes(token), Some(vec![1, 2, 3, 4]));

        remove_pending_thumbnail_bytes(&[token.to_string()]);
        assert_eq!(get_pending_thumbnail_bytes(token), None);
    }

    #[test]
    fn test_alias_many_with_settings_only() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("alias_settings_only.redb");
        let store = FolderRedbStore::open(&db_path).unwrap();

        let old_key = "settings_only_old";
        let new_key = "settings_only_new";
        store.set_book_view_mode(old_key, ViewMode::Spread).unwrap();

        let moved = store
            .alias_many(&[(old_key.to_string(), new_key.to_string())])
            .unwrap();
        assert_eq!(moved, vec![new_key.to_string()]);
        assert_eq!(store.get_book_view_mode(old_key), None);
        assert_eq!(store.get_book_view_mode(new_key), Some(ViewMode::Spread));
    }

    #[test]
    fn test_fifo_cache_evicts_oldest() {
        let mut cache = FifoCache::new(2);
        cache.insert("k1".to_string(), 1);
        cache.insert("k2".to_string(), 2);
        cache.insert("k3".to_string(), 3);

        assert_eq!(cache.get("k1"), None);
        assert_eq!(cache.get("k2"), Some(&2));
        assert_eq!(cache.get("k3"), Some(&3));
    }

    #[test]
    fn test_dhash_computation_and_store_persistence() {
        use image::{ImageFormat, Rgb, RgbImage};
        use std::io::Cursor;

        // 1. 単色画像（黒ベタ）は誤検知防止のため None となること
        let solid_img = RgbImage::from_pixel(32, 32, Rgb([10, 10, 10]));
        assert_eq!(
            crate::archive::MangaArchive::compute_dhash_from_rgb8(solid_img.as_raw(), 32, 32),
            None
        );

        // 2. グラデーション・パターン画像は有効な 64-bit dHash が算出され、redb に永続化・復元されること
        let mut pattern_img = RgbImage::new(36, 32);
        for y in 0..32 {
            for x in 0..36 {
                let val = if (x / 4 + y / 4) % 2 == 0 { 240 } else { 20 };
                pattern_img.put_pixel(x, y, Rgb([val, val, val]));
            }
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgb8(pattern_img)
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();

        let dir = tempdir().unwrap();
        let db_path = dir.path().join("dhash_test.redb");
        let expected_hash =
            crate::archive::MangaArchive::compute_dhash_from_image_bytes(&png_bytes).unwrap();

        {
            let store = FolderRedbStore::open(&db_path).unwrap();
            store.put("book_pattern", 5000, 1700000000, 24, 0, &png_bytes).unwrap();
            let meta = store.get_meta("book_pattern").unwrap();
            assert_eq!(meta.cover_dhash, Some(expected_hash));
        }

        // DB 再オープン時も DHASH_TABLE からオンメモリ索引へ正しく復元されること
        let reopened = FolderRedbStore::open(&db_path).unwrap();
        let meta_reopened = reopened.get_meta("book_pattern").unwrap();
        assert_eq!(meta_reopened.cover_dhash, Some(expected_hash));
    }

    #[test]
    fn test_store_registry_evicts_oldest_and_keeps_weak_ref() {
        let dir = tempdir().unwrap();
        let mut reg = StoreRegistry::new(2);
        let p1 = dir.path().join("s1.redb");
        let p2 = dir.path().join("s2.redb");
        let p3 = dir.path().join("s3.redb");

        let s1 = Arc::new(FolderRedbStore::open(&p1).unwrap());
        let s2 = Arc::new(FolderRedbStore::open(&p2).unwrap());
        let s3 = Arc::new(FolderRedbStore::open(&p3).unwrap());

        reg.insert(p1.clone(), Arc::clone(&s1));
        reg.insert(p2.clone(), Arc::clone(&s2));
        // s1 を最新化すると、次挿入時に退避されるのは s2 になること
        reg.touch(&p1);
        reg.insert(p3.clone(), Arc::clone(&s3));
        assert!(reg.get(&p1).is_some());
        assert!(reg.get(&p2).is_none());
        assert!(reg.get(&p3).is_some());

        // グローバルレジストリでも上限超過時に退避されつつ、弱参照から同一インスタンスを再取得できること
        let total = MAX_OPEN_REDB_STORES + 2;
        let first_path = dir.path().join("g0.redb");
        let first_store = get_or_create_redb_store(&first_path).unwrap();
        for i in 1..total {
            let p = dir.path().join(format!("g{i}.redb"));
            let _ = get_or_create_redb_store(&p).unwrap();
        }
        let registry = REDB_STORES.get().unwrap().read().unwrap();
        assert!(registry.map.len() <= MAX_OPEN_REDB_STORES);
        drop(registry);

        let reacquired = get_existing_redb_store(&first_path).unwrap();
        assert!(Arc::ptr_eq(&first_store, &reacquired));
        let _ = clear_cache_stores(dir.path());
    }

    #[test]
    fn remove_and_clear_preserve_weak_ref_while_store_is_still_held() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("held.redb");
        let held = get_or_create_redb_store(&db_path).unwrap();

        // 別スレッド等が Arc を保持している間は remove_redb_file / clear_cache_stores でも弱参照が維持される
        remove_redb_file(&db_path);
        assert!(db_path.exists());
        let via_get = get_or_create_redb_store(&db_path).unwrap();
        assert!(Arc::ptr_eq(&held, &via_get));
        drop(via_get);

        clear_cache_stores(dir.path()).unwrap();
        let via_existing = get_existing_redb_store(&db_path).unwrap();
        assert!(Arc::ptr_eq(&held, &via_existing));
        drop(via_existing);

        // 別保持者がいる間の remove_redb_store_if_empty は削除を見送る
        let held_clone = Arc::clone(&held);
        assert!(!remove_redb_store_if_empty(&db_path, held));
        assert!(db_path.exists());

        // 最後の保持者が呼べば原子的に削除される
        assert!(remove_redb_store_if_empty(&db_path, held_clone));
        assert!(!db_path.exists());
    }

    #[test]
    fn alias_many_handles_swap_and_chain_without_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("alias_swap.redb");
        let store = FolderRedbStore::open(&db_path).unwrap();

        let bytes_a = vec![10u8, 20, 30];
        let bytes_b = vec![40u8, 50, 60];
        let bytes_c = vec![70u8, 80, 90];
        store
            .put_many_with_dhashes(&[
                ThumbnailBatchEntry {
                    key: "a".into(),
                    file_size: 100,
                    modified_time: 1,
                    page_count: 11,
                    media_type: 0,
                    data: bytes_a.clone(),
                    dhash: Some(0x1111),
                },
                ThumbnailBatchEntry {
                    key: "b".into(),
                    file_size: 200,
                    modified_time: 2,
                    page_count: 22,
                    media_type: 0,
                    data: bytes_b.clone(),
                    dhash: Some(0x2222),
                },
                ThumbnailBatchEntry {
                    key: "c".into(),
                    file_size: 300,
                    modified_time: 3,
                    page_count: 33,
                    media_type: 0,
                    data: bytes_c.clone(),
                    dhash: Some(0x3333),
                },
            ])
            .unwrap();
        store
            .set_book_settings(
                "a",
                &crate::store::BookSettings {
                    file_size: Some(100),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .set_book_settings(
                "b",
                &crate::store::BookSettings {
                    file_size: Some(200),
                    ..Default::default()
                },
            )
            .unwrap();

        // スワップ: a <-> b
        let moved = store
            .alias_many(&[("a".into(), "b".into()), ("b".into(), "a".into())])
            .unwrap();
        assert_eq!(moved.len(), 2);
        assert_eq!(store.read_bytes("a").unwrap(), bytes_b);
        assert_eq!(store.read_bytes("b").unwrap(), bytes_a);
        assert_eq!(store.get_meta("a").unwrap().page_count, 22);
        assert_eq!(store.get_meta("b").unwrap().page_count, 11);
        assert_eq!(store.get_meta("a").unwrap().cover_dhash, Some(0x2222));
        assert_eq!(store.get_meta("b").unwrap().cover_dhash, Some(0x1111));
        assert_eq!(store.get_book_settings("a").unwrap().file_size, Some(200));
        assert_eq!(store.get_book_settings("b").unwrap().file_size, Some(100));

        // チェーン: a -> b, b -> c, c -> d
        let moved_chain = store
            .alias_many(&[
                ("a".into(), "b".into()),
                ("b".into(), "c".into()),
                ("c".into(), "d".into()),
            ])
            .unwrap();
        assert_eq!(moved_chain.len(), 3);
        assert!(store.get_meta("a").is_none());
        assert_eq!(store.read_bytes("b").unwrap(), bytes_b);
        assert_eq!(store.read_bytes("c").unwrap(), bytes_a);
        assert_eq!(store.read_bytes("d").unwrap(), bytes_c);
        assert_eq!(store.get_meta("b").unwrap().page_count, 22);
        assert_eq!(store.get_meta("c").unwrap().page_count, 11);
        assert_eq!(store.get_meta("d").unwrap().page_count, 33);
    }
}
