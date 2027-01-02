//! フォルダスキャン・外部リネームキャッシュ引き継ぎ・ソート

use std::collections::{HashMap, HashSet};
use std::fs::{self, DirEntry};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::archive::{MangaArchive, MediaType, SupportedFormat};
use crate::error::{CoreError, CoreResult};
use crate::naming::{natural_compare, BookNameParser};
use crate::store::{get_existing_redb_store, remove_redb_file, remove_redb_store_if_empty};

use super::{LibraryManager, MangaBookItem, SortOrder};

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
}
