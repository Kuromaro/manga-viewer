use std::path::PathBuf;
use std::sync::Arc;

use gpui::*;
use manga_core::{LibraryManager, StoragePaths};

use super::helpers::resolve_preview_cache_dir;
use super::{is_same_cache_dir, SettingsModal, SettingsModalEvent};
use crate::i18n;
use crate::ui::modal::ConfirmModalState;

impl SettingsModal {
    pub(in crate::settings) fn refresh_cache_size(&mut self, cx: &mut Context<Self>) {
        let dir = self.preview_cache_dir.clone();
        let expected_dir = dir.clone();
        self.cache_size_bytes = None;
        cx.spawn(async move |this, cx| {
            let size = cx
                .background_executor()
                .spawn(async move { LibraryManager::calculate_cache_size(&dir).unwrap_or(0) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.preview_cache_dir != expected_dir {
                    return;
                }
                view.cache_size_bytes = Some(size);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::settings) fn request_clear_cache(&mut self, cx: &mut Context<Self>) {
        if self.is_clearing_cache {
            return;
        }
        let ent = cx.entity().clone();
        let s = i18n::t();
        self.confirm_dialog = Some(ConfirmModalState {
            title: s.settings_clear_cache_title.into(),
            message: s.settings_clear_cache_message.into(),
            confirm_label: s.settings_clear_cache_confirm.into(),
            cancel_label: s.cancel.into(),
            is_danger: true,
            focused_button: ConfirmModalState::default_focus(true),
            on_confirm: Arc::new(move |window, cx| {
                ent.update(cx, |this, cx| {
                    this.confirm_dialog = None;
                    window.focus(&this.focus_handle, cx);
                    this.execute_clear_cache(cx);
                });
            }),
        });
        cx.notify();
    }

    fn execute_clear_cache(&mut self, cx: &mut Context<Self>) {
        if self.is_clearing_cache || self.preview_cache_dir != self.active_cache_dir {
            return;
        }
        self.is_clearing_cache = true;
        cx.emit(SettingsModalEvent::BeforeCacheOp);
        cx.notify();

        let dir = self.active_cache_dir.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let _io_guard = crate::shelf::thumbnail_worker::lock_thumbnail_io();
                    crate::reader::loader::flush_book_store_updates();
                    let _cache_guard = crate::shelf::thumbnail_worker::write_cache_op_guard();
                    let _ = manga_core::store::clear_cache_stores(&dir);
                    LibraryManager::clear_cache(&dir)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.is_clearing_cache = false;
                match res {
                    Ok(()) => {
                        view.refresh_cache_size(cx);
                        cx.emit(SettingsModalEvent::CacheCleared);
                        cx.emit(SettingsModalEvent::ShowToast {
                            message: i18n::t().settings_cache_cleared.to_string(),
                            is_error: false,
                        });
                    }
                    Err(e) => {
                        cx.emit(SettingsModalEvent::ShowToast {
                            message: format!("{}: {}", i18n::t().settings_cache_clear_failed_prefix, e),
                            is_error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::settings) fn pick_custom_cache_dir(&mut self, cx: &mut Context<Self>) {
        if self.is_clearing_cache {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(i18n::t().settings_pick_cache_dir_prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(dir) = paths.into_iter().next() {
                    let _ = this.update(cx, |view, cx| {
                        if manga_core::is_unc_path(&dir) {
                            cx.emit(SettingsModalEvent::ShowToast {
                                message: i18n::t().settings_cache_unc_unsupported.to_string(),
                                is_error: true,
                            });
                            return;
                        }
                        view.request_cache_dir_change(Some(dir), cx);
                    });
                }
            }
        })
        .detach();
    }

    pub(in crate::settings) fn request_cache_dir_change(&mut self, next_dir: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.is_clearing_cache || next_dir == self.draft.custom_cache_dir {
            return;
        }
        let target_preview = resolve_preview_cache_dir(next_dir.as_deref(), &self.default_cache_dir);
        let s = i18n::t();
        let message = i18n::fmt_change_cache_dir_message(&target_preview.display().to_string());
        let ent = cx.entity().clone();
        let next_for_confirm = next_dir;
        self.confirm_dialog = Some(ConfirmModalState {
            title: s.settings_change_cache_dir_title.into(),
            message: message.into(),
            confirm_label: s.settings_change_cache_dir_confirm.into(),
            cancel_label: s.cancel.into(),
            is_danger: false,
            focused_button: ConfirmModalState::default_focus(false),
            on_confirm: Arc::new(move |window, cx| {
                let target = next_for_confirm.clone();
                ent.update(cx, |this, cx| {
                    this.confirm_dialog = None;
                    window.focus(&this.focus_handle, cx);
                    this.execute_cache_dir_change(target, cx);
                });
            }),
        });
        cx.notify();
    }

    fn execute_cache_dir_change(&mut self, next_dir: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.is_clearing_cache {
            return;
        }
        self.is_clearing_cache = true;
        cx.emit(SettingsModalEvent::BeforeCacheOp);
        cx.notify();

        let default_cache_dir = self.default_cache_dir.clone();
        let active_cache_dir = self.active_cache_dir.clone();
        let config_manager = Arc::clone(&self.config_manager);
        let next_dir_worker = next_dir.clone();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    if let Some(ref custom) = next_dir_worker {
                        let target = resolve_preview_cache_dir(Some(custom), &default_cache_dir);
                        if !StoragePaths::can_write_to_dir(&target) {
                            return Err(i18n::t().settings_cache_dir_not_writable.to_string());
                        }
                    }
                    let _io_guard = crate::shelf::thumbnail_worker::lock_thumbnail_io();
                    let new_effective_dir = {
                        let mut mgr = config_manager.lock();
                        let prev_custom_cache_dir = mgr.config().custom_cache_dir.clone();
                        mgr.config_mut().custom_cache_dir = next_dir_worker.clone();
                        mgr.update_effective_cache_dir();
                        if let Err(e) = mgr.save() {
                            mgr.config_mut().custom_cache_dir = prev_custom_cache_dir;
                            mgr.update_effective_cache_dir();
                            return Err(format!("{}: {}", i18n::t().settings_save_failed_prefix, e));
                        }
                        mgr.effective_cache_dir()
                    };
                    crate::reader::loader::flush_book_store_updates();
                    let _cache_guard = crate::shelf::thumbnail_worker::write_cache_op_guard();
                    let _ = manga_core::store::clear_cache_stores(&active_cache_dir);
                    if !is_same_cache_dir(&new_effective_dir, &active_cache_dir) {
                        let _ = LibraryManager::clear_cache(&active_cache_dir);
                    }
                    Ok(new_effective_dir)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.is_clearing_cache = false;
                match res {
                    Ok(new_effective_dir) => {
                        view.draft.custom_cache_dir = next_dir;
                        view.active_cache_dir = new_effective_dir.clone();
                        view.preview_cache_dir = new_effective_dir;
                        view.refresh_cache_size(cx);
                        cx.emit(SettingsModalEvent::CacheCleared);
                        cx.emit(SettingsModalEvent::ShowToast {
                            message: i18n::t().settings_cache_dir_changed.to_string(),
                            is_error: false,
                        });
                    }
                    Err(message) => {
                        cx.emit(SettingsModalEvent::ShowToast {
                            message,
                            is_error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
