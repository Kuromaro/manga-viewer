mod helpers;
pub mod licenses;
mod tabs;
mod ui_helpers;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{
    format_hex_color, parse_hex_color, AppConfig, ConfigManager, Language, LibraryManager,
    MouseAction, ReaderBackground, StoragePaths, ThemeMode, WindowMaterial,
};
use parking_lot::Mutex;

use crate::i18n;
use crate::platform::updater::UpdateState;

use crate::input_bindings::normalize_keystroke_to_config_str;
use crate::settings::helpers::{
    is_unc_path, resolve_preview_cache_dir, set_key_binding_slot, set_mouse_input_for_action,
    validate_ng_keyword_input, KeyActionField, MouseInputKey,
};
use crate::ui::icon::{icon, IconName};
use crate::ui::modal::{render_confirm_dialog, ConfirmKeyResult, ConfirmModalState};
use crate::ui::scrollbar::{
    render_vertical_scrollbar, ScrollbarController, ScrollbarProps, DEFAULT_MIN_THUMB_HEIGHT_PX,
    DEFAULT_TRACK_PAD_Y_PX,
};
use crate::ui::text_context_menu::{render_text_input_context_menu, TextInputContextMenuState};
use crate::ui::text_input::{TextInput, TextInputEvent};
use crate::ui::theme::ThemeTokens;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Appearance,
    Controls,
    Storage,
    NgKeywords,
    About,
}

impl SettingsTab {
    const ALL: &[Self] = &[
        Self::Appearance,
        Self::Controls,
        Self::Storage,
        Self::NgKeywords,
        Self::About,
    ];

    fn icon(self) -> IconName {
        match self {
            Self::Appearance => IconName::Sun,
            Self::Controls => IconName::Keyboard,
            Self::Storage => IconName::HardDrive,
            Self::NgKeywords => IconName::Tag,
            Self::About => IconName::Info,
        }
    }

