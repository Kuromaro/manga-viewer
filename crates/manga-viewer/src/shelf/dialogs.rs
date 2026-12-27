use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{
    format_clean_book_base_name, validate_file_name, CategorizedKeyword, KeywordCategory,
    MangaBookItem,
};

use crate::i18n;
use crate::shelf::batch_rename::{
    build_batch_rename_preview, BatchRenameMode, BatchRenameParams,
};
use crate::ui::components::{format_thousands, ui_button, ButtonVariant};
use crate::ui::icon::{icon, IconName};
use crate::ui::modal::{
    focus_ring_wrap, modal_shell, modal_shell_with_card_mouse_down, ConfirmButton,
    ConfirmKeyResult, ConfirmModalState, ModalShellProps,
};
use crate::ui::scrollbar::{
    render_vertical_scrollbar, ScrollbarMetrics, ScrollbarProps, COMPACT_TRACK_PAD_Y_PX,
};
use crate::ui::text_input::TextInput;
use crate::ui::theme::ThemeTokens;

/// 長いファイルパスを読みやすく中略する（`bookUtils.ts` `formatSmartPath` 準拠）
pub fn format_smart_path(path_str: &str, max_len: usize) -> String {
    if path_str.is_empty() || path_str.chars().count() <= max_len {
        return path_str.to_string();
    }

    let is_windows = path_str.contains('\\');
    let sep = if is_windows { '\\' } else { '/' };
    let parts: Vec<&str> = path_str
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();

    if parts.len() <= 2 {
        return path_str.to_string();
    }

    let root = if is_windows && path_str.starts_with(r"\\") {
        format!(r"\\{}\", parts[0])
    } else if is_windows && path_str.contains(':') {
        if parts[0].contains(':') {
            format!("{}\\", parts[0])
        } else {
            format!("{}:\\", parts[0])
        }
    } else if path_str.starts_with('/') {
        "/".to_string()
    } else {
        format!("{}{}", parts[0], sep)
    };

    let mut tail_parts: Vec<&str> = Vec::new();
    let mut current_len = root.chars().count() + 4;

    for i in (1..parts.len()).rev() {
        let part = parts[i];
        let part_len = part.chars().count() + 1;
        if tail_parts.is_empty() || current_len + part_len <= max_len {
            tail_parts.insert(0, part);
            current_len += part_len;
        } else {
            break;
        }
    }

    format!("{}...{}{}", root, sep, tail_parts.join(&sep.to_string()))
}

/// 括弧補完種別
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RenameBracketType {
    Square,
    Round,
}

/// リネーム入力中のカーソル位置括弧コンテキスト（バイトインデックス基準）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveBracketContext {
    pub bracket_type: RenameBracketType,
    pub open_byte_index: usize,
    pub replace_end_byte_index: usize,
    pub query: String,
}

/// リネーム欄の文字列とカーソルバイト位置から編集中括弧コンテキストを検出する
pub fn detect_active_bracket_context(text: &str, cursor_byte: usize) -> Option<ActiveBracketContext> {
    if text.is_empty() || cursor_byte == 0 || cursor_byte > text.len() || !text.is_char_boundary(cursor_byte) {
        return None;
    }

    let mut active_type: Option<RenameBracketType> = None;
    let mut active_open_byte = 0usize;
    let mut depth = 0usize;

    for (byte_idx, ch) in text[..cursor_byte].char_indices() {
        match active_type {
            None => {
                if matches!(ch, '[' | '［') {
                    active_type = Some(RenameBracketType::Square);
                    active_open_byte = byte_idx;
                    depth = 1;
                } else if matches!(ch, '(' | '（') {
                    active_type = Some(RenameBracketType::Round);
                    active_open_byte = byte_idx;
                    depth = 1;
                }
            }
            Some(RenameBracketType::Square) => {
                if matches!(ch, '[' | '［') {
                    depth += 1;
                } else if matches!(ch, ']' | '］') {
                    depth -= 1;
                    if depth == 0 {
                        active_type = None;
                    }
                }
            }
            Some(RenameBracketType::Round) => {
                if matches!(ch, '(' | '（') {
                    depth += 1;
                } else if matches!(ch, ')' | '）') {
                    depth -= 1;
                    if depth == 0 {
                        active_type = None;
                    }
                } else if matches!(ch, '[' | '［') {
                    active_type = Some(RenameBracketType::Square);
                    active_open_byte = byte_idx;
                    depth = 1;
                }
            }
        }
    }

    let bracket_type = active_type?;
    let open_ch_len = text[active_open_byte..].chars().next()?.len_utf8();
    let query = text[(active_open_byte + open_ch_len)..cursor_byte].to_string();

    let mut replace_end = cursor_byte;
    let mut scan_depth = depth;
    for (rel_idx, ch) in text[cursor_byte..].char_indices() {
        let abs_idx = cursor_byte + rel_idx;
        match bracket_type {
            RenameBracketType::Square => {
                if matches!(ch, '[' | '［') {
                    break;
                } else if matches!(ch, ']' | '］') {
                    scan_depth -= 1;
                    if scan_depth == 0 {
                        replace_end = abs_idx + ch.len_utf8();
                        break;
                    }
                }
            }
            RenameBracketType::Round => {
                if matches!(ch, '(' | '（' | '[' | '［') {
                    break;
                } else if matches!(ch, ')' | '）') {
                    scan_depth -= 1;
                    if scan_depth == 0 {
                        replace_end = abs_idx + ch.len_utf8();
                        break;
                    }
                }
            }
        }
    }

    Some(ActiveBracketContext {
        bracket_type,
        open_byte_index: active_open_byte,
        replace_end_byte_index: replace_end,
        query,
    })
}

/// リネーム括弧補完候補アイテム（`BookRenameModal.svelte` 準拠）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameSuggestionItem {
    pub value: String,
    pub formatted: String,
    pub bracket_type: RenameBracketType,
    pub category: KeywordCategory,
    pub count: usize,
}

