use std::collections::{HashMap, HashSet};
use std::fs::{self, DirEntry};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::archive::{MangaArchive, MediaType, SupportedFormat};
use crate::config::normalize_folder_path;
use crate::error::{CoreError, CoreResult};
use crate::naming::{natural_compare, BookNameParser, ParsedBookName};
use crate::store::{
    clear_cache_stores, get_existing_redb_store, get_or_create_redb_store,
    get_pending_thumbnail_bytes, insert_pending_thumbnail_bytes, remove_keys_by_folder_hash,
    remove_pending_thumbnail_bytes, remove_redb_file, remove_redb_store_if_empty,
};

/// 本棚に登録される漫画作品アイテム
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MangaBookItem {
    /// 書籍ZIPの絶対パス
    pub path: PathBuf,
    /// ファイル名（拡張子含む）
    pub file_name: String,
    /// 解析されたメタデータ（タイトルなど）
    pub metadata: ParsedBookName,
    /// ファイルサイズ（バイト）
    pub file_size: u64,
    /// 更新日時（UNIXエポック秒）
    pub modified_time: u64,
    /// 総ページ数（未キャッシュ時は None、キャッシュヒットまたはサムネイル生成時に確定）
    pub page_count: Option<usize>,
    /// メディア種別（0: 通常画像, 1: WebM動画, 2: pixivうごイラ）
    pub media_type: u8,
    /// 生成済みサムネイル（JPEG）のトークンパス（例: "{folder_hash}/{thumb_key}.jpg"）
    pub thumbnail_path: Option<PathBuf>,
    /// 表紙ビジュアル類似判定用の 64-bit dHash（16桁16進数文字列、未生成または単色無地時は None）
    #[serde(default)]
    pub cover_dhash: Option<String>,
}

/// 事前取得済みメタデータ付きのバッチサムネイル生成ターゲット
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchThumbnailTarget {
    /// 書籍ファイルのパス
    pub path: PathBuf,
    /// ファイルサイズ（バイト）
    pub file_size: u64,
    /// 更新日時（UNIX エポック秒）
    pub modified_time: u64,
}

/// バッチサムネイル生成結果の単一アイテム情報
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchThumbnailItem {
    /// サムネイルトークン文字列（例: "{folder_hash}/{thumb_key}.jpg"）
    pub thumbnail_path: String,
    /// ページ数（静止画枚数）
    pub page_count: Option<usize>,
    /// メディア種別（0: 通常画像, 1: WebM動画, 2: pixivうごイラ）
    pub media_type: u8,
    /// 表紙ビジュアル類似判定用の 64-bit dHash（16桁16進数文字列）
    #[serde(default)]
    pub cover_dhash: Option<String>,
}

/// バッチサムネイル生成の中断状態
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchCancelState {
    /// 継続中
    Continue,
    /// 同一フォルダ内でのスクロール・リーダー遷移等による中断（生成済み分はDBコミットして保存する）
    CancelledSameFolder,
    /// 別フォルダへの移動による中断（旧フォルダのDB再オープンを行わず一時バッファを破棄する）
    CancelledFolderChanged,
}

/// 本棚の並び順
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortOrder {
    /// ファイル名の自然順（デフォルト）
    #[default]
    NameNatural,
    /// 更新日時の新しい順（降順）
    ModifiedDesc,
    /// 更新日時の古い順（昇順）
    ModifiedAsc,
}

/// 本棚ライブラリマネージャー
pub struct LibraryManager;

