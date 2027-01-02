//! サムネイルキー/トークン解決・キャッシュ読み書き・容量計算・クリーンアップ

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::archive::{MangaArchive, MediaType, SupportedFormat};
use crate::config::normalize_folder_path;
use crate::error::{CoreError, CoreResult};
use crate::store::{
    clear_cache_stores, get_existing_redb_store, get_or_create_redb_store,
    get_pending_thumbnail_bytes, remove_redb_store_if_empty,
};

use super::{LibraryManager, MangaBookItem};

impl LibraryManager {
    /// フォルダの16文字ハッシュを取得（Windowsパス表記ゆれ・大文字小文字・末尾スラッシュを正規化）
    pub fn get_folder_hash(folder: &Path) -> String {
        let normalized = normalize_folder_path(folder);
        let mut hasher = Sha256::new();
        hasher.update(normalized.as_bytes());
        let hash = format!("{:x}", hasher.finalize());
        hash[..16].to_string()
    }

    /// フォルダハッシュからキャッシュDBファイルパスを取得（cache/{folder_hash_16}.redb）
    pub fn get_cache_file_by_hash(cache_dir: &Path, folder_hash: &str) -> PathBuf {
        cache_dir.join(format!("{}.redb", folder_hash))
    }

    /// フォルダごとのキャッシュDBファイルパスを取得（cache/{folder_hash_16}.redb）
    pub fn get_folder_cache_file(cache_dir: &Path, folder: &Path) -> PathBuf {
        Self::get_cache_file_by_hash(cache_dir, &Self::get_folder_hash(folder))
    }

    /// ファイル名・ファイルサイズ・更新日時からサムネイルキー（32文字hex）を計算
    pub fn compute_thumbnail_key(file_name: &str, file_size: u64, modified_time: u64) -> String {
        let mut hasher = Sha256::new();
        hasher.update(format!("{}:{}:{}", file_name, file_size, modified_time).as_bytes());
        let hash = format!("{:x}", hasher.finalize());
        hash[..32].to_string()
    }

    /// トークンパス（"{folder_hash}/{thumb_key}.jpg"）を生成
    pub fn make_thumbnail_token(folder_hash: &str, thumb_key: &str) -> PathBuf {
        PathBuf::from(format!("{}/{}.jpg", folder_hash, thumb_key))
    }

    /// 書籍パスと更新日時からサムネイルトークンパスを計算
    pub fn compute_thumbnail_path(cache_dir: &Path, book_path: &Path, modified_time: u64) -> PathBuf {
        let _ = cache_dir;
        let folder = book_path.parent().unwrap_or(book_path);
        let folder_hash = Self::get_folder_hash(folder);
        let file_name = book_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let file_size = fs::metadata(book_path).map(|m| m.len()).unwrap_or(0);
        let thumb_key = Self::compute_thumbnail_key(&file_name, file_size, modified_time);
        Self::make_thumbnail_token(&folder_hash, &thumb_key)
    }

    /// 指定されたトークン（"{folder_hash}/{thumb_key}.jpg"）が redb 内に存在するか確認（未作成時はDBファイルを作らない）
    pub fn has_thumbnail(cache_dir: &Path, token_or_path: &Path) -> bool {
        if let Some((folder_hash, thumb_key)) = Self::parse_thumbnail_token(token_or_path) {
            let db_path = Self::get_cache_file_by_hash(cache_dir, &folder_hash);
            if let Some(store) = get_existing_redb_store(&db_path) {
                return store.contains_key(&thumb_key);
            }
        }
        false
    }

    /// トークン文字列またはパスから (folder_hash, thumb_key) を抽出（キャッシュバスター ?t=... にも対応）
    pub fn parse_thumbnail_token(token_or_path: &Path) -> Option<(String, String)> {
        let normalized = token_or_path.to_string_lossy().replace('\\', "/");
        let clean_str = normalized.split('?').next().unwrap_or(&normalized);
        let parts: Vec<&str> = clean_str
            .trim_start_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() >= 2 {
            let folder_hash = parts[parts.len() - 2].to_string();
            let file_part = parts[parts.len() - 1];
            let thumb_key = file_part.strip_suffix(".jpg").unwrap_or(file_part).to_string();
            let is_valid_hash = folder_hash.len() == 16
                && folder_hash.chars().all(|c| c.is_ascii_hexdigit());
            let is_valid_key = !thumb_key.is_empty()
                && !thumb_key.contains('/')
                && !thumb_key.contains('\\')
                && !thumb_key.contains("..");
            if is_valid_hash && is_valid_key {
                return Some((folder_hash, thumb_key));
            }
        }
        None
    }