/// 本棚内の既存書籍からリネーム括弧補完候補（カテゴリ・出現冊数付き）を収集する
pub fn collect_rename_suggestion_items(
    books: &[MangaBookItem],
    exclude_file_name: &str,
) -> Vec<RenameSuggestionItem> {
    let mut map: HashMap<(RenameBracketType, String), (String, KeywordCategory, usize)> =
        HashMap::new();

    for book in books {
        if !exclude_file_name.is_empty() && book.file_name.eq_ignore_ascii_case(exclude_file_name)
        {
            continue;
        }
        let base = match book.file_name.rfind('.') {
            Some(dot) if dot > 0 => &book.file_name[..dot],
            _ => book.file_name.as_str(),
        };
        let normalized: String = base
            .chars()
            .map(|c| match c {
                '［' => '[',
                '］' => ']',
                '（' => '(',
                '）' => ')',
                other => other,
            })
            .collect();

        let chars: Vec<char> = normalized.chars().collect();
        let mut i = 0usize;
        let mut seen_non_ws = false;
        while i < chars.len() {
            let c = chars[i];
            if c.is_whitespace() {
                i += 1;
                continue;
            }
            if c == '[' || c == '(' {
                let close = if c == '[' { ']' } else { ')' };
                let is_leading = !seen_non_ws;
                let mut depth = 1usize;
                let mut j = i + 1;
                while j < chars.len() {
                    if chars[j] == c {
                        depth += 1;
                    } else if chars[j] == close {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                if j < chars.len() && depth == 0 {
                    let raw_inner: String = chars[(i + 1)..j].iter().collect();
                    let cleaned = raw_inner
                        .replace(['\u{3000}', '\t'], " ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !cleaned.is_empty() {
                        let (btype, cat) = if c == '[' {
                            let cat = if cleaned.contains('(') && cleaned.contains(')') {
                                KeywordCategory::Circle
                            } else {
                                KeywordCategory::Author
                            };
                            (RenameBracketType::Square, cat)
                        } else {
                            let cat = if is_leading {
                                KeywordCategory::Classification
                            } else {
                                KeywordCategory::Tag
                            };
                            (RenameBracketType::Round, cat)
                        };
                        let key = (btype, cleaned.to_lowercase());
                        map.entry(key)
                            .and_modify(|(_, existing_cat, cnt)| {
                                *cnt += 1;
                                if cat == KeywordCategory::Classification {
                                    *existing_cat = KeywordCategory::Classification;
                                }
                            })
                            .or_insert((cleaned, cat, 1));
                    }
                    seen_non_ws = true;
                    i = j + 1;
                    continue;
                }
            }
            seen_non_ws = true;
            i += 1;
        }
    }

    let mut items: Vec<RenameSuggestionItem> = map
        .into_iter()
        .map(|((btype, _), (value, category, count))| {
            let formatted = match btype {
                RenameBracketType::Square => format!("[{}]", value),
                RenameBracketType::Round => format!("({})", value),
            };
            RenameSuggestionItem {
                value,
                formatted,
                bracket_type: btype,
                category,
                count,
            }
        })
        .collect();

    items.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    items
}

/// 編集中括弧コンテキストに応じてサジェスト候補（`[...]` / `(...)`）を絞り込む
pub fn filter_bracket_suggestions(
    suggestions: &[RenameSuggestionItem],
    ctx: &ActiveBracketContext,
    limit: usize,
) -> Vec<RenameSuggestionItem> {
    if limit == 0 {
        return Vec::new();
    }
    let query_norm = ctx
        .query
        .replace(['\u{3000}', '\t'], " ")
        .trim()
        .to_lowercase();

    let mut prefix_matches = Vec::new();
    let mut partial_matches = Vec::new();

    for item in suggestions {
        if item.bracket_type != ctx.bracket_type {
            continue;
        }
        if query_norm.is_empty() {
            prefix_matches.push(item.clone());
        } else {
            let lower = item.value.to_lowercase();
            if lower.starts_with(&query_norm) {
                prefix_matches.push(item.clone());
            } else if lower.contains(&query_norm) {
                partial_matches.push(item.clone());
            }
        }
    }

    prefix_matches.extend(partial_matches);
    prefix_matches.truncate(limit);
    prefix_matches
}

/// サジェストトークンを括弧コンテキストへ適用した `(更新後テキスト, 次カーソルバイト位置)` を返す
pub fn apply_bracket_suggestion(
    text: &str,
    ctx: &ActiveBracketContext,
    suggestion_token: &str,
) -> (String, usize) {
    if ctx.open_byte_index > ctx.replace_end_byte_index
        || ctx.replace_end_byte_index > text.len()
        || !text.is_char_boundary(ctx.open_byte_index)
        || !text.is_char_boundary(ctx.replace_end_byte_index)
    {
        return (text.to_string(), text.len());
    }
    let before = &text[..ctx.open_byte_index];
    let after = &text[ctx.replace_end_byte_index..];
    let needs_space_after = !after.is_empty() && !after.starts_with(char::is_whitespace);
    let inserted = if needs_space_after {
        format!("{} ", suggestion_token)
    } else {
        suggestion_token.to_string()
    };
    let next_cursor = before.len() + inserted.len();
    let next_text = format!("{}{}{}", before, inserted, after);
    (next_text, next_cursor)
}

/// リネームモーダルのキーボードフォーカス対象
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameFocus {
    Input,
    CleanButton,
    CancelButton,
    ConfirmButton,
}

/// リネームモーダルのボタンフォーカス時のキー処理（単体テスト容易性のため純粋関数として分離）
fn handle_rename_button_key(
    focused: &mut RenameFocus,
    key: &str,
    shift: bool,
    has_cmd_mod: bool,
    can_clean: bool,
    can_submit: bool,
) -> (bool, bool, Option<RenameAction>) {
    if has_cmd_mod {
        return (false, false, None);
    }
    let move_focus = |cur_focus: &mut RenameFocus, delta: isize| {
        let items = RenameModalState::focusable_items(can_clean, can_submit);
        let cur = items
            .iter()
            .position(|&it| it == *cur_focus)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(items.len() as isize) as usize;
        *cur_focus = items[next];
        items[next]
    };
    match key {
        "escape" => (false, false, Some(RenameAction::Cancel)),
        "tab" => {
            let next = move_focus(focused, if shift { -1 } else { 1 });
            (true, next == RenameFocus::Input, None)
        }
        "right" | "down" => {
            let next = move_focus(focused, 1);
            (true, next == RenameFocus::Input, None)
        }
        "left" | "up" => {
            let next = move_focus(focused, -1);
            (true, next == RenameFocus::Input, None)
        }
        "enter" | "space" => {
            let action = match *focused {
                RenameFocus::Input => None,
                RenameFocus::CleanButton if can_clean => Some(RenameAction::CleanFormat),
                RenameFocus::CancelButton => Some(RenameAction::Cancel),
                RenameFocus::ConfirmButton if can_submit => Some(RenameAction::Confirm),
                _ => None,
            };
            (false, false, action)
        }
        _ => (false, false, None),
    }
}

/// カスタムリネームモーダルの状態
pub struct RenameModalState {
    pub book_path: PathBuf,
    pub original_base: String,
    pub extension: String,
    pub input: Entity<TextInput>,
    pub suggestions: Vec<RenameSuggestionItem>,
    pub existing_lower_names: HashSet<String>,
    pub error_message: Option<String>,
    pub suggestions_dismissed: bool,
    pub suppress_next_changed: bool,
    pub selected_suggestion_idx: usize,
    pub focused: RenameFocus,
}

impl RenameModalState {
    /// 現在の入力文字列から `(can_clean, can_submit, effective_error)` を計算する
    pub fn evaluate_input(&self, current_base: &str) -> (bool, bool, Option<String>) {
        let cleaned_preview = format_clean_book_base_name(current_base);
        let can_clean = !cleaned_preview.is_empty() && cleaned_preview != current_base;

        let live_err =
            if let Err(err) = validate_and_build_new_filename(current_base, &self.extension) {
                Some(err)
            } else {
                let candidate_full =
                    format!("{}{}", current_base.trim(), self.extension).to_lowercase();
                if self.existing_lower_names.contains(&candidate_full) {
                    Some(i18n::t().shelf_duplicate_name_error.to_string())
                } else {
                    None
                }
            };
        let effective_error = live_err.or_else(|| self.error_message.clone());
        let can_submit = effective_error.is_none() && !current_base.trim().is_empty();
        (can_clean, can_submit, effective_error)
    }

    pub fn focusable_items(can_clean: bool, can_submit: bool) -> Vec<RenameFocus> {
        let mut items = vec![RenameFocus::Input];
        if can_clean {
            items.push(RenameFocus::CleanButton);
        }
        items.push(RenameFocus::CancelButton);
        if can_submit {
            items.push(RenameFocus::ConfirmButton);
        }
        items
    }

    pub fn move_focus(&mut self, delta: isize, can_clean: bool, can_submit: bool) -> RenameFocus {
        let items = Self::focusable_items(can_clean, can_submit);
        let cur = items
            .iter()
            .position(|&it| it == self.focused)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(items.len() as isize) as usize;
        self.focused = items[next];
        self.focused
    }

    /// ボタンフォーカス時のキー入力を処理し、`(再描画要否, 入力欄へフォーカス復帰するか, 実行アクション)` を返す
    pub fn handle_key_on_button(
        &mut self,
        key: &str,
        shift: bool,
        has_cmd_mod: bool,
        can_clean: bool,
        can_submit: bool,
    ) -> (bool, bool, Option<RenameAction>) {
        handle_rename_button_key(
            &mut self.focused,
            key,
            shift,
            has_cmd_mod,
            can_clean,
            can_submit,
        )
    }

    /// 現在のカーソル位置で表示すべきインライン括弧補完候補を返す
    pub fn active_suggestions(
        &self,
        cx: &App,
    ) -> Option<(ActiveBracketContext, Vec<RenameSuggestionItem>)> {
        if self.suggestions_dismissed {
            return None;
        }
        let ti = self.input.read(cx);
        if ti.has_selection() {
            return None;
        }
        let ctx = detect_active_bracket_context(ti.text(), ti.cursor_offset())?;
        let list = filter_bracket_suggestions(&self.suggestions, &ctx, 8);
        if list.is_empty() {
            None
        } else {
            Some((ctx, list))
        }
    }
}

/// 外部 D&D 追加モーダルのキーボードフォーカス対象
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropImportFocus {
    OverwriteRadio,
    SkipRadio,
    MoveButton,
    CopyButton,
    OpenButton,
    CancelButton,
}

/// 外部 D&D 追加モーダルの状態
#[derive(Clone)]
pub struct DropImportModalState {
    pub dropped_files: Vec<PathBuf>,
    pub target_folder: Option<PathBuf>,
    pub conflicts: Vec<String>,
    pub overwrite: bool,
    pub focused: DropImportFocus,
}

impl DropImportModalState {
    pub fn all_skipped(&self) -> bool {
        if self.target_folder.is_none() || self.conflicts.is_empty() || self.overwrite {
            return false;
        }
        let conflict_set: HashSet<String> = self.conflicts.iter().map(|s| s.to_lowercase()).collect();
        self.dropped_files.iter().all(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| conflict_set.contains(&n.to_lowercase()))
        })
    }

    pub fn default_focus(has_folder: bool, all_skipped: bool) -> DropImportFocus {
        if has_folder {
            if all_skipped {
                DropImportFocus::CancelButton
            } else {
                DropImportFocus::MoveButton
            }
        } else {
            DropImportFocus::OpenButton
        }
    }

    pub fn focusable_items(&self) -> Vec<DropImportFocus> {
        let mut items = Vec::new();
        let has_folder = self.target_folder.is_some();
        let all_skipped = self.all_skipped();

        if has_folder && !self.conflicts.is_empty() {
            items.push(DropImportFocus::OverwriteRadio);
            items.push(DropImportFocus::SkipRadio);
        }
        if has_folder {
            if !all_skipped {
                items.push(DropImportFocus::MoveButton);
                items.push(DropImportFocus::CopyButton);
            }
        } else {
            items.push(DropImportFocus::OpenButton);
        }
        items.push(DropImportFocus::CancelButton);
        items
    }

    pub fn normalize_focus(&mut self) {
        let items = self.focusable_items();
        if !items.contains(&self.focused) {
            self.focused = Self::default_focus(self.target_folder.is_some(), self.all_skipped());
        }
    }

    pub fn move_focus(&mut self, delta: isize) {
        let items = self.focusable_items();
        if items.is_empty() {
            return;
        }
        let cur = items
            .iter()
            .position(|&it| it == self.focused)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(items.len() as isize) as usize;
        self.focused = items[next];
    }

    /// キー入力を処理し、実行すべきアクション（またはフォーカス変更）を返す
    pub fn handle_key(
        &mut self,
        key: &str,
        shift: bool,
        has_cmd_mod: bool,
    ) -> (bool, Option<DropImportAction>) {
        if has_cmd_mod {
            return (false, None);
        }
        match key {
            "escape" => (false, Some(DropImportAction::Cancel)),
            "tab" => {
                self.move_focus(if shift { -1 } else { 1 });
                (true, None)
            }
            "right" | "down" => {
                self.move_focus(1);
                (true, None)
            }
            "left" | "up" => {
                self.move_focus(-1);
                (true, None)
            }
            "enter" | "space" => {
                let action = match self.focused {
                    DropImportFocus::OverwriteRadio => Some(DropImportAction::ToggleOverwrite(true)),
                    DropImportFocus::SkipRadio => Some(DropImportAction::ToggleOverwrite(false)),
                    DropImportFocus::MoveButton => {
                        if self.all_skipped() {
                            None
                        } else {
                            Some(DropImportAction::MoveToFolder)
                        }
                    }
                    DropImportFocus::CopyButton => {
                        if self.all_skipped() {
                            None
                        } else {
                            Some(DropImportAction::CopyToFolder)
                        }
                    }
                    DropImportFocus::OpenButton => Some(DropImportAction::OpenFirstDirectly),
                    DropImportFocus::CancelButton => Some(DropImportAction::Cancel),
                };
                (false, action)
            }
            _ => (false, None),
        }
    }
}

/// 重複チェック前サムネイル生成モーダルのキーボードフォーカス対象
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicatePreGenFocus {
    Cancel,
    Start,
}

