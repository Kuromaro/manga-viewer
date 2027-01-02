use std::collections::HashSet;
use std::path::PathBuf;

use gpui::*;
use manga_core::{normalize_folder_path, LibraryManager, MangaBookItem, SupportedFormat};

use super::super::{ShelfEvent, ShelfView};
use crate::i18n;
use crate::shelf::dialogs::{
    DeleteConfirmAction, DeleteConfirmModalState, DropImportAction, DropImportModalState,
};
use crate::ui::components::format_thousands;

impl ShelfView {
    pub(in crate::shelf) fn request_batch_delete_books(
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

    pub(in crate::shelf) fn handle_delete_confirm_action(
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

    pub(in crate::shelf) fn confirm_delete_modal(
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

    pub(in crate::shelf) fn request_delete_book(&mut self, book: MangaBookItem, cx: &mut Context<Self>) {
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

    pub(in crate::shelf) fn handle_drop_action(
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

}
