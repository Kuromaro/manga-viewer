use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::*;
use manga_core::{BookNameParser, LibraryManager, MangaBookItem};

use super::super::ShelfView;
use crate::i18n;
use crate::shelf::batch_rename::{
    apply_batch_rename, build_batch_rename_preview, collect_common_bracket_tokens, BatchRenameMode,
};
use crate::shelf::dialogs::{
    apply_bracket_suggestion, clean_rename_base, collect_rename_suggestion_items,
    validate_and_build_new_filename, BatchRenameAction, BatchRenameModalState, RenameAction,
    RenameFocus, RenameModalState,
};
use crate::ui::text_context_menu::TextInputContextMenuState;
use crate::ui::text_input::{TextInput, TextInputEvent};

impl ShelfView {
    pub(in crate::shelf) fn open_rename_modal(
        &mut self,
        book: MangaBookItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (base, ext) = crate::shelf::naming::split_file_name(&book.file_name);
        let suggestions = collect_rename_suggestion_items(&self.all_books, &book.file_name);
        let existing_lower_names: HashSet<String> = self
            .all_books
            .iter()
            .filter(|b| b.path != book.path)
            .map(|b| b.file_name.to_lowercase())
            .collect();

        let theme = self.theme;
        let input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, i18n::t().shelf_rename_placeholder);
            ti.set_theme(theme);
            ti.reset_text(base, cx);
            ti.select_all(cx);
            ti
        });

        let inp_for_sub = input.clone();
        let sub_rename =
            cx.subscribe_in(&input, window, move |view, _, ev: &TextInputEvent, w, cx| {
                match ev {
                    TextInputEvent::Changed | TextInputEvent::CursorMoved => {
                        if let Some(rm) = &mut view.rename_modal {
                            if rm.suppress_next_changed {
                                rm.suppress_next_changed = false;
                                return;
                            }
                            rm.suggestions_dismissed = false;
                            rm.selected_suggestion_idx = 0;
                            rm.error_message = None;
                        }
                        cx.notify();
                    }
                    TextInputEvent::FocusChanged(true) => {
                        if let Some(rm) = &mut view.rename_modal {
                            rm.focused = RenameFocus::Input;
                        }
                        cx.notify();
                    }
                    TextInputEvent::FocusChanged(false) => {
                        if let Some(rm) = &mut view.rename_modal {
                            if !rm.suggestions_dismissed {
                                rm.suggestions_dismissed = true;
                                cx.notify();
                            }
                        }
                    }
                    TextInputEvent::Submitted => {
                        let chosen_opt = view
                            .rename_modal
                            .as_ref()
                            .and_then(|rm| {
                                rm.active_suggestions(cx).map(|(ctx, list)| {
                                    let idx =
                                        rm.selected_suggestion_idx.min(list.len().saturating_sub(1));
                                    (ctx, list[idx].formatted.clone())
                                })
                            });
                        if let Some((ctx, chosen)) = chosen_opt {
                            view.handle_rename_action(
                                RenameAction::ApplyBracketSuggestion(ctx, chosen),
                                w,
                                cx,
                            );
                        } else {
                            view.handle_rename_action(RenameAction::Confirm, w, cx);
                        }
                    }
                    TextInputEvent::Escaped => {
                        if view.text_context_menu.is_some() {
                            view.text_context_menu = None;
                            cx.notify();
                            return;
                        }
                        let has_active_sug = view
                            .rename_modal
                            .as_ref()
                            .is_some_and(|rm| rm.active_suggestions(cx).is_some());
                        if has_active_sug {
                            if let Some(rm) = &mut view.rename_modal {
                                rm.suggestions_dismissed = true;
                            }
                            cx.notify();
                            return;
                        }
                        view.handle_rename_action(RenameAction::Cancel, w, cx);
                    }
                    TextInputEvent::KeyNavigate(delta) => {
                        let len = view
                            .rename_modal
                            .as_ref()
                            .and_then(|rm| rm.active_suggestions(cx))
                            .map(|(_, l)| l.len())
                            .unwrap_or(0);
                        if len > 0 {
                            if let Some(rm) = &mut view.rename_modal {
                                let cur = rm.selected_suggestion_idx as isize;
                                rm.selected_suggestion_idx =
                                    ((cur + *delta).rem_euclid(len as isize)) as usize;
                            }
                            cx.notify();
                        }
                    }
                    TextInputEvent::TabPressed => {
                        let chosen_opt = view
                            .rename_modal
                            .as_ref()
                            .and_then(|rm| rm.active_suggestions(cx))
                            .map(|(ctx, list)| {
                                let idx = view
                                    .rename_modal
                                    .as_ref()
                                    .map(|rm| rm.selected_suggestion_idx)
                                    .unwrap_or(0)
                                    .min(list.len().saturating_sub(1));
                                (ctx, list[idx].formatted.clone())
                            });
                        if let Some((ctx, chosen)) = chosen_opt {
                            if let Some(rm) = &mut view.rename_modal {
                                rm.input.update(cx, |ti, cx| {
                                    let cur = ti.text().to_string();
                                    if ctx.replace_end_byte_index <= cur.len() {
                                        let (next_text, next_cursor) =
                                            apply_bracket_suggestion(&cur, &ctx, &chosen);
                                        ti.replace_byte_range(
                                            0..cur.len(),
                                            &next_text,
                                            next_cursor,
                                            cx,
                                        );
                                    }
                                });
                                rm.suggestions_dismissed = true;
                                rm.suppress_next_changed = true;
                                rm.selected_suggestion_idx = 0;
                            }
                            cx.notify();
                        } else {
                            view.move_rename_focus_from_input(1, w, cx);
                        }
                    }
                    TextInputEvent::BackTabPressed => {
                        view.move_rename_focus_from_input(-1, w, cx);
                    }
                    TextInputEvent::FormatShortcut => {
                        if let Some(rm) = &mut view.rename_modal {
                            rm.input.update(cx, |ti, cx| {
                                let cleaned = clean_rename_base(ti.text());
                                if !cleaned.is_empty() && cleaned != ti.text() {
                                    ti.set_text(&cleaned, cx);
                                }
                            });
                            rm.suggestions_dismissed = true;
                        }
                        cx.notify();
                    }
                    TextInputEvent::RightClicked(pos) => {
                        if let Some(rm) = &mut view.rename_modal {
                            rm.suggestions_dismissed = true;
                        }
                        view.text_context_menu = Some(TextInputContextMenuState::for_input(
                            inp_for_sub.clone(),
                            *pos,
                            None,
                            cx,
                        ));
                        cx.notify();
                    }
                    _ => {}
                }
            });
        self.rename_sub = Some(sub_rename);

        let focus_h = input.read(cx).focus_handle(cx);
        window.focus(&focus_h, cx);

        self.rename_modal = Some(RenameModalState {
            book_path: book.path,
            original_base: base.to_string(),
            extension: ext.to_string(),
            input,
            suggestions,
            existing_lower_names,
            error_message: None,
            suggestions_dismissed: false,
            suppress_next_changed: false,
            selected_suggestion_idx: 0,
            focused: RenameFocus::Input,
        });
        self.context_menu = None;
        self.search_dropdown_open = false;
        self.recent_dropdown_open = false;
        self.sort_dropdown_open = false;
        cx.notify();
    }

    fn move_rename_focus_from_input(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cur_text) = self
            .rename_modal
            .as_ref()
            .map(|rm| rm.input.read(cx).text().to_string())
        else {
            return;
        };
        let next = if let Some(rm) = &mut self.rename_modal {
            let (can_clean, can_submit, _) = rm.evaluate_input(&cur_text);
            rm.suggestions_dismissed = true;
            rm.move_focus(delta, can_clean, can_submit)
        } else {
            RenameFocus::Input
        };
        if next != RenameFocus::Input {
            self.focus(window, cx);
        }
        cx.notify();
    }

    pub(in crate::shelf) fn handle_rename_action(
        &mut self,
        action: RenameAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            RenameAction::Cancel => {
                self.rename_modal = None;
                self.rename_sub = None;
                self.text_context_menu = None;
                self.focus(window, cx);
                cx.notify();
            }
            RenameAction::DismissSuggestions => {
                if let Some(rm) = &mut self.rename_modal {
                    if !rm.suggestions_dismissed {
                        rm.suggestions_dismissed = true;
                        cx.notify();
                    }
                }
            }
            RenameAction::HoverSuggestion(idx) => {
                if let Some(rm) = &mut self.rename_modal {
                    if rm.selected_suggestion_idx != idx {
                        rm.selected_suggestion_idx = idx;
                        cx.notify();
                    }
                }
            }
            RenameAction::CleanFormat => {
                if let Some(rm) = &mut self.rename_modal {
                    rm.input.update(cx, |ti, cx| {
                        let cleaned = clean_rename_base(ti.text());
                        ti.set_text(&cleaned, cx);
                    });
                    rm.suggestions_dismissed = true;
                    rm.suppress_next_changed = true;
                    rm.focused = RenameFocus::Input;
                    let h = rm.input.read(cx).focus_handle(cx);
                    window.focus(&h, cx);
                }
            }
            RenameAction::ApplyBracketSuggestion(ctx, sug) => {
                if let Some(rm) = &mut self.rename_modal {
                    rm.input.update(cx, |ti, cx| {
                        let cur = ti.text().to_string();
                        if ctx.open_byte_index <= ctx.replace_end_byte_index
                            && ctx.replace_end_byte_index <= cur.len()
                            && cur.is_char_boundary(ctx.open_byte_index)
                            && cur.is_char_boundary(ctx.replace_end_byte_index)
                        {
                            let (next_text, next_cursor) =
                                apply_bracket_suggestion(&cur, &ctx, &sug);
                            ti.replace_byte_range(0..cur.len(), &next_text, next_cursor, cx);
                        }
                    });
                    rm.suggestions_dismissed = true;
                    rm.suppress_next_changed = true;
                    rm.selected_suggestion_idx = 0;
                    let h = rm.input.read(cx).focus_handle(cx);
                    window.focus(&h, cx);
                }
            }
            RenameAction::Confirm => {
                let Some(rm) = &mut self.rename_modal else {
                    return;
                };
                let base_name = rm.input.read(cx).text().to_string();
                if base_name.trim() == rm.original_base {
                    self.rename_modal = None;
                    self.rename_sub = None;
                    self.text_context_menu = None;
                    self.focus(window, cx);
                    cx.notify();
                    return;
                }
                let new_file_name = match validate_and_build_new_filename(&base_name, &rm.extension)
                {
                    Ok(n) => n,
                    Err(err) => {
                        rm.error_message = Some(err);
                        cx.notify();
                        return;
                    }
                };
                if rm
                    .existing_lower_names
                    .contains(&new_file_name.to_lowercase())
                {
                    rm.error_message = Some(i18n::t().shelf_duplicate_name_error.to_string());
                    cx.notify();
                    return;
                }

                let old_path = rm.book_path.clone();
                let cache_dir = self.effective_cache_dir();
                let ng = self.config_snapshot().ng_keywords;
                let parser = BookNameParser::new(ng);

                self.mark_internal_fs_action();
                match LibraryManager::rename_book_item(
                    &old_path,
                    &new_file_name,
                    Some(&cache_dir),
                    &parser,
                ) {
                    Ok(updated_item) => {
                        self.mark_internal_fs_action();
                        let new_path = updated_item.path.clone();
                        self.thumbnails.rename_key(&old_path, new_path.clone());
                        self.report_thumb_cache_perf();
                        self.failed_thumbs.remove(&old_path);
                        self.queued_thumbs.remove(&old_path);
                        self.queued_uncached.remove(&old_path);
                        if self.active_priority_uncached.remove(&old_path) {
                            self.active_priority_uncached.insert(new_path.clone());
                        }
                        if self.selected_paths.remove(&old_path) {
                            self.selected_paths.insert(new_path.clone());
                        }
                        if self.selection_anchor.as_deref() == Some(old_path.as_path()) {
                            self.selection_anchor = Some(new_path.clone());
                        }
                        if let Some(slot) = self.all_books.iter_mut().find(|b| b.path == old_path) {
                            *slot = updated_item;
                        }
                        let sort_order = self.current_sort_order();
                        LibraryManager::sort_books(&mut self.all_books, sort_order);
                        self.refresh_duplicates_if_active();
                        self.rebuild_filtered_indices(cx);
                        if let Some(new_pos) = self
                            .filtered_indices
                            .iter()
                            .position(|&idx| self.all_books[idx].path == new_path)
                        {
                            self.selected_index = Some(new_pos);
                            let cols = self.last_columns.max(1);
                            self.scroll_handle
                                .scroll_to_item(new_pos / cols, ScrollStrategy::Nearest);
                        } else {
                            self.selected_index = None;
                        }
                        self.rename_modal = None;
                        self.rename_sub = None;
                        self.text_context_menu = None;
                        if self.pregen_modal.is_none() {
                            self.resume_thumbnail_batch_if_needed();
                        }
                        self.focus(window, cx);
                        self.notify_toast(
                            i18n::fmt_renamed_toast(&new_file_name),
                            false,
                            window,
                            cx,
                        );
                        cx.notify();
                    }
                    Err(e) => {
                        if let Some(rm) = &mut self.rename_modal {
                            rm.error_message = Some(e.to_string());
                        }
                        cx.notify();
                    }
                }
            }
        }
    }

    pub(in crate::shelf) fn open_batch_rename_modal(
        &mut self,
        selected_books: Vec<MangaBookItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if selected_books.is_empty() {
            return;
        }
        if selected_books.len() == 1 {
            if let Some(book) = selected_books.into_iter().next() {
                self.open_rename_modal(book, window, cx);
            }
            return;
        }

        let theme = self.theme;
        let s = i18n::t();

        let make_input = |placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut ti = TextInput::new(cx, placeholder);
                ti.set_theme(theme);
                ti
            })
        };

        let find_input = make_input(s.shelf_batch_rename_find_placeholder, cx);
        let replace_input = make_input(s.shelf_batch_rename_replace_placeholder, cx);
        let prefix_input = make_input(s.shelf_batch_rename_prefix_placeholder, cx);
        let suffix_input = make_input(s.shelf_batch_rename_suffix_placeholder, cx);
        let common_replace_input =
            make_input(s.shelf_batch_rename_common_replace_placeholder, cx);

        let mut subs = Vec::new();
        for inp in [
            &find_input,
            &replace_input,
            &prefix_input,
            &suffix_input,
            &common_replace_input,
        ] {
            let sub = cx.subscribe_in(inp, window, |view, _, ev: &TextInputEvent, w, cx| {
                match ev {
                    TextInputEvent::Changed => {
                        if let Some(bm) = &mut view.batch_rename_modal {
                            bm.recompute_preview(&view.all_books, cx);
                        }
                        cx.notify();
                    }
                    TextInputEvent::Escaped => view.close_batch_rename_modal(w, cx),
                    TextInputEvent::Submitted => {
                        view.handle_batch_rename_action(BatchRenameAction::Confirm, w, cx);
                    }
                    _ => {}
                }
            });
            subs.push(sub);
        }

        let common_tokens = collect_common_bracket_tokens(&selected_books);
        let selected_common_token_idx = if common_tokens.is_empty() {
            None
        } else {
            Some(0)
        };

        let focus_h = find_input.read(cx).focus_handle(cx);
        window.focus(&focus_h, cx);

        let mut modal_state = BatchRenameModalState {
            selected_books,
            mode: BatchRenameMode::Replace,
            find_input,
            replace_input,
            prefix_input,
            suffix_input,
            common_tokens,
            selected_common_token_idx,
            common_replace_input,
            cached_preview: None,
        };
        modal_state.recompute_preview(&self.all_books, cx);
        self.batch_rename_subs = subs;
        self.batch_rename_modal = Some(modal_state);
        self.context_menu = None;
        self.search_dropdown_open = false;
        self.recent_dropdown_open = false;
        self.sort_dropdown_open = false;
        cx.notify();
    }

    pub(in crate::shelf) fn close_batch_rename_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.batch_rename_modal = None;
        self.batch_rename_subs.clear();
        self.focus(window, cx);
        cx.notify();
    }

    pub(in crate::shelf) fn handle_batch_rename_action(
        &mut self,
        action: BatchRenameAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            BatchRenameAction::Cancel => {
                self.close_batch_rename_modal(window, cx);
            }
            BatchRenameAction::SwitchMode(mode) => {
                let focus_target = if let Some(bm) = &mut self.batch_rename_modal {
                    bm.mode = mode;
                    bm.recompute_preview(&self.all_books, cx);
                    match mode {
                        BatchRenameMode::Replace => Some(bm.find_input.read(cx).focus_handle(cx)),
                        BatchRenameMode::Affix => Some(bm.prefix_input.read(cx).focus_handle(cx)),
                        BatchRenameMode::CommonToken if !bm.common_tokens.is_empty() => {
                            Some(bm.common_replace_input.read(cx).focus_handle(cx))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(h) = focus_target {
                    window.focus(&h, cx);
                }
                cx.notify();
            }
            BatchRenameAction::SelectCommonToken(idx) => {
                if let Some(bm) = &mut self.batch_rename_modal {
                    if idx < bm.common_tokens.len() {
                        bm.selected_common_token_idx = Some(idx);
                        bm.recompute_preview(&self.all_books, cx);
                    }
                }
                cx.notify();
            }
            BatchRenameAction::Confirm => {
                let preview = {
                    let Some(bm) = self.batch_rename_modal.as_ref() else {
                        return;
                    };
                    let params = bm.params(cx);
                    build_batch_rename_preview(
                        &bm.selected_books,
                        &self.all_books,
                        bm.mode,
                        &params,
                    )
                };
                if !preview.can_submit() {
                    return;
                }

                let cache_dir = self.effective_cache_dir();
                let ng = self.config_snapshot().ng_keywords;
                let parser = BookNameParser::new(ng);

                self.is_running_batch_op = true;
                self.mark_internal_fs_action();
                let outcome = apply_batch_rename(&preview, &cache_dir, &parser);
                self.mark_internal_fs_action();
                self.is_running_batch_op = false;

                let renamed_count = outcome.renamed.len();
                let failed_count = outcome.failed.len();
                let has_stranded = !outcome.stranded.is_empty();
                let stranded_summary = if has_stranded {
                    let names: Vec<String> = outcome
                        .stranded
                        .iter()
                        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                        .collect();
                    Some(names.join(", "))
                } else {
                    None
                };

                if renamed_count > 0 {
                    let prev_selected = self.selected_book().map(|b| b.path.clone());
                    let mut rename_map: HashMap<PathBuf, MangaBookItem> =
                        HashMap::with_capacity(renamed_count);
                    let mut path_remap: HashMap<PathBuf, PathBuf> =
                        HashMap::with_capacity(renamed_count);
                    let mut key_renames: Vec<(PathBuf, PathBuf)> =
                        Vec::with_capacity(renamed_count);

                    for (old_path, updated_item) in outcome.renamed {
                        let new_path = updated_item.path.clone();
                        self.failed_thumbs.remove(&old_path);
                        self.queued_thumbs.remove(&old_path);
                        self.queued_uncached.remove(&old_path);
                        self.active_priority_uncached.remove(&old_path);
                        key_renames.push((old_path.clone(), new_path.clone()));
                        path_remap.insert(old_path.clone(), new_path);
                        rename_map.insert(old_path, updated_item);
                    }

                    // スワップ・チェーン時に上書き GC 破棄やスロット重複が起きないよう一括で反映する
                    self.thumbnails.rename_keys_batch(&key_renames);
                    for book in &mut self.all_books {
                        if let Some(updated_item) = rename_map.remove(&book.path) {
                            *book = updated_item;
                        }
                    }

                    // 複数選択・アンカー・フォーカス追従はソート／フィルタ再構築前に新パスへ写像する
                    if !self.selected_paths.is_empty() {
                        self.selected_paths = self
                            .selected_paths
                            .drain()
                            .map(|p| path_remap.get(&p).cloned().unwrap_or(p))
                            .collect();
                    }
                    if let Some(anchor) = self.selection_anchor.take() {
                        self.selection_anchor =
                            Some(path_remap.get(&anchor).cloned().unwrap_or(anchor));
                    }
                    let preferred_path =
                        prev_selected.map(|p| path_remap.get(&p).cloned().unwrap_or(p));

                    self.report_thumb_cache_perf();
                    let sort_order = self.current_sort_order();
                    LibraryManager::sort_books(&mut self.all_books, sort_order);
                    self.refresh_duplicates_if_active();
                    self.rebuild_filtered_indices_with_preferred(preferred_path.as_deref(), cx);
                    if self.pregen_modal.is_none() && !has_stranded {
                        self.resume_thumbnail_batch_if_needed();
                    }
                }

                // 2 段階リネーム失敗で元名へ戻せなかった一時ファイルが残存した場合は実ディレクトリと再同期する
                if has_stranded {
                    self.reload_current_folder(cx);
                }

                self.batch_rename_modal = None;
                self.batch_rename_subs.clear();
                self.focus(window, cx);
                let mut toast_msg = i18n::fmt_batch_renamed_toast(renamed_count, failed_count);
                if let Some(names) = stranded_summary {
                    toast_msg.push_str(&format!(" ({names})"));
                }
                self.notify_toast(
                    toast_msg,
                    has_stranded || (failed_count > 0 && renamed_count == 0),
                    window,
                    cx,
                );
                cx.notify();
            }
        }
    }

}