/// 重複チェック前サムネイル生成プログレスモーダルの状態
#[derive(Clone)]
pub struct DuplicatePreGenModalState {
    pub total_books: usize,
    pub pending_count: usize,
    pub processed_count: usize,
    pub failed_count: usize,
    pub is_generating: bool,
    pub is_cancelling: bool,
    pub focused_button: DuplicatePreGenFocus,
}

impl DuplicatePreGenModalState {
    pub fn toggle_focus(&mut self) {
        self.focused_button = match self.focused_button {
            DuplicatePreGenFocus::Cancel => DuplicatePreGenFocus::Start,
            DuplicatePreGenFocus::Start => DuplicatePreGenFocus::Cancel,
        };
    }

    pub fn handle_key(
        &mut self,
        key: &str,
        has_cmd_mod: bool,
    ) -> (bool, Option<DuplicatePreGenAction>) {
        if has_cmd_mod {
            return (false, None);
        }
        if self.is_generating {
            return match key {
                "escape" | "enter" | "space" if !self.is_cancelling => {
                    (false, Some(DuplicatePreGenAction::CancelGeneration))
                }
                _ => (false, None),
            };
        }
        match key {
            "escape" => (false, Some(DuplicatePreGenAction::Close)),
            "left" | "right" | "tab" => {
                self.toggle_focus();
                (true, None)
            }
            "enter" | "space" => {
                let action = match self.focused_button {
                    DuplicatePreGenFocus::Cancel => DuplicatePreGenAction::Close,
                    DuplicatePreGenFocus::Start => DuplicatePreGenAction::StartGeneration,
                };
                (false, Some(action))
            }
            _ => (false, None),
        }
    }
}

/// 右クリックコンテキストメニューの状態
#[derive(Clone)]
pub struct BookContextMenuState {
    pub book: MangaBookItem,
    pub position: Point<Pixels>,
    pub keywords: Vec<CategorizedKeyword>,
    pub submenu_open: bool,
    pub multi_selected_count: usize,
}

/// 一括リネームモーダルの状態
pub struct BatchRenameModalState {
    pub selected_books: Vec<MangaBookItem>,
    pub mode: BatchRenameMode,
    pub find_input: Entity<TextInput>,
    pub replace_input: Entity<TextInput>,
    pub prefix_input: Entity<TextInput>,
    pub suffix_input: Entity<TextInput>,
    pub common_tokens: Vec<String>,
    pub selected_common_token_idx: Option<usize>,
    pub common_replace_input: Entity<TextInput>,
    pub cached_preview: Option<crate::shelf::batch_rename::BatchRenamePreview>,
}

impl BatchRenameModalState {
    pub fn params(&self, cx: &App) -> BatchRenameParams {
        BatchRenameParams {
            find: self.find_input.read(cx).text().to_string(),
            replace: self.replace_input.read(cx).text().to_string(),
            prefix: self.prefix_input.read(cx).text().to_string(),
            suffix: self.suffix_input.read(cx).text().to_string(),
            selected_common_token: self
                .selected_common_token_idx
                .and_then(|idx| self.common_tokens.get(idx).cloned()),
            common_token_replacement: self.common_replace_input.read(cx).text().to_string(),
        }
    }

    pub fn recompute_preview(&mut self, all_books: &[MangaBookItem], cx: &App) {
        let params = self.params(cx);
        self.cached_preview = Some(build_batch_rename_preview(
            &self.selected_books,
            all_books,
            self.mode,
            &params,
        ));
    }
}

pub enum BatchRenameAction {
    SwitchMode(BatchRenameMode),
    SelectCommonToken(usize),
    Confirm,
    Cancel,
}

/// 削除確認モーダル（1件・複数件共通）の状態
pub struct DeleteConfirmModalState {
    pub books: Vec<MangaBookItem>,
    pub focused_button: ConfirmButton,
}

impl DeleteConfirmModalState {
    pub fn new(books: Vec<MangaBookItem>) -> Self {
        Self {
            books,
            focused_button: ConfirmModalState::default_focus(true),
        }
    }

    pub fn handle_key(&mut self, key: &str, has_cmd_mod: bool) -> ConfirmKeyResult {
        if has_cmd_mod {
            return ConfirmKeyResult::Ignored;
        }
        match key {
            "escape" => ConfirmKeyResult::Cancel,
            "left" | "right" | "tab" => {
                self.focused_button = match self.focused_button {
                    ConfirmButton::Cancel => ConfirmButton::Confirm,
                    ConfirmButton::Confirm => ConfirmButton::Cancel,
                };
                ConfirmKeyResult::FocusChanged
            }
            "enter" | "space" => match self.focused_button {
                ConfirmButton::Cancel => ConfirmKeyResult::Cancel,
                ConfirmButton::Confirm => ConfirmKeyResult::Confirm,
            },
            _ => ConfirmKeyResult::Ignored,
        }
    }
}

pub enum DeleteConfirmAction {
    Confirm,
    Cancel,
}

pub enum RenameAction {
    Confirm,
    Cancel,
    CleanFormat,
    DismissSuggestions,
    HoverSuggestion(usize),
    ApplyBracketSuggestion(ActiveBracketContext, String),
}

pub enum DropImportAction {
    ToggleOverwrite(bool),
    MoveToFolder,
    CopyToFolder,
    OpenFirstDirectly,
    Cancel,
}

pub enum DuplicatePreGenAction {
    StartGeneration,
    CancelGeneration,
    Close,
}

pub enum ContextMenuAction {
    OpenBook(PathBuf),
    RenameBook(MangaBookItem),
    BatchRename,
    BatchDelete,
    ClearSelection,
    RevealInExplorer(PathBuf),
    DeleteBook(MangaBookItem),
    SearchKeyword { keyword: String, append_and: bool },
    HoverMainItem(bool),
    Dismiss,
}

type ScrollbarHoverCallback = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type ScrollbarMouseDownCallback =
    Rc<dyn Fn(&MouseDownEvent, f32, ScrollbarMetrics, &mut Window, &mut App)>;

/// ダイアログ・メニュー内リストのオーバーレイスクロールバー描画情報
pub struct PopupScrollbarArg {
    pub handle: ScrollHandle,
    pub metrics: Option<ScrollbarMetrics>,
    pub track_origin_y: f32,
    pub is_hovered: bool,
    pub is_dragging: bool,
    pub on_hover: ScrollbarHoverCallback,
    pub on_mouse_down: ScrollbarMouseDownCallback,
}

fn attach_popup_scrollbar(
    el: Div,
    id: &'static str,
    sb: &PopupScrollbarArg,
    theme: ThemeTokens,
) -> Div {
    let origin_y = sb.track_origin_y;
    let is_hovered = sb.is_hovered;
    let is_dragging = sb.is_dragging;
    let on_hover = sb.on_hover.clone();
    let on_mouse_down = sb.on_mouse_down.clone();
    el.when_some(sb.metrics, move |el, metrics| {
        el.child(render_vertical_scrollbar(
            id,
            ScrollbarProps {
                metrics,
                track_pad_y: COMPACT_TRACK_PAD_Y_PX,
                is_hovered,
                is_dragging,
                theme,
            },
            move |hovered, window, cx| on_hover(hovered, window, cx),
            move |ev, window, cx| on_mouse_down(ev, origin_y, metrics, window, cx),
        ))
    })
}

pub fn render_delete_confirm_modal(
    state: &DeleteConfirmModalState,
    scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    on_action: impl Fn(DeleteConfirmAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let s = i18n::t();
    let count = state.books.len();
    let is_single = count == 1;

    let cb_close = on_action.clone();
    let cb_cancel = on_action.clone();
    let cb_confirm = on_action;

    let title = if is_single {
        s.shelf_delete_title
    } else {
        s.shelf_batch_delete_title
    };
    let desc = if is_single {
        s.shelf_delete_confirm_single_desc.to_string()
    } else {
        i18n::fmt_delete_confirm_batch_desc(count)
    };

    const MAX_DELETE_DISPLAY_ROWS: usize = 200;
    let remaining_delete_rows = count.saturating_sub(MAX_DELETE_DISPLAY_ROWS);
    let mut target_rows: Vec<AnyElement> = state
        .books
        .iter()
        .take(MAX_DELETE_DISPLAY_ROWS)
        .enumerate()
        .map(|(idx, book)| {
            div()
                .id(("delete-target-row", idx))
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(px(17.))
                        .text_color(theme.text)
                        .child(book.file_name.clone()),
                )
                .into_any_element()
        })
        .collect();
    if remaining_delete_rows > 0 {
        target_rows.push(
            div()
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .text_xs()
                .text_color(theme.text_muted)
                .child(format!("... (+{})", remaining_delete_rows))
                .into_any_element(),
        );
    }

    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .text_sm()
                .line_height(px(20.))
                .text_color(theme.text_secondary)
                .child(desc),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_secondary)
                                .child(s.shelf_delete_target_header),
                        )
                        .when(!is_single, |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(i18n::fmt_ctx_selected_count(count)),
                            )
                        }),
                )
                .child(
                    attach_popup_scrollbar(
                        div()
                            .relative()
                            .w_full()
                            .rounded(px(8.))
                            .bg(theme.bg_tertiary)
                            .border_1()
                            .border_color(theme.border)
                            .p(px(6.))
                            .child(
                                div()
                                    .id("delete-targets-scroll")
                                    .track_scroll(&scrollbar.handle)
                                    .max_h(px(260.))
                                    .overflow_y_scroll()
                                    .when(scrollbar.metrics.is_some(), |el| el.pr(px(14.)))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .children(target_rows),
                            ),
                        "delete-targets-scrollbar",
                        &scrollbar,
                        theme,
                    ),
                ),
        )
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(focus_ring_wrap(
            state.focused_button == ConfirmButton::Cancel,
            theme,
            ui_button(
                "confirm-cancel-btn",
                s.cancel,
                None,
                ButtonVariant::Secondary,
                false,
                theme,
                move |_, w, cx| cb_cancel(DeleteConfirmAction::Cancel, w, cx),
            ),
        ))
        .child(focus_ring_wrap(
            state.focused_button == ConfirmButton::Confirm,
            theme,
            ui_button(
                "confirm-ok-btn",
                s.shelf_delete_confirm,
                Some(IconName::Trash),
                ButtonVariant::Danger,
                false,
                theme,
                move |_, w, cx| cb_confirm(DeleteConfirmAction::Confirm, w, cx),
            ),
        ))
        .into_any_element();

    modal_shell(
        ModalShellProps {
            id: "delete-confirm-modal".into(),
            width: px(540.),
            title: title.into(),
            title_icon: IconName::AlertTriangle,
            spin_icon: false,
            icon_color: Hsla::from(theme.danger),
            close_enabled: true,
            theme,
        },
        move |w, cx| cb_close(DeleteConfirmAction::Cancel, w, cx),
        body,
        Some(footer),
    )
}

