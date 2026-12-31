use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui::*;
use manga_core::{
    detect_duplicate_books, normalize_folder_path, parse_search_tokens, BookNameParser,
    LibraryManager, MangaBookItem, SupportedFormat,
};

use super::{ShelfEvent, ShelfView};
use crate::shelf::batch_rename::{
    apply_batch_rename, build_batch_rename_preview, collect_common_bracket_tokens, BatchRenameMode,
};
use crate::shelf::dialogs::{
    apply_bracket_suggestion, clean_rename_base, collect_rename_suggestion_items,
    validate_and_build_new_filename, BatchRenameAction, BatchRenameModalState, ContextMenuAction,
    DeleteConfirmAction, DeleteConfirmModalState, DropImportAction, DropImportModalState,
    DuplicatePreGenAction, DuplicatePreGenFocus, DuplicatePreGenModalState, RenameAction,
    RenameFocus, RenameModalState,
};
use crate::shelf::thumbnail_worker::{
    spawn_cached_thumbnails_loader, spawn_duplicate_pregen_worker, PreGenProgressEvent,
};
use crate::i18n;
use crate::ui::components::format_thousands;
use crate::ui::text_context_menu::TextInputContextMenuState;
use crate::ui::text_input::{TextInput, TextInputEvent};

impl ShelfView {
    pub(super) fn toggle_duplicate_mode(&mut self, cx: &mut Context<Self>) {
        if self.is_checking_duplicates {
            return;
        }
        if self.duplicate_mode {
            self.duplicate_mode = false;
            self.duplicate_result = None;
            self.rebuild_filtered_indices(cx);
            cx.notify();
            return;
        }

        let uncached_count = self
            .all_books
            .iter()
            .filter(|b| b.thumbnail_path.is_none() && !self.failed_thumbs.contains(&b.path))
            .count();

        if uncached_count > 0 {
            self.pregen_modal = Some(DuplicatePreGenModalState {
                total_books: self.all_books.len(),
                pending_count: uncached_count,
                processed_count: 0,
                failed_count: 0,
                is_generating: false,
                is_cancelling: false,
                focused_button: DuplicatePreGenFocus::Start,
            });
            cx.notify();
            return;
        }

        self.run_duplicate_detection(cx);
    }