impl LibraryManager {
    /// フォルダ内の全ZIPファイルを走査し、オンメモリ索引でサムネイルキャッシュの存在確認を一括で行う（ディスクexists 0回、対象ファイルが無い場合はキャッシュファイルを作らない）
    pub fn scan_folder(
        folder: &Path,
        cache_dir: &Path,
        parser: &BookNameParser,
    ) -> CoreResult<Vec<MangaBookItem>> {
        if !folder.is_dir() {
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("指定されたパスはディレクトリではありません: {:?}", folder),
            )));
        }

        let folder_hash = Self::get_folder_hash(folder);
        let db_path = Self::get_cache_file_by_hash(cache_dir, &folder_hash);
        // 既存の .redb ファイルがある場合のみ開く（スキャン段階では新規作成しない）
        let store_opt = get_existing_redb_store(&db_path);

        let mut books = Vec::new();
        let mut book_keys = Vec::new();
        let mut active_keys = HashSet::new();
        let mut unmatched_indices = Vec::new();
        let mut missing_dhash_indices = Vec::new();

        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            let path = entry.path();
            // 通常ファイルは stat 0 回で高速判定し、シンボリックリンクの場合のみ実体確認へフォールバック (指摘 6)
            let is_file = file_type.is_file() || (file_type.is_symlink() && path.is_file());
            if is_file
                && !crate::watcher::is_batch_rename_temp_path(&path)
                && SupportedFormat::is_supported_path(&path)
            {
                if let Ok((mut item, thumb_key)) =
                    Self::process_single_entry(&entry, &path, parser)
                {
                    if let Some(ref store) = store_opt {
                        if let Some(meta) = store.get_meta(&thumb_key) {
                            active_keys.insert(thumb_key.clone());
                            item.thumbnail_path =
                                Some(Self::make_thumbnail_token(&folder_hash, &thumb_key));
                            item.page_count = if meta.page_count > 0 {
                                Some(meta.page_count as usize)
                            } else {
                                None
                            };
                            item.media_type = meta.media_type;
                            if let Some(h) = meta.cover_dhash {
                                item.cover_dhash = Some(MangaArchive::format_dhash_hex(h));
                            } else if !meta.dhash_checked {
                                missing_dhash_indices.push(books.len());
                            }
                        } else {
                            unmatched_indices.push(books.len());
                        }
                    } else {
                        unmatched_indices.push(books.len());
                    }

                    book_keys.push(thumb_key);
                    books.push(item);
                }
            }
        }

        // フォルダ内に対象となるZIPファイルが1つも存在しない場合は、既存の空キャッシュファイルがあれば削除して終了
        if books.is_empty() {
            drop(store_opt);
            remove_redb_file(&db_path);
            return Ok(books);
        }

        if let Some(store) = store_opt {
            // サムネイル未生成の現存書籍も孤立エントリ判定から除外する
            let existing_file_keys: std::collections::HashSet<&str> =
                book_keys.iter().map(String::as_str).collect();

            // 外部（エクスプローラー等）でリネームされたファイルのキャッシュ自動引き継ぎ:
            // 未マッチの書籍があり、かつDB内に孤立エントリが存在する場合、(file_size, modified_time) が一意一致すれば引き継ぐ
            let mut orphan_by_fingerprint: HashMap<(u64, u64), Vec<String>> = HashMap::new();
            if !unmatched_indices.is_empty() {
                if let Ok(map) = store.entries().read() {
                    if map.len() > active_keys.len() {
                        for (k, meta) in map.iter() {
                            if !active_keys.contains(k)
                                && !existing_file_keys.contains(k.as_str())
                                && meta.file_size > 0
                            {
                                orphan_by_fingerprint
                                    .entry((meta.file_size, meta.modified_time))
                                    .or_default()
                                    .push(k.clone());
                            }
                        }
                    }
                }
            }

            // サムネイル未生成の BOOK_SETTINGS_TABLE エントリも、フィンガープリントが記録されていればリネーム引き継ぎ対象に含める
            for (settings_key, settings) in store.book_settings_entries() {
                if active_keys.contains(settings_key.as_str())
                    || existing_file_keys.contains(settings_key.as_str())
                {
                    continue;
                }
                if let (Some(sz), Some(mt)) = (settings.file_size, settings.modified_time) {
                    let list = orphan_by_fingerprint.entry((sz, mt)).or_default();
                    if !list.contains(&settings_key) {
                        list.push(settings_key);
                    }
                }
            }

            if !orphan_by_fingerprint.is_empty() {
                let mut unmatched_fp_counts: HashMap<(u64, u64), usize> = HashMap::new();
                for &idx in &unmatched_indices {
                    let fp = (books[idx].file_size, books[idx].modified_time);
                    *unmatched_fp_counts.entry(fp).or_insert(0) += 1;
                }

                let mut rename_pairs = Vec::new();
                let mut rename_book_indices = Vec::new();

                for &idx in &unmatched_indices {
                    let fp = (books[idx].file_size, books[idx].modified_time);
                    if unmatched_fp_counts.get(&fp).copied().unwrap_or(0) != 1 {
                        continue;
                    }
                    if let Some(candidates) = orphan_by_fingerprint.get(&fp) {
                        if candidates.len() == 1 {
                            let old_key = candidates[0].clone();
                            let new_key = book_keys[idx].clone();
                            rename_pairs.push((old_key, new_key));
                            rename_book_indices.push(idx);
                        }
                    }
                }

                if let Ok(moved_keys) = store.alias_many(&rename_pairs) {
                    let moved_set: HashSet<String> = moved_keys.into_iter().collect();
                    for idx in rename_book_indices {
                        let new_key = &book_keys[idx];
                        if moved_set.contains(new_key) {
                            active_keys.insert(new_key.clone());
                            books[idx].thumbnail_path =
                                Some(Self::make_thumbnail_token(&folder_hash, new_key));
                            if let Some(m) = store.get_meta(new_key) {
                                books[idx].page_count = if m.page_count > 0 {
                                    Some(m.page_count as usize)
                                } else {
                                    None
                                };
                                books[idx].media_type = m.media_type;
                                books[idx].cover_dhash =
                                    m.cover_dhash.map(MangaArchive::format_dhash_hex);
                            }
                        }
                    }
                }
            }

            // 過去に生成されたサムネイルで dHash が未計算のものがあれば、redb 内のサムネイル JPEG から一括バックフィル
            if !missing_dhash_indices.is_empty() {
                let keys_to_backfill: Vec<String> = missing_dhash_indices
                    .iter()
                    .map(|&idx| book_keys[idx].clone())
                    .collect();
                let backfilled = store.backfill_missing_dhashes(&keys_to_backfill);
                for idx in missing_dhash_indices {
                    if let Some(&h) = backfilled.get(&book_keys[idx]) {
                        books[idx].cover_dhash = Some(MangaArchive::format_dhash_hex(h));
                    }
                }
            }

            // フォルダから外部削除された孤立エントリ（META_TABLE および BOOK_SETTINGS_TABLE）を一括トランザクションでクリーンアップ
            let existing_file_keys: HashSet<&str> = book_keys.iter().map(|s| s.as_str()).collect();
            let mut orphan_set: HashSet<String> = store
                .entries()
                .read()
                .map(|map| {
                    map.keys()
                        .filter(|k| !active_keys.contains(*k))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();

            for settings_key in store.book_settings_keys() {
                if !existing_file_keys.contains(settings_key.as_str()) {
                    orphan_set.insert(settings_key);
                }
            }

            if !orphan_set.is_empty() {
                let orphan_keys: Vec<String> = orphan_set.into_iter().collect();
                let _ = store.remove_many(&orphan_keys);
            }

            remove_redb_store_if_empty(&db_path, store);
        }

        Ok(books)
    }

    /// 単一のディレクトリエントリからアイテム情報とサムネイルキーを計算（ディスクI/O最小化・symlink時は実体参照）
    fn process_single_entry(
        entry: &DirEntry,
        path: &Path,
        _parser: &BookNameParser,
    ) -> CoreResult<(MangaBookItem, String)> {
        let is_symlink = entry
            .file_type()
            .map(|ft| ft.is_symlink())
            .unwrap_or(false);
        let metadata_fs = if is_symlink {
            fs::metadata(path)?
        } else {
            entry.metadata()?
        };
        let file_size = metadata_fs.len();
        let modified_time = metadata_fs
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let file_name = entry.file_name().to_string_lossy().to_string();
        let parsed_metadata = BookNameParser::parse_fast(&file_name);
        let thumb_key = Self::compute_thumbnail_key(&file_name, file_size, modified_time);

        let is_single_video =
            SupportedFormat::from_path(path).is_some_and(SupportedFormat::is_single_video);
        let media_type = if is_single_video {
            MediaType::Video.to_u8()
        } else {
            MediaType::Image.to_u8()
        };
        let page_count = if is_single_video { Some(1) } else { None };

        Ok((
            MangaBookItem {
                path: path.to_path_buf(),
                file_name,
                metadata: parsed_metadata,
                file_size,
                modified_time,
                page_count,
                media_type,
                thumbnail_path: None,
                cover_dhash: None,
            },
            thumb_key,
        ))
    }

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

    /// ソート順に従って作品アイテム一覧をソートする
    pub fn sort_books(books: &mut [MangaBookItem], order: SortOrder) {
        match order {
            SortOrder::NameNatural => {
                books.sort_by(|a, b| natural_compare(&a.file_name, &b.file_name));
            }
            SortOrder::ModifiedDesc => {
                books.sort_by(|a, b| {
                    b.modified_time
                        .cmp(&a.modified_time)
                        .then_with(|| natural_compare(&a.file_name, &b.file_name))
                });
            }
            SortOrder::ModifiedAsc => {
                books.sort_by(|a, b| {
                    a.modified_time
                        .cmp(&b.modified_time)
                        .then_with(|| natural_compare(&a.file_name, &b.file_name))
                });
            }
        }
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

    /// 複数冊の書籍ZIPからサムネイルを直列I/Oで生成し、1件完成ごとに on_item_ready を呼び出しつつ、
    /// 最後に単一トランザクション（バッチコミット）で redb に一括保存する
    /// 戻り値: (成功した book_path -> BatchThumbnailItem のマップ, 動画キャプチャが必要な book_path のリスト)
    pub fn generate_thumbnails_batch_progressive<F>(
        paths: &[PathBuf],
        cache_dir: &Path,
        on_item_ready: F,
    ) -> (HashMap<String, BatchThumbnailItem>, Vec<String>)
    where
        F: FnMut(&str, &BatchThumbnailItem),
    {
        Self::generate_thumbnails_batch_progressive_cancellable(
            paths,
            cache_dir,
            on_item_ready,
            || BatchCancelState::Continue,
        )
    }

    /// キャンセル判定クロージャ付きのバッチサムネイル生成（`fs::metadata` を内部で取得する後方互換ラッパー）
    /// - 1冊の書庫解凍に入る前に check_cancel() を確認し、中断時は残りの書庫解凍を即座に打ち切る
    /// - 別フォルダ移動による中断（CancelledFolderChanged）時は、旧フォルダの redb 再オープンを行わず一時バッファをクリーンアップする
    pub fn generate_thumbnails_batch_progressive_cancellable<F, C>(
        paths: &[PathBuf],
        cache_dir: &Path,
        on_item_ready: F,
        mut check_cancel: C,
    ) -> (HashMap<String, BatchThumbnailItem>, Vec<String>)
    where
        F: FnMut(&str, &BatchThumbnailItem),
        C: FnMut() -> BatchCancelState,
    {
        let mut targets = Vec::with_capacity(paths.len());
        for path in paths {
            if check_cancel() != BatchCancelState::Continue {
                return (HashMap::new(), Vec::new());
            }
            let metadata_fs = match fs::metadata(path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let file_size = metadata_fs.len();
            let modified_time = metadata_fs
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            targets.push(BatchThumbnailTarget {
                path: path.clone(),
                file_size,
                modified_time,
            });
        }
        Self::generate_thumbnails_batch_with_meta_cancellable(
            &targets,
            cache_dir,
            on_item_ready,
            check_cancel,
        )
    }

    /// 事前取得済みメタデータ（`file_size` / `modified_time`）を使用するキャンセル対応バッチサムネイル生成。
    ///
    /// 前処理で `fs::metadata` を再発行しないため、NAS 上の大量書籍や重複チェック前の一括生成で
    /// SMB `stat` 往復を大幅に削減します。
    pub fn generate_thumbnails_batch_with_meta_cancellable<F, C>(
        targets: &[BatchThumbnailTarget],
        cache_dir: &Path,
        mut on_item_ready: F,
        mut check_cancel: C,
    ) -> (HashMap<String, BatchThumbnailItem>, Vec<String>)
    where
        F: FnMut(&str, &BatchThumbnailItem),
        C: FnMut() -> BatchCancelState,
    {
        let mut results = HashMap::new();
        let mut video_fallbacks = Vec::new();
        let mut pending_by_db: HashMap<PathBuf, Vec<PendingDbEntry>> = HashMap::new();
        let mut failed_pending_by_db: HashMap<PathBuf, Vec<PendingDbEntry>> = HashMap::new();
        let mut created_tokens = Vec::new();
        let mut created_meta_keys = Vec::new();

        struct UncachedTarget {
            path: PathBuf,
            path_str: String,
            db_path: PathBuf,
            thumb_key: String,
            token_str: String,
            file_size: u64,
            modified_time: u64,
        }

        // folder_hash / db_path をフォルダ単位でキャッシュし、1,000冊分の SHA-256 重複計算を排除
        let mut folder_cache: HashMap<PathBuf, (String, PathBuf)> = HashMap::new();
        let mut uncached: Vec<UncachedTarget> = Vec::new();

        for target in targets {
            if check_cancel() != BatchCancelState::Continue {
                break;
            }
            let path = &target.path;
            let path_str = path.to_string_lossy().to_string();
            let file_size = target.file_size;
            let modified_time = target.modified_time;

            let folder = path.parent().unwrap_or(path).to_path_buf();
            let (folder_hash, db_path) = folder_cache
                .entry(folder)
                .or_insert_with_key(|f| {
                    let h = Self::get_folder_hash(f);
                    let db = Self::get_cache_file_by_hash(cache_dir, &h);
                    (h, db)
                })
                .clone();

            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let thumb_key = Self::compute_thumbnail_key(&file_name, file_size, modified_time);
            let token_str = Self::make_thumbnail_token(&folder_hash, &thumb_key)
                .to_string_lossy()
                .to_string();

            // 既存DBがある場合のみキャッシュヒット確認（まだDBが無ければ空ファイルを作らない）
            if let Some(store) = get_existing_redb_store(&db_path) {
                if let Some(m) = store.get_meta(&thumb_key) {
                    let item = BatchThumbnailItem {
                        thumbnail_path: token_str,
                        page_count: if m.page_count > 0 {
                            Some(m.page_count as usize)
                        } else {
                            None
                        },
                        media_type: m.media_type,
                        cover_dhash: m.cover_dhash.map(MangaArchive::format_dhash_hex),
                    };
                    on_item_ready(&path_str, &item);
                    results.insert(path_str, item);
                    continue;
                }
            }

            uncached.push(UncachedTarget {
                path: path.clone(),
                path_str,
                db_path,
                thumb_key,
                token_str,
                file_size,
                modified_time,
            });
        }

        // 未キャッシュ書籍を「I/O プロデューサー（HDD:1 / ネットワーク:2）→ Condvar 有界キュー → 複数ワーカー並列デコード・リサイズ・直接 dHash」で処理
        if !uncached.is_empty() && check_cancel() == BatchCancelState::Continue {
            use std::collections::VecDeque;
            use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
            use std::sync::{Condvar, Mutex};

            enum WorkPayload {
                ZipPrefetched(crate::archive::zip::ZipPrefetchedCover),
                FallbackPath,
                PrefetchErr(CoreError),
            }

            struct WorkItem {
                target: UncachedTarget,
                payload: WorkPayload,
            }

            struct BoundedWorkQueue {
                state: Mutex<(VecDeque<WorkItem>, bool)>,
                not_empty: Condvar,
                not_full: Condvar,
                capacity: usize,
            }

            impl BoundedWorkQueue {
                fn new(capacity: usize) -> Self {
                    Self {
                        state: Mutex::new((VecDeque::with_capacity(capacity), false)),
                        not_empty: Condvar::new(),
                        not_full: Condvar::new(),
                        capacity: capacity.max(1),
                    }
                }

                fn push(&self, item: WorkItem, cancel_flag: &AtomicU8) -> bool {
                    let mut guard = match self.state.lock() {
                        Ok(g) => g,
                        Err(_) => return false,
                    };
                    while guard.0.len() >= self.capacity
                        && !guard.1
                        && cancel_flag.load(Ordering::Relaxed) == 0
                    {
                        guard = match self.not_full.wait(guard) {
                            Ok(g) => g,
                            Err(_) => return false,
                        };
                    }
                    if guard.1 || cancel_flag.load(Ordering::Relaxed) != 0 {
                        return false;
                    }
                    guard.0.push_back(item);
                    self.not_empty.notify_one();
                    true
                }

                fn pop(&self, cancel_flag: &AtomicU8) -> Option<WorkItem> {
                    let mut guard = self.state.lock().ok()?;
                    loop {
                        if cancel_flag.load(Ordering::Relaxed) != 0 {
                            return None;
                        }
                        if let Some(item) = guard.0.pop_front() {
                            self.not_full.notify_one();
                            return Some(item);
                        }
                        if guard.1 {
                            return None;
                        }
                        guard = self.not_empty.wait(guard).ok()?;
                    }
                }

                fn close(&self) {
                    if let Ok(mut guard) = self.state.lock() {
                        guard.1 = true;
                        self.not_empty.notify_all();
                        self.not_full.notify_all();
                    }
                }
            }

            struct IoSemaphore {
                active: Mutex<usize>,
                cond: Condvar,
                limit: usize,
            }

            struct IoPermit<'a> {
                sem: &'a IoSemaphore,
            }

            impl<'a> Drop for IoPermit<'a> {
                fn drop(&mut self) {
                    if let Ok(mut guard) = self.sem.active.lock() {
                        *guard = guard.saturating_sub(1);
                        self.sem.cond.notify_one();
                    }
                }
            }

            impl IoSemaphore {
                fn new(limit: usize) -> Self {
                    Self {
                        active: Mutex::new(0),
                        cond: Condvar::new(),
                        limit: limit.max(1),
                    }
                }

                fn acquire(&self) -> Option<IoPermit<'_>> {
                    let mut guard = self.active.lock().ok()?;
                    while *guard >= self.limit {
                        guard = self.cond.wait(guard).ok()?;
                    }
                    *guard += 1;
                    Some(IoPermit { sem: self })
                }
            }

            let max_workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 8);
            let worker_count = max_workers.min(uncached.len());
            let is_network = uncached
                .first()
                .is_some_and(|t| crate::is_network_path(&t.path));
            let producer_count = if is_network {
                2.min(uncached.len())
            } else {
                1
            };

            let cancel_flag = AtomicU8::new(0);
            let work_queue = BoundedWorkQueue::new(worker_count * 2);
            let fallback_io_sem = IoSemaphore::new(2);
            let next_producer_idx = AtomicUsize::new(0);
            let active_producers = AtomicUsize::new(producer_count);
            let uncached_slots: Vec<Mutex<Option<UncachedTarget>>> = uncached
                .into_iter()
                .map(|t| Mutex::new(Some(t)))
                .collect();
            let (result_tx, result_rx) =
                std::sync::mpsc::channel::<(UncachedTarget, CoreResult<crate::FastInspectResult>)>();

            std::thread::scope(|scope| {
                // 1. I/O プロデューサー（ローカル HDD: 1スレッド逐次読込 / ネットワーク: 2スレッドでレイテンシ隠蔽）
                for _ in 0..producer_count {
                    let cancel_ref = &cancel_flag;
                    let queue_ref = &work_queue;
                    let next_idx_ref = &next_producer_idx;
                    let active_ref = &active_producers;
                    let slots_ref = &uncached_slots;
                    scope.spawn(move || {
                        loop {
                            if cancel_ref.load(Ordering::Relaxed) != 0 {
                                break;
                            }
                            let idx = next_idx_ref.fetch_add(1, Ordering::Relaxed);
                            let Some(slot) = slots_ref.get(idx) else {
                                break;
                            };
                            let Some(target) = slot.lock().ok().and_then(|mut g| g.take()) else {
                                continue;
                            };
                            let format = crate::SupportedFormat::from_path(&target.path);
                            let payload = match format {
                                Some(crate::SupportedFormat::Pdf)
                                | Some(crate::SupportedFormat::Mp4)
                                | Some(crate::SupportedFormat::M4v)
                                | Some(crate::SupportedFormat::Webm)
                                | Some(crate::SupportedFormat::SevenZ)
                                | Some(crate::SupportedFormat::Cb7) => WorkPayload::FallbackPath,
                                _ => match crate::archive::zip::prefetch_zip_cover_bytes(&target.path)
                                {
                                    Ok(prefetched) => WorkPayload::ZipPrefetched(prefetched),
                                    Err(e) => WorkPayload::PrefetchErr(e),
                                },
                            };
                            if !queue_ref.push(WorkItem { target, payload }, cancel_ref) {
                                break;
                            }
                        }
                        if active_ref.fetch_sub(1, Ordering::AcqRel) == 1 {
                            queue_ref.close();
                        }
                    });
                }

                // 2. CPU ワーカー群（Condvar ブロック待機・並列デコード・リサイズ・JPEG エンコード・RGB8 直接 dHash）
                for _ in 0..worker_count {
                    let queue_ref = &work_queue;
                    let sem_ref = &fallback_io_sem;
                    let tx = result_tx.clone();
                    let cancel_ref = &cancel_flag;
                    scope.spawn(move || {
                        while let Some(work) = queue_ref.pop(cancel_ref) {
                            if cancel_ref.load(Ordering::Relaxed) != 0 {
                                break;
                            }
                            let res = match work.payload {
                                WorkPayload::ZipPrefetched(prefetched) => {
                                    crate::archive::zip::decode_prefetched_zip_cover(
                                        prefetched, 240, 340,
                                    )
                                }
                                WorkPayload::FallbackPath => {
                                    let _permit = sem_ref.acquire();
                                    if cancel_ref.load(Ordering::Relaxed) != 0 {
                                        break;
                                    }
                                    MangaArchive::inspect_and_generate_fast_thumbnail(
                                        &work.target.path,
                                        240,
                                        340,
                                    )
                                }
                                WorkPayload::PrefetchErr(e) => Err(e),
                            };
                            if tx.send((work.target, res)).is_err() {
                                break;
                            }
                        }
                    });
                }
                drop(result_tx);

                // 3. コレクター（メインスレッドで on_item_ready 通知・キャンセル監視・バッチ集約）
                loop {
                    let cancel_state = check_cancel();
                    if cancel_state != BatchCancelState::Continue {
                        let code = match cancel_state {
                            BatchCancelState::CancelledFolderChanged => 2,
                            BatchCancelState::CancelledSameFolder => 1,
                            BatchCancelState::Continue => 0,
                        };
                        cancel_flag.store(code, Ordering::Relaxed);
                        work_queue.close();
                        break;
                    }

                    match result_rx.recv_timeout(std::time::Duration::from_millis(15)) {
                        Ok((target, inspect_result)) => {
                            if check_cancel() == BatchCancelState::CancelledFolderChanged {
                                cancel_flag.store(2, Ordering::Relaxed);
                                work_queue.close();
                                break;
                            }
                            match inspect_result {
                                Ok(inspect_res) => {
                                    if let Some(thumb_bytes) = inspect_res.thumbnail_bytes {
                                        insert_pending_thumbnail_bytes(
                                            target.token_str.clone(),
                                            thumb_bytes.clone(),
                                        );
                                        created_tokens.push(target.token_str.clone());
                                        let dhash_opt = inspect_res.cover_dhash;
                                        let dhash_hex =
                                            dhash_opt.map(MangaArchive::format_dhash_hex);

                                        let item = BatchThumbnailItem {
                                            thumbnail_path: target.token_str.clone(),
                                            page_count: if inspect_res.page_count > 0 {
                                                Some(inspect_res.page_count as usize)
                                            } else {
                                                None
                                            },
                                            media_type: inspect_res.media_type.to_u8(),
                                            cover_dhash: dhash_hex,
                                        };

                                        on_item_ready(&target.path_str, &item);

                                        pending_by_db
                                            .entry(target.db_path)
                                            .or_default()
                                            .push((
                                                target.path_str,
                                                target.token_str,
                                                target.thumb_key,
                                                target.file_size,
                                                target.modified_time,
                                                inspect_res.page_count,
                                                inspect_res.media_type.to_u8(),
                                                thumb_bytes,
                                                dhash_opt,
                                            ));

                                        // 64 件ごとに中間コミットして FifoCache 追い出しによる 404 を防止（MV-042）
                                        let total_pending: usize =
                                            pending_by_db.values().map(|v| v.len()).sum();
                                        if total_pending >= 64 {
                                            let chunk_map = std::mem::take(&mut pending_by_db);
                                            let chunk_committed = commit_pending_thumbnail_chunk(
                                                chunk_map,
                                                &mut results,
                                                &mut failed_pending_by_db,
                                            );
                                            remove_pending_thumbnail_bytes(&chunk_committed);
                                        }
                                    } else if inspect_res.media_type
                                        == crate::archive::MediaType::Video
                                        || inspect_res.page_count > 0
                                    {
                                        crate::store::insert_pending_book_meta(
                                            target.thumb_key.clone(),
                                            inspect_res.page_count,
                                            inspect_res.media_type.to_u8(),
                                        );
                                        created_meta_keys.push(target.thumb_key.clone());
                                        let item = BatchThumbnailItem {
                                            thumbnail_path: String::new(),
                                            page_count: if inspect_res.page_count > 0 {
                                                Some(inspect_res.page_count as usize)
                                            } else {
                                                None
                                            },
                                            media_type: inspect_res.media_type.to_u8(),
                                            cover_dhash: None,
                                        };
                                        on_item_ready(&target.path_str, &item);
                                        video_fallbacks.push(target.path_str);
                                    }
                                }
                                Err(CoreError::NoValidImages(_)) => {
                                    video_fallbacks.push(target.path_str);
                                }
                                Err(_) => {}
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            });
        }

        // 別フォルダへ遷移済みの場合は、旧フォルダの redb 再オープンを避け、一時バッファをすべて破棄して即終了
        if check_cancel() == BatchCancelState::CancelledFolderChanged {
            remove_pending_thumbnail_bytes(&created_tokens);
            if !created_meta_keys.is_empty() {
                let meta_refs: Vec<&str> = created_meta_keys.iter().map(|s| s.as_str()).collect();
                crate::store::remove_pending_book_meta(&meta_refs);
            }
            return (HashMap::new(), Vec::new());
        }

        for (db_path, items) in failed_pending_by_db {
            pending_by_db.entry(db_path).or_default().extend(items);
        }

        let mut committed_tokens = Vec::new();
        let mut failed_tokens = Vec::new();
        // 実際に有効なサムネイルが1件以上生成された DB に対してのみ get_or_create_redb_store で書き込む
        for (db_path, items) in pending_by_db {
            if items.is_empty() {
                continue;
            }
            let item_tokens: Vec<String> = items.iter().map(|it| it.1.clone()).collect();
            let committed = match get_or_create_redb_store(&db_path) {
                Ok(store) => {
                    // items をムーブして put_items を構築（サムネイルバイト列の無駄なクローンおよび dHash 二重計算を完全排除）
                    let mut db_results = Vec::with_capacity(items.len());
                    let mut put_items = Vec::with_capacity(items.len());
                    for (path_str, token_str, k, sz, mt, pc, media_type, bytes, dhash_opt) in items {
                        db_results.push((path_str, token_str, pc, media_type, dhash_opt));
                        put_items.push(crate::store::ThumbnailBatchEntry {
                            key: k,
                            file_size: sz,
                            modified_time: mt,
                            page_count: pc,
                            media_type,
                            data: bytes,
                            dhash: dhash_opt,
                        });
                    }

                    if store.put_many_with_dhashes(&put_items).is_ok() {
                        for (path_str, token_str, pc, media_type, dhash_opt) in db_results {
                            committed_tokens.push(token_str.clone());
                            let cover_dhash = dhash_opt
                                .filter(|&h| h != crate::store::DHASH_SOLID_SENTINEL)
                                .map(MangaArchive::format_dhash_hex);
                            results.insert(
                                path_str,
                                BatchThumbnailItem {
                                    thumbnail_path: token_str,
                                    page_count: if pc > 0 { Some(pc as usize) } else { None },
                                    media_type,
                                    cover_dhash,
                                },
                            );
                        }
                        true
                    } else {
                        false
                    }
                }
                Err(_) => false,
            };
            if !committed {
                failed_tokens.extend(item_tokens);
            }
        }

        // redb へのコミット完了分および最終リトライでも保存不能だったトークンを解放して残留を防ぐ
        remove_pending_thumbnail_bytes(&committed_tokens);
        if !failed_tokens.is_empty() {
            remove_pending_thumbnail_bytes(&failed_tokens);
        }

        (results, video_fallbacks)
    }

    /// 従来互換のバッチサムネイル生成ラッパー
    pub fn generate_thumbnails_batch(
        paths: &[PathBuf],
        cache_dir: &Path,
    ) -> (HashMap<String, BatchThumbnailItem>, Vec<String>) {
        Self::generate_thumbnails_batch_progressive(paths, cache_dir, |_, _| {})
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

    /// 作品のリネーム機能（パストラバーサル防御付き & redb 内サムネイル0秒エイリアス追従）
    pub fn rename_book(
        book_path: &Path,
        new_file_name: &str,
        cache_dir: Option<&Path>,
    ) -> CoreResult<PathBuf> {
        let item = Self::rename_book_item(
            book_path,
            new_file_name,
            cache_dir,
            &BookNameParser::default(),
        )?;
        Ok(item.path)
    }

    /// 作品をリネームし、更新後のメタデータ・引き継いだサムネイルトークンを含む MangaBookItem を直接返す
    pub fn rename_book_item(
        book_path: &Path,
        new_file_name: &str,
        cache_dir: Option<&Path>,
        _parser: &BookNameParser,
    ) -> CoreResult<MangaBookItem> {
        let parent = book_path.parent().ok_or_else(|| {
            CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "親ディレクトリが見つかりません",
            ))
        })?;

        if let Err(msg) = crate::search::validate_file_name(new_file_name) {
            if new_file_name.is_empty()
                || new_file_name == "."
                || new_file_name == ".."
                || new_file_name.contains('/')
                || new_file_name.contains('\\')
                || new_file_name.chars().any(|c| c.is_control())
                || new_file_name.ends_with(' ')
                || new_file_name.ends_with('.')
            {
                return Err(CoreError::PathTraversalDetected(PathBuf::from(new_file_name)));
            }
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                msg,
            )));
        }
        if new_file_name == "." || new_file_name == ".." {
            return Err(CoreError::PathTraversalDetected(PathBuf::from(new_file_name)));
        }

        let target_path = parent.join(new_file_name);
        if target_path.parent() != Some(parent) {
            return Err(CoreError::PathTraversalDetected(target_path));
        }

        // 元ファイルと異なる書庫/メディア互換グループへの拡張子変更を拒否 (MV-058)
        let format_group = |fmt: Option<SupportedFormat>| -> Option<u8> {
            match fmt {
                Some(SupportedFormat::Zip | SupportedFormat::Cbz) => Some(0),
                Some(SupportedFormat::SevenZ | SupportedFormat::Cb7) => Some(1),
                Some(SupportedFormat::Epub) => Some(2),
                Some(SupportedFormat::Pdf) => Some(3),
                Some(f) if f.is_single_video() => Some(4),
                Some(_) => Some(5),
                None => None,
            }
        };
        let old_fmt = SupportedFormat::from_path(book_path);
        let new_fmt = SupportedFormat::from_path(&target_path);
        if format_group(old_fmt) != format_group(new_fmt)
            || (old_fmt.is_some() && new_fmt.is_none())
        {
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "異なるアーカイブ・メディア種別への拡張子変更はできません",
            )));
        }

        // 同名ファイル（壊れたシンボリックリンクや別名シンボリックリンクを含む）が存在する場合の上書き防止 (MV-058)
        if target_path.symlink_metadata().is_ok() {
            let is_same_file = {
                #[cfg(windows)]
                {
                    book_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_lowercase())
                        == target_path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_lowercase())
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    match (book_path.symlink_metadata(), target_path.symlink_metadata()) {
                        (Ok(src_m), Ok(dst_m)) => {
                            src_m.dev() == dst_m.dev() && src_m.ino() == dst_m.ino()
                        }
                        _ => false,
                    }
                }
                #[cfg(not(any(windows, unix)))]
                {
                    false
                }
            };
            if !is_same_file {
                return Err(CoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("リネーム先のファイル '{}' は既に存在します", new_file_name),
                )));
            }
        }

        let meta = fs::metadata(book_path)?;
        let file_size = meta.len();
        let mod_time = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let old_name = book_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let old_key = Self::compute_thumbnail_key(&old_name, file_size, mod_time);
        let new_key = Self::compute_thumbnail_key(new_file_name, file_size, mod_time);

        fs::rename(book_path, &target_path)?;

        let mut thumbnail_path = None;
        let mut page_count = None;
        let mut media_type = 0;
        let mut cover_dhash = None;
        if let Some(cd) = cache_dir {
            let folder_hash = Self::get_folder_hash(parent);
            let db_path = Self::get_cache_file_by_hash(cd, &folder_hash);
            if let Some(store) = get_existing_redb_store(&db_path) {
                let _ = store.alias(&old_key, &new_key);
                if let Some(m) = store.get_meta(&new_key) {
                    thumbnail_path = Some(Self::make_thumbnail_token(&folder_hash, &new_key));
                    page_count = if m.page_count > 0 {
                        Some(m.page_count as usize)
                    } else {
                        None
                    };
                    media_type = m.media_type;
                    cover_dhash = m.cover_dhash.map(MangaArchive::format_dhash_hex);
                }
            }
        }
        if thumbnail_path.is_none()
            && SupportedFormat::from_path(&target_path).is_some_and(SupportedFormat::is_single_video)
        {
            media_type = MediaType::Video.to_u8();
            page_count = Some(1);
        }

        Ok(MangaBookItem {
            path: target_path,
            file_name: new_file_name.to_string(),
            metadata: BookNameParser::parse_fast(new_file_name),
            file_size,
            modified_time: mod_time,
            page_count,
            media_type,
            thumbnail_path,
            cover_dhash,
        })
    }

    /// 作品の削除機能（元ファイルと redb 内サムネイルエントリを連動削除）
    pub fn delete_book(book_path: &Path, thumbnail_path: Option<&Path>) -> CoreResult<()> {
        Self::delete_book_with_cache(book_path, thumbnail_path, None)
    }

    /// キャッシュディレクトリ指定付きの作品削除機能
    pub fn delete_book_with_cache(
        book_path: &Path,
        thumbnail_path: Option<&Path>,
        cache_dir: Option<&Path>,
    ) -> CoreResult<()> {
        let meta_info = fs::metadata(book_path).ok().map(|m| {
            let size = m.len();
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (size, mtime)
        });

        if book_path.symlink_metadata().is_ok() {
            fs::remove_file(book_path)?;
        }

        if let Some(thumb) = thumbnail_path {
            if let Some((folder_hash, thumb_key)) = Self::parse_thumbnail_token(thumb) {
                let keys = vec![thumb_key];
                if let Some(cd) = cache_dir {
                    let db_path = Self::get_cache_file_by_hash(cd, &folder_hash);
                    if let Some(store) = get_existing_redb_store(&db_path) {
                        let _ = store.remove_many(&keys);
                        remove_redb_store_if_empty(&db_path, store);
                    }
                } else {
                    remove_keys_by_folder_hash(&folder_hash, &keys);
                }
            }
        } else if let (Some(cd), Some((size, mtime))) = (cache_dir, meta_info) {
            if let Some(parent) = book_path.parent() {
                let file_name = book_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let key = Self::compute_thumbnail_key(&file_name, size, mtime);
                let db_path = Self::get_folder_cache_file(cd, parent);
                if let Some(store) = get_existing_redb_store(&db_path) {
                    let _ = store.remove_many(&[key]);
                    remove_redb_store_if_empty(&db_path, store);
                }
            }
        }

        Ok(())
    }

    /// 指定されたZIPファイル群を対象フォルダへコピーまたは移動する。
    /// - `move_files`: true の場合は移動（同一ドライブは rename、別ドライブは copy + remove_file）、false の場合はコピー。
    /// - `overwrite`: true の場合は既存の同名ファイルを上書きし、false の場合は同名ファイルをスキップする。
    ///
    /// 戻り値: 実際に追加（または上書き）されたターゲット側のファイルパス一覧
    pub fn import_books_to_folder(
        source_paths: &[PathBuf],
        target_dir: &Path,
        move_files: bool,
        overwrite: bool,
    ) -> CoreResult<Vec<PathBuf>> {
        Self::import_books_to_folder_with_cache(source_paths, target_dir, move_files, overwrite, None)
    }

    /// 外部からのファイル群を本棚フォルダへインポートする（キャッシュディレクトリ指定付き）
    /// 上書き時に未ロードの `.redb` ストアも確実に無効化できるよう `cache_dir` を渡せる。
    pub fn import_books_to_folder_with_cache(
        source_paths: &[PathBuf],
        target_dir: &Path,
        move_files: bool,
        overwrite: bool,
        cache_dir: Option<&Path>,
    ) -> CoreResult<Vec<PathBuf>> {
        static IMPORT_TMP_SEQ: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        if !target_dir.exists() || !target_dir.is_dir() {
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "移動・コピー先のフォルダが存在しません",
            )));
        }

        let norm = |p: &Path| -> String {
            fs::canonicalize(p)
                .unwrap_or_else(|_| p.to_path_buf())
                .to_string_lossy()
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_lowercase()
        };

        let mut imported = Vec::new();
        for src in source_paths {
            if !src.is_file() {
                continue;
            }
            if !SupportedFormat::is_supported_path(src) {
                continue;
            }

            let file_name = match src.file_name() {
                Some(name) => name,
                None => continue,
            };
            let dest = target_dir.join(file_name);

            // 同一ファイル自身へのコピー・移動は破損・消失防止のためスキップ
            if norm(src) == norm(&dest) {
                continue;
            }

            let was_existing = dest.symlink_metadata().is_ok();
            if was_existing && !overwrite {
                continue;
            }

            let file_name_str = file_name.to_string_lossy().to_string();
            let mut keys_to_invalidate = Vec::new();
            if was_existing {
                if let Ok(old_meta) = fs::metadata(&dest) {
                    let old_size = old_meta.len();
                    let old_mtime = old_meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    keys_to_invalidate.push(Self::compute_thumbnail_key(
                        &file_name_str,
                        old_size,
                        old_mtime,
                    ));
                }
            }

            let dest_is_symlink = was_existing
                && dest
                    .symlink_metadata()
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false);

            let copy_atomic = |from: &Path, to: &Path, replace_symlink_backup: bool| -> std::io::Result<()> {
                let seq = IMPORT_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // MAX_PATH 超過を防ぐため、元ファイル名を含まない短い固定名を使う
                let tmp_name = format!(".import_tmp_{}_{}", std::process::id(), seq);
                let tmp_path = to.with_file_name(tmp_name);
                if let Err(e) = fs::copy(from, &tmp_path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(e);
                }
                if replace_symlink_backup {
                    // シンボリックリンクは一時退避名へリネームしてから置換し、失敗時は復元する
                    let bak_name = format!(".import_bak_{}_{}", std::process::id(), seq);
                    let bak_path = to.with_file_name(bak_name);
                    fs::rename(to, &bak_path).inspect_err(|_| {
                        let _ = fs::remove_file(&tmp_path);
                    })?;
                    if let Err(e) = fs::rename(&tmp_path, to) {
                        let _ = fs::rename(&bak_path, to);
                        let _ = fs::remove_file(&tmp_path);
                        return Err(e);
                    }
                    let _ = fs::remove_file(&bak_path);
                    return Ok(());
                }
                if let Err(e) = fs::rename(&tmp_path, to) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(e);
                }
                Ok(())
            };

            let invalidate_overwritten_cache = |keys: &mut Vec<String>| {
                if !was_existing {
                    return;
                }
                if let Ok(new_meta) = fs::metadata(&dest) {
                    let new_size = new_meta.len();
                    let new_mtime = new_meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let new_key =
                        Self::compute_thumbnail_key(&file_name_str, new_size, new_mtime);
                    if !keys.contains(&new_key) {
                        keys.push(new_key);
                    }
                }
                if !keys.is_empty() {
                    let folder_hash = Self::get_folder_hash(target_dir);
                    crate::store::remove_keys_by_folder_hash_in_cache(
                        cache_dir,
                        &folder_hash,
                        keys,
                    );
                }
            };

            if move_files {
                if dest_is_symlink {
                    // 上書き先がシンボリックリンクの場合はリンク先外部ファイルを破壊しないよう退避経由で置換
                    copy_atomic(src, &dest, true)?;
                    // 置換完了直後に旧キャッシュを無効化し、後続 remove_file 失敗時も古サムネイルを残さない
                    invalidate_overwritten_cache(&mut keys_to_invalidate);
                    fs::remove_file(src)?;
                } else {
                    match fs::rename(src, &dest) {
                        Ok(()) => {
                            invalidate_overwritten_cache(&mut keys_to_invalidate);
                        }
                        Err(_) => {
                            // 別ドライブ間移動などの場合は一時ファイル経由でコピー後に元ファイルを削除 (MV-059)
                            copy_atomic(src, &dest, false)?;
                            invalidate_overwritten_cache(&mut keys_to_invalidate);
                            fs::remove_file(src)?;
                        }
                    }
                }
            } else {
                copy_atomic(src, &dest, dest_is_symlink)?;
                invalidate_overwritten_cache(&mut keys_to_invalidate);
            }

            imported.push(dest);
        }

        Ok(imported)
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