    /// トークン指定で redb からJPEG生バイト列を完全ロックフリー高速取得（manga-thumb:// プロトコル用）
    pub fn read_thumbnail_by_token(cache_dir: &Path, token: &str) -> CoreResult<Vec<u8>> {
        let clean_token = token.split('?').next().unwrap_or(token);
        let normalized_token;
        let lookup_token = if clean_token.contains('\\') {
            normalized_token = clean_token.replace('\\', "/");
            normalized_token.as_str()
        } else {
            clean_token
        };

        // 1. 生成中バッチの未コミット・オンメモリバッファを最優先で確認（ミリ秒単位の即時表示対応）
        if let Some(bytes) = get_pending_thumbnail_bytes(lookup_token) {
            return Ok(bytes);
        }

        let token_path = Path::new(lookup_token);
        if let Some((folder_hash, thumb_key)) = Self::parse_thumbnail_token(token_path) {
            let db_path = Self::get_cache_file_by_hash(cache_dir, &folder_hash);
            if let Some(store) = get_existing_redb_store(&db_path) {
                return store.read_bytes(&thumb_key);
            }
        }

        Err(CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("サムネイルが見つかりません: {}", token),
        )))
    }

    /// フォルダ内の孤立したサムネイルをクリーンアップ（全エントリが空になった場合はDBファイル自体も削除）
    pub fn cleanup_folder_cache(
        folder: &Path,
        cache_dir: &Path,
        valid_books: &[MangaBookItem],
    ) -> CoreResult<usize> {
        let db_path = Self::get_folder_cache_file(cache_dir, folder);
        let Some(store) = get_existing_redb_store(&db_path) else {
            return Ok(0);
        };

        let mut active_keys = HashSet::new();
        for b in valid_books {
            let key = Self::compute_thumbnail_key(&b.file_name, b.file_size, b.modified_time);
            active_keys.insert(key);
        }

        let orphans: Vec<String> = store
            .entries()
            .read()
            .map(|map| {
                map.keys()
                    .filter(|k| !active_keys.contains(*k))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let removed = store.remove_many(&orphans)?;
        remove_redb_store_if_empty(&db_path, store);
        Ok(removed)
    }

    /// 単一の書籍ZIPからサムネイル（JPEG）を生成して {folder_hash}.redb に格納し、トークンパスを返す
    /// （対象画像が無い場合や破損ZIPの場合は .redb ファイルを作成しない）
    pub fn generate_thumbnail_cache(
        path: &Path,
        cache_dir: &Path,
    ) -> CoreResult<PathBuf> {
        let metadata_fs = fs::metadata(path)?;
        let file_size = metadata_fs.len();
        let modified_time = metadata_fs
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let folder = path.parent().unwrap_or(path);
        let folder_hash = Self::get_folder_hash(folder);
        let db_path = Self::get_cache_file_by_hash(cache_dir, &folder_hash);
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let thumb_key = Self::compute_thumbnail_key(&file_name, file_size, modified_time);
        let token_path = Self::make_thumbnail_token(&folder_hash, &thumb_key);

        if let Some(existing_store) = get_existing_redb_store(&db_path) {
            if existing_store.contains_key(&thumb_key) {
                return Ok(token_path);
            }
        }

        let inspect_res = MangaArchive::inspect_and_generate_fast_thumbnail(path, 240, 340)?;
        if let Some(thumb_bytes) = inspect_res.thumbnail_bytes {
            let store = get_or_create_redb_store(&db_path)?;
            store.put(
                &thumb_key,
                file_size,
                modified_time,
                inspect_res.page_count,
                inspect_res.media_type.to_u8(),
                &thumb_bytes,
            )?;
            Ok(token_path)
        } else {
            Err(CoreError::NoValidImages(path.to_path_buf()))
        }
    }

    /// 外部キャプチャ（WebM動画フレームや手動表紙指定等）のJPEGバイト列を {folder_hash}.redb に保存しトークンパスを返す
    pub fn save_thumbnail_bytes(
        path: &Path,
        cache_dir: &Path,
        thumb_bytes: &[u8],
        media_type: u8,
    ) -> CoreResult<PathBuf> {
        Self::save_thumbnail_bytes_with_options(path, cache_dir, thumb_bytes, None, Some(media_type))
    }

    /// 外部キャプチャ（WebM動画フレームや手動表紙指定等）のJPEGバイト列をメタデータ解決付きで保存
    pub fn save_thumbnail_bytes_with_options(
        path: &Path,
        cache_dir: &Path,
        thumb_bytes: &[u8],
        page_count_opt: Option<u32>,
        media_type_opt: Option<u8>,
    ) -> CoreResult<PathBuf> {
        const MAX_INPUT_THUMBNAIL_BYTES: usize = 10 * 1024 * 1024;
        if thumb_bytes.is_empty() || thumb_bytes.len() > MAX_INPUT_THUMBNAIL_BYTES {
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "サムネイルデータのサイズが不正です",
            )));
        }
        // 実画像デコード検証・寸法上限チェック・サムネイル解像度（240x340）正規化を強制
        let (normalized_jpeg, precomputed_dhash) =
            MangaArchive::encode_raw_bytes_to_jpeg_with_dhash(thumb_bytes.to_vec(), 240, 340)?;

        let metadata_fs = fs::metadata(path)?;
        let file_size = metadata_fs.len();
        let modified_time = metadata_fs
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let folder = path.parent().unwrap_or(path);
        let folder_hash = Self::get_folder_hash(folder);
        let db_path = Self::get_cache_file_by_hash(cache_dir, &folder_hash);
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let thumb_key = Self::compute_thumbnail_key(&file_name, file_size, modified_time);
        let token_path = Self::make_thumbnail_token(&folder_hash, &thumb_key);

        let store = get_or_create_redb_store(&db_path)?;

        // メタデータの自動解決順位:
        // 1. バッチ走査時に確定した一時保留メタデータがあれば最優先で適用し、保留マップから削除
        // 2. 引数で直接明示された値があればそれを使用
        // 3. 既存DBにメタデータがあればそれを引き継ぎ
        // 4. デフォルトフォールバック
        let (page_count, media_type) = if let Some((pending_pc, pending_mt)) = crate::store::get_pending_book_meta(&thumb_key) {
            crate::store::remove_pending_book_meta(&[&thumb_key]);
            (
                page_count_opt.unwrap_or(pending_pc),
                media_type_opt.unwrap_or(pending_mt),
            )
        } else if let Some(m) = store.get_meta(&thumb_key) {
            (
                page_count_opt.unwrap_or(m.page_count),
                media_type_opt.unwrap_or(m.media_type),
            )
        } else {
            let is_single_video = SupportedFormat::from_path(path)
                .is_some_and(SupportedFormat::is_single_video);
            (
                page_count_opt.unwrap_or(if is_single_video { 1 } else { 0 }),
                media_type_opt.unwrap_or(if is_single_video { MediaType::Video as u8 } else { 0 }),
            )
        };

        store.put_with_dhash(crate::store::ThumbnailPutRecord {
            key: &thumb_key,
            file_size,
            modified_time,
            page_count,
            media_type,
            data: &normalized_jpeg,
            dhash: precomputed_dhash,
        })?;
        crate::store::remove_pending_thumbnail_bytes(&[token_path.to_string_lossy().to_string()]);

        Ok(token_path)
    }

    /// キャッシュディレクトリの使用合計容量（バイト）を計算する（<folder_hash>.redb 単一ファイル群のため一瞬で完了）
    pub fn calculate_cache_size(cache_dir: &Path) -> CoreResult<u64> {
        if !cache_dir.exists() {
            return Ok(0);
        }
        Self::dir_size_recursive(cache_dir)
    }

    fn dir_size_recursive(dir: &Path) -> CoreResult<u64> {
        let mut total_size = 0u64;
        if dir.is_dir() {
            let entries = match fs::read_dir(dir) {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
                Err(e) => return Err(e.into()),
            };
            for entry in entries {
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                };
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if ft.is_file() {
                    if let Ok(m) = entry.metadata() {
                        total_size = total_size.saturating_add(m.len());
                    }
                } else if ft.is_dir() {
                    total_size = total_size.saturating_add(Self::dir_size_recursive(&path)?);
                }
            }
        }
        Ok(total_size)
    }

    /// キャッシュディレクトリ内の全 redb ファイルを排他ロック下で一括削除する
    pub fn clear_cache(cache_dir: &Path) -> CoreResult<()> {
        crate::store::clear_all_pending_thumbnails();
        clear_cache_stores(cache_dir)?;

        if !cache_dir.exists() {
            return Ok(());
        }

        for entry in fs::read_dir(cache_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() {
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                // .redb, .redb.tmp, または関連ロックファイルのみを安全に削除（無関係なファイルの誤削除を完全防止）
                if file_name.ends_with(".redb")
                    || file_name.contains(".redb.tmp")
                    || file_name.ends_with(".lock")
                {
                    let mut remove_res = fs::remove_file(&path);
                    if remove_res.is_err() {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        remove_res = fs::remove_file(&path);
                    }
                    if let Err(e) = remove_res {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            return Err(CoreError::Io(e));
                        }
                    }
                }
            }
        }

        Ok(())
    }
}
