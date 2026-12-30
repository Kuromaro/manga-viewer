use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{
    should_auto_check, should_notify_update, ConfigManager, SupportedFormat, ThemeMode,
    UpdateVersion, WindowMaterial, WindowState,
};
use parking_lot::Mutex;

use crate::i18n;
use crate::platform::hooks::PlatformHooks;
use crate::platform::updater::{
    cleanup_stale_update_temp_dir, detect_current_channel, fetch_latest_release,
    launch_updater_for_release, now_unix_epoch, open_url_in_browser, ReleaseCheckResult,
    UpdateState, CURRENT_APP_VERSION,
};
use crate::platform::windows::{
    detect_system_dark_mode, find_missing_recent_folders,
    install_second_instance_listener, logical_to_physical_window_state,
};
use crate::reader::{ReaderEvent, ReaderView};
use crate::settings::{SettingsModal, SettingsModalEvent};
use crate::shelf::{ShelfEvent, ShelfView, ThumbnailProgressSnapshot};
use crate::ui::image_cache::TextureGcQueue;
use crate::ui::theme::{to_gpui_background, ThemeTokens};
use crate::ui::components::format_thousands;
use crate::ui::icon::{spinning_icon, IconName};
use crate::ui::toast::{render_toast, ToastState};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveView {
    Shelf,
    Reader,
}

pub struct MangaApp {
    focus_handle: FocusHandle,
    config_manager: Arc<Mutex<ConfigManager>>,
    gc: TextureGcQueue,
    hooks: PlatformHooks,
    theme: ThemeTokens,
    window_material: WindowMaterial,
    active_view: ActiveView,
    current_book_path: Option<PathBuf>,

    shelf: Entity<ShelfView>,
    reader: Entity<ReaderView>,
    settings_modal: Option<Entity<SettingsModal>>,
    settings_sub: Option<Subscription>,
    update_state: UpdateState,
    toast: Option<ToastState>,
    _subscriptions: Vec<Subscription>,
}

impl MangaApp {
    pub fn new(
        config_manager: Arc<Mutex<ConfigManager>>,
        initial_arg: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_hooks(
            config_manager,
            initial_arg,
            PlatformHooks::windows_default(),
            window,
            cx,
        )
    }

