//! 書籍ファイルのリネーム・削除・外部インポート操作

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::archive::{MangaArchive, MediaType, SupportedFormat};
use crate::error::{CoreError, CoreResult};
use crate::naming::BookNameParser;
use crate::store::{
    get_existing_redb_store, remove_keys_by_folder_hash, remove_redb_store_if_empty,
};

use super::{LibraryManager, MangaBookItem};

impl LibraryManager {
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
}