fn select_batch_preview_display_rows(
    rows: &[crate::shelf::batch_rename::BatchRenamePreviewRow],
    max_rows: usize,
) -> (Vec<&crate::shelf::batch_rename::BatchRenamePreviewRow>, usize) {
    let remaining = rows.len().saturating_sub(max_rows);
    let display_rows = if remaining > 0 {
        rows.iter()
            .filter(|r| r.error.is_some())
            .chain(rows.iter().filter(|r| r.error.is_none()))
            .take(max_rows)
            .collect()
    } else {
        rows.iter().collect()
    };
    (display_rows, remaining)
}

pub fn render_batch_rename_modal(
    state: &BatchRenameModalState,
    all_books: &[MangaBookItem],
    scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    cx: &App,
    on_action: impl Fn(BatchRenameAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let fallback_preview;
    let preview = match state.cached_preview.as_ref() {
        Some(p) => p,
        None => {
            let params = state.params(cx);
            fallback_preview =
                build_batch_rename_preview(&state.selected_books, all_books, state.mode, &params);
            &fallback_preview
        }
    };
    let can_submit = preview.can_submit();
    let s = i18n::t();

    let cb_close = on_action.clone();
    let cb_cancel = on_action.clone();
    let cb_confirm = on_action.clone();

    let modes = [
        (BatchRenameMode::Replace, s.shelf_batch_rename_mode_replace),
        (BatchRenameMode::Affix, s.shelf_batch_rename_mode_affix),
        (BatchRenameMode::CleanFormat, s.shelf_batch_rename_mode_clean),
        (BatchRenameMode::CommonToken, s.shelf_batch_rename_mode_common),
    ];

    let mode_tabs = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .p(px(4.))
        .rounded(px(8.))
        .bg(theme.bg_tertiary)
        .border_1()
        .border_color(theme.border)
        .children(modes.into_iter().enumerate().map(|(idx, (mode, label))| {
            let active = state.mode == mode;
            let cb = on_action.clone();
            div()
                .id(("batch-rename-tab", idx))
                .flex_1()
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .text_xs()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme.text
                } else {
                    theme.text_secondary
                })
                .bg(if active {
                    Hsla::from(theme.surface_elevated)
                } else {
                    gpui::transparent_black()
                })
                .when(active, |el| el.border_1().border_color(theme.border_hover))
                .cursor_pointer()
                .hover(|st| {
                    st.bg(if active {
                        theme.surface_elevated
                    } else {
                        theme.surface_hover
                    })
                })
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                    cx.stop_propagation();
                    cb(BatchRenameAction::SwitchMode(mode), w, cx);
                })
                .child(label)
        }));

    let controls = match state.mode {
        BatchRenameMode::Replace => div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_find_label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(state.find_input.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_replace_label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(state.replace_input.clone()),
                    ),
            )
            .into_any_element(),
        BatchRenameMode::Affix => div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_prefix_label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(state.prefix_input.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_suffix_label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(state.suffix_input.clone()),
                    ),
            )
            .into_any_element(),
        BatchRenameMode::CleanFormat => div()
            .p(px(10.))
            .rounded(px(6.))
            .bg(theme.bg_tertiary)
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.text_secondary)
            .child(s.shelf_batch_rename_clean_desc)
            .into_any_element(),
        BatchRenameMode::CommonToken => {
            if state.common_tokens.is_empty() {
                div()
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(theme.bg_tertiary)
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(s.shelf_batch_rename_common_empty)
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_common_label),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .children(state.common_tokens.iter().enumerate().map(|(i, tok)| {
                                let selected = state.selected_common_token_idx == Some(i);
                                let cb = on_action.clone();
                                div()
                                    .id(("batch-common-tok", i))
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .text_xs()
                                    .bg(if selected {
                                        theme.accent_subtle
                                    } else {
                                        Hsla::from(theme.bg_tertiary)
                                    })
                                    .border_1()
                                    .border_color(if selected {
                                        theme.accent
                                    } else {
                                        theme.border
                                    })
                                    .text_color(if selected {
                                        theme.text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                        cx.stop_propagation();
                                        cb(BatchRenameAction::SelectCommonToken(i), w, cx);
                                    })
                                    .child(tok.clone())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(s.shelf_batch_rename_common_replace_label),
                            )
                            .child(
                                div()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .child(state.common_replace_input.clone()),
                            ),
                    )
                    .into_any_element()
            }
        }
    };

    let preview_section = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_secondary)
                        .child(s.shelf_batch_rename_preview_title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if preview.error_count > 0 {
                            theme.danger
                        } else {
                            theme.text_muted
                        })
                        .child(i18n::fmt_batch_rename_summary(
                            preview.changed_count,
                            preview.error_count,
                        )),
                ),
        )
        .child(
            attach_popup_scrollbar(
                div()
                    .relative()
                    .w_full()
                    .rounded(px(8.))
                    .bg(theme.bg_tertiary)
                    .border_1()
                    .border_color(theme.border)
                    .p(px(6.))
                    .child(
                        div()
                            .id("batch-rename-preview-scroll")
                            .track_scroll(&scrollbar.handle)
                            .max_h(px(210.))
                            .overflow_y_scroll()
                            .when(scrollbar.metrics.is_some(), |el| el.pr(px(14.)))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .children({
                                const MAX_PREVIEW_DISPLAY_ROWS: usize = 200;
                                // 上限超え時でも確定ボタン無効化の原因となるエラー行を先頭優先で表示する
                                let (display_rows, remaining) = select_batch_preview_display_rows(
                                    &preview.rows,
                                    MAX_PREVIEW_DISPLAY_ROWS,
                                );
                                let mut row_els: Vec<AnyElement> = display_rows
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, row)| {
                                        div()
                                            .id(("batch-preview-row", i))
                                            .px(px(8.))
                                            .py(px(5.))
                                            .rounded(px(5.))
                                            .bg(if row.error.is_some() {
                                                theme.danger_subtle
                                            } else {
                                                Hsla::from(theme.surface)
                                            })
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .truncate()
                                                    .text_color(theme.text_muted)
                                                    .child(row.old_file_name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .truncate()
                                                    .font_weight(if row.changed {
                                                        FontWeight::MEDIUM
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if row.error.is_some() {
                                                        theme.danger
                                                    } else if row.changed {
                                                        theme.text
                                                    } else {
                                                        theme.text_muted
                                                    })
                                                    .child(if row.changed {
                                                        format!("→ {}", row.new_file_name)
                                                    } else {
                                                        format!(
                                                            "→ {}",
                                                            s.shelf_batch_rename_no_changes
                                                        )
                                                    }),
                                            )
                                            .when_some(row.error.clone(), |el, err| {
                                                el.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.danger)
                                                        .child(err),
                                                )
                                            })
                                            .into_any_element()
                                    })
                                    .collect();
                                if remaining > 0 {
                                    row_els.push(
                                        div()
                                            .px(px(8.))
                                            .py(px(5.))
                                            .text_xs()
                                            .text_color(theme.text_muted)
                                            .child(format!("... (+{})", remaining))
                                            .into_any_element(),
                                    );
                                }
                                row_els
                            }),
                    ),
                "batch-rename-preview-scrollbar",
                &scrollbar,
                theme,
            ),
        );

    let body = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(mode_tabs)
        .child(controls)
        .child(preview_section)
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(ui_button(
            "batch-rename-cancel-btn",
            s.cancel,
            None,
            ButtonVariant::Secondary,
            false,
            theme,
            move |_, w, cx| cb_cancel(BatchRenameAction::Cancel, w, cx),
        ))
        .child(ui_button(
            "batch-rename-ok-btn",
            s.shelf_batch_rename_confirm,
            None,
            ButtonVariant::Primary,
            !can_submit,
            theme,
            move |_, w, cx| cb_confirm(BatchRenameAction::Confirm, w, cx),
        ))
        .into_any_element();

    modal_shell(
        ModalShellProps {
            id: "batch-rename-modal".into(),
            width: px(600.),
            title: format!(
                "{} ({})",
                s.shelf_batch_rename_title,
                i18n::fmt_ctx_selected_count(state.selected_books.len())
            )
            .into(),
            title_icon: IconName::Edit,
            spin_icon: false,
            icon_color: Hsla::from(theme.accent),
            close_enabled: true,
            theme,
        },
        move |w, cx| cb_close(BatchRenameAction::Cancel, w, cx),
        body,
        Some(footer),
    )
}