type PendingDbEntry = (String, String, String, u64, u64, u32, u8, Vec<u8>, Option<u64>);

fn commit_pending_thumbnail_chunk(
    chunk_map: HashMap<PathBuf, Vec<PendingDbEntry>>,
    results: &mut HashMap<String, BatchThumbnailItem>,
    failed_pending_by_db: &mut HashMap<PathBuf, Vec<PendingDbEntry>>,
) -> Vec<String> {
    let mut chunk_committed = Vec::new();
    for (db_path, items) in chunk_map {
        if items.is_empty() {
            continue;
        }
        let mut db_results = Vec::with_capacity(items.len());
        let mut put_items = Vec::with_capacity(items.len());
        for (path_str, token_str, k, sz, mt, pc, media_type, bytes, dhash_opt) in items {
            db_results.push((path_str, token_str, pc, media_type, dhash_opt));
            put_items.push(crate::store::ThumbnailBatchEntry {
                key: k,
                file_size: sz,
                modified_time: mt,
                page_count: pc,
                media_type,
                data: bytes,
                dhash: dhash_opt,
            });
        }
        let committed = match get_or_create_redb_store(&db_path) {
            Ok(store) => {
                if store.put_many_with_dhashes(&put_items).is_ok() {
                    for (path_str, token_str, pc, media_type, dhash_opt) in &db_results {
                        chunk_committed.push(token_str.clone());
                        let cover_dhash = dhash_opt
                            .filter(|&h| h != crate::store::DHASH_SOLID_SENTINEL)
                            .map(MangaArchive::format_dhash_hex);
                        results.insert(
                            path_str.clone(),
                            BatchThumbnailItem {
                                thumbnail_path: token_str.clone(),
                                page_count: if *pc > 0 { Some(*pc as usize) } else { None },
                                media_type: *media_type,
                                cover_dhash,
                            },
                        );
                    }
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if !committed {
            // 失敗分は次回64件ごとの中間コミットへ再投入せず、末尾の最終コミットで1回だけ再試行する
            let retry_bucket = failed_pending_by_db.entry(db_path).or_default();
            for ((path_str, token_str, pc, media_type, dhash_opt), put_item) in
                db_results.into_iter().zip(put_items)
            {
                retry_bucket.push((
                    path_str,
                    token_str,
                    put_item.key,
                    put_item.file_size,
                    put_item.modified_time,
                    pc,
                    media_type,
                    put_item.data,
                    dhash_opt,
                ));
            }
        }
    }
    chunk_committed
}

#[cfg(test)]
mod tests;
