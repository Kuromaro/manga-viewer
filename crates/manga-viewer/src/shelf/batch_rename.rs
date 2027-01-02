use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use manga_core::{format_clean_book_base_name, BookNameParser, LibraryManager, MangaBookItem};

use crate::i18n;
use crate::shelf::naming::{
    find_matching_bracket_close, normalize_token_key, split_file_name,
    validate_and_build_new_filename,
};

static BATCH_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 一括リネームの方式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchRenameMode {
    /// 文字列置換（検索 → 置換）
    Replace,
    /// 接頭辞・接尾辞の追加
    Affix,
    /// フォーマット一括整形
    CleanFormat,
    /// 選択書籍に共通する括弧トークン（`[...]` / `(...)`）の置換・削除
    CommonToken,
}

/// 一括リネームの入力パラメータ
#[derive(Clone, Debug, Default)]
pub struct BatchRenameParams {
    pub find: String,
    pub replace: String,
    pub prefix: String,
    pub suffix: String,
    pub selected_common_token: Option<String>,
    pub common_token_replacement: String,
}

/// 1冊分のリネームプレビュー結果
#[derive(Clone, Debug)]
pub struct BatchRenamePreviewRow {
    pub path: PathBuf,
    pub old_file_name: String,
    pub new_file_name: String,
    pub extension: String,
    pub changed: bool,
    pub error: Option<String>,
}

/// 一括リネームの全体プレビュー結果
#[derive(Clone, Debug)]
pub struct BatchRenamePreview {
    pub rows: Vec<BatchRenamePreviewRow>,
    pub changed_count: usize,
    pub error_count: usize,
}

impl BatchRenamePreview {
    pub fn can_submit(&self) -> bool {
        self.changed_count > 0 && self.error_count == 0
    }
}

/// 選択した全書籍のベース名に共通して出現するトップレベル括弧トークン（`[...]` / `(...)`）を抽出する。
/// 全角括弧は半角括弧として比較し、表示用の文字列は先頭の書籍から採用する。
pub fn collect_common_bracket_tokens(books: &[MangaBookItem]) -> Vec<String> {
    if books.is_empty() {
        return Vec::new();
    }

    let first_tokens = extract_bracket_tokens(split_file_name(&books[0].file_name).0);
    if first_tokens.is_empty() {
        return Vec::new();
    }

    let mut common_keys: HashSet<String> = first_tokens.iter().map(|t| normalize_token_key(t)).collect();
    for book in &books[1..] {
        let keys: HashSet<String> = extract_bracket_tokens(split_file_name(&book.file_name).0)
            .into_iter()
            .map(|t| normalize_token_key(&t))
            .collect();
        common_keys.retain(|k| keys.contains(k));
        if common_keys.is_empty() {
            return Vec::new();
        }
    }

    let mut seen = HashSet::new();
    first_tokens
        .into_iter()
        .filter(|tok| {
            let key = normalize_token_key(tok);
            common_keys.contains(&key) && seen.insert(key)
        })
        .collect()
}

fn extract_bracket_tokens(base: &str) -> Vec<String> {
    let chars: Vec<(usize, char)> = base.char_indices().collect();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        if let Some(j) = find_matching_bracket_close(&chars, i) {
            let (start_byte, _) = chars[i];
            let (end_byte, end_ch) = chars[j];
            let token = &base[start_byte..end_byte + end_ch.len_utf8()];
            tokens.push(token.to_string());
            i = j + 1;
            continue;
        }
        i += 1;
    }

    tokens
}