    pub fn new_with_hooks(
        config_manager: Arc<Mutex<ConfigManager>>,
        initial_arg: Option<PathBuf>,
        hooks: PlatformHooks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (initial_theme_mode, initial_material) = {
            let mgr = config_manager.lock();
            (mgr.config().theme, mgr.config().window_material)
        };
        let theme = ThemeTokens::resolve_with_material_support(
            initial_theme_mode,
            initial_material,
            (hooks.is_mica_supported)(),
        );
        let gc = TextureGcQueue::new();
        let is_reader_active = Arc::new(AtomicBool::new(false));

        let (initial_folder, initial_book) = match initial_arg {
            Some(ref p) if p.is_dir() => (Some(p.clone()), None),
            Some(ref p) if p.is_file() && SupportedFormat::from_path(p).is_some() => {
                (p.parent().map(PathBuf::from), Some(p.clone()))
            }
            _ => (config_manager.lock().config().last_opened_folder.clone(), None),
        };

        let self_entity = cx.entity().clone();
        let reader_hooks = hooks.clone();
        let reader = cx.new(|cx| {
            ReaderView::new_with_hooks(
                Arc::clone(&config_manager),
                Arc::clone(&is_reader_active),
                gc.clone(),
                theme,
                reader_hooks,
                cx,
            )
        });

        let enable_watcher = hooks.enable_shelf_watcher;
        let shelf = cx.new(|cx| {
            let parent = self_entity.clone();
            ShelfView::new_with_watcher(
                Arc::clone(&config_manager),
                Arc::clone(&is_reader_active),
                gc.clone(),
                theme,
                initial_folder,
                enable_watcher,
                window,
                cx,
            )
            .on_event(move |ev, window, cx| {
                parent.update(cx, |app, cx| match ev {
                    ShelfEvent::OpenBook(path) => app.open_book(path, window, cx),
                    ShelfEvent::OpenSettings => app.open_settings(window, cx),
                    ShelfEvent::ShowToast { message, is_error } => {
                        app.show_toast(message, is_error, cx);
                    }
                });
            })
        });

        let reader_sub = cx.subscribe_in(&reader, window, |app, _, ev: &ReaderEvent, window, cx| {
            match ev {
                ReaderEvent::BackToShelf => {
                    app.active_view = ActiveView::Shelf;
                    let last_book = app.current_book_path.take();
                    cx.set_cursor_hide_mode(CursorHideMode::OnTyping);
                    app.apply_window_appearance(window);
                    app.shelf.update(cx, |s, cx| {
                        s.on_return_from_reader(last_book.as_deref(), cx);
                    });
                    let h = app.shelf.read(cx).focus_handle(cx);
                    window.focus(&h, cx);
                    cx.notify();
                }
                ReaderEvent::OpenFailed(msg) => {
                    if app.reader.read(cx).has_loaded_content() {
                        app.current_book_path = app.reader.read(cx).book_path().cloned();
                        app.show_toast(msg.clone(), true, cx);
                        cx.notify();
                        return;
                    }
                    if window.is_fullscreen() {
                        window.toggle_fullscreen();
                    }
                    app.reader.update(cx, |r, _| r.close_book());
                    app.active_view = ActiveView::Shelf;
                    app.current_book_path = None;
                    cx.set_cursor_hide_mode(CursorHideMode::OnTyping);
                    app.apply_window_appearance(window);
                    app.shelf.update(cx, |s, cx| s.on_return_from_reader(None, cx));
                    let h = app.shelf.read(cx).focus_handle(cx);
                    window.focus(&h, cx);
                    app.show_toast(msg.clone(), true, cx);
                    cx.notify();
                }
                ReaderEvent::OpenAdjacentBook(delta) => {
                    app.open_adjacent_book(*delta, window, cx);
                }
                ReaderEvent::CoverUpdated {
                    book_path,
                    jpeg_bytes,
                    token_path,
                } => {
                    app.shelf.update(cx, |s, cx| {
                        s.update_thumbnail_from_bytes(
                            book_path,
                            jpeg_bytes,
                            Some(token_path.clone()),
                            cx,
                        );
                    });
                }
                ReaderEvent::ShowToast { message, is_error } => {
                    app.show_toast(message.clone(), *is_error, cx);
                }
            }
        });

        // ウィンドウ終了時にウィンドウ座標とサイズを永続化し、開いているアーカイブ・ワーカーを安全解放する
        let cfg_close = Arc::clone(&config_manager);
        let reader_close = reader.clone();
        let shelf_close = shelf.clone();
        let is_min_close = Arc::clone(&hooks.is_own_window_minimized);
        window.on_window_should_close(cx, move |window, cx| {
            let is_full = window.is_fullscreen();
            let wb = window.window_bounds();
            let b = wb.get_bounds();
            let is_min = (is_min_close)()
                || b.origin.x <= px(-16000.)
                || b.origin.y <= px(-16000.);

            if !is_full && !is_min {
                let scale = window.scale_factor().max(0.5);
                let is_max = window.is_maximized();
                let mut mgr = cfg_close.lock();
                let next_state = if is_max {
                    match mgr.config().window_state.as_ref() {
                        Some(prev) => WindowState {
                            x: prev.x,
                            y: prev.y,
                            width: prev.width.max(640),
                            height: prev.height.max(480),
                            is_maximized: true,
                        },
                        None => logical_to_physical_window_state(
                            f32::from(b.origin.x),
                            f32::from(b.origin.y),
                            f32::from(b.size.width),
                            f32::from(b.size.height),
                            scale,
                            true,
                        ),
                    }
                } else {
                    logical_to_physical_window_state(
                        f32::from(b.origin.x),
                        f32::from(b.origin.y),
                        f32::from(b.size.width),
                        f32::from(b.size.height),
                        scale,
                        false,
                    )
                };
                mgr.config_mut().window_state = Some(next_state);
                let _ = mgr.save();
            }
            shelf_close.update(cx, |s, _| s.shutdown_background_work());
            reader_close.update(cx, |r, _| r.close_book_sync());
            true
        });

        // 2重起動インスタンスからの WM_COPYDATA 引数転送を受信するフックを登録（有界チャネル）
        if hooks.enable_second_instance_listener {
            let (ipc_tx, ipc_rx) = flume::bounded::<PathBuf>(32);
            let ipc_tx_reg = ipc_tx.clone();
            if !install_second_instance_listener(ipc_tx_reg.clone()) {
                cx.spawn(async move |_, cx| {
                    for _ in 0..10 {
                        cx.background_executor()
                            .timer(Duration::from_millis(50))
                            .await;
                        if install_second_instance_listener(ipc_tx_reg.clone()) {
                            break;
                        }
                    }
                })
                .detach();
            }
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(path) = ipc_rx.recv_async().await {
                    let ok = this
                        .update_in(cx, |app, window, cx| {
                            app.handle_second_instance_path(path, window, cx);
                        })
                        .is_ok();
                    if !ok {
                        break;
                    }
                }
            })
            .detach();
        }

        // 起動時：存在しない履歴フォルダとキャッシュDBのバックグラウンド自動掃除
        if hooks.enable_startup_recent_cleanup {
            let recent_paths_to_check: Vec<PathBuf> = config_manager
                .lock()
                .config()
                .recent_folders
                .iter()
                .map(|e| e.path.clone())
                .collect();
            if !recent_paths_to_check.is_empty() {
                let app_config_manager_cleanup = Arc::clone(&config_manager);
                cx.spawn(async move |this, cx| {
                    let missing = cx
                        .background_executor()
                        .spawn(async move { find_missing_recent_folders(&recent_paths_to_check) })
                        .await;
                    if !missing.is_empty() {
                        let config_manager = Arc::clone(&app_config_manager_cleanup);
                        let db_paths_opt = this
                            .update(cx, |app, cx| {
                                let db_paths = {
                                    let mut mgr = app.config_manager.lock();
                                    crate::platform::windows::apply_missing_recent_folders_cleanup_memory(
                                        &mut mgr, &missing,
                                    )
                                };
                                if db_paths.is_some() {
                                    app.shelf.update(cx, |_, cx| cx.notify());
                                    cx.notify();
                                }
                                db_paths
                            })
                            .ok()
                            .flatten();
                        if let Some(db_paths) = db_paths_opt {
                            cx.background_executor()
                                .spawn(async move {
                                    {
                                        let _cache_guard =
                                            crate::shelf::thumbnail_worker::write_cache_op_guard();
                                        for db_path in db_paths {
                                            manga_core::store::remove_redb_file(&db_path);
                                        }
                                    }
                                    let _ = config_manager.lock().save();
                                })
                                .await;
                        }
                    }
                })
                .detach();
            }
        }

        // Windows システムテーマ変更の動的追従（ThemeMode::System 時のみレジストリ参照）
        if hooks.enable_system_theme_polling {
            let mut last_sys_dark = detect_system_dark_mode();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(2))
                        .await;
                    let Ok(is_system_mode) = this.read_with(cx, |app, _| {
                        app.config_manager.lock().config().theme == ThemeMode::System
                    }) else {
                        break;
                    };
                    if !is_system_mode {
                        continue;
                    }
                    let now_dark = detect_system_dark_mode();
                    if now_dark == last_sys_dark {
                        continue;
                    }
                    last_sys_dark = now_dark;
                    let ok = this
                        .update(cx, |app, cx| {
                            let mode = app.config_manager.lock().config().theme;
                            if mode == ThemeMode::System {
                                let material = app.window_material;
                                let next_theme = ThemeTokens::resolve_with_material_support(
                                    ThemeMode::System,
                                    material,
                                    (app.hooks.is_mica_supported)(),
                                );
                                app.theme = next_theme;
                                (app.hooks.set_window_dark_mode)(next_theme.is_dark);
                                app.shelf.update(cx, |s, cx| s.set_theme(next_theme, cx));
                                app.reader.update(cx, |r, cx| r.set_theme(next_theme, cx));
                                if let Some(modal) = &app.settings_modal {
                                    modal.update(cx, |m, cx| m.set_system_theme(next_theme, cx));
                                }
                                cx.notify();
                            }
                        })
                        .is_ok();
                    if !ok {
                        break;
                    }
                }
            })
            .detach();
        }

        let mut app = Self {
            focus_handle: cx.focus_handle(),
            config_manager,
            gc,
            hooks,
            theme,
            window_material: initial_material,
            active_view: ActiveView::Shelf,
            current_book_path: None,
            shelf,
            reader,
            settings_modal: None,
            settings_sub: None,
            update_state: UpdateState::Idle,
            toast: None,
            _subscriptions: vec![reader_sub],
        };

        // 起動時：古い更新一時ファイル掃除 & 24時間間隔のバックグラウンド更新チェック
        if app.hooks.enable_startup_update_check {
            let (auto_enabled, last_epoch) = {
                let mgr = app.config_manager.lock();
                (
                    mgr.config().check_updates_on_startup,
                    mgr.config().last_update_check_epoch,
                )
            };
            let should_check = auto_enabled && should_auto_check(last_epoch, now_unix_epoch());
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .spawn(async move { cleanup_stale_update_temp_dir() })
                    .await;
                if should_check {
                    let _ = this.update(cx, |app, cx| {
                        app.start_update_check(false, cx);
                    });
                }
            })
            .detach();
        }

        if let Some(book_path) = initial_book {
            app.open_book(book_path, window, cx);
        } else {
            app.apply_window_appearance(window);
            let h = app.shelf.read(cx).focus_handle(cx);
            window.focus(&h, cx);
        }

        app
    }

    fn apply_window_appearance(&self, window: &Window) {
        let appearance = match self.active_view {
            // リーダー表示中は没入感を損なわないよう常に不透明純黒を維持する
            ActiveView::Reader => WindowBackgroundAppearance::Opaque,
            ActiveView::Shelf => to_gpui_background(self.window_material, (self.hooks.is_mica_supported)()),
        };
        window.set_background_appearance(appearance);
        (self.hooks.set_window_dark_mode)(self.theme.is_dark);
    }

    fn open_book(&mut self, book_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.active_view = ActiveView::Reader;
        self.current_book_path = Some(book_path.clone());
        cx.set_cursor_hide_mode(CursorHideMode::OnTypingAndAction);
        self.apply_window_appearance(window);
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let phys_w = (f32::from(viewport.width) * scale).round().max(0.0) as u32;
        let phys_h = (f32::from(viewport.height) * scale).round().max(0.0) as u32;
        self.reader.update(cx, |r, cx| {
            r.seed_stage_phys_size_if_unset((phys_w, phys_h));
            r.open_book(book_path, cx);
            r.focus(window, cx);
        });
        cx.notify();
    }

    fn open_adjacent_book(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let books = self.shelf.read(cx).books_in_display_order();
        if books.is_empty() {
            return;
        }
        let cur_idx = self
            .current_book_path
            .as_ref()
            .and_then(|cur| books.iter().position(|p| p == cur))
            .unwrap_or(0);
        let next_idx = (cur_idx as isize) + delta;
        if next_idx < 0 || next_idx >= books.len() as isize {
            let s = i18n::t();
            let msg = if delta > 0 {
                s.app_last_book
            } else {
                s.app_first_book
            };
            self.show_toast(msg.to_string(), false, cx);
            return;
        }
        let target = books[next_idx as usize].clone();
        self.open_book(target, window, cx);
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_modal.is_some() {
            return;
        }
        let initial_update_state = self.update_state.clone();
        let modal = cx.new(|cx| {
            let mut m = SettingsModal::new(Arc::clone(&self.config_manager), self.theme, cx);
            m.set_update_state(initial_update_state, cx);
            m
        });
        let sub = cx.subscribe_in(&modal, window, |app, _, ev: &SettingsModalEvent, window, cx| {
            match ev {
                SettingsModalEvent::BeforeCacheOp => {
                    app.shelf.update(cx, |s, _| s.cancel_thumbnail_work());
                }
                SettingsModalEvent::Closed => {
                    app.settings_modal = None;
                    app.settings_sub = None;
                    app.restore_active_focus(window, cx);
                    cx.notify();
                }
                SettingsModalEvent::CacheCleared => {
                    app.shelf.update(cx, |s, cx| s.reload_current_folder(cx));
                }
                SettingsModalEvent::CheckForUpdates => {
                    app.start_update_check(true, cx);
                }
                SettingsModalEvent::StartUpdate => {
                    app.start_update_install(cx);
                }
                SettingsModalEvent::SkipUpdateVersion(ver) => {
                    app.skip_update_version(ver.clone(), cx);
                }
                SettingsModalEvent::OpenReleasePage(url) => {
                    if let Err(err) = open_url_in_browser(url) {
                        app.show_toast(format!("{}: {err}", i18n::t().update_error_prefix), true, cx);
                    }
                }
                SettingsModalEvent::ShowToast { message, is_error } => {
                    app.show_toast(message.clone(), *is_error, cx);
                }
                SettingsModalEvent::AppearanceChanged => {
                    let (mode, material, reader_bg_rgb) = {
                        let mgr = app.config_manager.lock();
                        let cfg = mgr.config();
                        (
                            cfg.theme,
                            cfg.window_material,
                            cfg.reader_background
                                .resolve_rgb(&cfg.reader_background_custom),
                        )
                    };
                    app.window_material = material;
                    let next_theme = ThemeTokens::resolve_with_material_support(
                        mode,
                        material,
                        (app.hooks.is_mica_supported)(),
                    );
                    app.theme = next_theme;
                    app.shelf.update(cx, |s, cx| s.set_theme(next_theme, cx));
                    app.reader.update(cx, |r, cx| {
                        r.set_theme(next_theme, cx);
                        r.set_reader_background(reader_bg_rgb, cx);
                    });
                    app.apply_window_appearance(window);
                    cx.notify();
                }
                SettingsModalEvent::NgKeywordsChanged => {
                    app.shelf.update(cx, |s, cx| s.reload_current_folder(cx));
                }
            }
        });
        self.settings_sub = Some(sub);
        let focus_h = modal.read(cx).focus_handle(cx);
        window.focus(&focus_h, cx);
        self.settings_modal = Some(modal);
        cx.notify();
    }

    fn set_update_state(&mut self, next: UpdateState, cx: &mut Context<Self>) {
        let skipped = self
            .config_manager
            .lock()
            .config()
            .skipped_update_version
            .clone();
        let current = UpdateVersion::parse(CURRENT_APP_VERSION);
        let badge_version = match (&next, current) {
            (UpdateState::Available(rel), Some(cur))
                if should_notify_update(rel.version, cur, skipped.as_deref()) =>
            {
                Some(rel.version.to_string())
            }
            _ => None,
        };
        self.update_state = next.clone();
        self.shelf
            .update(cx, |s, cx| s.set_update_badge_version(badge_version, cx));
        if let Some(modal) = &self.settings_modal {
            modal.update(cx, |m, cx| m.set_update_state(next, cx));
        }
        cx.notify();
    }

    fn start_update_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.update_state.is_busy() {
            return;
        }
        let cached_etag = if manual {
            None
        } else {
            self.config_manager.lock().config().last_update_etag.clone()
        };
        self.set_update_state(UpdateState::Checking, cx);
        let cfg_mgr = Arc::clone(&self.config_manager);

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { fetch_latest_release(cached_etag.as_deref()) })
                .await;
            let now_epoch = now_unix_epoch();

            match res {
                Ok(ReleaseCheckResult::NotModified) => {
                    let _ = cx
                        .background_executor()
                        .spawn(async move {
                            let mut mgr = cfg_mgr.lock();
                            mgr.config_mut().last_update_check_epoch = Some(now_epoch);
                            let _ = mgr.save();
                        })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.set_update_state(
                            UpdateState::UpToDate {
                                checked_at_epoch: now_epoch,
                            },
                            cx,
                        );
                    });
                }
                Ok(ReleaseCheckResult::Found { release, etag }) => {
                    let current = UpdateVersion::parse(CURRENT_APP_VERSION);
                    let is_newer = current
                        .map(|cur| release.version.is_newer_than(cur))
                        .unwrap_or(false);
                    let skipped = {
                        let mut mgr = cfg_mgr.lock();
                        mgr.config_mut().last_update_check_epoch = Some(now_epoch);
                        // 新バージョン検出時は ETag を保持しない（翌日の 304 Not Modified で UpToDate と誤認されるのを防ぐ）
                        if is_newer {
                            mgr.config_mut().last_update_etag = None;
                        } else if let Some(tag) = etag {
                            mgr.config_mut().last_update_etag = Some(tag);
                        }
                        let skipped = mgr.config().skipped_update_version.clone();
                        let _ = mgr.save();
                        skipped
                    };
                    let should_notify = current
                        .map(|cur| should_notify_update(release.version, cur, skipped.as_deref()))
                        .unwrap_or(false);

                    let _ = this.update(cx, |app, cx| {
                        if is_newer {
                            let ver_str = release.version.to_string();
                            app.set_update_state(UpdateState::Available(release), cx);
                            // 読書中の割り込みを避け、本棚表示中のみ控えめにトースト通知
                            if (manual || should_notify) && app.active_view == ActiveView::Shelf {
                                app.show_toast(i18n::fmt_update_available(&ver_str), false, cx);
                            }
                        } else {
                            app.set_update_state(
                                UpdateState::UpToDate {
                                    checked_at_epoch: now_epoch,
                                },
                                cx,
                            );
                        }
                    });
                }
                Err(err) => {
                    let _ = this.update(cx, |app, cx| {
                        if manual {
                            app.set_update_state(UpdateState::Error(err), cx);
                        } else {
                            // 起動時自動チェックのネットワークエラーは静かに Idle に戻す
                            app.set_update_state(UpdateState::Idle, cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    fn start_update_install(&mut self, cx: &mut Context<Self>) {
        if self.update_state.is_busy() {
            return;
        }
        let Some(release) = self.update_state.available_release().cloned() else {
            return;
        };
        let channel = detect_current_channel();
        let is_dark = self.theme.is_dark;
        let locale_ja = i18n::current_locale() == i18n::Locale::Ja;

        match launch_updater_for_release(&release, channel, is_dark, locale_ja) {
            Ok(()) => {
                // アップデーター起動成功後は確認なしで即座に既存終了経路（設定保存・redb/アーカイブ解放）へ入る
                (self.hooks.close_own_window)();
            }
            Err(err) => {
                self.set_update_state(UpdateState::Error(err.clone()), cx);
                self.show_toast(
                    format!("{}: {err}", i18n::t().update_error_prefix),
                    true,
                    cx,
                );
            }
        }
    }

    fn skip_update_version(&mut self, version: String, cx: &mut Context<Self>) {
        {
            let mut mgr = self.config_manager.lock();
            mgr.config_mut().skipped_update_version = Some(version.clone());
            let _ = mgr.save();
        }
        let next_state = self.update_state.clone();
        self.set_update_state(next_state, cx);
        self.show_toast(i18n::fmt_update_skipped_toast(&version), false, cx);
    }

    fn restore_active_focus(&self, window: &mut Window, cx: &mut App) {
        let h = match self.active_view {
            ActiveView::Shelf => self.shelf.read(cx).focus_handle(cx),
            ActiveView::Reader => self.reader.read(cx).focus_handle(cx),
        };
        window.focus(&h, cx);
    }

    fn show_toast(&mut self, message: String, is_error: bool, cx: &mut Context<Self>) {
        let toast = if is_error {
            ToastState::error(message)
        } else {
            ToastState::info(message)
        };
        let dur = if is_error {
            Duration::from_secs(4)
        } else {
            Duration::from_secs(2)
        };
        let toast_id = toast.id;
        self.toast = Some(toast);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(dur + Duration::from_millis(30))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.toast.as_ref().is_some_and(|t| t.id == toast_id) {
                    app.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn on_external_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_modal.is_some() {
            return;
        }
        let dropped = paths.paths();
        if dropped.is_empty() {
            return;
        }
        match self.active_view {
            ActiveView::Shelf => {
                self.shelf.update(cx, |s, cx| {
                    s.handle_external_paths(dropped, window, cx);
                });
            }
            ActiveView::Reader => {
                if let Some(dir) = dropped.iter().find(|p| p.is_dir()) {
                    let dir = dir.clone();
                    if window.is_fullscreen() {
                        window.toggle_fullscreen();
                    }
                    self.reader.update(cx, |r, _| r.close_book());
                    self.active_view = ActiveView::Shelf;
                    self.current_book_path = None;
                    cx.set_cursor_hide_mode(CursorHideMode::OnTyping);
                    self.apply_window_appearance(window);
                    self.shelf.update(cx, |s, cx| {
                        s.load_folder(dir, cx);
                        s.focus(window, cx);
                    });
                    cx.notify();
                } else if let Some(book) = dropped
                    .iter()
                    .find(|p| p.is_file() && SupportedFormat::from_path(p).is_some())
                {
                    self.open_book(book.clone(), window, cx);
                }
            }
        }
    }

    fn handle_second_instance_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_dir = path.is_dir();
        let is_book = path.is_file() && SupportedFormat::from_path(&path).is_some();
        if !is_dir && !is_book {
            return;
        }
        if self
            .settings_modal
            .as_ref()
            .is_some_and(|m| m.read(cx).is_clearing_cache())
        {
            self.show_toast(
                i18n::t().storage_clearing.to_string(),
                true,
                cx,
            );
            return;
        }
        if self.settings_modal.is_some() {
            self.settings_modal = None;
            self.settings_sub = None;
        }
        if is_dir {
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            self.reader.update(cx, |r, _| r.close_book());
            self.active_view = ActiveView::Shelf;
            self.current_book_path = None;
            cx.set_cursor_hide_mode(CursorHideMode::OnTyping);
            self.apply_window_appearance(window);
            self.shelf.update(cx, |s, cx| s.load_folder(path, cx));
            let h = self.shelf.read(cx).focus_handle(cx);
            window.focus(&h, cx);
            cx.notify();
        } else if is_book {
            if let Some(parent) = path.parent() {
                let parent_dir = parent.to_path_buf();
                self.shelf.update(cx, |s, cx| s.load_folder(parent_dir, cx));
            }
            self.open_book(path, window, cx);
        }
    }

    #[doc(hidden)]
    pub fn is_reader_active(&self) -> bool {
        self.active_view == ActiveView::Reader
    }

    #[doc(hidden)]
    pub fn is_settings_open(&self) -> bool {
        self.settings_modal.is_some()
    }

    #[doc(hidden)]
    pub fn current_book_path(&self) -> Option<&PathBuf> {
        self.current_book_path.as_ref()
    }

    #[doc(hidden)]
    pub fn last_toast_message(&self) -> Option<&str> {
        self.toast.as_ref().map(|t| t.message.as_str())
    }

    #[doc(hidden)]
    pub fn shelf_entity(&self) -> &Entity<ShelfView> {
        &self.shelf
    }

    #[doc(hidden)]
    pub fn reader_entity(&self) -> &Entity<ReaderView> {
        &self.reader
    }

    #[doc(hidden)]
    pub fn settings_modal_entity(&self) -> Option<&Entity<SettingsModal>> {
        self.settings_modal.as_ref()
    }

    #[doc(hidden)]
    pub fn theme_is_dark(&self) -> bool {
        self.theme.is_dark
    }

    #[doc(hidden)]
    pub fn trigger_external_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let external = ExternalPaths(paths.into());
        self.on_external_drop(&external, window, cx);
    }
}

impl Focusable for MangaApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MangaApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 退避済み画像を DirectX 11 アトラスから確実に解放する
        self.gc.drain(window);

        let theme = self.theme;
        let toast_opt = self.toast.as_ref().filter(|t| t.is_active()).cloned();
        let thumb_progress = if self.active_view == ActiveView::Shelf {
            self.shelf.read(cx).thumbnail_progress()
        } else {
            None
        };
        let has_overlay = toast_opt.is_some() || thumb_progress.is_some();

        div()
            .id("manga-app-root")
            .track_focus(&self.focus_handle)
            .on_drop::<ExternalPaths>(cx.listener(Self::on_external_drop))
            .relative()
            .size_full()
            .child(match self.active_view {
                ActiveView::Shelf => self.shelf.clone().into_any_element(),
                ActiveView::Reader => self.reader.clone().into_any_element(),
            })
            .when_some(self.settings_modal.clone(), |el, modal| el.child(modal))
            .when(has_overlay, |el| {
                el.child(
                    div()
                        .absolute()
                        .right(px(22.))
                        .bottom(px(18.))
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(8.))
                        .when_some(toast_opt, |col, t| col.child(render_toast(&t, theme)))
                        .when_some(thumb_progress, |col, progress| {
                            col.child(render_thumbnail_progress_pill(progress, theme))
                        }),
                )
            })
    }
}

fn render_thumbnail_progress_pill(
    progress: ThumbnailProgressSnapshot,
    theme: ThemeTokens,
) -> AnyElement {
    let ratio = progress.ratio();
    div()
        .id("thumbnail-progress-pill")
        .w(px(240.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(10.))
        .bg(theme.surface_elevated)
        .border_1()
        .border_color(theme.border_hover)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(spinning_icon(IconName::RefreshCw, px(13.), theme.accent))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .child(i18n::t().app_thumb_generating),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .child(format!(
                            "{} / {}",
                            format_thousands(progress.ready),
                            format_thousands(progress.total)
                        )),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(3.))
                .rounded_full()
                .bg(theme.bg_tertiary)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(ratio))
                        .rounded_full()
                        .bg(theme.accent),
                ),
        )
        .into_any_element()
}
