use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui::*;
use manga_core::{
    detect_duplicate_books, normalize_folder_path, parse_search_tokens, BookNameParser,
    LibraryManager, MangaBookItem, SupportedFormat,
};

use super::{ShelfEvent, ShelfView};
use crate::shelf::dialogs::{
    apply_bracket_suggestion, clean_rename_base, collect_rename_suggestion_items,
    validate_and_build_new_filename, ContextMenuAction, DropImportAction, DropImportModalState,
    DuplicatePreGenAction, DuplicatePreGenFocus, DuplicatePreGenModalState, RenameAction,
    RenameFocus, RenameModalState,
};
use crate::shelf::thumbnail_worker::{
    spawn_cached_thumbnails_loader, spawn_duplicate_pregen_worker, PreGenProgressEvent,
};
use crate::i18n;
use crate::ui::components::format_thousands;
use crate::ui::modal::ConfirmModalState;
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
                    view.is_checking_duplicates = false;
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
                view.duplicate_result = Some(result);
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
                        self.failed_thumbs.remove(&old_path);
                        self.queued_thumbs.remove(&old_path);
                        self.queued_uncached.remove(&old_path);
                        if let Some(slot) = self.all_books.iter_mut().find(|b| b.path == old_path) {
                            *slot = updated_item;
                        }
                        let sort_order = self.config_snapshot().sort_order;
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

    pub(super) fn request_delete_book(&mut self, book: MangaBookItem, cx: &mut Context<Self>) {
        let self_entity = cx.entity().clone();
        let target_path = book.path.clone();
        let thumb_path = book.thumbnail_path.clone();
        let name = book.file_name.clone();

        self.context_menu = None;
        let s = i18n::t();
        self.confirm_modal = Some(ConfirmModalState {
            title: s.shelf_delete_title.into(),
            message: i18n::fmt_delete_confirm_message(&name).into(),
            confirm_label: s.shelf_delete_confirm.into(),
            cancel_label: s.cancel.into(),
            is_danger: true,
            focused_button: ConfirmModalState::default_focus(true),
            on_confirm: Arc::new(move |window, cx| {
                self_entity.update(cx, |view, cx| {
                    view.confirm_modal = None;
                    view.mark_internal_fs_action();
                    let cache_dir = view.effective_cache_dir();
                    match LibraryManager::delete_book_with_cache(
                        &target_path,
                        thumb_path.as_deref(),
                        Some(&cache_dir),
                    ) {
                        Ok(()) => {
                            view.mark_internal_fs_action();
                            view.thumbnails.remove(&target_path);
                            view.failed_thumbs.remove(&target_path);
                            view.queued_thumbs.remove(&target_path);
                            view.queued_uncached.remove(&target_path);
                            let prev_index = view.selected_index;
                            let deleted_selected = view
                                .selected_book()
                                .is_some_and(|b| b.path == target_path);
                            view.all_books.retain(|b| b.path != target_path);
                            view.refresh_duplicates_if_active();
                            view.rebuild_filtered_indices(cx);
                            if deleted_selected {
                                view.selected_index = if view.filtered_indices.is_empty() {
                                    None
                                } else {
                                    prev_index.map(|i| i.min(view.filtered_indices.len() - 1))
                                };
                            }
                            view.status_text = i18n::fmt_book_count(
                                view.all_books.len(),
                                &format_thousands(view.all_books.len()),
                            );
                            view.notify_toast(i18n::t().shelf_deleted_toast, false, window, cx);
                            view.focus(window, cx);
                            cx.notify();
                        }
                        Err(e) => {
                            view.notify_toast(
                                format!("{}: {}", i18n::t().shelf_delete_failed_prefix, e),
                                true,
                                window,
                                cx,
                            );
                            view.focus(window, cx);
                            cx.notify();
                        }
                    }
                });
            }),
        });
        cx.notify();
    }

    pub fn handle_external_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_importing_drop
            || self.rename_modal.is_some()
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
                    || keyword.starts_with('-')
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
                                parsed.include.iter().any(|t| t.to_lowercase() == kw_lower)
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