pub fn render_rename_modal(
    state: &RenameModalState,
    is_context_menu_open: bool,
    scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    cx: &App,
    on_action: impl Fn(RenameAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let current_base = state.input.read(cx).text().to_string();
    let (can_clean, can_submit, effective_error) = state.evaluate_input(&current_base);

    let active_sug = if is_context_menu_open {
        None
    } else {
        state.active_suggestions(cx)
    };
    let selected_idx = state.selected_suggestion_idx;

    let cb_clean = on_action.clone();
    let cb_cancel = on_action.clone();
    let cb_close = on_action.clone();
    let cb_confirm = on_action.clone();
    let cb_dismiss_sug = on_action.clone();

    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        // 入力行（テキスト入力 + フローティング補完リスト + 拡張子）
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_mouse_down(MouseButton::Right, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(state.input.clone()),
                        )
                        .when_some(active_sug, |el, (ctx, list)| {
                            let clamped_sel = selected_idx.min(list.len().saturating_sub(1));
                            el.child(
                                deferred(
                                    div()
                                        .absolute()
                                        .top(px(38.))
                                        .left_0()
                                        .right_0()
                                        .p(px(4.))
                                        .rounded(px(8.))
                                        .bg(theme.surface_elevated)
                                        .border_1()
                                        .border_color(theme.border)
                                        .shadow_lg()
                                        .occlude()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_mouse_down(MouseButton::Right, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_scroll(|_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            attach_popup_scrollbar(
                                                div().relative().w_full().child(
                                                    div()
                                                        .id("rename-suggestions-scroll")
                                                        .track_scroll(&scrollbar.handle)
                                                        .max_h(px(232.))
                                                        .overflow_y_scroll()
                                                        .when(scrollbar.metrics.is_some(), |el| {
                                                            el.pr(px(14.))
                                                        })
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(2.))
                                                        .children(list.into_iter().enumerate().map(
                                                    |(i, item)| {
                                                        let cb_pick = on_action.clone();
                                                        let cb_hover = on_action.clone();
                                                        let ctx_clone = ctx.clone();
                                                        let formatted_clone =
                                                            item.formatted.clone();
                                                        let is_sel = i == clamped_sel;
                                                        let (cat_icon, cat_color) =
                                                            match item.category {
                                                                KeywordCategory::Classification => (
                                                                    IconName::Folder,
                                                                    Hsla::from(
                                                                        theme.text_secondary,
                                                                    ),
                                                                ),
                                                                KeywordCategory::Circle => (
                                                                    IconName::Flag,
                                                                    Hsla::from(theme.accent),
                                                                ),
                                                                KeywordCategory::Author => (
                                                                    IconName::User,
                                                                    Hsla::from(theme.accent),
                                                                ),
                                                                _ => (
                                                                    IconName::Tag,
                                                                    Hsla::from(
                                                                        theme.text_secondary,
                                                                    ),
                                                                ),
                                                            };

                                                        div()
                                                            .id(("rename-inline-sug", i))
                                                            .px(px(8.))
                                                            .py(px(6.))
                                                            .rounded(px(5.))
                                                            .when(is_sel, |s| {
                                                                s.bg(theme.accent_subtle)
                                                            })
                                                            .hover(|s| s.bg(theme.surface_hover))
                                                            .cursor_pointer()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .on_hover(move |&hovered, w, cx| {
                                                                if hovered {
                                                                    cb_hover(
                                                                        RenameAction::HoverSuggestion(i),
                                                                        w,
                                                                        cx,
                                                                    );
                                                                }
                                                            })
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                move |_, w, cx| {
                                                                    cx.stop_propagation();
                                                                    cb_pick(
                                                                        RenameAction::ApplyBracketSuggestion(
                                                                            ctx_clone.clone(),
                                                                            formatted_clone.clone(),
                                                                        ),
                                                                        w,
                                                                        cx,
                                                                    );
                                                                },
                                                            )
                                                            .child(icon(
                                                                cat_icon,
                                                                px(13.),
                                                                cat_color,
                                                            ))
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .truncate()
                                                                    .text_xs()
                                                                    .text_color(theme.text)
                                                                    .child(item.formatted),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme.text_muted)
                                                                    .child(i18n::fmt_book_count_compact(
                                                                        item.count,
                                                                        &format_thousands(
                                                                            item.count
                                                                        ),
                                                                    )),
                                                            )
                                                    },
                                                )),
                                                ),
                                                "rename-suggestions-scrollbar",
                                                &scrollbar,
                                                theme,
                                            ),
                                        ),
                                )
                                .with_priority(1),
                            )
                        }),
                )
                .when(!state.extension.is_empty(), |el| {
                    el.child(
                        div()
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(theme.bg_tertiary)
                            .border_1()
                            .border_color(theme.border)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .child(state.extension.clone()),
                    )
                }),
        )
        // バリデーションエラー
        .when_some(effective_error, |el, err| {
            el.child(
                div()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .bg(theme.danger_subtle)
                    .border_1()
                    .border_color(theme.danger)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(icon(IconName::AlertTriangle, px(13.), theme.danger))
                    .child(div().text_xs().text_color(theme.danger).child(err)),
            )
        })
        // 下部アシストバー（Tauri 版 BookRenameModal.svelte 準拠）
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .pt(px(2.))
                .child(focus_ring_wrap(
                    state.focused == RenameFocus::CleanButton && can_clean,
                    theme,
                    ui_button(
                        "rename-clean-btn",
                        i18n::t().shelf_rename_format_btn,
                        Some(IconName::Check),
                        ButtonVariant::Secondary,
                        !can_clean,
                        theme,
                        move |_, w, cx| cb_clean(RenameAction::CleanFormat, w, cx),
                    ),
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .child(i18n::t().shelf_rename_hint),
                ),
        )
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(focus_ring_wrap(
            state.focused == RenameFocus::CancelButton,
            theme,
            ui_button(
                "rename-cancel-btn",
                i18n::t().cancel,
                None,
                ButtonVariant::Secondary,
                false,
                theme,
                move |_, w, cx| cb_cancel(RenameAction::Cancel, w, cx),
            ),
        ))
        .child(focus_ring_wrap(
            state.focused == RenameFocus::ConfirmButton && can_submit,
            theme,
            ui_button(
                "rename-ok-btn",
                i18n::t().shelf_rename_confirm,
                None,
                ButtonVariant::Primary,
                !can_submit,
                theme,
                move |_, w, cx| cb_confirm(RenameAction::Confirm, w, cx),
            ),
        ))
        .into_any_element();

    modal_shell_with_card_mouse_down(
        ModalShellProps {
            id: "rename-modal".into(),
            width: px(520.),
            title: i18n::t().shelf_rename_title.into(),
            title_icon: IconName::Edit,
            spin_icon: false,
            icon_color: Hsla::from(theme.accent),
            close_enabled: true,
            theme,
        },
        move |w, cx| cb_close(RenameAction::Cancel, w, cx),
        move |w, cx| cb_dismiss_sug(RenameAction::DismissSuggestions, w, cx),
        body,
        Some(footer),
    )
}

pub fn render_drop_import_modal(
    state: &DropImportModalState,
    scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    on_action: impl Fn(DropImportAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let cb_move = on_action.clone();
    let cb_copy = on_action.clone();
    let cb_open = on_action.clone();
    let cb_cancel = on_action.clone();
    let cb_close = on_action.clone();
    let cb_ov_true = on_action.clone();
    let cb_ov_false = on_action;

    let count = state.dropped_files.len();
    let has_folder = state.target_folder.is_some();
    let conflict_set: HashSet<String> = state.conflicts.iter().map(|s| s.to_lowercase()).collect();
    let all_skipped = has_folder
        && !state.conflicts.is_empty()
        && !state.overwrite
        && state.dropped_files.iter().all(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| conflict_set.contains(&n.to_lowercase()))
        });

    let body = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .text_sm()
                .text_color(theme.text_secondary)
                .child(if has_folder {
                    i18n::fmt_drop_to_folder(count)
                } else {
                    i18n::fmt_drop_no_folder(count)
                }),
        )
        .child(
            div()
                .p(px(10.))
                .rounded(px(8.))
                .bg(theme.bg_tertiary)
                .border_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap(px(8.))
                .when_some(state.target_folder.clone(), |el, folder| {
                    el.child(
                        div()
                            .pb(px(6.))
                            .border_b_1()
                            .border_color(theme.border)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(i18n::t().shelf_drop_dest_label),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(folder.display().to_string()),
                            ),
                    )
                })
                .child(
                    attach_popup_scrollbar(
                        div().relative().w_full().child(
                            div()
                                .id("drop-file-list")
                                .track_scroll(&scrollbar.handle)
                                .max_h(px(170.))
                                .overflow_y_scroll()
                                .when(scrollbar.metrics.is_some(), |el| el.pr(px(14.)))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .children(state.dropped_files.iter().map(|p| {
                            let name = p
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| p.display().to_string());
                            let is_conflict = conflict_set.contains(&name.to_lowercase());
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .px(px(6.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .flex_1()
                                        .overflow_hidden()
                                        .child(icon(IconName::Book, px(13.), theme.text_secondary))
                                        .child(
                                            div()
                                                .flex_1()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.text)
                                                .child(name),
                                        ),
                                )
                                .when(is_conflict, |el| {
                                    el.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .bg(theme.danger_subtle)
                                            .border_1()
                                            .border_color(theme.danger)
                                            .text_xs()
                                            .text_color(theme.danger)
                                            .child(i18n::t().shelf_drop_conflict_badge),
                                    )
                                })
                        })),
                        ),
                        "drop-file-list-scrollbar",
                        &scrollbar,
                        theme,
                    ),
                ),
        )
        .when(has_folder && !state.conflicts.is_empty(), |el| {
            el.child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(theme.danger_subtle)
                    .border_1()
                    .border_color(theme.danger)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(icon(IconName::AlertTriangle, px(14.), theme.warning_amber))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(i18n::fmt_drop_conflict_count(state.conflicts.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(focus_ring_wrap(
                                state.focused == DropImportFocus::OverwriteRadio,
                                theme,
                                radio_choice(
                                    "drop-opt-overwrite",
                                    i18n::t().shelf_drop_overwrite,
                                    state.overwrite,
                                    theme,
                                    move |w, cx| {
                                        cb_ov_true(DropImportAction::ToggleOverwrite(true), w, cx)
                                    },
                                ),
                            ))
                            .child(focus_ring_wrap(
                                state.focused == DropImportFocus::SkipRadio,
                                theme,
                                radio_choice(
                                    "drop-opt-skip",
                                    i18n::t().shelf_drop_skip,
                                    !state.overwrite,
                                    theme,
                                    move |w, cx| {
                                        cb_ov_false(DropImportAction::ToggleOverwrite(false), w, cx)
                                    },
                                ),
                            )),
                    ),
            )
        })
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .when(has_folder, |el| {
            el.child(focus_ring_wrap(
                state.focused == DropImportFocus::MoveButton && !all_skipped,
                theme,
                ui_button(
                    "drop-move-btn",
                    i18n::t().shelf_drop_move,
                    None,
                    ButtonVariant::Primary,
                    all_skipped,
                    theme,
                    move |_, w, cx| cb_move(DropImportAction::MoveToFolder, w, cx),
                ),
            ))
            .child(focus_ring_wrap(
                state.focused == DropImportFocus::CopyButton && !all_skipped,
                theme,
                ui_button(
                    "drop-copy-btn",
                    i18n::t().shelf_drop_copy,
                    None,
                    ButtonVariant::Secondary,
                    all_skipped,
                    theme,
                    move |_, w, cx| cb_copy(DropImportAction::CopyToFolder, w, cx),
                ),
            ))
        })
        .when(!has_folder, |el| {
            el.child(focus_ring_wrap(
                state.focused == DropImportFocus::OpenButton,
                theme,
                ui_button(
                    "drop-open-btn",
                    i18n::t().shelf_drop_open_directly,
                    Some(IconName::BookOpen),
                    ButtonVariant::Primary,
                    false,
                    theme,
                    move |_, w, cx| cb_open(DropImportAction::OpenFirstDirectly, w, cx),
                ),
            ))
        })
        .child(focus_ring_wrap(
            state.focused == DropImportFocus::CancelButton,
            theme,
            ui_button(
                "drop-cancel-btn",
                i18n::t().cancel,
                None,
                ButtonVariant::Secondary,
                false,
                theme,
                move |_, w, cx| cb_cancel(DropImportAction::Cancel, w, cx),
            ),
        ))
        .into_any_element();

    modal_shell(
        ModalShellProps {
            id: "drop-import-modal".into(),
            width: px(540.),
            title: i18n::t().shelf_drop_title.into(),
            title_icon: IconName::Folder,
            spin_icon: false,
            icon_color: Hsla::from(theme.accent),
            close_enabled: true,
            theme,
        },
        move |w, cx| cb_close(DropImportAction::Cancel, w, cx),
        body,
        Some(footer),
    )
}

