use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use manga_core::{format_clean_book_base_name, BookNameParser, LibraryManager, MangaBookItem};

use crate::i18n;
use crate::shelf::dialogs::validate_and_build_new_filename;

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

/// ファイル名を `(base, ext)` に分割する
pub fn split_file_name(file_name: &str) -> (&str, &str) {
    match file_name.rfind('.') {
        Some(dot) if dot > 0 => (&file_name[..dot], &file_name[dot..]),
        _ => (file_name, ""),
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

fn normalize_token_key(token: &str) -> String {
    token
        .chars()
        .map(|c| match c {
            '［' => '[',
            '］' => ']',
            '（' => '(',
            '）' => ')',
            '\u{3000}' | '\t' => ' ',
            other => other,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn extract_bracket_tokens(base: &str) -> Vec<String> {
    let chars: Vec<(usize, char)> = base.char_indices().collect();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        let (start_byte, c) = chars[i];
        let close_pair = match c {
            '[' | '［' => Some(('[' , ']', '［', '］')),
            '(' | '（' => Some(('(', ')', '（', '）')),
            _ => None,
        };
        if let Some((o1, c1, o2, c2)) = close_pair {
            let mut depth = 1usize;
            let mut j = i + 1;
            while j < chars.len() {
                let (_, ch) = chars[j];
                if ch == o1 || ch == o2 {
                    depth += 1;
                } else if ch == c1 || ch == c2 {
                    depth -= 1;
                    if depth == 0 {
                        let (end_byte, end_ch) = chars[j];
                        let token = &base[start_byte..end_byte + end_ch.len_utf8()];
                        tokens.push(token.to_string());
                        break;
                    }
                }
                j += 1;
            }
            if depth == 0 {
                i = j + 1;
                continue;
            }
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
        let (start_byte, c) = chars[i];
        let close_pair = match c {
            '[' | '［' => Some(('[', ']', '［', '］')),
            '(' | '（' => Some(('(', ')', '（', '）')),
            _ => None,
        };
        if let Some((o1, c1, o2, c2)) = close_pair {
            let mut depth = 1usize;
            let mut j = i + 1;
            while j < chars.len() {
                let (_, ch) = chars[j];
                if ch == o1 || ch == o2 {
                    depth += 1;
                } else if ch == c1 || ch == c2 {
                    depth -= 1;
                    if depth == 0 {
                        let (end_byte, end_ch) = chars[j];
                        let end_excl = end_byte + end_ch.len_utf8();
                        let token = &base[start_byte..end_excl];
                        if normalize_token_key(token) == target_key {
                            out.push_str(&base[cursor..start_byte]);
                            out.push_str(replacement);
                            cursor = end_excl;
                            replaced_any = true;
                        }
                        break;
                    }
                }
                j += 1;
            }
            if depth == 0 {
                i = j + 1;
                continue;
            }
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
}

/// スワップ・チェーン変更に対応した 2 段階一括リネームを実行する。
/// プレビューでエラーが無く `changed == true` の項目のみを対象とする。
pub fn apply_batch_rename(
    preview: &BatchRenamePreview,
    cache_dir: &Path,
    parser: &BookNameParser,
) -> BatchRenameOutcome {
    let targets: Vec<&BatchRenamePreviewRow> = preview
        .rows
        .iter()
        .filter(|r| r.changed && r.error.is_none())
        .collect();

    if targets.is_empty() {
        return BatchRenameOutcome {
            renamed: Vec::new(),
            failed: Vec::new(),
        };
    }

    let mut renamed = Vec::new();
    let mut failed = Vec::new();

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
            match LibraryManager::rename_book_item(&row.path, &row.new_file_name, Some(cache_dir), parser) {
                Ok(item) => renamed.push((row.path.clone(), item)),
                Err(e) => failed.push((row.old_file_name.clone(), e.to_string())),
            }
        }
        return BatchRenameOutcome { renamed, failed };
    }

    // 2 段階目での衝突を避けるため、一旦すべてユニークな一時名に退避する
    struct StagedItem<'a> {
        row: &'a BatchRenamePreviewRow,
        temp_item: MangaBookItem,
    }

    let pid = std::process::id();
    let mut staged = Vec::with_capacity(targets.len());

    for (idx, row) in targets.into_iter().enumerate() {
        let seq = BATCH_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".__mv_batch_{pid}_{seq}_{idx}{}", row.extension);
        match LibraryManager::rename_book_item(&row.path, &tmp_name, Some(cache_dir), parser) {
            Ok(temp_item) => staged.push(StagedItem { row, temp_item }),
            Err(e) => {
                // 1 段階目で失敗した場合は退避済みのファイルを元名へ戻して中断し、
                // 残存ファイルと目標名の衝突連鎖を防ぐ
                for st in staged.into_iter().rev() {
                    let _ = LibraryManager::rename_book_item(
                        &st.temp_item.path,
                        &st.row.old_file_name,
                        Some(cache_dir),
                        parser,
                    );
                }
                failed.push((row.old_file_name.clone(), e.to_string()));
                return BatchRenameOutcome { renamed, failed };
            }
        }
    }

    for st in staged {
        match LibraryManager::rename_book_item(
            &st.temp_item.path,
            &st.row.new_file_name,
            Some(cache_dir),
            parser,
        ) {
            Ok(item) => renamed.push((st.row.path.clone(), item)),
            Err(e) => {
                // 最終名への変更に失敗した場合は可能な限り元名に戻す
                let _ = LibraryManager::rename_book_item(
                    &st.temp_item.path,
                    &st.row.old_file_name,
                    Some(cache_dir),
                    parser,
                );
                failed.push((st.row.old_file_name.clone(), e.to_string()));
            }
        }
    }

    BatchRenameOutcome { renamed, failed }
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
        let dir = std::env::temp_dir().join(format!(
            "mv_batch_rename_test_{}_{}",
            std::process::id(),
            BATCH_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_phase_rename_rolls_back_staged_files_when_first_phase_fails() {
        let dir = std::env::temp_dir().join(format!(
            "mv_batch_rollback_test_{}_{}",
            std::process::id(),
            BATCH_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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

        let _ = std::fs::remove_dir_all(&dir);
    }
}