    fn label(self) -> &'static str {
        let s = i18n::t();
        match self {
            Self::Appearance => s.settings_tab_appearance,
            Self::Controls => s.settings_tab_controls,
            Self::Storage => s.settings_tab_storage,
            Self::NgKeywords => s.settings_tab_ng_keywords,
            Self::About => s.settings_tab_about,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LicenseTab {
    Mit,
    Apache,
}

pub enum SettingsModalEvent {
    BeforeCacheOp,
    AppearanceChanged,
    NgKeywordsChanged,
    CacheCleared,
    CheckForUpdates,
    StartUpdate,
    SkipUpdateVersion(String),
    OpenReleasePage(String),
    Closed,
    ShowToast {
        message: String,
        is_error: bool,
    },
}

pub struct SettingsModal {
    focus_handle: FocusHandle,
    config_manager: Arc<Mutex<ConfigManager>>,
    draft: AppConfig,
    default_cache_dir: PathBuf,
    active_cache_dir: PathBuf,
    preview_cache_dir: PathBuf,

    theme: ThemeTokens,
    active_tab: SettingsTab,
    cache_size_bytes: Option<u64>,
    is_clearing_cache: bool,
    capturing_key: Option<(KeyActionField, usize)>,
    capturing_mouse: Option<MouseAction>,

    ng_input: Entity<TextInput>,
    editing_ng_index: Option<usize>,
    reader_bg_input: Entity<TextInput>,
    license_search_input: Entity<TextInput>,
    selected_license: Option<LicenseTab>,
    update_state: UpdateState,
    show_update_notes: bool,

    confirm_dialog: Option<ConfirmModalState>,
    text_context_menu: Option<TextInputContextMenuState>,
    content_scroll: ScrollbarController,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsModalEvent> for SettingsModal {}

impl SettingsModal {
    pub fn new(
        config_manager: Arc<Mutex<ConfigManager>>,
        theme: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Self {
        let (draft, default_cache_dir, active_cache_dir) = {
            let mgr = config_manager.lock();
            (
                mgr.config().clone(),
                mgr.default_cache_dir(),
                mgr.effective_cache_dir(),
            )
        };
        let preview_cache_dir = resolve_preview_cache_dir(
            draft.custom_cache_dir.as_deref(),
            &default_cache_dir,
        );

        let ng_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, i18n::t().settings_ng_placeholder)
                .borderless(true)
                .transparent_bg(true)
                .with_height(32.0)
                .with_padding_x(4.0)
                .with_font_size(13.0);
            ti.set_theme(theme);
            ti
        });

        let initial_custom_bg = draft.reader_background_custom.clone();
        let reader_bg_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, "#000000")
                .borderless(true)
                .transparent_bg(true)
                .with_height(28.0)
                .with_padding_x(6.0)
                .with_font_size(13.0);
            ti.set_theme(theme);
            ti.set_text(&initial_custom_bg, cx);
            ti
        });

        let license_search_input = cx.new(|cx| {
            let mut ti = TextInput::new(
                cx,
                i18n::t().settings_license_search_placeholder,
            )
            .borderless(true)
            .transparent_bg(true)
            .with_height(32.0)
            .with_padding_x(4.0)
            .with_font_size(13.0);
            ti.set_theme(theme);
            ti
        });

        let ng_sub = cx.subscribe(&ng_input, |this, input_ent, ev: &TextInputEvent, cx| match ev {
            TextInputEvent::Changed => {
                if this.editing_ng_index.is_some() && input_ent.read(cx).text().trim().is_empty() {
                    this.editing_ng_index = None;
                }
                cx.notify();
            }
            TextInputEvent::Submitted => {
                this.submit_ng_keyword(cx);
            }
            TextInputEvent::RightClicked(pos) => {
                this.text_context_menu = Some(TextInputContextMenuState::for_input(
                    input_ent.clone(),
                    *pos,
                    None,
                    cx,
                ));
                cx.notify();
            }
            TextInputEvent::Escaped => {
                if this.text_context_menu.is_some() {
                    this.text_context_menu = None;
                    cx.notify();
                } else if this.confirm_dialog.is_some() {
                    this.confirm_dialog = None;
                    cx.notify();
                } else if this.editing_ng_index.is_some() {
                    this.cancel_ng_edit(cx);
                } else {
                    this.close_modal(cx);
                }
            }
            _ => {}
        });

        let reader_bg_sub = cx.subscribe(
            &reader_bg_input,
            |this, input_ent, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Changed => {
                    let raw = input_ent.read(cx).text().to_string();
                    if let Some(val) = parse_hex_color(&raw) {
                        this.draft.reader_background = ReaderBackground::Custom;
                        this.draft.reader_background_custom = format_hex_color(val);
                        this.apply_preview_reader_background(cx);
                    }
                    cx.notify();
                }
                TextInputEvent::Submitted => {
                    let raw = input_ent.read(cx).text().to_string();
                    if let Some(val) = parse_hex_color(&raw) {
                        let normalized = format_hex_color(val);
                        input_ent.update(cx, |ti, cx| ti.set_text(&normalized, cx));
                        this.draft.reader_background = ReaderBackground::Custom;
                        this.draft.reader_background_custom = normalized;
                        this.apply_preview_reader_background(cx);
                    }
                    cx.notify();
                }
                TextInputEvent::RightClicked(pos) => {
                    this.text_context_menu = Some(TextInputContextMenuState::for_input(
                        input_ent.clone(),
                        *pos,
                        None,
                        cx,
                    ));
                    cx.notify();
                }
                TextInputEvent::Escaped => {
                    if this.text_context_menu.is_some() {
                        this.text_context_menu = None;
                        cx.notify();
                    } else if this.confirm_dialog.is_some() {
                        this.confirm_dialog = None;
                        cx.notify();
                    } else {
                        this.close_modal(cx);
                    }
                }
                _ => {}
            },
        );

        let lic_sub = cx.subscribe(
            &license_search_input,
            |this, input_ent, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Changed => cx.notify(),
                TextInputEvent::RightClicked(pos) => {
                    this.text_context_menu = Some(TextInputContextMenuState::for_input(
                        input_ent.clone(),
                        *pos,
                        None,
                        cx,
                    ));
                    cx.notify();
                }
                TextInputEvent::Escaped => {
                    if this.text_context_menu.is_some() {
                        this.text_context_menu = None;
                        cx.notify();
                    } else if this.confirm_dialog.is_some() {
                        this.confirm_dialog = None;
                        cx.notify();
                    } else if !input_ent.read(cx).text().is_empty() {
                        input_ent.update(cx, |ti, cx| ti.clear(cx));
                    } else {
                        this.close_modal(cx);
                    }
                }
                _ => {}
            },
        );

        let mut modal = Self {
            focus_handle: cx.focus_handle(),
            config_manager,
            draft,
            default_cache_dir,
            active_cache_dir,
            preview_cache_dir,
            theme,
            active_tab: SettingsTab::Appearance,
            cache_size_bytes: None,
            is_clearing_cache: false,
            capturing_key: None,
            capturing_mouse: None,
            ng_input,
            editing_ng_index: None,
            reader_bg_input,
            license_search_input,
            selected_license: None,
            update_state: UpdateState::Idle,
            show_update_notes: false,
            confirm_dialog: None,
            text_context_menu: None,
            content_scroll: ScrollbarController::new(),
            _subscriptions: vec![ng_sub, reader_bg_sub, lic_sub],
        };
        modal.refresh_cache_size(cx);
        modal
    }

    pub fn is_clearing_cache(&self) -> bool {
        self.is_clearing_cache
    }

    pub fn set_update_state(&mut self, state: UpdateState, cx: &mut Context<Self>) {
        self.update_state = state;
        // 最新のスキップ・チェック日時設定も draft へ同期する
        {
            let mgr = self.config_manager.lock();
            self.draft.skipped_update_version = mgr.config().skipped_update_version.clone();
            self.draft.last_update_check_epoch = mgr.config().last_update_check_epoch;
            self.draft.last_update_etag = mgr.config().last_update_etag.clone();
        }
        cx.notify();
    }

    pub(in crate::settings) fn toggle_check_updates_on_startup(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let prev = self.draft.check_updates_on_startup;
        self.draft.check_updates_on_startup = !prev;
        if !self.commit_draft(cx) {
            self.draft.check_updates_on_startup = prev;
        }
        cx.notify();
    }

    fn apply_preview_theme(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let prev = self.draft.theme;
        self.draft.theme = mode;
        if self.commit_draft(cx) {
            let next = ThemeTokens::resolve_with_material(mode, self.draft.window_material);
            self.set_theme_tokens(next, cx);
            cx.emit(SettingsModalEvent::AppearanceChanged);
        } else {
            self.draft.theme = prev;
            cx.notify();
        }
    }

    fn apply_preview_material(&mut self, material: WindowMaterial, cx: &mut Context<Self>) {
        let prev = self.draft.window_material;
        self.draft.window_material = material;
        if self.commit_draft(cx) {
            let next = ThemeTokens::resolve_with_material(self.draft.theme, material);
            self.set_theme_tokens(next, cx);
            cx.emit(SettingsModalEvent::AppearanceChanged);
        } else {
            self.draft.window_material = prev;
            cx.notify();
        }
    }

    fn apply_preview_reader_background(&mut self, cx: &mut Context<Self>) {
        if self.commit_draft(cx) {
            cx.emit(SettingsModalEvent::AppearanceChanged);
        }
        cx.notify();
    }

    fn apply_preview_language(&mut self, language: Language, cx: &mut Context<Self>) {
        let prev = self.draft.language;
        self.draft.language = language;
        if self.commit_draft(cx) {
            i18n::apply_language(language);
            let s = i18n::t();
            self.ng_input.update(cx, |ti, cx| {
                ti.set_placeholder(s.settings_ng_placeholder);
                cx.notify();
            });
            self.license_search_input.update(cx, |ti, cx| {
                ti.set_placeholder(s.settings_license_search_placeholder);
                cx.notify();
            });
            cx.emit(SettingsModalEvent::AppearanceChanged);
        } else {
            self.draft.language = prev;
        }
        cx.notify();
    }

    /// ストレージ保存先以外の現在設定を即時永続化する（成功時は無音、失敗時のみエラートースト）
    fn commit_draft(&self, cx: &mut Context<Self>) -> bool {
        if self.is_clearing_cache {
            return false;
        }
        let mut mgr = self.config_manager.lock();
        let prev = mgr.config().clone();
        {
            let cfg = mgr.config_mut();
            cfg.theme = self.draft.theme;
            cfg.language = self.draft.language;
            cfg.window_material = self.draft.window_material;
            cfg.reader_background = self.draft.reader_background;
            cfg.reader_background_custom = self.draft.reader_background_custom.clone();
            cfg.auto_left_second_page = self.draft.auto_left_second_page;
            cfg.enable_fsr_upscale = self.draft.enable_fsr_upscale;
            cfg.key_bindings = self.draft.key_bindings.clone();
            cfg.mouse_bindings = self.draft.mouse_bindings.clone();
            cfg.ng_keywords = self.draft.ng_keywords.clone();
        }
        if let Err(e) = mgr.save() {
            *mgr.config_mut() = prev;
            cx.emit(SettingsModalEvent::ShowToast {
                message: format!("{}: {}", i18n::t().settings_save_failed_prefix, e),
                is_error: true,
            });
            return false;
        }
        true
    }

    /// システムテーマ連動中に OS のダーク/ライト切替を即時反映する
    pub fn set_system_theme(&mut self, theme: ThemeTokens, cx: &mut Context<Self>) {
        if self.draft.theme == ThemeMode::System {
            self.set_theme_tokens(theme, cx);
        }
    }

    fn set_theme_tokens(&mut self, next: ThemeTokens, cx: &mut Context<Self>) {
        self.theme = next;
        self.ng_input.update(cx, |ti, cx| {
            ti.set_theme(next);
            cx.notify();
        });
        self.reader_bg_input.update(cx, |ti, cx| {
            ti.set_theme(next);
            cx.notify();
        });
        self.license_search_input.update(cx, |ti, cx| {
            ti.set_theme(next);
            cx.notify();
        });
        cx.notify();
    }

    fn refresh_cache_size(&mut self, cx: &mut Context<Self>) {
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

    fn request_clear_cache(&mut self, cx: &mut Context<Self>) {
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

    fn pick_custom_cache_dir(&mut self, cx: &mut Context<Self>) {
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
                        if is_unc_path(&dir) {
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

    fn request_cache_dir_change(&mut self, next_dir: Option<PathBuf>, cx: &mut Context<Self>) {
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

    fn submit_ng_keyword(&mut self, cx: &mut Context<Self>) {
        let raw = self.ng_input.read(cx).text().trim().to_string();
        if raw.is_empty() {
            return;
        }
        if validate_ng_keyword_input(&raw, &self.draft.ng_keywords, self.editing_ng_index).is_some()
        {
            cx.notify();
            return;
        }
        if let Some(idx) = self.editing_ng_index {
            if idx < self.draft.ng_keywords.len() {
                self.draft.ng_keywords[idx] = raw;
            }
            self.editing_ng_index = None;
        } else {
            self.draft.ng_keywords.push(raw);
        }
        self.ng_input.update(cx, |ti, cx| ti.reset_text("", cx));
        if self.commit_draft(cx) {
            cx.emit(SettingsModalEvent::NgKeywordsChanged);
        }
        cx.notify();
    }

    fn start_edit_ng_keyword(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(word) = self.draft.ng_keywords.get(index).cloned() else {
            return;
        };
        self.editing_ng_index = Some(index);
        self.ng_input.update(cx, |ti, cx| {
            ti.reset_text(&word, cx);
            ti.select_all(cx);
        });
        let h = self.ng_input.read(cx).focus_handle(cx);
        window.focus(&h, cx);
        cx.notify();
    }

    fn cancel_ng_edit(&mut self, cx: &mut Context<Self>) {
        self.editing_ng_index = None;
        self.ng_input.update(cx, |ti, cx| ti.reset_text("", cx));
        cx.notify();
    }

    fn remove_ng_keyword(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.draft.ng_keywords.len() {
            return;
        }
        if self.editing_ng_index == Some(index) {
            self.editing_ng_index = None;
            self.ng_input.update(cx, |ti, cx| ti.reset_text("", cx));
        } else if let Some(ed) = self.editing_ng_index {
            if ed > index {
                self.editing_ng_index = Some(ed - 1);
            }
        }
        self.draft.ng_keywords.remove(index);
        if self.commit_draft(cx) {
            cx.emit(SettingsModalEvent::NgKeywordsChanged);
        }
        cx.notify();
    }

    fn close_modal(&mut self, cx: &mut Context<Self>) {
        if self.is_clearing_cache {
            return;
        }
        self.capturing_key = None;
        self.capturing_mouse = None;
        cx.emit(SettingsModalEvent::Closed);
    }

    #[doc(hidden)]
    pub fn active_tab_index(&self) -> usize {
        SettingsTab::ALL
            .iter()
            .position(|t| *t == self.active_tab)
            .unwrap_or(0)
    }

    #[doc(hidden)]
    pub fn is_confirm_dialog_open(&self) -> bool {
        self.confirm_dialog.is_some()
    }

    #[doc(hidden)]
    pub fn ng_keywords(&self) -> &[String] {
        &self.draft.ng_keywords
    }

    #[doc(hidden)]
    pub fn ng_input_entity(&self) -> &Entity<TextInput> {
        &self.ng_input
    }

    #[doc(hidden)]
    pub fn trigger_apply_theme(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.draft.theme = mode;
        self.apply_preview_theme(mode, cx);
    }

    #[doc(hidden)]
    pub fn trigger_apply_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.apply_preview_language(language, cx);
    }

    #[doc(hidden)]
    pub fn trigger_submit_ng_keyword(&mut self, cx: &mut Context<Self>) {
        self.submit_ng_keyword(cx);
    }

    #[doc(hidden)]
    pub fn trigger_request_clear_cache(&mut self, cx: &mut Context<Self>) {
        self.request_clear_cache(cx);
    }

    #[doc(hidden)]
    pub fn take_confirm_dialog_action(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::ui::modal::WindowActionCallback> {
        let dialog = self.confirm_dialog.take()?;
        cx.notify();
        Some(dialog.on_confirm)
    }

    #[doc(hidden)]
    pub fn trigger_confirm_dialog_cancel(&mut self, cx: &mut Context<Self>) {
        self.confirm_dialog = None;
        cx.notify();
    }

    fn is_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.ng_input.read(cx).focus_handle(cx).is_focused(window)
            || self
                .reader_bg_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .license_search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((field, slot)) = self.capturing_key {
            cx.stop_propagation();
            let Some(norm) = normalize_keystroke_to_config_str(&event.keystroke) else {
                return;
            };
            if norm == "Escape" && field != KeyActionField::ViewerBackToShelf {
                self.capturing_key = None;
                cx.notify();
                return;
            }
            set_key_binding_slot(&mut self.draft.key_bindings, field, slot, norm);
            self.capturing_key = None;
            self.commit_draft(cx);
            cx.notify();
            return;
        }

        if self.capturing_mouse.is_some() {
            cx.stop_propagation();
            if event.keystroke.key.as_str() == "escape" {
                self.capturing_mouse = None;
                cx.notify();
            }
            return;
        }

        if self.confirm_dialog.is_some() {
            cx.stop_propagation();
            let mods = &event.keystroke.modifiers;
            let has_cmd_mod = mods.control || mods.alt || mods.platform;
            let result = self
                .confirm_dialog
                .as_mut()
                .map(|cm| cm.handle_key(event.keystroke.key.as_str(), has_cmd_mod))
                .unwrap_or(ConfirmKeyResult::Ignored);
            match result {
                ConfirmKeyResult::FocusChanged => {
                    cx.notify();
                }
                ConfirmKeyResult::Cancel => {
                    self.confirm_dialog = None;
                    window.focus(&self.focus_handle, cx);
                    cx.notify();
                }
                ConfirmKeyResult::Confirm => {
                    if let Some(cb) = self.confirm_dialog.as_ref().map(|cm| Arc::clone(&cm.on_confirm))
                    {
                        cb(window, cx);
                    }
                }
                ConfirmKeyResult::Ignored => {}
            }
            return;
        }

        if event.keystroke.key.as_str() == "escape" {
            cx.stop_propagation();
            if self.text_context_menu.is_some() {
                self.text_context_menu = None;
                cx.notify();
            } else if self.editing_ng_index.is_some() {
                self.cancel_ng_edit(cx);
            } else {
                self.close_modal(cx);
            }
            return;
        }

        if self.confirm_dialog.is_none()
            && self.text_context_menu.is_none()
            && !self.is_text_input_focused(window, cx)
        {
            let key = event.keystroke.key.as_str();
            if key == "up" || key == "down" {
                cx.stop_propagation();
                let cur = SettingsTab::ALL
                    .iter()
                    .position(|&t| t == self.active_tab)
                    .unwrap_or(0);
                let len = SettingsTab::ALL.len();
                let next = if key == "down" {
                    (cur + 1) % len
                } else {
                    (cur + len - 1) % len
                };
                self.active_tab = SettingsTab::ALL[next];
                self.capturing_key = None;
                self.capturing_mouse = None;
                self.content_scroll.reset_to_top();
                cx.notify();
            }
        }
    }

    fn on_capture_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = self.capturing_mouse else {
            return false;
        };
        if event.button == MouseButton::Left {
            self.capturing_mouse = None;
            cx.notify();
            return false;
        }
        let input_key = match event.button {
            MouseButton::Middle => Some(MouseInputKey::MiddleClick),
            MouseButton::Right => Some(MouseInputKey::RightClick),
            MouseButton::Navigate(NavigationDirection::Back) => Some(MouseInputKey::SideBack),
            MouseButton::Navigate(NavigationDirection::Forward) => {
                Some(MouseInputKey::SideForward)
            }
            _ => None,
        };
        if let Some(inp) = input_key {
            cx.stop_propagation();
            set_mouse_input_for_action(&mut self.draft.mouse_bindings, action, Some(inp));
            self.capturing_mouse = None;
            self.commit_draft(cx);
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return true;
        }
        false
    }

    fn on_capture_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let Some(action) = self.capturing_mouse else {
            return;
        };
        let dy = f32::from(event.delta.pixel_delta(px(20.)).y);
        if dy.abs() < 0.01 {
            return;
        }
        let inp = if dy < 0.0 {
            MouseInputKey::WheelDown
        } else {
            MouseInputKey::WheelUp
        };
        set_mouse_input_for_action(&mut self.draft.mouse_bindings, action, Some(inp));
        self.capturing_mouse = None;
        self.commit_draft(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }
}

impl Focusable for SettingsModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let viewport = window.viewport_size();
        let modal_w = (viewport.width - px(32.)).min(px(880.)).max(px(620.));
        let modal_h = (viewport.height - px(32.)).min(px(660.)).max(px(460.));
        let sidebar_w = px(196.);
        let pane_w = (modal_w - sidebar_w - px(2.)).max(px(360.));

        let self_ent = cx.entity().clone();
        let ent_header_close = self_ent.clone();
        let ent_bg_down = self_ent.clone();
        let ent_bg_wheel = self_ent.clone();
        let ent_card_down = self_ent.clone();

        let sidebar = div()
            .w(sidebar_w)
            .h_full()
            .flex_shrink_0()
            .p(px(10.))
            .rounded_bl(px(11.))
            .bg(theme.surface)
            .border_r_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(SettingsTab::ALL.iter().enumerate().map(|(i, &tab)| {
                let active = self.active_tab == tab;
                let e = self_ent.clone();
                let icon_col = if active {
                    theme.accent
                } else {
                    theme.text_secondary
                };
                div()
                    .id(("settings-tab", i))
                    .debug_selector(move || format!("settings-tab-{i}"))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(if active {
                        theme.accent_subtle
                    } else {
                        hsla(0., 0., 0., 0.)
                    })
                    .hover(|s| {
                        if active {
                            s
                        } else {
                            s.bg(theme.surface_hover).text_color(theme.text)
                        }
                    })
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active {
                        Hsla::from(theme.accent)
                    } else {
                        Hsla::from(theme.text_secondary)
                    })
                    .on_click(move |_, w, cx| {
                        e.update(cx, |this, cx| {
                            this.active_tab = tab;
                            this.capturing_key = None;
                            this.capturing_mouse = None;
                            this.content_scroll.reset_to_top();
                            w.focus(&this.focus_handle, cx);
                            cx.notify();
                        });
                    })
                    .child(icon(tab.icon(), px(17.), icon_col))
                    .child(tab.label())
            }));

        let content = match self.active_tab {
            SettingsTab::Appearance => self.render_appearance(theme, cx),
            SettingsTab::Controls => self.render_controls(theme, cx),
            SettingsTab::Storage => self.render_storage(theme, cx),
            SettingsTab::NgKeywords => self.render_ng_keywords(theme, cx),
            SettingsTab::About => self.render_about(theme, cx),
        };

        let (scroll_metrics, scroll_origin_y) = self
            .content_scroll
            .metrics(DEFAULT_TRACK_PAD_Y_PX, DEFAULT_MIN_THUMB_HEIGHT_PX);
        let scroll_handle = self.content_scroll.handle.clone();
        let scroll_hovered = self.content_scroll.state.is_hovered();
        let scroll_dragging = self.content_scroll.state.is_dragging();
        let ent_scroll_hover = self_ent.clone();
        let ent_scroll_down = self_ent.clone();

        let card = div()
            .id("settings-card")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                ent_card_down.update(cx, |this, cx| {
                    if this.capturing_key.is_some() || this.capturing_mouse.is_some() {
                        this.capturing_key = None;
                        this.capturing_mouse = None;
                        cx.notify();
                    }
                });
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev, w, cx| {
                    if !this.on_capture_mouse_down(ev, w, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .w(modal_w)
            .h(modal_h)
            .rounded(px(12.))
            .bg(theme.bg)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            // ヘッダー
            .child(
                div()
                    .rounded_t(px(11.))
                    .px(px(20.))
                    .py(px(14.))
                    .bg(theme.surface)
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(icon(IconName::Settings, px(18.), theme.accent))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.text)
                                    .child(i18n::t().settings_title),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-close-x")
                            .debug_selector(|| "settings-close-x".to_string())
                            .w(px(28.))
                            .h(px(28.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .on_click(move |_, _, cx| {
                                ent_header_close.update(cx, |this, cx| this.close_modal(cx));
                            })
                            .child(icon(IconName::X, px(16.), theme.text_secondary)),
                    ),
            )
            // 2カラムボディ
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(sidebar)
                    .child(
                        div()
                            .relative()
                            .w(pane_w)
                            .h_full()
                            .min_w_0()
                            .child(
                                div()
                                    .id("settings-content-scroll")
                                    .track_scroll(&scroll_handle)
                                    .size_full()
                                    .min_w_0()
                                    .rounded_br(px(11.))
                                    .overflow_x_hidden()
                                    .overflow_y_scroll()
                                    .bg(theme.bg)
                                    .child(
                                        div()
                                            .w(pane_w)
                                            .min_w_0()
                                            .p(px(24.))
                                            .flex()
                                            .flex_col()
                                            .child(content),
                                    ),
                            )
                            .when_some(scroll_metrics, |el, metrics| {
                                el.child(render_vertical_scrollbar(
                                    "settings-content-scrollbar",
                                    ScrollbarProps {
                                        metrics,
                                        track_pad_y: DEFAULT_TRACK_PAD_Y_PX,
                                        is_hovered: scroll_hovered,
                                        is_dragging: scroll_dragging,
                                        theme,
                                    },
                                    move |hovered, _window, cx| {
                                        ent_scroll_hover.update(cx, |this, cx| {
                                            if this.content_scroll.state.set_hovered(hovered) {
                                                cx.notify();
                                            }
                                        });
                                    },
                                    move |ev, _window, cx| {
                                        ent_scroll_down.update(cx, |this, cx| {
                                            if let Some(seek_y) = this.content_scroll.state.begin_drag(
                                                f32::from(ev.position.y),
                                                scroll_origin_y,
                                                metrics,
                                            ) {
                                                this.content_scroll.set_offset_y(seek_y);
                                            }
                                            cx.notify();
                                        });
                                    },
                                ))
                            }),
                    ),
            );

        div()
            .id("settings-modal-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.overlay_dim)
            .flex()
            .items_center()
            .justify_center()
            .on_scroll(move |ev, w, cx| {
                ent_bg_wheel.update(cx, |this, cx| {
                    this.on_capture_scroll_wheel(ev, w, cx);
                });
            })
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                if this
                    .content_scroll
                    .handle_drag_move(f32::from(ev.position.y), ev.pressed_button == Some(MouseButton::Left))
                {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    if this.content_scroll.state.end_drag() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    if this.content_scroll.state.end_drag() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                ent_bg_down.update(cx, |this, cx| {
                    if this.capturing_key.is_some() || this.capturing_mouse.is_some() {
                        this.capturing_key = None;
                        this.capturing_mouse = None;
                        cx.notify();
                        return;
                    }
                    if this.confirm_dialog.is_none()
                        && this.text_context_menu.is_none()
                        && !this.is_clearing_cache
                    {
                        let _ = (ev, w);
                        this.close_modal(cx);
                    }
                });
            })
            .on_mouse_down(MouseButton::Middle, cx.listener(|this, ev, w, cx| {
                this.on_capture_mouse_down(ev, w, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev, w, cx| {
                if !this.on_capture_mouse_down(ev, w, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, ev, w, cx| {
                    this.on_capture_mouse_down(ev, w, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, ev, w, cx| {
                    this.on_capture_mouse_down(ev, w, cx);
                }),
            )
            .child(card)
            .when_some(self.confirm_dialog.clone(), |el, cm| {
                let ent = self_ent.clone();
                el.child(render_confirm_dialog(&cm, theme, move |window, cx| {
                    ent.update(cx, |this, cx| {
                        this.confirm_dialog = None;
                        window.focus(&this.focus_handle, cx);
                        cx.notify();
                    });
                }))
            })
            .when_some(self.text_context_menu.clone(), |el, tctx| {
                let ent = self_ent.clone();
                el.child(render_text_input_context_menu(
                    &tctx,
                    viewport,
                    theme,
                    move |window, cx| {
                        ent.update(cx, |this, cx| {
                            let target_focus = this
                                .text_context_menu
                                .as_ref()
                                .map(|m| m.input.read(cx).focus_handle(cx));
                            this.text_context_menu = None;
                            if let Some(h) = target_focus {
                                window.focus(&h, cx);
                            }
                            cx.notify();
                        });
                    },
                ))
            })
    }
}

fn is_same_cache_dir(dir_a: &std::path::Path, dir_b: &std::path::Path) -> bool {
    match (std::fs::canonicalize(dir_a), std::fs::canonicalize(dir_b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => dir_a == dir_b,
    }
}

#[cfg(test)]
mod tests {
    use super::is_same_cache_dir;

    #[test]
    fn same_cache_dir_normalizes_relative_and_case_variants() {
        let dir = tempfile::tempdir().unwrap();
        let cache_a = dir.path().join("CacheDir");
        let cache_b = dir.path().join("OtherDir");
        std::fs::create_dir_all(&cache_a).unwrap();
        std::fs::create_dir_all(&cache_b).unwrap();

        let with_dot = cache_a.join(".").join("..").join("CacheDir");
        assert!(is_same_cache_dir(&cache_a, &with_dot));
        assert!(!is_same_cache_dir(&cache_a, &cache_b));

        #[cfg(windows)]
        {
            let lower = dir.path().join("cachedir");
            assert!(is_same_cache_dir(&cache_a, &lower));
        }
    }
}