pub fn render_duplicate_pregen_modal(
    state: &DuplicatePreGenModalState,
    theme: ThemeTokens,
    on_action: impl Fn(DuplicatePreGenAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let cb_start = on_action.clone();
    let cb_cancel_gen = on_action.clone();
    let cb_close = on_action.clone();
    let cb_cancel = on_action;

    let pending = state.pending_count;
    let clamped = state.processed_count.min(pending);
    let percent = if pending == 0 {
        0
    } else if clamped >= pending {
        100
    } else {
        ((clamped as f32 / pending as f32) * 100.0)
            .floor()
            .min(99.0) as usize
    };

    let body = if !state.is_generating {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_sm()
                    .line_height(px(20.))
                    .text_color(theme.text_secondary)
                    .child(i18n::t().shelf_dup_prep_desc),
            )
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(theme.bg_tertiary)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(i18n::t().shelf_dup_prep_missing_label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.text)
                                    .child(i18n::fmt_dup_missing_of_total(
                                        &format_thousands(pending),
                                        state.total_books,
                                        &format_thousands(state.total_books),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon(IconName::HardDrive, px(13.), theme.text_muted))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(i18n::t().shelf_dup_prep_cache_note),
                            ),
                    ),
            )
            .into_any_element()
    } else {
        let ratio = if pending == 0 {
            0.0
        } else {
            (clamped as f32 / pending as f32).clamp(0.0, 1.0)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.text_secondary)
                    .child(if state.is_cancelling {
                        i18n::t().shelf_dup_prep_cancelling
                    } else {
                        i18n::t().shelf_dup_prep_running
                    }),
            )
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(theme.bg_tertiary)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(i18n::fmt_dup_missing_of_total(
                                        &format_thousands(clamped),
                                        pending,
                                        &format_thousands(pending),
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.accent)
                                    .child(format!("{}%", percent)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(8.))
                            .rounded_full()
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(ratio))
                                    .rounded_full()
                                    .bg(theme.accent),
                            ),
                    )
                    .when(state.failed_count > 0, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.warning_amber)
                                .child(i18n::fmt_dup_skipped(state.failed_count)),
                        )
                    }),
            )
            .into_any_element()
    };

    let footer = if !state.is_generating {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(focus_ring_wrap(
                state.focused_button == DuplicatePreGenFocus::Cancel,
                theme,
                ui_button(
                    "pregen-cancel",
                    i18n::t().cancel,
                    None,
                    ButtonVariant::Secondary,
                    false,
                    theme,
                    move |_, w, cx| cb_cancel(DuplicatePreGenAction::Close, w, cx),
                ),
            ))
            .child(focus_ring_wrap(
                state.focused_button == DuplicatePreGenFocus::Start,
                theme,
                ui_button(
                    "pregen-start",
                    i18n::t().shelf_dup_prep_start,
                    None,
                    ButtonVariant::Primary,
                    false,
                    theme,
                    move |_, w, cx| cb_start(DuplicatePreGenAction::StartGeneration, w, cx),
                ),
            ))
            .into_any_element()
    } else {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(focus_ring_wrap(
                !state.is_cancelling,
                theme,
                ui_button(
                    "pregen-abort",
                    if state.is_cancelling {
                        i18n::t().shelf_dup_prep_aborting
                    } else {
                        i18n::t().shelf_dup_prep_abort
                    },
                    None,
                    ButtonVariant::Secondary,
                    state.is_cancelling,
                    theme,
                    move |_, w, cx| cb_cancel_gen(DuplicatePreGenAction::CancelGeneration, w, cx),
                ),
            ))
            .into_any_element()
    };

    modal_shell(
        ModalShellProps {
            id: "duplicate-pregen-modal".into(),
            width: px(480.),
            title: if state.is_generating {
                i18n::t().shelf_dup_prep_title_running
            } else {
                i18n::t().shelf_dup_prep_title_idle
            }
            .into(),
            title_icon: if state.is_generating {
                IconName::RefreshCw
            } else {
                IconName::Copy
            },
            spin_icon: state.is_generating,
            icon_color: Hsla::from(theme.accent),
            close_enabled: !state.is_generating,
            theme,
        },
        move |w, cx| cb_close(DuplicatePreGenAction::Close, w, cx),
        body,
        Some(footer),
    )
}

