mod actions;
mod batch_rename;
mod card;
pub mod dialogs;
mod header;
mod naming;
pub mod thumbnail_worker;
mod thumbnails;
pub use thumbnails::ThumbnailProgressSnapshot;
mod watcher;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{
    matches_search_tokens, normalize_folder_path, parse_search_tokens, AppConfig, BookNameParser,
    ConfigManager, DuplicateDetectionResult, LibraryManager, MangaBookItem,
    SortOrder, ViewMode,
};
use parking_lot::Mutex;

use crate::i18n;

use crate::image_util::decode_thumbnail_to_render_image;
use crate::input_bindings::{resolve_shelf_key_action, ShelfAction};
use crate::shelf::card::{render_book_card, BookCardProps};
use crate::shelf::dialogs::{
    render_batch_rename_modal, render_context_menu, render_delete_confirm_modal,
    render_drop_import_modal, render_duplicate_pregen_modal, render_rename_modal,
    BatchRenameModalState, BookContextMenuState, DeleteConfirmModalState, DropImportModalState,
    DuplicatePreGenModalState, PopupScrollbarArg, RenameModalState,
};
use crate::shelf::header::ShelfHeaderState;
use crate::shelf::thumbnail_worker::{PreGenProgressEvent, ThumbnailReadyEvent};
use crate::ui::components::format_thousands;
use crate::ui::icon::{icon, IconName};
use crate::ui::image_cache::{ManagedImageCache, TextureGcQueue};
use crate::ui::modal::{render_confirm_dialog, ConfirmKeyResult, ConfirmModalState};
use crate::ui::scrollbar::{
    compute_scrollbar_metrics, render_vertical_scrollbar, ScrollbarController, ScrollbarProps,
    VerticalScrollbarState, COMPACT_MIN_THUMB_HEIGHT_PX, COMPACT_TRACK_PAD_Y_PX,
    DEFAULT_MIN_THUMB_HEIGHT_PX, DEFAULT_TRACK_PAD_Y_PX,
};
use crate::ui::text_context_menu::{
    render_text_input_context_menu, TextInputContextMenuState,
};
use crate::ui::text_input::{TextInput, TextInputEvent};
use crate::ui::theme::ThemeTokens;

const GRID_GAP_PX: f32 = 20.0;
const GRID_PAD_PX: f32 = 20.0;
const CARD_WIDTH_PX: f32 = 170.0;
const CARD_INFO_HEIGHT_PX: f32 = 52.0;
const THUMB_CACHE_LIMIT: usize = 240;
pub(crate) const THUMB_MAX_WIDTH: u32 = 240;
pub(crate) const THUMB_MAX_HEIGHT: u32 = 340;
const VISIBLE_BUFFER_ROWS: usize = 3;

pub enum ShelfEvent {
    OpenBook(PathBuf),
    OpenSettings,
    ShowToast { message: String, is_error: bool },
}

enum SearchDropdownItem {
    Bookmark(String),
    History(String),
}

type ShelfEventCallback = Box<dyn Fn(ShelfEvent, &mut Window, &mut Context<ShelfView>)>;

pub struct ShelfView {
    focus_handle: FocusHandle,
    config_manager: Arc<Mutex<ConfigManager>>,
    is_reader_active: Arc<AtomicBool>,
    gc: TextureGcQueue,
    theme: ThemeTokens,

    folder: Option<PathBuf>,
    all_books: Vec<MangaBookItem>,
    book_index_by_path: HashMap<PathBuf, usize>,
    filtered_indices: Vec<usize>,
    selected_index: Option<usize>,
    selected_paths: HashSet<PathBuf>,
    selection_anchor: Option<PathBuf>,
    last_columns: usize,
    has_rendered_grid: bool,

    duplicate_mode: bool,
    duplicate_result: Option<Arc<DuplicateDetectionResult>>,
    is_checking_duplicates: bool,

    thumbnails: ManagedImageCache<PathBuf>,
    queued_thumbs: HashSet<PathBuf>,
    queued_uncached: HashSet<PathBuf>,
    active_priority_uncached: HashSet<PathBuf>,
    pending_visible_uncached: HashSet<PathBuf>,
    failed_thumbs: HashSet<PathBuf>,
    cached_thumb_progress: Option<ThumbnailProgressSnapshot>,
    visible_pos_range: std::ops::Range<usize>,
    is_scanning: bool,
    status_text: String,

    folder_gen: Arc<AtomicU64>,
    batch_gen: Arc<AtomicU64>,
    visible_uncached_gen: Arc<AtomicU64>,
    thumb_tx: flume::Sender<ThumbnailReadyEvent>,
    pregen_tx: flume::Sender<PreGenProgressEvent>,
    pregen_cancel_flag: Option<Arc<AtomicBool>>,
    watcher_stop: Option<Arc<AtomicBool>>,
    enable_watcher: bool,
    last_internal_fs_action_at: Option<Instant>,
    pending_watcher_rescan: bool,
    deferred_watcher_rescan: bool,
    deferred_watcher_paths: HashSet<PathBuf>,
    deferred_watcher_scheduled: bool,
    pending_toast: Option<(String, bool)>,

    search_input: Entity<TextInput>,
    search_dropdown_open: bool,
    search_dropdown_highlight: Option<usize>,
    suppress_blur_history_once: bool,
    pre_search_book_path: Option<PathBuf>,
    pending_restore_book_path: Option<PathBuf>,

    scroll_handle: UniformListScrollHandle,
    scrollbar: VerticalScrollbarState,
    recent_scroll: ScrollbarController,
    search_scroll: ScrollbarController,
    ctx_submenu_scroll: ScrollbarController,
    rename_sug_scroll: ScrollbarController,
    batch_rename_preview_scroll: ScrollbarController,
    delete_list_scroll: ScrollbarController,
    drop_list_scroll: ScrollbarController,
    recent_dropdown_open: bool,
    sort_dropdown_open: bool,

    rename_modal: Option<RenameModalState>,
    rename_sub: Option<Subscription>,
    batch_rename_modal: Option<BatchRenameModalState>,
    batch_rename_subs: Vec<Subscription>,
    delete_modal: Option<DeleteConfirmModalState>,
    is_running_batch_op: bool,
    drop_modal: Option<DropImportModalState>,
    is_importing_drop: bool,
    pregen_modal: Option<DuplicatePreGenModalState>,
    context_menu: Option<BookContextMenuState>,
    text_context_menu: Option<TextInputContextMenuState>,
    confirm_modal: Option<ConfirmModalState>,
    update_badge_version: Option<String>,

    _subscriptions: Vec<Subscription>,
    on_event: Option<ShelfEventCallback>,
}