/// ベース名内の指定括弧トークンを置換（または空文字なら削除）し、余分な連続空白を整える
pub fn replace_bracket_token_in_base(base: &str, target_token: &str, replacement: &str) -> String {
    let target_key = normalize_token_key(target_token);
    if target_key.is_empty() {
        return base.to_string();
    }

    let chars: Vec<(usize, char)> = base.char_indices().collect();
    let mut out = String::with_capacity(base.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    let mut replaced_any = false;

    while i < chars.len() {
        if let Some(j) = find_matching_bracket_close(&chars, i) {
            let (start_byte, _) = chars[i];
            let (end_byte, end_ch) = chars[j];
            let end_excl = end_byte + end_ch.len_utf8();
            let token = &base[start_byte..end_excl];
            if normalize_token_key(token) == target_key {
                out.push_str(&base[cursor..start_byte]);
                out.push_str(replacement);
                cursor = end_excl;
                replaced_any = true;
            }
            i = j + 1;
            continue;
        }
        i += 1;
    }

    if !replaced_any {
        return base.to_string();
    }
    out.push_str(&base[cursor..]);
    if replacement.trim().is_empty() {
        collapse_whitespace(&out)
    } else {
        out.trim().to_string()
    }
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// モードとパラメータから新しいベース名（拡張子なし）を計算する
pub fn compute_new_base_name(
    old_base: &str,
    mode: BatchRenameMode,
    params: &BatchRenameParams,
) -> String {
    match mode {
        BatchRenameMode::Replace => {
            if params.find.is_empty() {
                old_base.to_string()
            } else {
                old_base.replace(&params.find, &params.replace)
            }
        }
        BatchRenameMode::Affix => {
            format!("{}{}{}", params.prefix, old_base, params.suffix)
        }
        BatchRenameMode::CleanFormat => {
            let cleaned = format_clean_book_base_name(old_base);
            if cleaned.is_empty() {
                old_base.to_string()
            } else {
                cleaned
            }
        }
        BatchRenameMode::CommonToken => match params.selected_common_token.as_deref() {
            Some(tok) if !tok.is_empty() => {
                replace_bracket_token_in_base(old_base, tok, &params.common_token_replacement)
            }
            _ => old_base.to_string(),
        },
    }
}

/// 選択対象書籍群に対する一括リネームのプレビューと事前バリデーションを生成する
pub fn build_batch_rename_preview(
    selected_books: &[MangaBookItem],
    all_books: &[MangaBookItem],
    mode: BatchRenameMode,
    params: &BatchRenameParams,
) -> BatchRenamePreview {
    let selected_paths: HashSet<&Path> = selected_books.iter().map(|b| b.path.as_path()).collect();
    // 変更対象外の既存ファイル名（小文字）は常に衝突判定対象とする
    let external_lower_names: HashSet<String> = all_books
        .iter()
        .filter(|b| !selected_paths.contains(b.path.as_path()))
        .map(|b| b.file_name.to_lowercase())
        .collect();

    let mut rows = Vec::with_capacity(selected_books.len());
    let mut target_counts: HashMap<String, usize> = HashMap::new();

    for book in selected_books {
        let (old_base, ext) = split_file_name(&book.file_name);
        let new_base = compute_new_base_name(old_base, mode, params);
        let unchanged = new_base.trim() == old_base;

        let (new_file_name, error) = if unchanged {
            (book.file_name.clone(), None)
        } else {
            match validate_and_build_new_filename(&new_base, ext) {
                Ok(n) => (n, None),
                Err(err) => (format!("{}{}", new_base.trim(), ext), Some(err)),
            }
        };

        if error.is_none() {
            *target_counts.entry(new_file_name.to_lowercase()).or_insert(0) += 1;
        }

        let changed = !unchanged;
        rows.push(BatchRenamePreviewRow {
            path: book.path.clone(),
            old_file_name: book.file_name.clone(),
            new_file_name,
            extension: ext.to_string(),
            changed,
            error,
        });
    }

    let dup_err = i18n::t().shelf_duplicate_name_error.to_string();
    let batch_dup_err = i18n::t().shelf_batch_rename_conflict_error.to_string();

    let mut changed_count = 0usize;
    let mut error_count = 0usize;

    for row in &mut rows {
        if row.error.is_none() && row.changed {
            let lower = row.new_file_name.to_lowercase();
            if external_lower_names.contains(&lower) {
                row.error = Some(dup_err.clone());
            } else if target_counts.get(&lower).copied().unwrap_or(0) > 1 {
                row.error = Some(batch_dup_err.clone());
            }
        }
        if row.changed {
            changed_count += 1;
        }
        if row.error.is_some() {
            error_count += 1;
        }
    }

    BatchRenamePreview {
        rows,
        changed_count,
        error_count,
    }
}

/// 一括リネームの実行結果
pub struct BatchRenameOutcome {
    pub renamed: Vec<(PathBuf, MangaBookItem)>,
    pub failed: Vec<(String, String)>,
    /// 第 1・第 2 段階のロールバックにも失敗して一時名のまま残留したファイルパス
    pub stranded: Vec<PathBuf>,
}

/// スワップ・チェーン変更に対応した 2 段階一括リネームを実行する。
/// プレビューでエラーが無く `changed == true` の項目のみを対象とする。
/// 第 1 段階の一時ファイルには非サポート拡張子 `.mvtmp` を用いて単純 `fs::rename` のみ行い、
/// 第 2 段階完了後に旧キーから最終キーへ 1 回だけ `.redb` を付け替えることで DB 書込と監視汚染を防ぐ。
pub fn apply_batch_rename(
    preview: &BatchRenamePreview,
    cache_dir: &Path,
    parser: &BookNameParser,
) -> BatchRenameOutcome {
    apply_batch_rename_two_phase_impl(
        preview,
        |old_path, new_name| {
            LibraryManager::rename_book_item(old_path, new_name, Some(cache_dir), parser)
                .map_err(|e| e.to_string())
        },
        |from, new_name| {
            let Some(parent) = from.parent() else {
                return Err("parent directory not found".to_string());
            };
            let target = parent.join(new_name);
            if target.symlink_metadata().is_ok() {
                let is_same_file = cfg!(windows)
                    && from
                        .file_name()
                        .map(|n| n.to_string_lossy().to_lowercase())
                        == target
                            .file_name()
                            .map(|n| n.to_string_lossy().to_lowercase());
                if !is_same_file {
                    return Err(format!("destination already exists: {new_name}"));
                }
            }
            std::fs::rename(from, &target)
                .map(|()| target)
                .map_err(|e| e.to_string())
        },
        |items| {
            // フォルダ DB ごとに alias_many を 1 回だけ実行し、スワップ・チェーン時も
            // サムネイル・メタデータ・dHash・書籍設定を欠損なく単一トランザクションで付け替える。
            struct PreparedRename<'a> {
                row: &'a BatchRenamePreviewRow,
                file_size: u64,
                modified_time: u64,
                final_path: PathBuf,
                db_info: Option<(PathBuf, String, String)>,
            }
            let mut db_groups: std::collections::HashMap<
                PathBuf,
                (String, Vec<(String, String)>),
            > = std::collections::HashMap::new();
            let mut prepared: Vec<PreparedRename<'_>> = Vec::with_capacity(items.len());

            for (row, file_size, modified_time, final_path) in items {
                let old_key = LibraryManager::compute_thumbnail_key(
                    &row.old_file_name,
                    file_size,
                    modified_time,
                );
                let new_key = LibraryManager::compute_thumbnail_key(
                    &row.new_file_name,
                    file_size,
                    modified_time,
                );
                let db_info = final_path.parent().map(|parent| {
                    let folder_hash = LibraryManager::get_folder_hash(parent);
                    let db_path = LibraryManager::get_cache_file_by_hash(cache_dir, &folder_hash);
                    db_groups
                        .entry(db_path.clone())
                        .or_insert_with(|| (folder_hash.clone(), Vec::new()))
                        .1
                        .push((old_key.clone(), new_key.clone()));
                    (db_path, folder_hash, new_key)
                });
                prepared.push(PreparedRename {
                    row,
                    file_size,
                    modified_time,
                    final_path,
                    db_info,
                });
            }

            let mut open_stores: std::collections::HashMap<
                PathBuf,
                std::sync::Arc<manga_core::store::FolderRedbStore>,
            > = std::collections::HashMap::new();
            for (db_path, (_folder_hash, pairs)) in db_groups {
                if let Some(store) = manga_core::store::get_existing_redb_store(&db_path) {
                    let _ = store.alias_many(&pairs);
                    open_stores.insert(db_path, store);
                }
            }

            prepared
                .into_iter()
                .map(|p| {
                    let mut thumbnail_path = None;
                    let mut page_count = None;
                    let mut media_type = 0u8;
                    let mut cover_dhash = None;
                    if let Some((db_path, folder_hash, new_key)) = p.db_info {
                        if let Some(store) = open_stores.get(&db_path) {
                            if let Some(m) = store.get_meta(&new_key) {
                                thumbnail_path = Some(LibraryManager::make_thumbnail_token(
                                    &folder_hash,
                                    &new_key,
                                ));
                                page_count = if m.page_count > 0 {
                                    Some(m.page_count as usize)
                                } else {
                                    None
                                };
                                media_type = m.media_type;
                                cover_dhash = m
                                    .cover_dhash
                                    .map(manga_core::MangaArchive::format_dhash_hex);
                            }
                        }
                    }
                    if thumbnail_path.is_none()
                        && manga_core::SupportedFormat::from_path(&p.final_path)
                            .is_some_and(manga_core::SupportedFormat::is_single_video)
                    {
                        media_type = manga_core::MediaType::Video.to_u8();
                        page_count = Some(1);
                    }
                    (
                        p.row.path.clone(),
                        MangaBookItem {
                            path: p.final_path,
                            file_name: p.row.new_file_name.clone(),
                            metadata: parser.parse(&p.row.new_file_name),
                            file_size: p.file_size,
                            modified_time: p.modified_time,
                            page_count,
                            media_type,
                            thumbnail_path,
                            cover_dhash,
                        },
                    )
                })
                .collect()
        },
    )
}

#[cfg(test)]
fn apply_batch_rename_with<F>(
    preview: &BatchRenamePreview,
    rename_fn: F,
) -> BatchRenameOutcome
where
    F: FnMut(&Path, &str) -> Result<MangaBookItem, String>,
{
    let rename_cell = std::cell::RefCell::new(rename_fn);
    apply_batch_rename_two_phase_impl(
        preview,
        |from, new_name| (rename_cell.borrow_mut())(from, new_name),
        |from, new_name| {
            let parent = from.parent().unwrap_or_else(|| Path::new(""));
            let tmp_item = (rename_cell.borrow_mut())(from, new_name)?;
            Ok(if tmp_item.path.as_os_str().is_empty() {
                parent.join(new_name)
            } else {
                tmp_item.path
            })
        },
        |items| {
            items
                .into_iter()
                .map(|(row, file_size, modified_time, final_path)| {
                    (
                        row.path.clone(),
                        MangaBookItem {
                            path: final_path,
                            file_name: row.new_file_name.clone(),
                            metadata: BookNameParser::parse_fast(&row.new_file_name),
                            file_size,
                            modified_time,
                            page_count: None,
                            media_type: 0,
                            thumbnail_path: None,
                            cover_dhash: None,
                        },
                    )
                })
                .collect()
        },
    )
}

fn apply_batch_rename_two_phase_impl<FDirect, FRaw, FFinalize>(
    preview: &BatchRenamePreview,
    mut direct_rename_fn: FDirect,
    mut raw_rename_fn: FRaw,
    mut finalize_fn: FFinalize,
) -> BatchRenameOutcome
where
    FDirect: FnMut(&Path, &str) -> Result<MangaBookItem, String>,
    FRaw: FnMut(&Path, &str) -> Result<PathBuf, String>,
    FFinalize: FnMut(Vec<(&BatchRenamePreviewRow, u64, u64, PathBuf)>) -> Vec<(PathBuf, MangaBookItem)>,
{
    let targets: Vec<&BatchRenamePreviewRow> = preview
        .rows
        .iter()
        .filter(|r| r.changed && r.error.is_none())
        .collect();

    if targets.is_empty() {
        return BatchRenameOutcome {
            renamed: Vec::new(),
            failed: Vec::new(),
            stranded: Vec::new(),
        };
    }

    let mut renamed = Vec::new();
    let mut failed = Vec::new();
    let mut stranded = Vec::new();

    // 全ターゲットの名前集合（小文字）。目標名が別ターゲットの元名と重なる場合のみ 2 段階経由する。
    let old_names_lower: HashSet<String> = targets
        .iter()
        .map(|r| r.old_file_name.to_lowercase())
        .collect();

    let needs_two_phase = targets.iter().any(|r| {
        let new_lower = r.new_file_name.to_lowercase();
        let old_lower = r.old_file_name.to_lowercase();
        new_lower != old_lower && old_names_lower.contains(&new_lower)
    });

    if !needs_two_phase {
        for row in targets {
            match direct_rename_fn(&row.path, &row.new_file_name) {
                Ok(item) => renamed.push((row.path.clone(), item)),
                Err(e) => failed.push((row.old_file_name.clone(), e)),
            }
        }
        return BatchRenameOutcome {
            renamed,
            failed,
            stranded,
        };
    }

    // 2 段階目での衝突・DB 二重書込・監視混入を避けるため、非サポート拡張子 .mvtmp で一時退避する
    struct StagedItem<'a> {
        row: &'a BatchRenamePreviewRow,
        temp_path: PathBuf,
        file_size: u64,
        modified_time: u64,
    }

    let pid = std::process::id();
    let mut staged = Vec::with_capacity(targets.len());

    for (idx, row) in targets.into_iter().enumerate() {
        let (file_size, modified_time) = std::fs::metadata(&row.path)
            .ok()
            .map(|m| {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                (m.len(), mt)
            })
            .unwrap_or((0, 0));
        let seq = BATCH_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            "{}{pid}_{seq}_{idx}.mvtmp",
            manga_core::watcher::BATCH_RENAME_TMP_PREFIX
        );
        match raw_rename_fn(&row.path, &tmp_name) {
            Ok(temp_path) => staged.push(StagedItem {
                row,
                temp_path,
                file_size,
                modified_time,
            }),
            Err(e) => {
                // 1 段階目で失敗した場合は退避済みのファイルを元名へ戻して中断し、
                // 残存ファイルと目標名の衝突連鎖を防ぐ
                for st in staged.into_iter().rev() {
                    if let Err(rollback_err) = raw_rename_fn(&st.temp_path, &st.row.old_file_name) {
                        let temp_name = st
                            .temp_path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        stranded.push(st.temp_path);
                        failed.push((
                            st.row.old_file_name.clone(),
                            format!(
                                "rollback failed, temp file remains as {temp_name}: {rollback_err}"
                            ),
                        ));
                    }
                }
                failed.push((row.old_file_name.clone(), e));
                return BatchRenameOutcome {
                    renamed,
                    failed,
                    stranded,
                };
            }
        }
    }

    let mut finalized_inputs = Vec::with_capacity(staged.len());
    for st in staged {
        match raw_rename_fn(&st.temp_path, &st.row.new_file_name) {
            Ok(final_path) => {
                finalized_inputs.push((st.row, st.file_size, st.modified_time, final_path));
            }
            Err(e) => {
                // 最終名への変更に失敗した場合は可能な限り元名に戻し、戻せない一時ファイルは報告する
                match raw_rename_fn(&st.temp_path, &st.row.old_file_name) {
                    Ok(_) => failed.push((st.row.old_file_name.clone(), e)),
                    Err(rollback_err) => {
                        let temp_name = st
                            .temp_path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        stranded.push(st.temp_path);
                        failed.push((
                            st.row.old_file_name.clone(),
                            format!(
                                "{e} (rollback failed, temp file remains as {temp_name}: {rollback_err})"
                            ),
                        ));
                    }
                }
            }
        }
    }
    if !finalized_inputs.is_empty() {
        renamed.extend(finalize_fn(finalized_inputs));
    }

    BatchRenameOutcome {
        renamed,
        failed,
        stranded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(name: &str) -> MangaBookItem {
        MangaBookItem {
            path: PathBuf::from(format!("books/{name}")),
            file_name: name.to_string(),
            metadata: BookNameParser::parse_fast(name),
            file_size: 100,
            modified_time: 100,
            page_count: None,
            media_type: 0,
            thumbnail_path: None,
            cover_dhash: None,
        }
    }

    #[test]
    fn collects_common_bracket_tokens_across_selected_books() {
        let books = vec![
            book("[AuthorA] Title 1 (DL版).zip"),
            book("［AuthorA］ Title 2 (DL版) (カラー).zip"),
            book("[AuthorA] Title 3 (dl版).zip"),
        ];
        let common = collect_common_bracket_tokens(&books);
        assert_eq!(common, vec!["[AuthorA]", "(DL版)"]);
    }

    #[test]
    fn replaces_and_removes_bracket_token_cleanly() {
        assert_eq!(
            replace_bracket_token_in_base("[AuthorA] Title 1 (DL版)", "[AuthorA]", "[AuthorB]"),
            "[AuthorB] Title 1 (DL版)"
        );
        assert_eq!(
            replace_bracket_token_in_base("[AuthorA] Title 1 (DL版)", "(DL版)", ""),
            "[AuthorA] Title 1"
        );
    }

    #[test]
    fn detects_external_and_intra_batch_conflicts() {
        let all = vec![
            book("a.zip"),
            book("b.zip"),
            book("existing.zip"),
        ];
        let selected = vec![book("a.zip"), book("b.zip")];
        let params = BatchRenameParams {
            find: "a".into(),
            replace: "existing".into(),
            ..Default::default()
        };
        let prev = build_batch_rename_preview(&selected, &all, BatchRenameMode::Replace, &params);
        assert!(!prev.can_submit());
        assert_eq!(prev.error_count, 1);

        let params_dup = BatchRenameParams {
            find: "b".into(),
            replace: "a".into(),
            ..Default::default()
        };
        let prev_dup =
            build_batch_rename_preview(&selected, &all, BatchRenameMode::Replace, &params_dup);
        assert!(!prev_dup.can_submit());
        assert_eq!(prev_dup.error_count, 1);
    }

    #[test]
    fn affix_and_replace_modes_transform_base_without_touching_extension() {
        let all = vec![book("vol1.cbz"), book("vol2.cbz")];
        let affix = BatchRenameParams {
            prefix: "[A] ".into(),
            suffix: " (end)".into(),
            ..Default::default()
        };
        let prev = build_batch_rename_preview(&all, &all, BatchRenameMode::Affix, &affix);
        assert!(prev.can_submit());
        assert_eq!(prev.rows[0].new_file_name, "[A] vol1 (end).cbz");
        assert_eq!(prev.rows[1].new_file_name, "[A] vol2 (end).cbz");
    }

    #[test]
    fn swap_rename_succeeds_via_two_phase_apply() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let cache_dir = dir.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();

        let p_a = dir.join("a.zip");
        let p_b = dir.join("b.zip");
        std::fs::write(&p_a, b"content-a").unwrap();
        std::fs::write(&p_b, b"content-b").unwrap();

        let preview = BatchRenamePreview {
            rows: vec![
                BatchRenamePreviewRow {
                    path: p_a.clone(),
                    old_file_name: "a.zip".into(),
                    new_file_name: "b.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
                BatchRenamePreviewRow {
                    path: p_b.clone(),
                    old_file_name: "b.zip".into(),
                    new_file_name: "a.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
            ],
            changed_count: 2,
            error_count: 0,
        };

        let outcome = apply_batch_rename(&preview, &cache_dir, &BookNameParser::default());
        assert!(outcome.failed.is_empty());
        assert_eq!(outcome.renamed.len(), 2);
        assert_eq!(std::fs::read(&p_a).unwrap(), b"content-b");
        assert_eq!(std::fs::read(&p_b).unwrap(), b"content-a");
    }

    #[test]
    fn two_phase_rename_rolls_back_staged_files_when_first_phase_fails() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let cache_dir = dir.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();

        let p_a = dir.join("a.zip");
        let p_missing = dir.join("b.zip");
        std::fs::write(&p_a, b"content-a").unwrap();
        // b.zip は意図的に作成しないことで 1 段階目のリネームを失敗させる

        let preview = BatchRenamePreview {
            rows: vec![
                BatchRenamePreviewRow {
                    path: p_a.clone(),
                    old_file_name: "a.zip".into(),
                    new_file_name: "b.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
                BatchRenamePreviewRow {
                    path: p_missing,
                    old_file_name: "b.zip".into(),
                    new_file_name: "a.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
            ],
            changed_count: 2,
            error_count: 0,
        };

        let outcome = apply_batch_rename(&preview, &cache_dir, &BookNameParser::default());
        assert!(outcome.renamed.is_empty());
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].0, "b.zip");
        // a.zip は退避された一時名ではなく元の名前・内容のまま残っていること
        assert!(p_a.exists());
        assert_eq!(std::fs::read(&p_a).unwrap(), b"content-a");
    }

    #[test]
    fn two_phase_rename_reports_stranded_temp_when_second_phase_rollback_fails() {
        let preview = BatchRenamePreview {
            rows: vec![
                BatchRenamePreviewRow {
                    path: PathBuf::from("dir/a.zip"),
                    old_file_name: "a.zip".into(),
                    new_file_name: "b.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
                BatchRenamePreviewRow {
                    path: PathBuf::from("dir/b.zip"),
                    old_file_name: "b.zip".into(),
                    new_file_name: "c.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
            ],
            changed_count: 2,
            error_count: 0,
        };

        let outcome = apply_batch_rename_with(&preview, |from, new_name| {
            let from_name = from
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if from_name.starts_with(".__mv_batch_") && new_name == "c.zip" {
                return Err("target locked".into());
            }
            if from_name.starts_with(".__mv_batch_")
                && new_name == "b.zip"
                && from_name.ends_with("_1.mvtmp")
            {
                return Err("original name occupied".into());
            }
            let mut item = book(new_name);
            item.path = PathBuf::from("dir").join(new_name);
            Ok(item)
        });

        assert_eq!(outcome.renamed.len(), 1);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.stranded.len(), 1);
        let stranded_name = outcome.stranded[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(stranded_name.starts_with(".__mv_batch_"));
        assert!(stranded_name.ends_with(".mvtmp"));
        assert!(outcome.failed[0].1.contains(&stranded_name));
    }

    #[test]
    fn swap_rename_preserves_distinct_redb_entries() {
        let dir = tempfile::tempdir().unwrap();
        let books_dir = dir.path().join("books");
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&books_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();

        let path_a = books_dir.join("a.zip");
        let path_b = books_dir.join("b.zip");
        std::fs::write(&path_a, b"archive-a").unwrap();
        std::fs::write(&path_b, b"archive-b-longer").unwrap();

        let meta_of = |p: &Path| {
            let m = std::fs::metadata(p).unwrap();
            let mt = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (m.len(), mt)
        };
        let (sz_a, mt_a) = meta_of(&path_a);
        let (sz_b, mt_b) = meta_of(&path_b);
        let key_a = LibraryManager::compute_thumbnail_key("a.zip", sz_a, mt_a);
        let key_b = LibraryManager::compute_thumbnail_key("b.zip", sz_b, mt_b);

        let folder_hash = LibraryManager::get_folder_hash(&books_dir);
        let db_path = LibraryManager::get_cache_file_by_hash(&cache_dir, &folder_hash);
        let store = manga_core::store::get_or_create_redb_store(&db_path).unwrap();
        store
            .put_many_with_dhashes(&[
                manga_core::store::ThumbnailBatchEntry {
                    key: key_a.clone(),
                    file_size: sz_a,
                    modified_time: mt_a,
                    page_count: 10,
                    media_type: 0,
                    data: vec![1, 2, 3],
                    dhash: Some(0xaaaa),
                },
                manga_core::store::ThumbnailBatchEntry {
                    key: key_b.clone(),
                    file_size: sz_b,
                    modified_time: mt_b,
                    page_count: 20,
                    media_type: 0,
                    data: vec![4, 5, 6],
                    dhash: Some(0xbbbb),
                },
            ])
            .unwrap();
        drop(store);

        let preview = BatchRenamePreview {
            rows: vec![
                BatchRenamePreviewRow {
                    path: path_a.clone(),
                    old_file_name: "a.zip".into(),
                    new_file_name: "b.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
                BatchRenamePreviewRow {
                    path: path_b.clone(),
                    old_file_name: "b.zip".into(),
                    new_file_name: "a.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
            ],
            changed_count: 2,
            error_count: 0,
        };

        let parser = BookNameParser::new(Vec::new());
        let outcome = apply_batch_rename(&preview, &cache_dir, &parser);
        assert!(outcome.failed.is_empty());
        assert!(outcome.stranded.is_empty());
        assert_eq!(outcome.renamed.len(), 2);

        let renamed_to_b = outcome
            .renamed
            .iter()
            .find(|(old, _)| old == &path_a)
            .map(|(_, item)| item)
            .unwrap();
        let renamed_to_a = outcome
            .renamed
            .iter()
            .find(|(old, _)| old == &path_b)
            .map(|(_, item)| item)
            .unwrap();
        assert_eq!(renamed_to_b.page_count, Some(10));
        assert_eq!(renamed_to_a.page_count, Some(20));

        let new_key_b = LibraryManager::compute_thumbnail_key("b.zip", sz_a, mt_a);
        let new_key_a = LibraryManager::compute_thumbnail_key("a.zip", sz_b, mt_b);
        let store = manga_core::store::get_existing_redb_store(&db_path).unwrap();
        assert_eq!(store.read_bytes(&new_key_b).unwrap(), vec![1, 2, 3]);
        assert_eq!(store.read_bytes(&new_key_a).unwrap(), vec![4, 5, 6]);
        let _ = manga_core::store::clear_cache_stores(&cache_dir);
    }

    #[test]
    fn preview_supports_clean_format_common_token_and_validation_error() {
        let books = vec![
            book("[作者A]  テスト　作品  [DL版].zip"),
            book("[作者A] 別の作品 [DL版].cbz"),
        ];
        // CleanFormat
        let clean = build_batch_rename_preview(
            &books,
            &books,
            BatchRenameMode::CleanFormat,
            &BatchRenameParams::default(),
        );
        assert_eq!(clean.error_count, 0);
        assert!(clean.rows[0].new_file_name.ends_with(".zip"));
        assert!(!clean.rows[0].new_file_name.contains("  "));

        // CommonToken（削除）
        let common = build_batch_rename_preview(
            &books,
            &books,
            BatchRenameMode::CommonToken,
            &BatchRenameParams {
                selected_common_token: Some("[DL版]".to_string()),
                common_token_replacement: String::new(),
                ..BatchRenameParams::default()
            },
        );
        assert_eq!(common.error_count, 0);
        assert_eq!(common.changed_count, 2);
        assert!(!common.rows[0].new_file_name.contains("[DL版]"));
        assert!(!common.rows[1].new_file_name.contains("[DL版]"));

        // 無効ファイル名バリデーション（予約名 CON）
        let single = vec![book("ok.zip")];
        let invalid = build_batch_rename_preview(
            &single,
            &single,
            BatchRenameMode::Replace,
            &BatchRenameParams {
                find: "ok".to_string(),
                replace: "CON".to_string(),
                ..BatchRenameParams::default()
            },
        );
        assert_eq!(invalid.error_count, 1);
        assert!(!invalid.can_submit());
    }

    #[test]
    fn three_way_cycle_rename_preserves_distinct_files_and_cache() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let cache_dir = dir.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();

        let p_a = dir.join("a.zip");
        let p_b = dir.join("b.zip");
        let p_c = dir.join("c.zip");
        std::fs::write(&p_a, b"1").unwrap();
        std::fs::write(&p_b, b"22").unwrap();
        std::fs::write(&p_c, b"333").unwrap();

        let preview = BatchRenamePreview {
            rows: vec![
                BatchRenamePreviewRow {
                    path: p_a.clone(),
                    old_file_name: "a.zip".into(),
                    new_file_name: "b.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
                BatchRenamePreviewRow {
                    path: p_b.clone(),
                    old_file_name: "b.zip".into(),
                    new_file_name: "c.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
                BatchRenamePreviewRow {
                    path: p_c.clone(),
                    old_file_name: "c.zip".into(),
                    new_file_name: "a.zip".into(),
                    extension: ".zip".into(),
                    changed: true,
                    error: None,
                },
            ],
            changed_count: 3,
            error_count: 0,
        };

        let outcome = apply_batch_rename(&preview, &cache_dir, &BookNameParser::default());
        assert!(outcome.failed.is_empty());
        assert!(outcome.stranded.is_empty());
        assert_eq!(outcome.renamed.len(), 3);
        assert_eq!(std::fs::read(&p_a).unwrap(), b"333");
        assert_eq!(std::fs::read(&p_b).unwrap(), b"1");
        assert_eq!(std::fs::read(&p_c).unwrap(), b"22");
    }
}