pub fn render_context_menu(
    state: &BookContextMenuState,
    viewport: Size<Pixels>,
    submenu_scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    on_action: impl Fn(ContextMenuAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let menu_w = px(230.);
    let est_h = px(180.);
    let x = state
        .position
        .x
        .min((viewport.width - menu_w - px(12.)).max(px(8.)))
        .max(px(8.));
    let y = state
        .position
        .y
        .min((viewport.height - est_h - px(12.)).max(px(8.)))
        .max(px(8.));

    let submenu_w = px(268.);
    let flip_left = f32::from(x + menu_w + submenu_w) > f32::from(viewport.width) - 12.0;
    let submenu_x = if flip_left {
        (x - submenu_w + px(4.)).max(px(8.))
    } else {
        x + menu_w - px(4.)
    };
    let submenu_est_h = px(((state.keywords.len().min(10) as f32) * 30.0 + 44.0).min(360.0));
    let flip_up = f32::from(y + px(40.) + submenu_est_h) > f32::from(viewport.height) - 12.0;
    let submenu_y = if flip_up {
        (viewport.height - submenu_est_h - px(12.)).max(px(8.))
    } else {
        y + px(34.)
    };

    let cb_bg_l = on_action.clone();
    let cb_bg_r = on_action.clone();
    let cb_bg_m = on_action.clone();
    let cb_bg_s = on_action.clone();
    let cb_open = on_action.clone();
    let cb_rename = on_action.clone();
    let cb_reveal = on_action.clone();
    let cb_delete = on_action.clone();
    let cb_hover_close = on_action.clone();
    let cb_hover_open = on_action.clone();

    let path_open = state.book.path.clone();
    let book_rename = state.book.clone();
    let path_reveal = state.book.path.clone();
    let book_delete = state.book.clone();
    let has_keywords = !state.keywords.is_empty();

    if state.multi_selected_count >= 2 {
        let cb_batch_rename = on_action.clone();
        let cb_clear = on_action.clone();
        let cb_batch_delete = on_action;
        return div()
            .id("ctx-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                cb_bg_l(ContextMenuAction::Dismiss, w, cx);
            })
            .on_mouse_down(MouseButton::Right, move |_, w, cx| {
                cb_bg_r(ContextMenuAction::Dismiss, w, cx);
            })
            .on_mouse_down(MouseButton::Middle, move |_, w, cx| {
                cb_bg_m(ContextMenuAction::Dismiss, w, cx);
            })
            .on_scroll(move |_, w, cx| {
                cb_bg_s(ContextMenuAction::Dismiss, w, cx);
            })
            .child(
                div()
                    .absolute()
                    .left(x)
                    .top(y)
                    .w(menu_w)
                    .p(px(5.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(5.))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child(i18n::fmt_ctx_selected_count(state.multi_selected_count)),
                    )
                    .child(ctx_menu_row(
                        CtxMenuRowProps {
                            id: "ctx-batch-rename".into(),
                            ic: IconName::Edit,
                            label: i18n::t().shelf_ctx_batch_rename,
                            shortcut: Some("F2"),
                            is_danger: false,
                            disabled: false,
                            theme,
                        },
                        None,
                        move |w, cx| {
                            cb_batch_rename(ContextMenuAction::BatchRename, w, cx);
                        },
                    ))
                    .child(ctx_menu_row(
                        CtxMenuRowProps {
                            id: "ctx-clear-selection".into(),
                            ic: IconName::X,
                            label: i18n::t().shelf_ctx_clear_selection,
                            shortcut: Some("Esc"),
                            is_danger: false,
                            disabled: false,
                            theme,
                        },
                        None,
                        move |w, cx| {
                            cb_clear(ContextMenuAction::ClearSelection, w, cx);
                        },
                    ))
                    .child(div().h(px(1.)).my(px(2.)).bg(theme.border_subtle))
                    .child(ctx_menu_row(
                        CtxMenuRowProps {
                            id: "ctx-batch-delete".into(),
                            ic: IconName::Trash,
                            label: i18n::t().key_shelf_delete_book,
                            shortcut: Some("Del"),
                            is_danger: true,
                            disabled: false,
                            theme,
                        },
                        None,
                        move |w, cx| {
                            cb_batch_delete(ContextMenuAction::BatchDelete, w, cx);
                        },
                    )),
            )
            .into_any_element();
    }

    div()
        .id("ctx-menu-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            cb_bg_l(ContextMenuAction::Dismiss, w, cx);
        })
        .on_mouse_down(MouseButton::Right, move |_, w, cx| {
            cb_bg_r(ContextMenuAction::Dismiss, w, cx);
        })
        .on_mouse_down(MouseButton::Middle, move |_, w, cx| {
            cb_bg_m(ContextMenuAction::Dismiss, w, cx);
        })
        .on_scroll(move |_, w, cx| {
            cb_bg_s(ContextMenuAction::Dismiss, w, cx);
        })
        .child(
            div()
                .absolute()
                .left(x)
                .top(y)
                .w(menu_w)
                .p(px(5.))
                .rounded(px(8.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_down(MouseButton::Right, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(ctx_menu_row(
                    CtxMenuRowProps {
                        id: "ctx-open".into(),
                        ic: IconName::BookOpen,
                        label: i18n::t().shelf_ctx_open,
                        shortcut: None,
                        is_danger: false,
                        disabled: false,
                        theme,
                    },
                    Some({
                        let cb = cb_hover_close.clone();
                        Box::new(move |hovered, w, cx| {
                            if hovered {
                                cb(ContextMenuAction::HoverMainItem(false), w, cx);
                            }
                        })
                    }),
                    move |w, cx| {
                        cb_open(ContextMenuAction::OpenBook(path_open.clone()), w, cx);
                    },
                ))
                .child(
                    div()
                        .id("ctx-filter-sub")
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .when(!has_keywords, |el| el.opacity(0.45))
                        .when(has_keywords, |el| {
                            el.cursor_pointer()
                                .when(state.submenu_open, |s| s.bg(theme.surface_hover))
                                .hover(|s| s.bg(theme.surface_hover))
                                .on_hover(move |&hovered, w, cx| {
                                    if hovered {
                                        cb_hover_open(ContextMenuAction::HoverMainItem(true), w, cx);
                                    }
                                })
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(icon(IconName::Search, px(14.), theme.text_secondary))
                                .child(div().text_xs().text_color(theme.text).child(i18n::t().shelf_ctx_filter)),
                        )
                        .child(icon(IconName::ChevronRight, px(12.), theme.text_muted)),
                )
                .child(ctx_menu_row(
                    CtxMenuRowProps {
                        id: "ctx-rename".into(),
                        ic: IconName::Edit,
                        label: i18n::t().shelf_ctx_rename,
                        shortcut: Some("F2"),
                        is_danger: false,
                        disabled: false,
                        theme,
                    },
                    Some({
                        let cb = cb_hover_close.clone();
                        Box::new(move |hovered, w, cx| {
                            if hovered {
                                cb(ContextMenuAction::HoverMainItem(false), w, cx);
                            }
                        })
                    }),
                    move |w, cx| {
                        cb_rename(ContextMenuAction::RenameBook(book_rename.clone()), w, cx);
                    },
                ))
                .child(ctx_menu_row(
                    CtxMenuRowProps {
                        id: "ctx-reveal".into(),
                        ic: IconName::FolderOpen,
                        label: i18n::t().shelf_ctx_reveal,
                        shortcut: Some("Ctrl+E"),
                        is_danger: false,
                        disabled: false,
                        theme,
                    },
                    Some({
                        let cb = cb_hover_close.clone();
                        Box::new(move |hovered, w, cx| {
                            if hovered {
                                cb(ContextMenuAction::HoverMainItem(false), w, cx);
                            }
                        })
                    }),
                    move |w, cx| {
                        cb_reveal(ContextMenuAction::RevealInExplorer(path_reveal.clone()), w, cx);
                    },
                ))
                .child(div().h(px(1.)).my(px(2.)).bg(theme.border_subtle))
                .child(ctx_menu_row(
                    CtxMenuRowProps {
                        id: "ctx-delete".into(),
                        ic: IconName::Trash,
                        label: i18n::t().key_shelf_delete_book,
                        shortcut: Some("Del"),
                        is_danger: true,
                        disabled: false,
                        theme,
                    },
                    Some({
                        let cb = cb_hover_close;
                        Box::new(move |hovered, w, cx| {
                            if hovered {
                                cb(ContextMenuAction::HoverMainItem(false), w, cx);
                            }
                        })
                    }),
                    move |w, cx| {
                        cb_delete(ContextMenuAction::DeleteBook(book_delete.clone()), w, cx);
                    },
                )),
        )
        .when(state.submenu_open && has_keywords, |el| {
            let kw_rows = state.keywords.iter().take(16).enumerate().map(|(idx, kw)| {
                let cb = on_action.clone();
                let kw_text = kw.text.clone();
                let (cat_icon, cat_color) = match kw.category {
                    KeywordCategory::Classification => (IconName::Folder, Hsla::from(theme.text_secondary)),
                    KeywordCategory::Circle => (IconName::Flag, Hsla::from(theme.accent)),
                    KeywordCategory::Author => (IconName::User, Hsla::from(theme.accent)),
                    KeywordCategory::Title => (IconName::BookOpen, Hsla::from(theme.warning_amber)),
                    KeywordCategory::Tag => (IconName::Tag, Hsla::from(theme.text_secondary)),
                };
                div()
                    .id(("ctx-kw", idx))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .hover(|s| s.bg(theme.surface_hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                        cx.stop_propagation();
                        let append_and = ev.modifiers.control || ev.modifiers.platform;
                        cb(
                            ContextMenuAction::SearchKeyword {
                                keyword: kw_text.clone(),
                                append_and,
                            },
                            w,
                            cx,
                        );
                    })
                    .child(icon(cat_icon, px(13.), cat_color))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(theme.text)
                            .child(format_keyword_label(&kw.text)),
                    )
            });

            el.child(
                div()
                    .id("ctx-submenu-panel")
                    .absolute()
                    .left(submenu_x)
                    .top(submenu_y)
                    .w(submenu_w)
                    .max_h(px(360.))
                    .p(px(5.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        attach_popup_scrollbar(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .child(
                                    div()
                                        .id("ctx-submenu-scroll")
                                        .track_scroll(&submenu_scrollbar.handle)
                                        .size_full()
                                        .overflow_y_scroll()
                                        .when(submenu_scrollbar.metrics.is_some(), |el| {
                                            el.pr(px(14.))
                                        })
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.))
                                        .children(kw_rows),
                                ),
                            "ctx-submenu-scrollbar",
                            &submenu_scrollbar,
                            theme,
                        ),
                    ),
            )
        })
        .into_any_element()
}

type HoverCallback = Box<dyn Fn(bool, &mut Window, &mut App) + 'static>;

struct CtxMenuRowProps {
    id: ElementId,
    ic: IconName,
    label: &'static str,
    shortcut: Option<&'static str>,
    is_danger: bool,
    disabled: bool,
    theme: ThemeTokens,
}

fn ctx_menu_row(
    props: CtxMenuRowProps,
    on_hover: Option<HoverCallback>,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let CtxMenuRowProps {
        id,
        ic,
        label,
        shortcut,
        is_danger,
        disabled,
        theme,
    } = props;
    let fg = if is_danger {
        theme.danger
    } else {
        theme.text
    };
    let ic_col = if is_danger {
        theme.danger
    } else {
        theme.text_secondary
    };

    div()
        .id(id)
        .px(px(10.))
        .py(px(7.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .when(disabled, |el| el.opacity(0.45))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.surface_hover))
                .when_some(on_hover, |el, h_cb| {
                    el.on_hover(move |&hovered, w, cx| h_cb(hovered, w, cx))
                })
                .on_click(move |_, w, cx| on_click(w, cx))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(ic, px(14.), ic_col))
                .child(div().text_xs().text_color(fg).child(label)),
        )
        .when_some(shortcut, |el, sc| {
            el.child(div().text_xs().text_color(theme.text_muted).child(sc))
        })
        .into_any_element()
}

fn radio_choice(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(
            div()
                .w(px(14.))
                .h(px(14.))
                .rounded_full()
                .border_2()
                .border_color(if selected {
                    theme.accent
                } else {
                    theme.border_hover
                })
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |el| {
                    el.child(div().w(px(6.)).h(px(6.)).rounded_full().bg(theme.accent))
                }),
        )
        .child(div().text_xs().text_color(theme.text).child(label))
        .into_any_element()
}

fn format_keyword_label(kw: &str) -> String {
    let char_count = kw.chars().count();
    if char_count > 30 {
        let truncated: String = kw.chars().take(30).collect();
        format!("{}…", truncated)
    } else {
        kw.to_string()
    }
}

/// リネーム入力のバリデーションと整形を共通化
pub fn validate_and_build_new_filename(base_name: &str, ext: &str) -> Result<String, String> {
    let trimmed = base_name.trim();
    if trimmed.is_empty() {
        return Err(i18n::t().shelf_rename_empty_error.to_string());
    }
    let full = format!("{}{}", trimmed, ext);
    validate_file_name(&full)?;
    Ok(full)
}

pub fn clean_rename_base(base_name: &str) -> String {
    format_clean_book_base_name(base_name)
}

#[cfg(test)]
mod tests {
    use super::{
        apply_bracket_suggestion, collect_rename_suggestion_items, detect_active_bracket_context,
        filter_bracket_suggestions, format_smart_path, handle_rename_button_key, DropImportAction,
        DropImportFocus, DropImportModalState, DuplicatePreGenAction, DuplicatePreGenFocus,
        DuplicatePreGenModalState, RenameAction, RenameBracketType, RenameFocus, RenameModalState,
        RenameSuggestionItem,
    };
    use manga_core::{KeywordCategory, MangaBookItem, ParsedBookName};
    use std::path::PathBuf;