impl ShelfView {
    pub fn new(
        config_manager: Arc<Mutex<ConfigManager>>,
        is_reader_active: Arc<AtomicBool>,
        gc: TextureGcQueue,
        theme: ThemeTokens,
        initial_folder: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_watcher(
            config_manager,
            is_reader_active,
            gc,
            theme,
            initial_folder,
            true,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_watcher(
        config_manager: Arc<Mutex<ConfigManager>>,
        is_reader_active: Arc<AtomicBool>,
        gc: TextureGcQueue,
        theme: ThemeTokens,
        initial_folder: Option<PathBuf>,
        enable_watcher: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (thumb_tx, thumb_rx) = flume::unbounded::<ThumbnailReadyEvent>();
        let (pregen_tx, pregen_rx) = flume::unbounded::<PreGenProgressEvent>();
        let folder_gen = Arc::new(AtomicU64::new(0));
        let batch_gen = Arc::new(AtomicU64::new(0));
        let visible_uncached_gen = Arc::new(AtomicU64::new(0));

        // サムネイル非同期受信ループ（バッチ受信で通知頻度を削減し、同一フォルダ内旧バッチの DB 済み成果を温存）
        cx.spawn(async move |this, cx| {
            while let Ok(first) = thumb_rx.recv_async().await {
                let mut batch = Vec::with_capacity(32);
                batch.push(first);
                while batch.len() < 32 {
                    match thumb_rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                let ok = this
                    .update(cx, |view, cx| {
                        let cur_folder_gen = view.folder_gen.load(Ordering::SeqCst);
                        let cur_batch_gen = view.batch_gen.load(Ordering::SeqCst);
                        let mut should_notify = false;
                        let mut cache_inserted = false;
                        let mut progress_dirty = false;
                        let mut cached_to_load: Vec<(PathBuf, String)> = Vec::new();

                        for ev in batch {
                            let batch_stale =
                                ev.batch_gen.is_some_and(|bg| cur_batch_gen != bg);
                            if !batch_stale {
                                view.queued_uncached.remove(&ev.book_path);
                                view.active_priority_uncached.remove(&ev.book_path);
                            }
                            if ev.batch_gen.is_none() {
                                view.queued_thumbs.remove(&ev.book_path);
                            }
                            if cur_folder_gen != ev.folder_gen
                                || view.find_book_index(&ev.book_path).is_none()
                            {
                                if let Some(img) = ev.render_image {
                                    view.gc.push(img);
                                }
                                continue;
                            }
                            if ev.failed {
                                // 同一フォルダ内旧バッチのキャンセル起因失敗で新バッチ状態を汚さない
                                if !batch_stale {
                                    view.failed_thumbs.insert(ev.book_path);
                                    progress_dirty = true;
                                    should_notify = true;
                                }
                                continue;
                            }
                            if let Some(batch_item) = &ev.item {
                                // 同一フォルダであれば旧 batch_gen でも redb コミット済みメタデータを反映し二重生成を防ぐ
                                view.apply_batch_item_to_book(&ev.book_path, batch_item);
                                progress_dirty = true;
                                should_notify = true;
                                if ev.render_image.is_none()
                                    && !batch_item.thumbnail_path.is_empty()
                                    && view.is_book_near_visible(&ev.book_path)
                                    && !view.thumbnails.contains_key(&ev.book_path)
                                    && view.queued_thumbs.insert(ev.book_path.clone())
                                {
                                    cached_to_load.push((
                                        ev.book_path.clone(),
                                        batch_item.thumbnail_path.clone(),
                                    ));
                                }
                            }
                            if let Some(render_image) = ev.render_image {
                                let keep_in_cache = ev.item.is_none()
                                    || view.is_book_near_visible(&ev.book_path);
                                if keep_in_cache {
                                    view.thumbnails.insert(ev.book_path, render_image);
                                    cache_inserted = true;
                                    should_notify = true;
                                } else {
                                    view.gc.push(render_image);
                                }
                            }
                        }

                        if !cached_to_load.is_empty() {
                            crate::shelf::thumbnail_worker::spawn_cached_thumbnails_loader(
                                cur_folder_gen,
                                Arc::clone(&view.folder_gen),
                                view.effective_cache_dir(),
                                cached_to_load,
                                view.thumb_tx.clone(),
                            );
                        }
                        if cache_inserted {
                            view.report_thumb_cache_perf();
                        }
                        if progress_dirty {
                            view.refresh_thumbnail_progress_cache();
                        }
                        if should_notify {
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

        // 重複チェック事前生成イベント受信ループ
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = pregen_rx.recv_async().await {
                let ok = this
                    .update(cx, |view, cx| {
                        view.handle_pregen_progress(ev, cx);
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();

        let search_input = cx.new(|cx| {
            let mut input = TextInput::new(cx, i18n::t().shelf_search_placeholder)
                .borderless(true)
                .transparent_bg(true)
                .with_height(32.0)
                .with_padding_x(4.0)
                .with_font_size(13.0);
            input.set_theme(theme);
            input
        });

        let sub_observe = cx.observe(&search_input, |this, input_ent, cx| {
            let text_now = input_ent.read(cx).text().to_string();
            this.search_dropdown_highlight = None;
            let prev_pos = this.selected_index;
            let prev_path = this.selected_book().map(|b| b.path.clone());
            if text_now.trim().is_empty() {
                if let Some(pre_search) = this.pre_search_book_path.take() {
                    let restore_target = prev_path.clone().or(Some(pre_search));
                    this.rebuild_filtered_indices_with_preferred(restore_target.as_deref(), cx);
                } else {
                    this.rebuild_filtered_indices(cx);
                }
            } else {
                if this.pre_search_book_path.is_none() {
                    this.pre_search_book_path = prev_path.clone();
                }
                this.rebuild_filtered_indices(cx);
            }
            if this.selected_index != prev_pos {
                this.scroll_to_selected_nearest();
            }
            cx.notify();
        });

        let sub_events = cx.subscribe_in(&search_input, window, |this, _, ev: &TextInputEvent, window, cx| {
            this.handle_search_input_event(ev, window, cx);
        });

        let mut view = Self {
            focus_handle: cx.focus_handle(),
            config_manager,
            is_reader_active,
            gc: gc.clone(),
            theme,
            folder: None,
            all_books: Vec::new(),
            book_index_by_path: HashMap::new(),
            filtered_indices: Vec::new(),
            selected_index: None,
            selected_paths: HashSet::new(),
            selection_anchor: None,
            last_columns: 5,
            has_rendered_grid: false,
            duplicate_mode: false,
            duplicate_result: None,
            is_checking_duplicates: false,
            thumbnails: ManagedImageCache::new(THUMB_CACHE_LIMIT, gc),
            queued_thumbs: HashSet::new(),
            queued_uncached: HashSet::new(),
            active_priority_uncached: HashSet::new(),
            pending_visible_uncached: HashSet::new(),
            failed_thumbs: HashSet::new(),
            cached_thumb_progress: None,
            visible_pos_range: 0..0,
            is_scanning: false,
            status_text: i18n::t().shelf_status_initial.to_string(),
            folder_gen,
            batch_gen,
            visible_uncached_gen,
            thumb_tx,
            pregen_tx,
            pregen_cancel_flag: None,
            watcher_stop: None,
            enable_watcher,
            last_internal_fs_action_at: None,
            pending_watcher_rescan: false,
            deferred_watcher_rescan: false,
            deferred_watcher_paths: HashSet::new(),
            deferred_watcher_scheduled: false,
            pending_toast: None,
            search_input,
            search_dropdown_open: false,
            search_dropdown_highlight: None,
            suppress_blur_history_once: false,
            pre_search_book_path: None,
            pending_restore_book_path: None,
            scroll_handle: UniformListScrollHandle::new(),
            scrollbar: VerticalScrollbarState::new(),
            recent_scroll: ScrollbarController::new(),
            search_scroll: ScrollbarController::new(),
            ctx_submenu_scroll: ScrollbarController::new(),
            rename_sug_scroll: ScrollbarController::new(),
            batch_rename_preview_scroll: ScrollbarController::new(),
            delete_list_scroll: ScrollbarController::new(),
            drop_list_scroll: ScrollbarController::new(),
            recent_dropdown_open: false,
            sort_dropdown_open: false,
            rename_modal: None,
            rename_sub: None,
            batch_rename_modal: None,
            batch_rename_subs: Vec::new(),
            delete_modal: None,
            is_running_batch_op: false,
            drop_modal: None,
            is_importing_drop: false,
            pregen_modal: None,
            context_menu: None,
            text_context_menu: None,
            confirm_modal: None,
            update_badge_version: None,
            _subscriptions: vec![sub_observe, sub_events],
            on_event: None,
        };

        if let Some(folder) = initial_folder {
            view.load_folder(folder, cx);
        }

        view
    }

    pub fn on_event(
        mut self,
        cb: impl Fn(ShelfEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> Self {
        self.on_event = Some(Box::new(cb));
        self
    }

    fn emit_event(&mut self, event: ShelfEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = self.on_event.take() {
            cb(event, window, cx);
            self.on_event = Some(cb);
        }
    }

    #[doc(hidden)]
    pub fn filtered_book_count(&self) -> usize {
        self.filtered_indices.len()
    }

    #[doc(hidden)]
    pub fn total_book_count(&self) -> usize {
        self.all_books.len()
    }

    #[doc(hidden)]
    pub fn is_scanning(&self) -> bool {
        self.is_scanning
    }

    #[doc(hidden)]
    pub fn grid_columns(&self) -> usize {
        self.last_columns
    }

    #[doc(hidden)]
    pub fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    #[doc(hidden)]
    pub fn selected_book_path(&self) -> Option<PathBuf> {
        let pos = self.selected_index?;
        let book_idx = *self.filtered_indices.get(pos)?;
        self.all_books.get(book_idx).map(|b| b.path.clone())
    }

    #[doc(hidden)]
    pub fn book_paths_in_order(&self) -> Vec<PathBuf> {
        self.filtered_indices
            .iter()
            .filter_map(|&idx| self.all_books.get(idx).map(|b| b.path.clone()))
            .collect()
    }

    #[doc(hidden)]
    pub fn current_folder(&self) -> Option<&PathBuf> {
        self.folder.as_ref()
    }

    #[doc(hidden)]
    pub fn is_rename_modal_open(&self) -> bool {
        self.rename_modal.is_some()
    }

    #[doc(hidden)]
    pub fn is_duplicate_mode(&self) -> bool {
        self.duplicate_mode
    }

    #[doc(hidden)]
    pub fn search_input_entity(&self) -> &Entity<TextInput> {
        &self.search_input
    }

    #[doc(hidden)]
    pub fn trigger_open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.emit_event(ShelfEvent::OpenSettings, window, cx);
    }

    #[doc(hidden)]
    pub fn trigger_prompt_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_folder_picker(window, cx);
    }

    #[doc(hidden)]
    pub fn trigger_set_sort_order(&mut self, order: SortOrder, cx: &mut Context<Self>) {
        self.set_sort_order(order, cx);
    }

    #[doc(hidden)]
    pub fn trigger_toggle_duplicate_mode(&mut self, cx: &mut Context<Self>) {
        self.toggle_duplicate_mode(cx);
    }

    #[doc(hidden)]
    pub fn trigger_open_rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.selected_book_path() {
            if let Some(book) = self.all_books.iter().find(|b| b.path == path).cloned() {
                self.open_rename_modal(book, window, cx);
            }
        }
    }

    #[doc(hidden)]
    pub fn trigger_clear_search(&mut self, cx: &mut Context<Self>) {
        self.clear_search(cx);
    }

    #[doc(hidden)]
    pub fn rename_modal_input_entity(&self) -> Option<&Entity<TextInput>> {
        self.rename_modal.as_ref().map(|m| &m.input)
    }

    #[doc(hidden)]
    pub fn rename_modal_eval(&self, cx: &App) -> Option<(bool, bool, Option<String>)> {
        let state = self.rename_modal.as_ref()?;
        let base = state.input.read(cx).text().to_string();
        Some(state.evaluate_input(&base))
    }

    #[doc(hidden)]
    pub fn is_drop_modal_open(&self) -> bool {
        self.drop_modal.is_some()
    }

    #[doc(hidden)]
    pub fn drop_modal_file_count(&self) -> usize {
        self.drop_modal.as_ref().map_or(0, |m| m.dropped_files.len())
    }

    #[doc(hidden)]
    pub fn is_batch_rename_modal_open(&self) -> bool {
        self.batch_rename_modal.is_some()
    }

    #[doc(hidden)]
    pub fn batch_rename_prefix_input_entity(&self) -> Option<&Entity<TextInput>> {
        self.batch_rename_modal.as_ref().map(|m| &m.prefix_input)
    }

    #[doc(hidden)]
    pub fn batch_rename_find_input_entity(&self) -> Option<&Entity<TextInput>> {
        self.batch_rename_modal.as_ref().map(|m| &m.find_input)
    }

    #[doc(hidden)]
    pub fn batch_rename_replace_input_entity(&self) -> Option<&Entity<TextInput>> {
        self.batch_rename_modal.as_ref().map(|m| &m.replace_input)
    }

    #[doc(hidden)]
    pub fn is_delete_modal_open(&self) -> bool {
        self.delete_modal.is_some()
    }

    #[doc(hidden)]
    pub fn delete_modal_book_count(&self) -> usize {
        self.delete_modal.as_ref().map_or(0, |m| m.books.len())
    }

    #[doc(hidden)]
    pub fn book_paths_in_display_order(&self) -> Vec<PathBuf> {
        self.books_in_display_order()
    }

    #[doc(hidden)]
    pub fn trigger_external_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_external_paths(paths, window, cx);
    }

    fn notify_toast(
        &mut self,
        message: impl Into<String>,
        is_error: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_event(
            ShelfEvent::ShowToast {
                message: message.into(),
                is_error,
            },
            window,
            cx,
        );
    }

    pub fn set_update_badge_version(
        &mut self,
        version: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.update_badge_version != version {
            self.update_badge_version = version;
            cx.notify();
        }
    }

    pub fn set_theme(&mut self, theme: ThemeTokens, cx: &mut Context<Self>) {
        self.theme = theme;
        self.search_input.update(cx, |i, cx| {
            i.set_theme(theme);
            i.set_placeholder(i18n::t().shelf_search_placeholder);
            cx.notify();
        });
        if let Some(rm) = &self.rename_modal {
            rm.input.update(cx, |i, cx| {
                i.set_theme(theme);
                i.set_placeholder(i18n::t().shelf_rename_placeholder);
                cx.notify();
            });
        }
        if self.folder.is_none() {
            self.status_text = i18n::t().shelf_status_initial.to_string();
        } else if !self.is_scanning {
            self.status_text = i18n::fmt_book_count(
                self.all_books.len(),
                &format_thousands(self.all_books.len()),
            );
        }
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    pub fn search_focus_handle(&self, cx: &App) -> FocusHandle {
        self.search_input.read(cx).focus_handle(cx)
    }

    pub fn books_in_display_order(&self) -> Vec<PathBuf> {
        self.filtered_indices
            .iter()
            .filter_map(|&idx| self.all_books.get(idx).map(|b| b.path.clone()))
            .collect()
    }

    pub fn update_thumbnail_from_bytes(
        &mut self,
        book_path: &Path,
        jpeg_bytes: &[u8],
        token_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(render_img) =
            decode_thumbnail_to_render_image(jpeg_bytes, THUMB_MAX_WIDTH, THUMB_MAX_HEIGHT)
        {
            self.thumbnails.insert(book_path.to_path_buf(), render_img);
            self.report_thumb_cache_perf();
            if let Some(tok) = token_path {
                if let Some(book) = self.all_books.iter_mut().find(|b| b.path == book_path) {
                    book.thumbnail_path = Some(tok);
                }
            }
            cx.notify();
        }
    }

    #[inline]
    pub(super) fn report_thumb_cache_perf(&self) {
        #[cfg(feature = "perf-log")]
        crate::platform::perf_log::set_thumb_cache(self.thumbnails.len());
    }

    fn rebuild_book_index_map(&mut self) {
        self.book_index_by_path.clear();
        self.book_index_by_path.reserve(self.all_books.len());
        for (i, book) in self.all_books.iter().enumerate() {
            self.book_index_by_path.insert(book.path.clone(), i);
        }
    }

    fn find_book_index(&self, path: &Path) -> Option<usize> {
        if let Some(&idx) = self.book_index_by_path.get(path) {
            if self.all_books.get(idx).is_some_and(|b| b.path == path) {
                return Some(idx);
            }
        }
        self.all_books.iter().position(|b| b.path == path)
    }

    fn apply_batch_item_to_book(
        &mut self,
        book_path: &Path,
        batch_item: &manga_core::BatchThumbnailItem,
    ) {
        if let Some(idx) = self.find_book_index(book_path) {
            let book = &mut self.all_books[idx];
            if !batch_item.thumbnail_path.is_empty() {
                book.thumbnail_path = Some(PathBuf::from(&batch_item.thumbnail_path));
            }
            book.page_count = batch_item.page_count;
            book.media_type = batch_item.media_type;
            book.cover_dhash = batch_item.cover_dhash.clone();
        }
    }

    fn save_config_async(&self, cx: &Context<Self>) {
        let pending = self.config_manager.lock().prepare_save_payload();
        if let Ok(pending) = pending {
            cx.background_executor()
                .spawn(async move {
                    let _ = pending.write_atomic();
                })
                .detach();
        }
    }

    fn effective_cache_dir(&self) -> PathBuf {
        self.config_manager.lock().effective_cache_dir()
    }

    fn config_snapshot(&self) -> AppConfig {
        self.config_manager.lock().config().clone()
    }

    fn current_sort_order(&self) -> SortOrder {
        let Some(folder) = self.folder.as_ref() else {
            return SortOrder::default();
        };
        self.config_manager.lock().config().get_folder_sort_order(folder)
    }

    fn search_dropdown_items(&self, cfg: &AppConfig) -> Vec<SearchDropdownItem> {
        let mut items = Vec::with_capacity(cfg.search_bookmarks.len() + cfg.search_history.len());
        let mut seen = HashSet::new();
        for b in &cfg.search_bookmarks {
            if seen.insert(b.clone()) {
                items.push(SearchDropdownItem::Bookmark(b.clone()));
            }
        }
        for h in &cfg.search_history {
            if seen.insert(h.clone()) {
                items.push(SearchDropdownItem::History(h.clone()));
            }
        }
        items
    }

    fn handle_search_input_event(
        &mut self,
        ev: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            TextInputEvent::FocusChanged(focused) => {
                if *focused {
                    self.recent_dropdown_open = false;
                    self.sort_dropdown_open = false;
                    let cfg = self.config_snapshot();
                    let has_items = !self.search_dropdown_items(&cfg).is_empty();
                    if has_items && self.text_context_menu.is_none() {
                        self.search_dropdown_open = true;
                        self.search_dropdown_highlight = None;
                    }
                } else {
                    if self.suppress_blur_history_once {
                        self.suppress_blur_history_once = false;
                        self.search_dropdown_open = false;
                        self.search_dropdown_highlight = None;
                        cx.notify();
                        return;
                    }
                    if self.text_context_menu.is_none() {
                        self.search_dropdown_open = false;
                        self.search_dropdown_highlight = None;
                        let q = self.search_input.read(cx).text().trim().to_string();
                        if !q.is_empty() {
                            self.record_search_history(&q, cx);
                        }
                    }
                }
                cx.notify();
            }
            TextInputEvent::ClickedWhileFocused => {
                let cfg = self.config_snapshot();
                if !self.search_dropdown_items(&cfg).is_empty() {
                    self.search_dropdown_open = !self.search_dropdown_open;
                    self.search_dropdown_highlight = None;
                    cx.notify();
                }
            }
            TextInputEvent::RightClicked(pos) => {
                self.search_dropdown_open = false;
                let inp = self.search_input.clone();
                let ent = cx.entity().clone();
                self.text_context_menu = Some(TextInputContextMenuState::for_input(
                    inp,
                    *pos,
                    Some(Arc::new(move |_, cx| {
                        ent.update(cx, |this, cx| this.clear_search(cx));
                    })),
                    cx,
                ));
                cx.notify();
            }
            TextInputEvent::KeyNavigate(delta) => {
                let cfg = self.config_snapshot();
                let items = self.search_dropdown_items(&cfg);
                if items.is_empty() {
                    return;
                }
                if !self.search_dropdown_open {
                    self.search_dropdown_open = true;
                    self.search_dropdown_highlight = Some(0);
                } else {
                    let len = items.len() as isize;
                    let next = match self.search_dropdown_highlight {
                        Some(cur) => ((cur as isize + *delta).rem_euclid(len)) as usize,
                        None if *delta >= 0 => 0,
                        None => (len - 1) as usize,
                    };
                    self.search_dropdown_highlight = Some(next);
                }
                cx.notify();
            }
            TextInputEvent::Submitted => {
                let txt = self.search_input.read(cx).text().to_string();
                self.submit_search_query(&txt, window, cx);
            }
            TextInputEvent::Escaped => {
                if self.text_context_menu.is_some() {
                    self.text_context_menu = None;
                    cx.notify();
                } else if self.search_dropdown_open {
                    self.search_dropdown_open = false;
                    self.search_dropdown_highlight = None;
                    cx.notify();
                } else if !self.search_input.read(cx).text().is_empty() {
                    self.clear_search(cx);
                } else {
                    self.focus(window, cx);
                }
            }
            TextInputEvent::Changed
            | TextInputEvent::CursorMoved
            | TextInputEvent::TabPressed
            | TextInputEvent::BackTabPressed
            | TextInputEvent::FormatShortcut => {}
        }
    }

    fn record_search_history(&self, query: &str, cx: &Context<Self>) {
        {
            let mut mgr = self.config_manager.lock();
            mgr.config_mut().add_search_history(query);
        }
        self.save_config_async(cx);
    }

    fn submit_search_query(&mut self, txt: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_dropdown_open {
            if let Some(hi) = self.search_dropdown_highlight {
                let cfg = self.config_snapshot();
                let items = self.search_dropdown_items(&cfg);
                if let Some(item) = items.get(hi) {
                    let kw = match item {
                        SearchDropdownItem::Bookmark(s) | SearchDropdownItem::History(s) => {
                            s.clone()
                        }
                    };
                    self.apply_search_dropdown_choice(&kw, Some(window), cx);
                    return;
                }
            }
        }
        let trimmed = txt.trim().to_string();
        if !trimmed.is_empty() {
            self.record_search_history(&trimmed, cx);
        }
        self.search_dropdown_open = false;
        self.search_dropdown_highlight = None;
        self.suppress_blur_history_once = true;
        self.focus(window, cx);
        self.rebuild_filtered_indices(cx);
        self.scroll_to_selected_nearest();
        cx.notify();
    }

    fn apply_search_dropdown_choice(
        &mut self,
        query: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let cur_selected = self.selected_book().map(|b| b.path.clone());
        if self.pre_search_book_path.is_none() {
            self.pre_search_book_path = cur_selected.clone();
        }
        self.search_dropdown_open = false;
        self.search_dropdown_highlight = None;
        self.search_input.update(cx, |ti, cx| ti.set_text(query, cx));
        self.record_search_history(query, cx);
        self.rebuild_filtered_indices_with_preferred(cur_selected.as_deref(), cx);
        if let Some(w) = window {
            self.suppress_blur_history_once = true;
            self.focus(w, cx);
        }
        self.scroll_to_selected_nearest();
        cx.notify();
    }

    fn clear_search(&mut self, cx: &mut Context<Self>) {
        let cur_selected = self.selected_book().map(|b| b.path.clone());
        let pre_search = self.pre_search_book_path.take();
        self.search_input.update(cx, |ti, cx| ti.clear(cx));
        self.search_dropdown_highlight = None;
        let restore_target = cur_selected.or(pre_search);
        self.rebuild_filtered_indices_with_preferred(restore_target.as_deref(), cx);
        self.scroll_to_selected_nearest();
        cx.notify();
    }

    fn toggle_search_bookmark(&mut self, query: &str, cx: &mut Context<Self>) {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return;
        }
        {
            let mut mgr = self.config_manager.lock();
            mgr.config_mut().toggle_search_bookmark(trimmed);
        }
        self.save_config_async(cx);
        let cfg = self.config_snapshot();
        if self.search_dropdown_items(&cfg).is_empty() {
            self.search_dropdown_open = false;
            self.search_dropdown_highlight = None;
        }
        cx.notify();
    }

    fn remove_search_history_item(&mut self, query: &str, cx: &mut Context<Self>) {
        {
            let mut mgr = self.config_manager.lock();
            mgr.config_mut().remove_search_history(query);
        }
        self.save_config_async(cx);
        let cfg = self.config_snapshot();
        if self.search_dropdown_items(&cfg).is_empty() {
            self.search_dropdown_open = false;
            self.search_dropdown_highlight = None;
        }
        cx.notify();
    }

    pub fn load_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.load_folder_internal(folder, true, cx);
    }

    pub(super) fn load_folder_internal(
        &mut self,
        folder: PathBuf,
        reset_to_top: bool,
        cx: &mut Context<Self>,
    ) {
        if !folder.is_dir() {
            self.status_text = format!(
                "{}: {}",
                i18n::t().shelf_status_folder_missing_prefix,
                folder.display()
            );
            cx.notify();
            return;
        }

        let same_folder = self
            .folder
            .as_ref()
            .is_some_and(|cur| normalize_folder_path(cur) == normalize_folder_path(&folder));
        if reset_to_top || !same_folder {
            self.pending_restore_book_path = None;
        }
        if reset_to_top {
            self.pre_search_book_path = None;
            self.search_dropdown_highlight = None;
            if !self.search_input.read(cx).text().is_empty() {
                self.search_input.update(cx, |ti, cx| ti.clear(cx));
            }
            self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.pending_watcher_rescan = false;

        let f_gen = self.folder_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let b_gen = self.batch_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(cancel) = self.pregen_cancel_flag.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.pregen_modal = None;
        self.folder = Some(folder.clone());
        self.all_books.clear();
        self.book_index_by_path.clear();
        self.filtered_indices.clear();
        self.selected_index = None;
        self.selected_paths.clear();
        self.selection_anchor = None;
        self.batch_rename_modal = None;
        self.batch_rename_subs.clear();
        self.delete_modal = None;
        self.duplicate_mode = false;
        self.duplicate_result = None;
        self.is_checking_duplicates = false;
        self.thumbnails.clear();
        self.report_thumb_cache_perf();
        #[cfg(feature = "perf-log")]
        self.record_mem_diag("folder_switch_cleared");
        self.queued_thumbs.clear();
        self.queued_uncached.clear();
        self.active_priority_uncached.clear();
        self.failed_thumbs.clear();
        self.cached_thumb_progress = None;
        self.deferred_watcher_rescan = false;
        self.deferred_watcher_paths.clear();
        self.deferred_watcher_scheduled = false;
        self.visible_pos_range = 0..0;
        self.recent_dropdown_open = false;
        self.sort_dropdown_open = false;
        self.search_dropdown_open = false;
        self.context_menu = None;
        self.text_context_menu = None;
        self.is_scanning = true;
        self.status_text = format!(
            "{}: {}",
            i18n::t().shelf_status_scanning_prefix,
            folder.display()
        );

        let (cache_dir, sort_order, ng_words) = {
            let mut mgr = self.config_manager.lock();
            mgr.config_mut().last_opened_folder = Some(folder.clone());
            mgr.config_mut().touch_recent_folder(folder.clone());
            (
                mgr.effective_cache_dir(),
                mgr.config().get_folder_sort_order(&folder),
                mgr.config().ng_keywords.clone(),
            )
        };
        self.save_config_async(cx);

        self.restart_watcher(folder.clone(), f_gen, cx);
        cx.notify();

        let folder_gen_ref = Arc::clone(&self.folder_gen);
        let batch_gen_ref = Arc::clone(&self.batch_gen);
        let reader_active = Arc::clone(&self.is_reader_active);
        let thumb_tx = self.thumb_tx.clone();

        cx.spawn(async move |this, cx| {
            let scan_res = cx
                .background_executor()
                .spawn(async move {
                    let folder_hash = LibraryManager::get_folder_hash(&folder);
                    let active_db = LibraryManager::get_cache_file_by_hash(&cache_dir, &folder_hash);
                    manga_core::store::retain_active_store(&active_db);
                    manga_core::store::clear_all_pending_thumbnails();

                    let parser = BookNameParser::new(ng_words);
                    #[cfg(feature = "perf-log")]
                    let _perf_scan_t0 = std::time::Instant::now();
                    let mut books = LibraryManager::scan_folder(&folder, &cache_dir, &parser)?;
                    LibraryManager::sort_books(&mut books, sort_order);
                    #[cfg(feature = "perf-log")]
                    {
                        crate::platform::perf_log::set_view(1);
                        crate::platform::perf_log::record_span(
                            "shelf_scan",
                            _perf_scan_t0.elapsed(),
                            &format!("{{\"books\":{}}}", books.len()),
                        );
                    }
                    Ok::<_, manga_core::CoreError>(books)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                if folder_gen_ref.load(Ordering::SeqCst) != f_gen {
                    return;
                }
                view.is_scanning = false;
                match scan_res {
                    Ok(books) => {
                        view.status_text = i18n::fmt_book_count(
                            books.len(),
                            &format_thousands(books.len()),
                        );
                        view.all_books = books;
                        view.rebuild_filtered_indices(cx);
                        #[cfg(feature = "perf-log")]
                        view.record_mem_diag("folder_scan_loaded");
                        let restore_path = view.pending_restore_book_path.take();
                        if reset_to_top {
                            if !view.filtered_indices.is_empty() {
                                view.selected_index = Some(0);
                                view.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
                                let e_scroll = cx.entity().clone();
                                cx.defer(move |cx| {
                                    e_scroll.update(cx, |this, cx| {
                                        if !this.filtered_indices.is_empty()
                                            && this.selected_index == Some(0)
                                        {
                                            this.scroll_handle
                                                .scroll_to_item(0, ScrollStrategy::Top);
                                            cx.notify();
                                        }
                                    });
                                });
                            }
                        } else if let Some(ref p) = restore_path {
                            view.select_book_by_path(p, cx);
                        } else if !view.filtered_indices.is_empty() {
                            view.selected_index = Some(0);
                        }
                        view.start_batch_thumbnails(
                            f_gen,
                            b_gen,
                            folder_gen_ref,
                            batch_gen_ref,
                            reader_active,
                            thumb_tx,
                        );
                    }
                    Err(e) => {
                        view.status_text = format!(
                            "{}: {}",
                            i18n::t().shelf_status_scan_error_prefix,
                            e
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn reload_current_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder.clone() {
            self.pending_restore_book_path = self.selected_book().map(|b| b.path.clone());
            self.load_folder_internal(folder, false, cx);
        }
    }

    pub fn select_book_by_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(pos) = self
            .filtered_indices
            .iter()
            .position(|&idx| self.all_books.get(idx).is_some_and(|b| b.path == path))
        {
            self.selected_index = Some(pos);
            let row = pos / self.last_columns.max(1);
            self.scroll_handle.scroll_to_item(row, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    pub fn on_return_from_reader(
        &mut self,
        last_book_path: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = last_book_path {
            self.select_book_by_path(p, cx);
        }
        if self.pending_watcher_rescan {
            self.pending_watcher_rescan = false;
            self.reload_current_folder(cx);
        } else {
            self.resume_thumbnail_batch_if_needed();
        }
    }

    fn scroll_to_selected_nearest(&self) {
        if let Some(pos) = self.selected_index {
            let row = pos / self.last_columns.max(1);
            self.scroll_handle.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    fn rebuild_filtered_indices(&mut self, cx: &App) {
        let preferred_path = self.selected_book().map(|b| b.path.clone());
        self.rebuild_filtered_indices_with_preferred(preferred_path.as_deref(), cx);
    }

    fn rebuild_filtered_indices_with_preferred(
        &mut self,
        preferred_path: Option<&Path>,
        cx: &App,
    ) {
        let query = self.search_input.read(cx).text().to_string();
        let parsed = parse_search_tokens(&query);

        if self.duplicate_mode {
            if let Some(res) = &self.duplicate_result {
                self.filtered_indices = res
                    .duplicate_indices
                    .iter()
                    .copied()
                    .filter(|&idx| {
                        let Some(b) = self.all_books.get(idx) else {
                            return false;
                        };
                        parsed.as_ref().is_none_or(|t| matches_search_tokens(b, t))
                    })
                    .collect();
            } else {
                self.filtered_indices.clear();
            }
        } else {
            self.filtered_indices = self
                .all_books
                .iter()
                .enumerate()
                .filter(|(_, b)| parsed.as_ref().is_none_or(|t| matches_search_tokens(b, t)))
                .map(|(i, _)| i)
                .collect();
        }

        self.selected_index = resolve_selected_index_after_filter(
            &self.all_books,
            &self.filtered_indices,
            preferred_path,
        );

        // フィルタで非表示になった本は選択集合から自動的に除外する
        if !self.selected_paths.is_empty() {
            let visible: HashSet<&Path> = self
                .filtered_indices
                .iter()
                .filter_map(|&idx| self.all_books.get(idx).map(|b| b.path.as_path()))
                .collect();
            self.selected_paths.retain(|p| visible.contains(p.as_path()));
            if self.selected_paths.len() <= 1 {
                if let Some(only) = self.selected_paths.iter().next().cloned() {
                    self.selected_index = self
                        .filtered_indices
                        .iter()
                        .position(|&idx| self.all_books.get(idx).is_some_and(|b| b.path == only));
                }
                self.selected_paths.clear();
            }
        }
        self.rebuild_book_index_map();
        self.refresh_thumbnail_progress_cache();
    }

    pub(super) fn select_single_book_at(&mut self, pos: usize) {
        self.selected_index = Some(pos);
        self.selected_paths.clear();
        self.selection_anchor = self
            .filtered_indices
            .get(pos)
            .and_then(|&idx| self.all_books.get(idx))
            .map(|b| b.path.clone());
    }

    pub(super) fn toggle_select_book_at(&mut self, pos: usize, _cx: &mut Context<Self>) {
        let Some(path) = self
            .filtered_indices
            .get(pos)
            .and_then(|&idx| self.all_books.get(idx))
            .map(|b| b.path.clone())
        else {
            return;
        };

        if self.selected_paths.is_empty() {
            if let Some(cur) = self.selected_book().map(|b| b.path.clone()) {
                self.selected_paths.insert(cur);
            }
        }

        if !self.selected_paths.insert(path.clone()) {
            self.selected_paths.remove(&path);
        }

        self.selection_anchor = Some(path.clone());

        match self.selected_paths.len() {
            0 => {
                self.selected_index = None;
            }
            1 => {
                if let Some(only) = self.selected_paths.iter().next().cloned() {
                    self.selected_index = self
                        .filtered_indices
                        .iter()
                        .position(|&idx| self.all_books.get(idx).is_some_and(|b| b.path == only));
                }
                self.selected_paths.clear();
            }
            _ => {
                self.selected_index = Some(pos);
            }
        }
    }

    pub(super) fn select_range_to(&mut self, pos: usize, _cx: &mut Context<Self>) {
        if self.filtered_indices.is_empty() || pos >= self.filtered_indices.len() {
            return;
        }
        let anchor_pos = self
            .selection_anchor
            .as_ref()
            .and_then(|anchor| {
                self.filtered_indices
                    .iter()
                    .position(|&idx| self.all_books.get(idx).is_some_and(|b| &b.path == anchor))
            })
            .or(self.selected_index)
            .unwrap_or(pos);

        if self.selection_anchor.is_none() {
            self.selection_anchor = self
                .filtered_indices
                .get(anchor_pos)
                .and_then(|&idx| self.all_books.get(idx))
                .map(|b| b.path.clone());
        }

        let (start, end) = if anchor_pos <= pos {
            (anchor_pos, pos)
        } else {
            (pos, anchor_pos)
        };

        self.selected_paths.clear();
        for p_idx in start..=end {
            if let Some(b) = self
                .filtered_indices
                .get(p_idx)
                .and_then(|&idx| self.all_books.get(idx))
            {
                self.selected_paths.insert(b.path.clone());
            }
        }
        if self.selected_paths.len() <= 1 {
            self.selected_paths.clear();
        }
        self.selected_index = Some(pos);
    }

    pub(super) fn select_all_visible(&mut self, cx: &mut Context<Self>) {
        if self.filtered_indices.is_empty() {
            return;
        }
        if self.filtered_indices.len() == 1 {
            self.select_single_book_at(0);
        } else {
            self.selected_paths.clear();
            for &idx in &self.filtered_indices {
                if let Some(b) = self.all_books.get(idx) {
                    self.selected_paths.insert(b.path.clone());
                }
            }
            if self.selected_index.is_none() {
                self.selected_index = Some(0);
            }
            self.selection_anchor = self.selected_book().map(|b| b.path.clone());
        }
        cx.notify();
    }

    pub(super) fn clear_multi_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selected_paths.is_empty() {
            self.selected_paths.clear();
            cx.notify();
        }
    }

    pub(super) fn is_multi_selected(&self) -> bool {
        self.selected_paths.len() >= 2
    }

    pub(super) fn effective_selected_books(&self) -> Vec<MangaBookItem> {
        if self.selected_paths.len() >= 2 {
            self.filtered_indices
                .iter()
                .filter_map(|&idx| {
                    let b = self.all_books.get(idx)?;
                    if self.selected_paths.contains(&b.path) {
                        Some(b.clone())
                    } else {
                        None
                    }
                })
                .collect()
        } else if let Some(b) = self.selected_book() {
            vec![b.clone()]
        } else {
            Vec::new()
        }
    }

    fn selected_book(&self) -> Option<&MangaBookItem> {
        let pos = self.selected_index?;
        let &idx = self.filtered_indices.get(pos)?;
        self.all_books.get(idx)
    }

    fn set_sort_order(&mut self, order: SortOrder, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            self.sort_dropdown_open = false;
            cx.notify();
            return;
        };
        let cur_path = self.selected_book().map(|b| b.path.clone());
        self.sort_dropdown_open = false;
        {
            let mut mgr = self.config_manager.lock();
            mgr.config_mut().set_folder_sort_order(folder, order);
        }
        self.save_config_async(cx);
        LibraryManager::sort_books(&mut self.all_books, order);
        self.refresh_duplicates_if_active();
        self.rebuild_filtered_indices(cx);
        if let Some(p) = cur_path {
            self.select_book_by_path(&p, cx);
        }
        cx.notify();
    }

    fn toggle_current_folder_view_mode(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let next = {
            let mut mgr = self.config_manager.lock();
            let cur = mgr.config().get_folder_view_mode(&folder);
            let next = match cur {
                ViewMode::Spread => ViewMode::Single,
                ViewMode::Single => ViewMode::Spread,
            };
            mgr.config_mut().set_folder_view_mode(folder, next);
            next
        };
        self.save_config_async(cx);
        let label = match next {
            ViewMode::Spread => i18n::t().shelf_folder_view_spread_toast,
            ViewMode::Single => i18n::t().shelf_folder_view_single_toast,
        };
        self.notify_toast(label, false, window, cx);
        cx.notify();
    }

    fn open_folder_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recent_dropdown_open = false;
        self.sort_dropdown_open = false;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(i18n::t().shelf_pick_folder_prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(dir) = paths.into_iter().next() {
                    let _ = this.update_in(cx, |view, window, cx| {
                        view.load_folder(dir, cx);
                        view.focus(window, cx);
                    });
                }
            }
        })
        .detach();
    }

    fn move_selection(&mut self, delta: isize, extend_range: bool, cx: &mut Context<Self>) {
        let len = self.filtered_indices.len();
        if len == 0 {
            return;
        }
        let cur = self.selected_index.unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        if extend_range {
            self.select_range_to(next, cx);
        } else {
            self.select_single_book_at(next);
        }
        let row = next / self.last_columns.max(1);
        self.scroll_handle.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn dispatch_modal_key_down(
        &mut self,
        event: &KeyDownEvent,
        has_cmd_mod: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pregen_modal.is_some() {
            let (moved, action) = self
                .pregen_modal
                .as_mut()
                .map(|pm| pm.handle_key(event.keystroke.key.as_str(), has_cmd_mod))
                .unwrap_or((false, None));
            if moved {
                cx.notify();
            } else if let Some(act) = action {
                self.handle_pregen_action(act, window, cx);
            }
            return true;
        }

        if self.delete_modal.is_some() {
            let result = self
                .delete_modal
                .as_mut()
                .map(|dm| dm.handle_key(event.keystroke.key.as_str(), has_cmd_mod))
                .unwrap_or(ConfirmKeyResult::Ignored);
            match result {
                ConfirmKeyResult::FocusChanged => {
                    cx.notify();
                }
                ConfirmKeyResult::Cancel => {
                    self.delete_modal = None;
                    self.focus(window, cx);
                    cx.notify();
                }
                ConfirmKeyResult::Confirm => {
                    self.confirm_delete_modal(window, cx);
                }
                ConfirmKeyResult::Ignored => {}
            }
            return true;
        }

        if self.confirm_modal.is_some() {
            let result = self
                .confirm_modal
                .as_mut()
                .map(|cm| cm.handle_key(event.keystroke.key.as_str(), has_cmd_mod))
                .unwrap_or(ConfirmKeyResult::Ignored);
            match result {
                ConfirmKeyResult::FocusChanged => {
                    cx.notify();
                }
                ConfirmKeyResult::Cancel => {
                    self.confirm_modal = None;
                    self.focus(window, cx);
                    cx.notify();
                }
                ConfirmKeyResult::Confirm => {
                    if let Some(cb) = self.confirm_modal.as_ref().map(|cm| Arc::clone(&cm.on_confirm))
                    {
                        cb(window, cx);
                    }
                }
                ConfirmKeyResult::Ignored => {}
            }
            return true;
        }

        if self.drop_modal.is_some() {
            let shift = event.keystroke.modifiers.shift;
            let (moved, action) = self
                .drop_modal
                .as_mut()
                .map(|dm| dm.handle_key(event.keystroke.key.as_str(), shift, has_cmd_mod))
                .unwrap_or((false, None));
            if moved {
                cx.notify();
            } else if let Some(act) = action {
                self.handle_drop_action(act, window, cx);
            }
            return true;
        }

        if self.context_menu.is_some()
            || self.text_context_menu.is_some()
            || self.recent_dropdown_open
            || self.sort_dropdown_open
            || self.search_dropdown_open
        {
            if event.keystroke.key.as_str() == "escape" {
                self.context_menu = None;
                self.text_context_menu = None;
                self.recent_dropdown_open = false;
                self.sort_dropdown_open = false;
                self.search_dropdown_open = false;
                cx.notify();
            }
            return true;
        }

        if self.rename_modal.is_some() {
            let input_focused = self
                .rename_modal
                .as_ref()
                .is_some_and(|rm| rm.input.read(cx).focus_handle(cx).is_focused(window));
            if input_focused {
                return true;
            }
            let shift = event.keystroke.modifiers.shift;
            let cur_text = self
                .rename_modal
                .as_ref()
                .map(|rm| rm.input.read(cx).text().to_string())
                .unwrap_or_default();
            let input_handle = self
                .rename_modal
                .as_ref()
                .map(|rm| rm.input.read(cx).focus_handle(cx));
            let (moved, focus_input, action) = self
                .rename_modal
                .as_mut()
                .map(|rm| {
                    let (can_clean, can_submit, _) = rm.evaluate_input(&cur_text);
                    rm.handle_key_on_button(
                        event.keystroke.key.as_str(),
                        shift,
                        has_cmd_mod,
                        can_clean,
                        can_submit,
                    )
                })
                .unwrap_or((false, false, None));
            if focus_input {
                if let Some(h) = input_handle {
                    window.focus(&h, cx);
                }
            }
            if moved {
                cx.notify();
            } else if let Some(act) = action {
                self.handle_rename_action(act, window, cx);
            }
            return true;
        }

        if self.batch_rename_modal.is_some() {
            if event.keystroke.key.as_str() == "escape" {
                self.close_batch_rename_modal(window, cx);
            }
            return true;
        }

        false
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mods = &event.keystroke.modifiers;
        let has_cmd_mod = mods.control || mods.alt || mods.platform;

        if self.dispatch_modal_key_down(event, has_cmd_mod, window, cx) {
            return;
        }

        if self.search_input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }

        if (mods.control || mods.platform)
            && !mods.alt
            && !mods.shift
            && event.keystroke.key.eq_ignore_ascii_case("a")
        {
            self.select_all_visible(cx);
            return;
        }

        if event.keystroke.key.as_str() == "escape" && self.is_multi_selected() {
            self.clear_multi_selection(cx);
            return;
        }

        let kb = self.config_snapshot().key_bindings;
        if let Some(action) = resolve_shelf_key_action(&event.keystroke, &kb) {
            match action {
                ShelfAction::FocusSearch => {
                    self.recent_dropdown_open = false;
                    self.sort_dropdown_open = false;
                    self.context_menu = None;
                    self.search_input.update(cx, |ti, cx| ti.select_all(cx));
                    let handle = self.search_focus_handle(cx);
                    window.focus(&handle, cx);
                }
                ShelfAction::OpenBook => {
                    if !self.is_multi_selected() {
                        if let Some(book) = self.selected_book().cloned() {
                            self.emit_event(ShelfEvent::OpenBook(book.path), window, cx);
                        }
                    }
                }
                ShelfAction::RenameBook => {
                    if self.is_importing_drop || self.is_running_batch_op {
                        return;
                    }
                    let selected = self.effective_selected_books();
                    if selected.len() >= 2 {
                        self.open_batch_rename_modal(selected, window, cx);
                    } else if let Some(book) = selected.into_iter().next() {
                        self.open_rename_modal(book, window, cx);
                    }
                }
                ShelfAction::RevealInExplorer => {
                    if let Some(book) = self.selected_book() {
                        cx.reveal_path(&book.path);
                    }
                }
                ShelfAction::DeleteBook => {
                    if self.is_importing_drop || self.is_running_batch_op {
                        return;
                    }
                    let selected = self.effective_selected_books();
                    if selected.len() >= 2 {
                        self.request_batch_delete_books(selected, cx);
                    } else if let Some(book) = selected.into_iter().next() {
                        self.request_delete_book(book, cx);
                    }
                }
                ShelfAction::Refresh => {
                    if self.is_importing_drop || self.is_running_batch_op {
                        return;
                    }
                    self.reload_current_folder(cx);
                }
            }
            return;
        }

        let extend = mods.shift && !(mods.control || mods.alt || mods.platform);
        let cols = self.last_columns.max(1) as isize;
        let vis_items = self.visible_pos_range.len() as isize;
        let vis_rows = (vis_items / cols.max(1))
            .saturating_sub(VISIBLE_BUFFER_ROWS as isize * 2)
            .max(3);
        let page_step = cols * vis_rows;
        match event.keystroke.key.as_str() {
            "left" => self.move_selection(-1, extend, cx),
            "right" => self.move_selection(1, extend, cx),
            "up" => self.move_selection(-cols, extend, cx),
            "down" => self.move_selection(cols, extend, cx),
            "pageup" => self.move_selection(-page_step, extend, cx),
            "pagedown" => self.move_selection(page_step, extend, cx),
            "home" => {
                if !self.filtered_indices.is_empty() {
                    if extend {
                        self.select_range_to(0, cx);
                    } else {
                        self.select_single_book_at(0);
                    }
                    self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
            }
            "end" if !self.filtered_indices.is_empty() => {
                let last = self.filtered_indices.len() - 1;
                if extend {
                    self.select_range_to(last, cx);
                } else {
                    self.select_single_book_at(last);
                }
                self.scroll_handle
                    .scroll_to_item(last / cols as usize, ScrollStrategy::Top);
                cx.notify();
            }
            _ => {}
        }
    }

    fn set_uniform_list_scroll_offset(&self, offset_y: f32) {
        let mut state = self.scroll_handle.0.borrow_mut();
        state.deferred_scroll_to_item = None;
        let current = state.base_handle.offset();
        state.base_handle.set_offset(point(current.x, px(offset_y)));
    }

    fn popup_scrollbar_arg(
        controller: &mut ScrollbarController,
        entity: Entity<Self>,
        get_ctrl: fn(&mut Self) -> &mut ScrollbarController,
    ) -> PopupScrollbarArg {
        let (metrics, track_origin_y) =
            controller.metrics(COMPACT_TRACK_PAD_Y_PX, COMPACT_MIN_THUMB_HEIGHT_PX);
        let handle = controller.handle.clone();
        let is_hovered = controller.state.is_hovered();
        let is_dragging = controller.state.is_dragging();
        let e_hover = entity.clone();
        let e_down = entity;
        PopupScrollbarArg {
            handle,
            metrics,
            track_origin_y,
            is_hovered,
            is_dragging,
            on_hover: Rc::new(move |hovered, _window, cx| {
                e_hover.update(cx, |this, cx| {
                    if get_ctrl(this).state.set_hovered(hovered) {
                        cx.notify();
                    }
                });
            }),
            on_mouse_down: Rc::new(move |ev, origin_y, m, _window, cx| {
                e_down.update(cx, |this, cx| {
                    let ctrl = get_ctrl(this);
                    if let Some(seek_y) =
                        ctrl.state.begin_drag(f32::from(ev.position.y), origin_y, m)
                    {
                        ctrl.set_offset_y(seek_y);
                    }
                    cx.notify();
                });
            }),
        }
    }

    fn popup_scrollbars_mut(&mut self) -> [&mut ScrollbarController; 7] {
        [
            &mut self.recent_scroll,
            &mut self.search_scroll,
            &mut self.ctx_submenu_scroll,
            &mut self.rename_sug_scroll,
            &mut self.batch_rename_preview_scroll,
            &mut self.delete_list_scroll,
            &mut self.drop_list_scroll,
        ]
    }

    fn handle_all_scrollbars_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        let pointer_y = f32::from(ev.position.y);
        let left_pressed = ev.pressed_button == Some(MouseButton::Left);
        let mut changed = false;

        if self.scrollbar.is_dragging() {
            if !left_pressed {
                changed |= self.scrollbar.end_drag();
            } else if let Some(new_offset_y) = self.scrollbar.update_drag(pointer_y) {
                self.set_uniform_list_scroll_offset(new_offset_y);
                changed = true;
            }
        }
        for ctrl in self.popup_scrollbars_mut() {
            changed |= ctrl.handle_drag_move(pointer_y, left_pressed);
        }

        if changed {
            cx.notify();
        }
    }

    fn handle_all_scrollbars_mouse_up(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.scrollbar.end_drag();
        for ctrl in self.popup_scrollbars_mut() {
            changed |= ctrl.state.end_drag();
        }
        if changed {
            cx.notify();
        }
    }
}

impl Drop for ShelfView {
    fn drop(&mut self) {
        self.shutdown_background_work();
    }
}

impl Focusable for ShelfView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ShelfView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((msg, is_error)) = self.pending_toast.take() {
            self.notify_toast(msg, is_error, window, cx);
        }
        let theme = self.theme;
        let viewport = window.viewport_size();
        let cols = compute_shelf_grid_columns(f32::from(viewport.width));
        let cols_changed = self.has_rendered_grid && self.last_columns != cols;
        self.has_rendered_grid = true;
        self.last_columns = cols;

        let card_width = CARD_WIDTH_PX;
        let thumb_height = (card_width * 1.42).round();
        let card_height = thumb_height + CARD_INFO_HEIGHT_PX;
        let row_height = card_height + GRID_GAP_PX;

        let total_books = self.filtered_indices.len();
        let all_count = self.all_books.len();
        let row_count = total_books.div_ceil(cols);
        if cols_changed && total_books > 0 {
            if let Some(sel) = self.selected_index {
                let target_row = sel.min(total_books - 1) / cols;
                let e_scroll = cx.entity().clone();
                cx.defer(move |cx| {
                    e_scroll.update(cx, |this, cx| {
                        this.scroll_handle
                            .scroll_to_item(target_row, ScrollStrategy::Nearest);
                        cx.notify();
                    });
                });
            }
        }
        let cfg = self.config_snapshot();

        let search_query = self.search_input.read(cx).text().to_string();
        let has_query = !search_query.is_empty();
        let is_bookmarked = cfg.is_search_bookmarked(&search_query);
        let dropdown_items = self.search_dropdown_items(&cfg);

        let dup_result = self.duplicate_result.clone();
        let dup_group_count = dup_result
            .as_ref()
            .map(|r| r.group_count)
            .unwrap_or(0);

        let view_entity = cx.entity();

        let (scrollbar_metrics, scrollbar_track_origin_y) = if total_books > 0 {
            let state = self.scroll_handle.0.borrow();
            let viewport_h = state
                .last_item_size
                .map(|s| f32::from(s.item.height))
                .filter(|h| *h > 1.0)
                .unwrap_or_else(|| f32::from(state.base_handle.bounds().size.height));
            let content_h = row_count as f32 * row_height;
            let offset_y = f32::from(state.base_handle.offset().y);
            let origin_y = f32::from(state.base_handle.bounds().origin.y) + DEFAULT_TRACK_PAD_Y_PX;
            (
                compute_scrollbar_metrics(
                    viewport_h,
                    content_h,
                    offset_y,
                    DEFAULT_TRACK_PAD_Y_PX,
                    DEFAULT_MIN_THUMB_HEIGHT_PX,
                ),
                origin_y,
            )
        } else {
            self.scrollbar.end_drag();
            (None, 0.0)
        };
        self.scrollbar.sync_metrics(scrollbar_metrics);
        let scrollbar_hovered = self.scrollbar.is_hovered();
        let scrollbar_dragging = self.scrollbar.is_dragging();
        let hover_entity = view_entity.clone();
        let down_entity = view_entity.clone();

        div()
            .id("shelf-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                this.handle_all_scrollbars_mouse_move(ev, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    this.handle_all_scrollbars_mouse_up(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    this.handle_all_scrollbars_mouse_up(cx);
                }),
            )
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.window_bg)
            .text_color(theme.text)
            // ヘッダーツールバー
            .child(self.render_header(
                &cfg,
                ShelfHeaderState {
                    search_query: &search_query,
                    has_query,
                    is_bookmarked,
                    dup_group_count,
                },
                theme,
                window,
                cx,
            ))
            // メイングリッドエリア
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .px(px(GRID_PAD_PX))
                    .child(if total_books == 0 {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .size_full()
                            .items_center()
                            .justify_center()
                            .text_sm()
                            .text_color(theme.text_secondary)
                            .child(icon(
                                if self.is_scanning {
                                    IconName::RefreshCw
                                } else if self.folder.is_none() {
                                    IconName::FolderOpen
                                } else {
                                    IconName::BookOpen
                                },
                                px(36.),
                                Hsla::from(theme.text_muted).opacity(0.6),
                            ))
                            .child(if self.is_scanning {
                                i18n::t().shelf_empty_scanning.to_string()
                            } else if self.folder.is_none() {
                                i18n::t().shelf_empty_no_folder.to_string()
                            } else if self.duplicate_mode {
                                i18n::t().shelf_empty_no_duplicates.to_string()
                            } else if all_count == 0 {
                                i18n::t().shelf_empty_no_books.to_string()
                            } else {
                                i18n::t().shelf_empty_no_matches.to_string()
                            })
                            .into_any_element()
                    } else {
                        uniform_list("shelf-grid", row_count, move |range, _window, cx| {
                            let buf_start_row = range.start.saturating_sub(VISIBLE_BUFFER_ROWS);
                            let buf_end_row = (range.end + VISIBLE_BUFFER_ROWS).min(row_count);
                            let buf_start_pos = (buf_start_row * cols).min(total_books);
                            let buf_end_pos = (buf_end_row * cols).min(total_books);

                            let e_vis = view_entity.clone();
                            cx.defer(move |cx| {
                                e_vis.update(cx, |this, cx| {
                                    this.load_visible_range_thumbnails(
                                        buf_start_pos,
                                        buf_end_pos,
                                        cx,
                                    );
                                });
                            });

                            let mut rows = Vec::with_capacity(range.len());
                            for row_idx in range {
                                let start = row_idx * cols;
                                let end = (start + cols).min(total_books);
                                let mut row_cards = Vec::with_capacity(cols);

                                for pos in start..end {
                                    let (book, thumb, is_thumb_failed, is_selected, is_multi_selected) =
                                        view_entity.update(cx, |this, _| {
                                            let book_idx = this.filtered_indices[pos];
                                            let book = this.all_books[book_idx].clone();
                                            // get() で LRU を更新し、現在表示中のカードが追い出されないよう保護する
                                            let thumb = this.thumbnails.get(&book.path);
                                            let is_thumb_failed =
                                                this.failed_thumbs.contains(&book.path);
                                            let is_multi_selected = this.selected_paths.len() >= 2
                                                && this.selected_paths.contains(&book.path);
                                            (
                                                book,
                                                thumb,
                                                is_thumb_failed,
                                                this.selected_index == Some(pos),
                                                is_multi_selected,
                                            )
                                        });

                                    let dup_badge = dup_result
                                        .as_ref()
                                        .and_then(|r| r.badge_by_path.get(&book.path));

                                    row_cards.push(render_book_card(
                                        BookCardProps {
                                            pos,
                                            book,
                                            thumb,
                                            is_thumb_failed,
                                            is_selected,
                                            is_multi_selected,
                                            dup_badge,
                                            card_width,
                                            card_height,
                                            thumb_height,
                                            theme,
                                        },
                                        &view_entity,
                                    ));
                                }

                                for _ in end..(start + cols) {
                                    row_cards.push(
                                        div()
                                            .w(px(card_width))
                                            .flex_shrink_0()
                                            .into_any_element(),
                                    );
                                }

                                rows.push(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .justify_center()
                                        .gap(px(GRID_GAP_PX))
                                        .h(px(row_height))
                                        .py(px(GRID_GAP_PX / 2.0))
                                        .children(row_cards),
                                );
                            }
                            rows
                        })
                        .track_scroll(&self.scroll_handle)
                        .size_full()
                        .into_any_element()
                    })
                    .when_some(scrollbar_metrics, |el, metrics| {
                        el.child(render_vertical_scrollbar(
                            "shelf-scrollbar",
                            ScrollbarProps {
                                metrics,
                                track_pad_y: DEFAULT_TRACK_PAD_Y_PX,
                                is_hovered: scrollbar_hovered,
                                is_dragging: scrollbar_dragging,
                                theme,
                            },
                            move |hovered, _window, cx| {
                                hover_entity.update(cx, |this, cx| {
                                    if this.scrollbar.set_hovered(hovered) {
                                        cx.notify();
                                    }
                                });
                            },
                            move |ev, _window, cx| {
                                down_entity.update(cx, |this, cx| {
                                    if let Some(seek_y) = this.scrollbar.begin_drag(
                                        f32::from(ev.position.y),
                                        scrollbar_track_origin_y,
                                        metrics,
                                    ) {
                                        this.set_uniform_list_scroll_offset(seek_y);
                                    }
                                    cx.notify();
                                });
                            },
                        ))
                    }),
            )
            // 最近開いたフォルダドロップダウン
            .when(self.recent_dropdown_open, |el| {
                el.child(self.render_recent_dropdown(&cfg.recent_folders, theme, cx))
            })
            // 検索履歴 & お気に入りドロップダウン（入力継続できるようバックドロップなし）
            .when(self.search_dropdown_open && !dropdown_items.is_empty(), |el| {
                el.child(self.render_search_dropdown(&cfg, theme, cx))
            })
            // ソート選択ドロップダウン
            .when(self.sort_dropdown_open && self.folder.is_some(), |el| {
                let current_sort = self
                    .folder
                    .as_ref()
                    .map(|p| cfg.get_folder_sort_order(p))
                    .unwrap_or_default();
                el.child(self.render_sort_dropdown(current_sort, theme, cx))
            })
            // 書籍右クリックコンテキストメニュー
            .when_some(self.context_menu.clone(), |el, ctx_state| {
                let ent = cx.entity().clone();
                let sb_arg = Self::popup_scrollbar_arg(
                    &mut self.ctx_submenu_scroll,
                    ent.clone(),
                    |s| &mut s.ctx_submenu_scroll,
                );
                el.child(render_context_menu(
                    &ctx_state,
                    viewport,
                    sb_arg,
                    theme,
                    move |action, window, cx| {
                        ent.update(cx, |this, cx| {
                            this.handle_context_menu_action(action, window, cx);
                        });
                    },
                ))
            })
            // リネームモーダル
            .when_some(self.rename_modal.as_ref(), |el, rm| {
                let ent = cx.entity().clone();
                let ctx_open = self.text_context_menu.is_some();
                let sb_arg = Self::popup_scrollbar_arg(
                    &mut self.rename_sug_scroll,
                    ent.clone(),
                    |s| &mut s.rename_sug_scroll,
                );
                el.child(render_rename_modal(
                    rm,
                    ctx_open,
                    sb_arg,
                    theme,
                    cx,
                    move |action, window, cx| {
                        ent.update(cx, |this, cx| {
                            this.handle_rename_action(action, window, cx);
                        });
                    },
                ))
            })
            // 一括リネームモーダル
            .when_some(self.batch_rename_modal.as_ref(), |el, bm| {
                let ent = cx.entity().clone();
                let sb_arg = Self::popup_scrollbar_arg(
                    &mut self.batch_rename_preview_scroll,
                    ent.clone(),
                    |s| &mut s.batch_rename_preview_scroll,
                );
                el.child(render_batch_rename_modal(
                    bm,
                    &self.all_books,
                    sb_arg,
                    theme,
                    cx,
                    move |action, window, cx| {
                        ent.update(cx, |this, cx| {
                            this.handle_batch_rename_action(action, window, cx);
                        });
                    },
                ))
            })
            // D&D インポートモーダル
            .when_some(self.drop_modal.clone(), |el, dm| {
                let ent = cx.entity().clone();
                let sb_arg = Self::popup_scrollbar_arg(
                    &mut self.drop_list_scroll,
                    ent.clone(),
                    |s| &mut s.drop_list_scroll,
                );
                el.child(render_drop_import_modal(
                    &dm,
                    sb_arg,
                    theme,
                    move |action, window, cx| {
                        ent.update(cx, |this, cx| {
                            this.handle_drop_action(action, window, cx);
                        });
                    },
                ))
            })
            // 重複チェック前サムネイル生成モーダル
            .when_some(self.pregen_modal.as_ref(), |el, pm| {
                let ent = cx.entity().clone();
                el.child(render_duplicate_pregen_modal(
                    pm,
                    theme,
                    move |action, window, cx| {
                        ent.update(cx, |this, cx| {
                            this.handle_pregen_action(action, window, cx);
                        });
                    },
                ))
            })
            // 削除確認モーダル（1件・複数件共通）
            .when_some(self.delete_modal.as_ref(), |el, _| {
                let ent = cx.entity().clone();
                let sb_arg = Self::popup_scrollbar_arg(
                    &mut self.delete_list_scroll,
                    ent.clone(),
                    |s| &mut s.delete_list_scroll,
                );
                if let Some(dm) = self.delete_modal.as_ref() {
                    el.child(render_delete_confirm_modal(
                        dm,
                        sb_arg,
                        theme,
                        move |action, window, cx| {
                            ent.update(cx, |this, cx| {
                                this.handle_delete_confirm_action(action, window, cx);
                            });
                        },
                    ))
                } else {
                    el
                }
            })
            // 確認ダイアログ
            .when_some(self.confirm_modal.clone(), |el, cm| {
                let ent = cx.entity().clone();
                el.child(render_confirm_dialog(&cm, theme, move |window, cx| {
                    ent.update(cx, |this, cx| {
                        this.confirm_modal = None;
                        this.focus(window, cx);
                        cx.notify();
                    });
                }))
            })
            // テキスト入力欄用右クリックメニュー（リネーム・検索欄の上に最前面表示）
            .when_some(self.text_context_menu.clone(), |el, tctx| {
                let ent = cx.entity().clone();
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

/// ビューポート幅（論理 px）から本棚グリッドの列数を算出する
pub(super) fn compute_shelf_grid_columns(viewport_width: f32) -> usize {
    let avail_w = (viewport_width - GRID_PAD_PX * 2.0)
        .floor()
        .max(CARD_WIDTH_PX);
    ((avail_w + GRID_GAP_PX) / (CARD_WIDTH_PX + GRID_GAP_PX))
        .floor()
        .max(1.0) as usize
}

/// フィルタ再構築後の選択インデックスをパス追従で決定する。
/// `preferred_path` が結果に残っていればその新位置を返し、
/// 外れていれば先頭（非空時）または `None`（0 件時）を返す。
pub(super) fn resolve_selected_index_after_filter(
    all_books: &[MangaBookItem],
    filtered_indices: &[usize],
    preferred_path: Option<&Path>,
) -> Option<usize> {
    if filtered_indices.is_empty() {
        return None;
    }
    if let Some(path) = preferred_path {
        if let Some(pos) = filtered_indices
            .iter()
            .position(|&idx| all_books.get(idx).is_some_and(|b| b.path == path))
        {
            return Some(pos);
        }
    }
    Some(0)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use manga_core::{BookNameParser, MangaBookItem};

    use super::{compute_shelf_grid_columns, resolve_selected_index_after_filter};

    fn dummy_book(name: &str) -> MangaBookItem {
        MangaBookItem {
            path: PathBuf::from(format!("books/{name}")),
            file_name: name.to_string(),
            metadata: BookNameParser::parse_fast(name),
            file_size: 0,
            modified_time: 0,
            page_count: None,
            media_type: 0,
            thumbnail_path: None,
            cover_dhash: None,
        }
    }

    #[test]
    fn compute_shelf_grid_columns_handles_min_standard_and_ultrawide() {
        // 極端に狭い場合でも最低 1 列
        assert_eq!(compute_shelf_grid_columns(100.0), 1);
        assert_eq!(compute_shelf_grid_columns(210.0), 1);
        // ちょうど 2 列（左右余白40 + 170*2 + gap20 = 400）
        assert_eq!(compute_shelf_grid_columns(399.0), 1);
        assert_eq!(compute_shelf_grid_columns(400.0), 2);
        // 最小ウィンドウ幅 1024px → 5 列（40 + 170*5 + 20*4 = 970）
        assert_eq!(compute_shelf_grid_columns(1024.0), 5);
        // 1920px → (1880 + 20) / 190 = 10 列
        assert_eq!(compute_shelf_grid_columns(1920.0), 10);
        // 列数上限なし（ウルトラワイド）
        assert_eq!(compute_shelf_grid_columns(2560.0), 13);
    }

    #[test]
    fn resolve_selected_index_tracks_preferred_book_across_filter_changes() {
        let books = vec![
            dummy_book("alpha.zip"),
            dummy_book("beta.zip"),
            dummy_book("gamma.zip"),
            dummy_book("delta.zip"),
        ];
        // 絞り込みで位置が 2 -> 1 に詰まっても gamma.zip を追従する
        let filtered = vec![0, 2, 3];
        assert_eq!(
            resolve_selected_index_after_filter(
                &books,
                &filtered,
                Some(Path::new("books/gamma.zip")),
            ),
            Some(1)
        );
        // 解除して元の並びに戻った場合も位置 2 を追従する
        let all = vec![0, 1, 2, 3];
        assert_eq!(
            resolve_selected_index_after_filter(
                &books,
                &all,
                Some(Path::new("books/gamma.zip")),
            ),
            Some(2)
        );
    }

    #[test]
    fn resolve_selected_index_falls_back_to_first_or_none() {
        let books = vec![
            dummy_book("alpha.zip"),
            dummy_book("beta.zip"),
            dummy_book("gamma.zip"),
        ];
        // 選択本が除外されたら絞り込み中は先頭（Some(0)）
        assert_eq!(
            resolve_selected_index_after_filter(
                &books,
                &[0, 2],
                Some(Path::new("books/beta.zip")),
            ),
            Some(0)
        );
        // preferred が None で非空なら先頭
        assert_eq!(resolve_selected_index_after_filter(&books, &[1, 2], None), Some(0));
        // 0 件なら None
        assert_eq!(
            resolve_selected_index_after_filter(
                &books,
                &[],
                Some(Path::new("books/beta.zip")),
            ),
            None
        );
    }
}