    pub(super) fn handle_pregen_action(
        &mut self,
        action: DuplicatePreGenAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            DuplicatePreGenAction::Close => {
                if self
                    .pregen_modal
                    .as_ref()
                    .is_some_and(|m| m.is_generating)
                {
                    return;
                }
                self.pregen_modal = None;
                self.focus(window, cx);
                cx.notify();
            }
            DuplicatePreGenAction::CancelGeneration => {
                if let Some(flag) = &self.pregen_cancel_flag {
                    flag.store(true, Ordering::SeqCst);
                }
                if let Some(m) = &mut self.pregen_modal {
                    m.is_cancelling = true;
                }
                cx.notify();
            }
            DuplicatePreGenAction::StartGeneration => {
                let targets: Vec<manga_core::BatchThumbnailTarget> = self
                    .all_books
                    .iter()
                    .filter(|b| b.thumbnail_path.is_none() && !self.failed_thumbs.contains(&b.path))
                    .map(|b| manga_core::BatchThumbnailTarget {
                        path: b.path.clone(),
                        file_size: b.file_size,
                        modified_time: b.modified_time,
                    })
                    .collect();

                if targets.is_empty() {
                    self.pregen_modal = None;
                    self.run_duplicate_detection(cx);
                    return;
                }

                // 通常表示のバックグラウンドバッチを一旦打ち切り、専用進捗モードへ切り替え
                self.batch_gen.fetch_add(1, Ordering::SeqCst);
                self.queued_thumbs.clear();
                self.queued_uncached.clear();

                let cancel_flag = Arc::new(AtomicBool::new(false));
                self.pregen_cancel_flag = Some(Arc::clone(&cancel_flag));
                self.pregen_modal = Some(DuplicatePreGenModalState {
                    total_books: self.all_books.len(),
                    pending_count: targets.len(),
                    processed_count: 0,
                    failed_count: 0,
                    is_generating: true,
                    is_cancelling: false,
                    focused_button: DuplicatePreGenFocus::Cancel,
                });
                cx.notify();

                let f_gen = self.folder_gen.load(Ordering::SeqCst);
                let cache_dir = self.effective_cache_dir();
                spawn_duplicate_pregen_worker(
                    f_gen,
                    Arc::clone(&self.folder_gen),
                    cancel_flag,
                    cache_dir,
                    targets,
                    self.pregen_tx.clone(),
                );
            }
        }
    }

    pub(super) fn handle_pregen_progress(&mut self, ev: PreGenProgressEvent, cx: &mut Context<Self>) {
        let cur_gen = self.folder_gen.load(Ordering::SeqCst);
        match ev {
            PreGenProgressEvent::ItemReady {
                folder_gen,
                book_path,
                item,
                render_image,
            } => {
                if folder_gen != cur_gen {
                    if let Some(img) = render_image {
                        self.gc.push(img);
                    }
                    return;
                }
                self.apply_batch_item_to_book(&book_path, &item);
                if let Some(img) = render_image {
                    self.thumbnails.insert(book_path, img);
                    self.report_thumb_cache_perf();
                } else if self.is_book_near_visible(&book_path)
                    && !self.thumbnails.contains_key(&book_path)
                    && !item.thumbnail_path.is_empty()
                    && self.queued_thumbs.insert(book_path.clone())
                {
                    spawn_cached_thumbnails_loader(
                        cur_gen,
                        Arc::clone(&self.folder_gen),
                        self.effective_cache_dir(),
                        vec![(book_path, item.thumbnail_path)],
                        self.thumb_tx.clone(),
                    );
                }
                if let Some(m) = &mut self.pregen_modal {
                    m.processed_count += 1;
                }
                cx.notify();
            }
            PreGenProgressEvent::ItemFailed {
                folder_gen,
                book_path,
            } => {
                if folder_gen != cur_gen {
                    return;
                }
                self.failed_thumbs.insert(book_path);
                if let Some(m) = &mut self.pregen_modal {
                    m.processed_count += 1;
                    m.failed_count += 1;
                }
                cx.notify();
            }
            PreGenProgressEvent::Completed {
                folder_gen,
                cancelled,
            } => {
                if folder_gen != cur_gen {
                    return;
                }
                self.pregen_cancel_flag = None;
                self.pregen_modal = None;
                self.refresh_thumbnail_progress_cache();
                if !cancelled {
                    self.run_duplicate_detection(cx);
                } else {
                    self.resume_thumbnail_batch_if_needed();
                    cx.notify();
                }
            }
        }
    }

    pub(super) fn run_duplicate_detection(&mut self, cx: &mut Context<Self>) {
        let books = self.all_books.clone();
        let books_snapshot: Vec<PathBuf> = books.iter().map(|b| b.path.clone()).collect();
        let f_gen = self.folder_gen.load(Ordering::SeqCst);
        let folder_gen_ref = Arc::clone(&self.folder_gen);
        self.is_checking_duplicates = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { detect_duplicate_books(&books, 5) })
                .await;

            let _ = this.update(cx, |view, cx| {
                if folder_gen_ref.load(Ordering::SeqCst) != f_gen {
                    return;
                }
                let unchanged = view.all_books.len() == books_snapshot.len()
                    && view
                        .all_books
                        .iter()
                        .zip(&books_snapshot)
                        .all(|(b, p)| b.path == *p);
                if !unchanged {
                    // 解析中に同一フォルダ内でソート・追加・削除・リネームが発生した場合は最新状態で再実行
                    if view.is_checking_duplicates {
                        view.run_duplicate_detection(cx);
                    }
                    return;
                }
                view.is_checking_duplicates = false;
                view.duplicate_mode = true;
                view.duplicate_result = Some(Arc::new(result));
                view.rebuild_filtered_indices(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_rename_modal(
        &mut self,
        book: MangaBookItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (base, ext) = match book.file_name.rfind('.') {
            Some(dot) if dot > 0 => (&book.file_name[..dot], &book.file_name[dot..]),
            _ => (book.file_name.as_str(), ""),
        };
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

    pub(super) fn handle_rename_action(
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

    pub(super) fn request_batch_delete_books(
        &mut self,
        books: Vec<MangaBookItem>,
        cx: &mut Context<Self>,
    ) {
        if books.is_empty() {
            return;
        }
        self.context_menu = None;
        self.delete_modal = Some(DeleteConfirmModalState::new(books));
        cx.notify();
    }

    pub(super) fn handle_delete_confirm_action(
        &mut self,
        action: DeleteConfirmAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            DeleteConfirmAction::Cancel => {
                self.delete_modal = None;
                self.focus(window, cx);
                cx.notify();
            }
            DeleteConfirmAction::Confirm => {
                self.confirm_delete_modal(window, cx);
            }
        }
    }

    pub(super) fn confirm_delete_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = self.delete_modal.take() else {
            return;
        };
        let books = modal.books;
        if books.is_empty() {
            return;
        }
        let is_single = books.len() == 1;

        self.is_running_batch_op = true;
        self.mark_internal_fs_action();
        let cache_dir = self.effective_cache_dir();

        let prev_index = self.selected_index;
        let selected_path_before = self.selected_book().map(|b| b.path.clone());

        let mut deleted_paths: HashSet<PathBuf> = HashSet::new();
        let mut failed_count = 0usize;
        let mut last_error: Option<String> = None;

        for book in &books {
            match LibraryManager::delete_book_with_cache(
                &book.path,
                book.thumbnail_path.as_deref(),
                Some(&cache_dir),
            ) {
                Ok(()) => {
                    deleted_paths.insert(book.path.clone());
                }
                Err(e) => {
                    failed_count += 1;
                    last_error = Some(e.to_string());
                }
            }
        }

        self.mark_internal_fs_action();
        self.is_running_batch_op = false;

        if !deleted_paths.is_empty() {
            let deleted_selected = selected_path_before
                .as_ref()
                .is_some_and(|p| deleted_paths.contains(p));
            for p in &deleted_paths {
                self.thumbnails.remove(p);
                self.failed_thumbs.remove(p);
                self.queued_thumbs.remove(p);
                self.queued_uncached.remove(p);
                self.active_priority_uncached.remove(p);
                self.selected_paths.remove(p);
                if self.selection_anchor.as_deref() == Some(p.as_path()) {
                    self.selection_anchor = None;
                }
            }
            self.report_thumb_cache_perf();
            self.all_books.retain(|b| !deleted_paths.contains(&b.path));
            if self.selected_paths.len() <= 1 {
                self.selected_paths.clear();
            }
            if failed_count == 0 {
                self.selection_anchor = None;
            }
            self.refresh_duplicates_if_active();
            self.rebuild_filtered_indices(cx);
            if deleted_selected {
                self.selected_index = if self.filtered_indices.is_empty() {
                    None
                } else {
                    prev_index.map(|i| i.min(self.filtered_indices.len() - 1))
                };
            }
            self.status_text = i18n::fmt_book_count(
                self.all_books.len(),
                &format_thousands(self.all_books.len()),
            );
        }

        if is_single {
            if failed_count == 0 {
                self.notify_toast(i18n::t().shelf_deleted_toast, false, window, cx);
            } else {
                let err = last_error.unwrap_or_default();
                self.notify_toast(
                    format!("{}: {}", i18n::t().shelf_delete_failed_prefix, err),
                    true,
                    window,
                    cx,
                );
            }
        } else {
            self.notify_toast(
                i18n::fmt_batch_deleted_toast(deleted_paths.len(), failed_count),
                failed_count > 0 && deleted_paths.is_empty(),
                window,
                cx,
            );
        }

        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn open_batch_rename_modal(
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

    pub(super) fn close_batch_rename_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.batch_rename_modal = None;
        self.batch_rename_subs.clear();
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn handle_batch_rename_action(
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

    pub(super) fn request_delete_book(&mut self, book: MangaBookItem, cx: &mut Context<Self>) {
        self.request_batch_delete_books(vec![book], cx);
    }

    pub fn handle_external_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_importing_drop
            || self.is_running_batch_op
            || self.rename_modal.is_some()
            || self.batch_rename_modal.is_some()
            || self.delete_modal.is_some()
            || self.drop_modal.is_some()
            || self.pregen_modal.is_some()
            || self.confirm_modal.is_some()
        {
            return;
        }
        if let Some(dir) = paths.iter().find(|p| p.is_dir()) {
            self.load_folder(dir.clone(), cx);
            self.focus(window, cx);
            return;
        }
        let supported: Vec<PathBuf> = paths
            .iter()
            .filter(|p| p.is_file() && SupportedFormat::from_path(p).is_some())
            .cloned()
            .collect();
        if supported.is_empty() {
            self.notify_toast(
                i18n::t().shelf_no_supported_drop,
                true,
                window,
                cx,
            );
            return;
        }

        let mut external_files = Vec::new();
        let mut same_folder_first: Option<PathBuf> = None;
        if let Some(target) = &self.folder {
            let target_norm = normalize_folder_path(target);
            for p in supported {
                let is_same_dir = p
                    .parent()
                    .is_some_and(|par| normalize_folder_path(par) == target_norm);
                if is_same_dir {
                    if same_folder_first.is_none() {
                        same_folder_first = Some(p);
                    }
                } else {
                    external_files.push(p);
                }
            }
            if external_files.is_empty() {
                if let Some(existing_path) = same_folder_first {
                    self.select_book_by_path(&existing_path, cx);
                }
                return;
            }
        } else {
            external_files = supported;
        }

        let mut conflicts = Vec::new();
        let mut seen_drop_names: HashSet<String> = HashSet::new();
        let existing: HashSet<String> = if self.folder.is_some() {
            self.all_books
                .iter()
                .map(|b| b.file_name.to_lowercase())
                .collect()
        } else {
            HashSet::new()
        };
        for p in &external_files {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                let lower = name.to_lowercase();
                let exists_on_target = self
                    .folder
                    .as_ref()
                    .is_some_and(|target| target.join(name).symlink_metadata().is_ok());
                let dup_in_drop = !seen_drop_names.insert(lower.clone());
                if existing.contains(&lower) || exists_on_target || dup_in_drop {
                    conflicts.push(name.to_string());
                }
            }
        }

        let has_folder = self.folder.is_some();
        let mut drop_state = DropImportModalState {
            dropped_files: external_files,
            target_folder: self.folder.clone(),
            conflicts,
            overwrite: false,
            focused: DropImportModalState::default_focus(has_folder, false),
        };
        drop_state.focused = DropImportModalState::default_focus(has_folder, drop_state.all_skipped());
        self.drop_modal = Some(drop_state);
        cx.notify();
    }

    pub(super) fn handle_drop_action(
        &mut self,
        action: DropImportAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            DropImportAction::ToggleOverwrite(ow) => {
                if let Some(dm) = &mut self.drop_modal {
                    dm.overwrite = ow;
                    dm.normalize_focus();
                    cx.notify();
                }
                return;
            }
            DropImportAction::Cancel => {
                self.drop_modal = None;
                self.focus(window, cx);
            }
            DropImportAction::OpenFirstDirectly => {
                if let Some(modal) = self.drop_modal.take() {
                    if let Some(first) = modal.dropped_files.into_iter().next() {
                        if self.folder.is_none() {
                            if let Some(parent) = first.parent() {
                                self.load_folder_internal(parent.to_path_buf(), false, cx);
                                self.pending_restore_book_path = Some(first.clone());
                            }
                        }
                        self.emit_event(ShelfEvent::OpenBook(first), window, cx);
                    }
                }
            }
            DropImportAction::MoveToFolder | DropImportAction::CopyToFolder => {
                let Some(modal) = self.drop_modal.take() else {
                    return;
                };
                let Some(target) = modal.target_folder else {
                    return;
                };
                let move_files = matches!(action, DropImportAction::MoveToFolder);
                let overwrite = modal.overwrite;
                let files = modal.dropped_files;
                self.is_importing_drop = true;
                self.mark_internal_fs_action();
                self.notify_toast(
                    if move_files {
                        i18n::t().shelf_moving_files
                    } else {
                        i18n::t().shelf_copying_files
                    },
                    false,
                    window,
                    cx,
                );

                let target_bg = target.clone();
                let cache_dir_bg = self.config_manager.lock().effective_cache_dir();
                cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            LibraryManager::import_books_to_folder_with_cache(
                                &files,
                                &target_bg,
                                move_files,
                                overwrite,
                                Some(&cache_dir_bg),
                            )
                        })
                        .await;
                    let _ = this.update_in(cx, |view, window, cx| {
                        view.is_importing_drop = false;
                        view.mark_internal_fs_action();
                        match res {
                            Ok(added) => {
                                let count = added.len();
                                let first_added = added.into_iter().next();
                                view.notify_toast(
                                    i18n::fmt_added_items(count),
                                    false,
                                    window,
                                    cx,
                                );
                                if let Some(folder) = view.folder.clone() {
                                    if normalize_folder_path(&folder)
                                        == normalize_folder_path(&target)
                                    {
                                        view.pending_restore_book_path = first_added;
                                        view.load_folder_internal(folder, false, cx);
                                    }
                                }
                            }
                            Err(e) => {
                                view.notify_toast(
                                    format!("{}: {}", i18n::t().shelf_add_failed_prefix, e),
                                    true,
                                    window,
                                    cx,
                                );
                                if let Some(folder) = view.folder.clone() {
                                    if normalize_folder_path(&folder)
                                        == normalize_folder_path(&target)
                                    {
                                        // 部分失敗時も既に追加済みのファイルを本棚へ反映する
                                        view.load_folder_internal(folder, false, cx);
                                    }
                                }
                            }
                        }
                        view.focus(window, cx);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub(super) fn handle_context_menu_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ContextMenuAction::HoverMainItem(open) => {
                if let Some(cm) = &mut self.context_menu {
                    if cm.submenu_open != open {
                        cm.submenu_open = open;
                        cx.notify();
                    }
                }
                return;
            }
            ContextMenuAction::Dismiss => {
                self.context_menu = None;
            }
            ContextMenuAction::OpenBook(path) => {
                self.context_menu = None;
                self.emit_event(ShelfEvent::OpenBook(path), window, cx);
            }
            ContextMenuAction::RenameBook(book) => {
                self.context_menu = None;
                self.open_rename_modal(book, window, cx);
            }
            ContextMenuAction::BatchRename => {
                self.context_menu = None;
                let selected = self.effective_selected_books();
                self.open_batch_rename_modal(selected, window, cx);
            }
            ContextMenuAction::BatchDelete => {
                self.context_menu = None;
                let selected = self.effective_selected_books();
                self.request_batch_delete_books(selected, cx);
            }
            ContextMenuAction::ClearSelection => {
                self.context_menu = None;
                self.clear_multi_selection(cx);
            }
            ContextMenuAction::RevealInExplorer(path) => {
                self.context_menu = None;
                cx.reveal_path(&path);
            }
            ContextMenuAction::DeleteBook(book) => {
                self.context_menu = None;
                self.request_delete_book(book, cx);
            }
            ContextMenuAction::SearchKeyword {
                keyword,
                append_and,
            } => {
                self.context_menu = None;
                cx.write_to_clipboard(ClipboardItem::new_string(keyword.clone()));
                if self.pre_search_book_path.is_none() {
                    self.pre_search_book_path = self.selected_book().map(|b| b.path.clone());
                }
                let formatted_tok = if keyword.contains(' ')
                    || keyword.contains('\u{3000}')
                    || keyword.contains('|')
                    || keyword.starts_with('-')
                    || keyword == "OR"
                {
                    format!("\"{}\"", keyword)
                } else {
                    keyword.clone()
                };
                self.search_input.update(cx, |ti, cx| {
                    if append_and {
                        let cur = ti.text().trim();
                        if cur.is_empty() {
                            ti.set_text(&formatted_tok, cx);
                        } else {
                            let kw_lower = keyword.to_lowercase();
                            let already_present = parse_search_tokens(cur).is_some_and(|parsed| {
                                parsed
                                    .include_groups
                                    .iter()
                                    .any(|group| group.len() == 1 && group[0] == kw_lower)
                            });
                            if !already_present {
                                let next = format!("{} {}", cur, formatted_tok);
                                ti.set_text(&next, cx);
                            }
                        }
                    } else {
                        ti.set_text(&formatted_tok, cx);
                    }
                });
                let applied = self.search_input.read(cx).text().to_string();
                self.record_search_history(&applied, cx);
                self.rebuild_filtered_indices(cx);
                self.scroll_to_selected_nearest();
            }
        }
        cx.notify();
    }

}