    #[test]
    fn smart_path_keeps_short_and_truncates_middle_for_long_paths() {
        assert_eq!(format_smart_path(r"D:\Manga", 48), r"D:\Manga");
        let long = r"E:\Archive\Doujin\2025\Winter\FavoriteCircle\Shelf";
        let shortened = format_smart_path(long, 32);
        assert!(shortened.starts_with(r"E:\...\"));
        assert!(shortened.ends_with("Shelf"));
        assert!(
            shortened.chars().count() <= 32,
            "expected <= 32 chars, got {} chars: {shortened}",
            shortened.chars().count()
        );
    }

    #[test]
    fn bracket_context_detects_filters_and_applies_suggestion() {
        let text = "(同人誌) [サーク テスト作品";
        let cursor_byte = "(同人誌) [サーク".len();
        let ctx = detect_active_bracket_context(text, cursor_byte).unwrap();
        assert_eq!(ctx.bracket_type, RenameBracketType::Square);
        assert_eq!(ctx.query, "サーク");

        let pool = vec![
            RenameSuggestionItem {
                value: "サークルA".to_string(),
                formatted: "[サークルA]".to_string(),
                bracket_type: RenameBracketType::Square,
                category: KeywordCategory::Author,
                count: 5,
            },
            RenameSuggestionItem {
                value: "別名サークル".to_string(),
                formatted: "[別名サークル]".to_string(),
                bracket_type: RenameBracketType::Square,
                category: KeywordCategory::Author,
                count: 2,
            },
            RenameSuggestionItem {
                value: "同人誌".to_string(),
                formatted: "(同人誌)".to_string(),
                bracket_type: RenameBracketType::Round,
                category: KeywordCategory::Classification,
                count: 10,
            },
        ];
        let filtered = filter_bracket_suggestions(&pool, &ctx, 8);
        let labels: Vec<&str> = filtered.iter().map(|i| i.formatted.as_str()).collect();
        assert_eq!(labels, vec!["[サークルA]", "[別名サークル]"]);

        let (updated, next_cur) = apply_bracket_suggestion(text, &ctx, "[サークルA]");
        assert_eq!(updated, "(同人誌) [サークルA] テスト作品");
        assert_eq!(next_cur, "(同人誌) [サークルA]".len());
    }

    #[test]
    fn ignores_sumitsuki_brackets_in_suggestions() {
        let books = vec![
            MangaBookItem {
                path: PathBuf::from(r"C:\Manga\【サークル名】作品1.zip"),
                file_name: "【サークル名】作品1.zip".to_string(),
                metadata: ParsedBookName {
                    title: "作品1".to_string(),
                    keywords: Vec::new(),
                },
                file_size: 100,
                modified_time: 0,
                page_count: None,
                media_type: 0,
                thumbnail_path: None,
                cover_dhash: None,
            },
            MangaBookItem {
                path: PathBuf::from(r"C:\Manga\現在選択.zip"),
                file_name: "現在選択.zip".to_string(),
                metadata: ParsedBookName {
                    title: "現在選択".to_string(),
                    keywords: Vec::new(),
                },
                file_size: 100,
                modified_time: 0,
                page_count: None,
                media_type: 0,
                thumbnail_path: None,
                cover_dhash: None,
            },
        ];
        let items = collect_rename_suggestion_items(&books, "現在選択.zip");
        assert!(!items.iter().any(|i| i.formatted == "[サークル名]"));
    }

    #[test]
    fn drop_import_keyboard_navigation_respects_skipped_state() {
        let mut dm = DropImportModalState {
            dropped_files: vec![PathBuf::from(r"C:\In\a.zip")],
            target_folder: Some(PathBuf::from(r"C:\Manga")),
            conflicts: vec!["a.zip".to_string()],
            overwrite: false,
            focused: DropImportModalState::default_focus(true, true),
        };
        assert!(dm.all_skipped());
        assert_eq!(dm.focused, DropImportFocus::CancelButton);
        assert_eq!(
            dm.focusable_items(),
            vec![
                DropImportFocus::OverwriteRadio,
                DropImportFocus::SkipRadio,
                DropImportFocus::CancelButton,
            ]
        );

        let (moved, act) = dm.handle_key("tab", false, false);
        assert!(moved);
        assert!(act.is_none());
        assert_eq!(dm.focused, DropImportFocus::OverwriteRadio);

        let (moved, act) = dm.handle_key("enter", false, false);
        assert!(!moved);
        assert!(matches!(act, Some(DropImportAction::ToggleOverwrite(true))));
        dm.overwrite = true;
        assert!(!dm.all_skipped());

        let (moved, act) = dm.handle_key("right", false, false);
        assert!(moved);
        assert!(act.is_none());
        assert_eq!(dm.focused, DropImportFocus::SkipRadio);

        let (moved, act) = dm.handle_key("tab", false, false);
        assert!(moved);
        assert!(act.is_none());
        assert_eq!(dm.focused, DropImportFocus::MoveButton);

        let (moved, act) = dm.handle_key("enter", false, true);
        assert!(!moved);
        assert!(act.is_none());

        let (_, act) = dm.handle_key("enter", false, false);
        assert!(matches!(act, Some(DropImportAction::MoveToFolder)));
    }

    #[test]
    fn drop_import_without_target_folder_focuses_open_and_cancel() {
        let mut dm = DropImportModalState {
            dropped_files: vec![PathBuf::from(r"C:\In\a.zip")],
            target_folder: None,
            conflicts: Vec::new(),
            overwrite: false,
            focused: DropImportModalState::default_focus(false, false),
        };
        assert_eq!(dm.focused, DropImportFocus::OpenButton);
        assert_eq!(
            dm.focusable_items(),
            vec![DropImportFocus::OpenButton, DropImportFocus::CancelButton]
        );
        let (_, act) = dm.handle_key("enter", false, false);
        assert!(matches!(act, Some(DropImportAction::OpenFirstDirectly)));

        let (moved, _) = dm.handle_key("tab", true, false);
        assert!(moved);
        assert_eq!(dm.focused, DropImportFocus::CancelButton);
        let (_, act) = dm.handle_key("space", false, false);
        assert!(matches!(act, Some(DropImportAction::Cancel)));
    }

    #[test]
    fn pregen_modal_keyboard_handles_before_and_during_generation() {
        let mut pm = DuplicatePreGenModalState {
            total_books: 10,
            pending_count: 4,
            processed_count: 0,
            failed_count: 0,
            is_generating: false,
            is_cancelling: false,
            focused_button: DuplicatePreGenFocus::Start,
        };
        let (_, act) = pm.handle_key("enter", true);
        assert!(act.is_none());

        let (_, act) = pm.handle_key("enter", false);
        assert!(matches!(act, Some(DuplicatePreGenAction::StartGeneration)));

        let (moved, act) = pm.handle_key("left", false);
        assert!(moved);
        assert!(act.is_none());
        assert_eq!(pm.focused_button, DuplicatePreGenFocus::Cancel);

        let (_, act) = pm.handle_key("space", false);
        assert!(matches!(act, Some(DuplicatePreGenAction::Close)));

        pm.is_generating = true;
        let (_, act) = pm.handle_key("escape", false);
        assert!(matches!(act, Some(DuplicatePreGenAction::CancelGeneration)));

        pm.is_cancelling = true;
        let (_, act) = pm.handle_key("enter", false);
        assert!(act.is_none());
    }

    #[test]
    fn rename_focus_items_skip_disabled_buttons() {
        assert_eq!(
            RenameModalState::focusable_items(false, true),
            vec![
                RenameFocus::Input,
                RenameFocus::CancelButton,
                RenameFocus::ConfirmButton,
            ]
        );
        assert_eq!(
            RenameModalState::focusable_items(true, false),
            vec![
                RenameFocus::Input,
                RenameFocus::CleanButton,
                RenameFocus::CancelButton,
            ]
        );
        assert_eq!(
            RenameModalState::focusable_items(true, true),
            vec![
                RenameFocus::Input,
                RenameFocus::CleanButton,
                RenameFocus::CancelButton,
                RenameFocus::ConfirmButton,
            ]
        );
    }

    #[test]
    fn rename_button_key_transitions_and_modifier_guard() {
        let mut focus = RenameFocus::CancelButton;

        let (moved, focus_input, act) =
            handle_rename_button_key(&mut focus, "tab", false, true, true, true);
        assert!(!moved && !focus_input && act.is_none());

        let (moved, focus_input, _) =
            handle_rename_button_key(&mut focus, "tab", false, false, true, true);
        assert!(moved && !focus_input);
        assert_eq!(focus, RenameFocus::ConfirmButton);
        assert!(matches!(
            handle_rename_button_key(&mut focus, "enter", false, false, true, true).2,
            Some(RenameAction::Confirm)
        ));

        let (moved, focus_input, _) =
            handle_rename_button_key(&mut focus, "tab", false, false, true, true);
        assert!(moved && focus_input);
        assert_eq!(focus, RenameFocus::Input);

        let (moved, focus_input, _) =
            handle_rename_button_key(&mut focus, "tab", true, false, true, true);
        assert!(moved && !focus_input);
        assert_eq!(focus, RenameFocus::ConfirmButton);
        assert!(matches!(
            handle_rename_button_key(&mut focus, "escape", false, false, true, true).2,
            Some(RenameAction::Cancel)
        ));
    }

    #[test]
    fn batch_preview_display_rows_prioritizes_errors_above_limit() {
        use crate::shelf::batch_rename::BatchRenamePreviewRow;
        let rows: Vec<BatchRenamePreviewRow> = (0..250)
            .map(|i| BatchRenamePreviewRow {
                path: PathBuf::from(format!("book_{i}.zip")),
                old_file_name: format!("book_{i}.zip"),
                new_file_name: format!("renamed_{i}.zip"),
                extension: ".zip".to_string(),
                changed: true,
                error: (i == 210 || i == 249).then(|| format!("err_{i}")),
            })
            .collect();

        let (display, remaining) = super::select_batch_preview_display_rows(&rows, 200);
        assert_eq!(display.len(), 200);
        assert_eq!(remaining, 50);
        assert_eq!(display[0].old_file_name, "book_210.zip");
        assert_eq!(display[1].old_file_name, "book_249.zip");
        assert_eq!(display[2].old_file_name, "book_0.zip");

        let (small_display, small_remaining) =
            super::select_batch_preview_display_rows(&rows[..10], 200);
        assert_eq!(small_display.len(), 10);
        assert_eq!(small_remaining, 0);
        assert_eq!(small_display[0].old_file_name, "book_0.zip");
    }
}
