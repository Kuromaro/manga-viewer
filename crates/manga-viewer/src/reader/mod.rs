mod actions;
pub mod hud;
mod layout_math;
pub(crate) mod loader;
mod queues;
mod stage;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::archive::is_video_entry;
use manga_core::{
    get_scrubber_page_index, BookNameParser, ConfigManager, FrontMatterSpec, ImageDimension,
    LayoutEngine, MangaArchive, PageSpread, ViewMode,
};
use parking_lot::Mutex;

use crate::i18n;
use crate::image_util::{dynamic_image_to_visual_frame, pack_target_box, VisualFrame};
use crate::input_bindings::{
    format_key_display, resolve_mouse_button_action, resolve_wheel_action, ReaderAction,
};
use crate::media::animated_player::{AnimatedFrameEvent, AnimatedImagePlayer};
use crate::media::ugoira_player::{UgoiraEvent, UgoiraPlayerState};
use crate::media::wmf_player::{VideoFrameEvent, WmfVideoPlayer};
use crate::reader::hud::{
    compute_dummy_blank_size, compute_narrow_right_page_frame, compute_paired_spread_sizes,
    fit_size_in_stage, format_spread_current_page_text, render_bottom_island_hud, render_top_bar,
    resolve_cover_menu_options, BottomHudProps, HudButtonId, TopBarProps,
};
use crate::ui::image_cache::TextureGcQueue;
use crate::ui::theme::{is_light_rgb, ThemeTokens};

const PREFETCH_AHEAD: usize = 6;
const PREFETCH_BEHIND: usize = 2;
const PREFETCH_WORKER_COUNT: usize = 2;
const PAGE_CACHE_LIMIT: usize = 12;
/// リーダーのページキャッシュ推定バイト予算上限（144 MiB: 現在 2 + 先読み 6 + 後方 2 枚＋α を保持しつつ大解像度時の定常圧迫を抑える）
const PAGE_CACHE_MAX_BYTES: u64 = 144 * 1024 * 1024;
const HUD_EDGE_ZONE_PX: f32 = 76.0;
const KEY_REPEAT_THROTTLE_MS: u64 = 85;
const WHEEL_COOLDOWN_MS: u64 = 75;
const SCRUB_PREFETCH_THROTTLE_MS: u64 = 85;
const CURSOR_HIDE_DELAY_MS: u64 = 2000;
const RESIZE_REDECODE_DEBOUNCE_MS: u64 = 180;


use layout_math::{
    build_paired_spread_flags, compute_target_box_for_page, expected_fitted_dimensions,
    is_cached_frame_fresh_for_box, retain_page_cache_by_distance,
};
use queues::{
    effective_latest_target_path, should_suppress_duplicate_open, OpenBookJob, OpenBookOutcome,
    OpenBookQueue, PageLoadOutcome, PageLoadResult, PrefetchJob, PrefetchJobGuard, PrefetchQueue,
};
#[cfg(test)]
use queues::{execute_open_steps, run_open_book_job, OpenBookQueueState};

pub enum ReaderEvent {
    BackToShelf,
    OpenFailed(String),
    OpenAdjacentBook(isize),
    CoverUpdated {
        book_path: PathBuf,
        jpeg_bytes: Vec<u8>,
        token_path: PathBuf,
    },
    ShowToast {
        message: String,
        is_error: bool,
    },
}

pub struct ReaderView {
    focus_handle: FocusHandle,
    config_manager: Arc<Mutex<ConfigManager>>,
    is_reader_active: Arc<AtomicBool>,
    gc: TextureGcQueue,
    theme: ThemeTokens,
    reader_bg_rgb: u32,
    hooks: crate::platform::hooks::PlatformHooks,

    book_path: Option<PathBuf>,
    cached_book_title: SharedString,
    archive: Option<Arc<MangaArchive>>,
    total_pages: usize,
    dimensions: Vec<Option<ImageDimension>>,
    last_known_portrait_dim: Option<ImageDimension>,
    video_pages: Vec<usize>,
    animated_pages: HashSet<usize>,
    /// フルデコードで静止画と確定したページ（遅延到着したプローブの仮判定による再登録を防ぐ）
    decoded_static_pages: HashSet<usize>,
    /// フルデコードで複数フレームアニメーションと確定したページ（巨大ページの二重展開防止用）
    confirmed_animated_pages: HashSet<usize>,
    view_mode: ViewMode,
    front_matter: Option<FrontMatterSpec>,
    is_manual_offset_adjusted: bool,
    anchor_page: Option<usize>,
    spreads: Vec<PageSpread>,
    page_in_paired_spread: Vec<bool>,
    current_spread_idx: usize,

    page_cache: HashMap<usize, VisualFrame>,
    page_cache_phys_size: HashMap<usize, Option<(u32, u32)>>,
    fsr_upscaler: crate::media::fsr_upscaler::FsrEasuUpscaler,
    fsr_upscale_enabled: bool,
    stage_scale_factor: f32,
    stage_phys_size: (u32, u32),
    resize_debounce_gen: Arc<AtomicU64>,
    loading_pages: HashSet<usize>,
    page_errors: HashMap<usize, String>,
    status_message: Option<String>,

    generation: Arc<AtomicU64>,
    open_req_gen: Arc<AtomicU64>,
    is_opening_book: bool,
    opening_path: Option<PathBuf>,
    open_book_queue: OpenBookQueue,
    prefetch_queue: PrefetchQueue,
    front_matter_cancel: Option<Arc<AtomicBool>>,
    dimension_scan_cancel: Option<Arc<AtomicBool>>,

    // うごイラ再生状態
    ugoira_state: Option<UgoiraPlayerState>,
    ugoira_tx: flume::Sender<UgoiraEvent>,

    // 動画再生状態
    video_player: Option<WmfVideoPlayer>,
    video_gen: u64,
    video_frame: Option<VisualFrame>,
    video_page_idx: Option<usize>,
    video_error: Option<String>,
    video_target_box: Arc<AtomicU64>,
    video_tx: flume::Sender<VideoFrameEvent>,

    // アニメーション GIF / WebP 再生状態
    animated_player: Option<AnimatedImagePlayer>,
    animated_gen: u64,
    animated_frame: Option<VisualFrame>,
    animated_page_idx: Option<usize>,
    animated_error: Option<String>,
    animated_tx: flume::Sender<AnimatedFrameEvent>,

    // HUD / スクラブ / フライアウト設定 / カーソル自動非表示 / 85ms 連射制御
    show_top_hud: bool,
    show_bottom_hud: bool,
    is_settings_open: bool,
    hovered_hud_btn: Option<HudButtonId>,
    scrubber_hovered: bool,
    is_scrubbing: bool,
    scrubber_bounds: Option<Bounds<Pixels>>,
    last_key_nav_at: Instant,
    last_wheel_at: Instant,
    last_scrub_sync_at: Instant,
    cursor_hide_deadline: Arc<Mutex<Option<Instant>>>,
    cursor_hide_running: Arc<AtomicBool>,
}

impl EventEmitter<ReaderEvent> for ReaderView {}

fn should_throttle_held_nav(
    is_page_move: bool,
    is_current_spread_ready: bool,
    is_opening_book: bool,
) -> bool {
    if is_page_move {
        !is_current_spread_ready
    } else {
        is_opening_book
    }
}

impl ReaderView {
    pub fn new(
        config_manager: Arc<Mutex<ConfigManager>>,
        is_reader_active: Arc<AtomicBool>,
        gc: TextureGcQueue,
        theme: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_hooks(
            config_manager,
            is_reader_active,
            gc,
            theme,
            crate::platform::hooks::PlatformHooks::windows_default(),
            cx,
        )
    }

    pub fn new_with_hooks(
        config_manager: Arc<Mutex<ConfigManager>>,
        is_reader_active: Arc<AtomicBool>,
        gc: TextureGcQueue,
        theme: ThemeTokens,
        hooks: crate::platform::hooks::PlatformHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let (page_tx, page_rx) = flume::unbounded::<PageLoadResult>();
        let (open_tx, open_rx) = flume::unbounded::<OpenBookOutcome>();
        let prefetch_queue = PrefetchQueue::new();
        let (ugoira_tx, ugoira_rx) = flume::unbounded::<UgoiraEvent>();
        let (video_tx, video_rx) = flume::bounded::<VideoFrameEvent>(2);
        let (animated_tx, animated_rx) = flume::bounded::<AnimatedFrameEvent>(2);
        let generation = Arc::new(AtomicU64::new(0));
        let open_req_gen = Arc::new(AtomicU64::new(0));
        let open_book_queue = OpenBookQueue::spawn(Arc::clone(&open_req_gen), open_tx);
        let cursor_hide_deadline = Arc::new(Mutex::new(None));
        let cursor_hide_running = Arc::new(AtomicBool::new(false));
        let resize_debounce_gen = Arc::new(AtomicU64::new(0));
        let video_target_box = Arc::new(AtomicU64::new(0));

        // ページ先読みデコード用 有界ワーカースレッドプール（現在ページ優先・待機昇格・最大 2 回自動リトライ）
        for _ in 0..PREFETCH_WORKER_COUNT {
            let queue = prefetch_queue.clone();
            let gen_ref = Arc::clone(&generation);
            let tx = page_tx.clone();
            std::thread::spawn(move || {
                let mut seen_resizer_epoch = 0u64;
                while let Some(job) = queue.pop_with_reset(
                    &mut seen_resizer_epoch,
                    crate::image_util::reset_thread_local_resizer,
                ) {
                    let _in_flight_guard = PrefetchJobGuard {
                        queue: &queue,
                        gen_id: job.gen_id,
                        page_idx: job.page_idx,
                    };
                    if gen_ref.load(Ordering::SeqCst) != job.gen_id
                        || !queue.is_job_relevant(job.gen_id, job.page_idx)
                    {
                        if gen_ref.load(Ordering::SeqCst) == job.gen_id {
                            let _ = tx.send((job.gen_id, job.page_idx, PageLoadOutcome::Skipped));
                        }
                        continue;
                    }
                    #[cfg(not(feature = "perf-log"))]
                    let mut decoded = job.archive.decode_page_with_animation_flag(job.page_idx);
                    #[cfg(feature = "perf-log")]
                    let mut decoded = job
                        .archive
                        .decode_page_timed_with_animation_flag(job.page_idx);
                    if decoded.is_err()
                        && gen_ref.load(Ordering::SeqCst) == job.gen_id
                        && queue.is_job_relevant(job.gen_id, job.page_idx)
                    {
                        std::thread::sleep(Duration::from_millis(40));
                        if gen_ref.load(Ordering::SeqCst) == job.gen_id
                            && queue.is_job_relevant(job.gen_id, job.page_idx)
                        {
                            #[cfg(not(feature = "perf-log"))]
                            {
                                decoded = job.archive.decode_page_with_animation_flag(job.page_idx);
                            }
                            #[cfg(feature = "perf-log")]
                            {
                                decoded = job
                                    .archive
                                    .decode_page_timed_with_animation_flag(job.page_idx);
                            }
                        }
                    }
                    // デコード完了後・縮小処理前に世代・アクティブターゲットを再確認する
                    if gen_ref.load(Ordering::SeqCst) != job.gen_id
                        || !queue.is_job_relevant(job.gen_id, job.page_idx)
                    {
                        drop(decoded);
                        if gen_ref.load(Ordering::SeqCst) == job.gen_id {
                            let _ = tx.send((job.gen_id, job.page_idx, PageLoadOutcome::Skipped));
                        }
                        continue;
                    }
                    let outcome = match decoded {
                        #[cfg(not(feature = "perf-log"))]
                        Ok((dyn_img, is_animated)) => {
                            let dim = ImageDimension::new(dyn_img.width(), dyn_img.height());
                            let render_img = dynamic_image_to_visual_frame(dyn_img, job.target_box);
                            if gen_ref.load(Ordering::SeqCst) != job.gen_id
                                || !queue.is_gen_current(job.gen_id)
                            {
                                drop(render_img);
                                continue;
                            }
                            PageLoadOutcome::Loaded(
                                render_img,
                                Some(dim),
                                job.target_box,
                                is_animated,
                            )
                        }
                        #[cfg(feature = "perf-log")]
                        Ok((dyn_img, timing, is_animated)) => {
                            let dim = ImageDimension::new(dyn_img.width(), dyn_img.height());
                            let _perf_rs_t0 = Instant::now();
                            let render_img = dynamic_image_to_visual_frame(dyn_img, job.target_box);
                            let _perf_rs_ms = _perf_rs_t0.elapsed().as_secs_f64() * 1000.0;
                            let _perf_total_ms =
                                timing.extract_ms + timing.decode_ms + _perf_rs_ms;
                            let _perf_detail = match timing.webp_decoder {
                                Some(wd) => format!(
                                    "{{\"page\":{},\"w\":{},\"h\":{},\"extract_ms\":{:.3},\"decode_ms\":{:.3},\"resize_ms\":{:.3},\"img_fmt\":\"{}\",\"webp_decoder\":\"{}\"}}",
                                    job.page_idx,
                                    dim.width,
                                    dim.height,
                                    timing.extract_ms,
                                    timing.decode_ms,
                                    _perf_rs_ms,
                                    timing.img_fmt,
                                    wd
                                ),
                                None => format!(
                                    "{{\"page\":{},\"w\":{},\"h\":{},\"extract_ms\":{:.3},\"decode_ms\":{:.3},\"resize_ms\":{:.3},\"img_fmt\":\"{}\"}}",
                                    job.page_idx,
                                    dim.width,
                                    dim.height,
                                    timing.extract_ms,
                                    timing.decode_ms,
                                    _perf_rs_ms,
                                    timing.img_fmt
                                ),
                            };
                            crate::platform::perf_log::record_span(
                                "page_load",
                                Duration::from_secs_f64(_perf_total_ms / 1000.0),
                                &_perf_detail,
                            );
                            if gen_ref.load(Ordering::SeqCst) != job.gen_id
                                || !queue.is_gen_current(job.gen_id)
                            {
                                drop(render_img);
                                continue;
                            }
                            PageLoadOutcome::Loaded(
                                render_img,
                                Some(dim),
                                job.target_box,
                                is_animated,
                            )
                        }
                        Err(e) => PageLoadOutcome::Failed(e.to_string()),
                    };
                    drop(_in_flight_guard);
                    if gen_ref.load(Ordering::SeqCst) == job.gen_id {
                        let _ = tx.send((job.gen_id, job.page_idx, outcome));
                    }
                }
            });
        }

        // ページ画像受信タスク（バッチ取り込み＋現在画面への影響がある場合のみ再描画）
        cx.spawn(async move |this, cx| {
            while let Ok(first) = page_rx.recv_async().await {
                let mut batch = Vec::with_capacity(16);
                batch.push(first);
                while batch.len() < 16 {
                    match page_rx.try_recv() {
                        Ok(item) => batch.push(item),
                        Err(_) => break,
                    }
                }
                let ok = this
                    .update(cx, |view, cx| {
                        if view.apply_page_load_batch(batch) {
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

        // うごイラフレーム受信タスク（最新 1 フレームのみ保持して GPU 共有リングの再利用を促進）
        cx.spawn(async move |this, cx| {
            while let Ok(first_ev) = ugoira_rx.recv_async().await {
                let mut batch = Vec::with_capacity(8);
                batch.push(first_ev);
                while batch.len() < 32 {
                    match ugoira_rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }

                let ok = this
                    .update(cx, |view, cx| {
                        let mut needs_notify = false;
                        let mut latest_frame: Option<(u64, usize, VisualFrame, usize, bool, bool)> =
                            None;

                        for ev in batch {
                            match ev {
                                UgoiraEvent::Frame {
                                    generation,
                                    index,
                                    image,
                                    decoded_count,
                                    is_complete,
                                    is_buffering,
                                } => {
                                    if let Some((_, _, prev_img, _, _, _)) = latest_frame.replace((
                                        generation,
                                        index,
                                        image,
                                        decoded_count,
                                        is_complete,
                                        is_buffering,
                                    )) {
                                        prev_img.retire(&view.gc);
                                    }
                                }
                                UgoiraEvent::Status {
                                    generation,
                                    decoded_count,
                                    is_complete,
                                    is_buffering,
                                } => {
                                    if let Some(state) = &mut view.ugoira_state {
                                        if state.generation == generation {
                                            state.apply_status(
                                                decoded_count,
                                                is_complete,
                                                is_buffering,
                                            );
                                            needs_notify = true;
                                        }
                                    }
                                }
                                UgoiraEvent::Error {
                                    generation,
                                    message,
                                } => {
                                    if let Some(state) = &mut view.ugoira_state {
                                        if state.generation == generation {
                                            state.is_buffering = false;
                                            state.is_complete = true;
                                            state.error = Some(message.clone());
                                            view.emit_event(
                                                ReaderEvent::ShowToast {
                                                    message,
                                                    is_error: true,
                                                },
                                                cx,
                                            );
                                            needs_notify = true;
                                        }
                                    }
                                }
                            }
                        }

                        if let Some((
                            generation,
                            index,
                            image,
                            decoded_count,
                            is_complete,
                            is_buffering,
                        )) = latest_frame
                        {
                            if let Some(state) = &mut view.ugoira_state {
                                if state.generation == generation {
                                    state.apply_frame(
                                        index,
                                        image,
                                        decoded_count,
                                        is_complete,
                                        is_buffering,
                                        &view.gc,
                                    );
                                    state.set_paused((view.hooks.is_own_window_minimized)());
                                    needs_notify = true;
                                } else {
                                    image.retire(&view.gc);
                                }
                            } else {
                                image.retire(&view.gc);
                            }
                        }

                        if needs_notify {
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

        // WMF 動画フレーム受信タスク
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = video_rx.recv_async().await {
                let ok = this
                    .update(cx, |view, cx| {
                        match ev {
                            VideoFrameEvent::Frame { generation, image } => {
                                if view.video_player.is_none() || generation != view.video_gen {
                                    image.retire(&view.gc);
                                    return;
                                }
                                // 最小化で render() がスキップされても一時停止状態を反映する
                                if let Some(player) = &view.video_player {
                                    player.set_paused((view.hooks.is_own_window_minimized)());
                                }
                                if let Some((w, h)) = image.dimensions() {
                                    let dim = ImageDimension::new(w, h);
                                    view.record_fallback_dimension(dim);
                                    if let Some(vp) = view.video_page_idx {
                                        if let Some(slot) = view.dimensions.get_mut(vp) {
                                            if slot.is_none() {
                                                *slot = Some(dim);
                                            }
                                        }
                                    }
                                }
                                if let Some(prev) = view.video_frame.replace(image) {
                                    prev.retire(&view.gc);
                                }
                                view.video_error = None;
                            }
                            VideoFrameEvent::Error {
                                generation,
                                message,
                            } => {
                                if view.video_player.is_none() || generation != view.video_gen {
                                    return;
                                }
                                view.video_error = Some(message);
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();

        // アニメーション GIF / WebP フレーム受信タスク
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = animated_rx.recv_async().await {
                let ok = this
                    .update(cx, |view, cx| {
                        match ev {
                            AnimatedFrameEvent::Frame { generation, image } => {
                                if view.animated_player.is_none()
                                    || generation != view.animated_gen
                                {
                                    image.retire(&view.gc);
                                    return;
                                }
                                if let Some(player) = &view.animated_player {
                                    player.set_paused((view.hooks.is_own_window_minimized)());
                                }
                                if let Some((w, h)) = image.dimensions() {
                                    let dim = ImageDimension::new(w, h);
                                    view.record_fallback_dimension(dim);
                                    if let Some(ap) = view.animated_page_idx {
                                        if let Some(slot) = view.dimensions.get_mut(ap) {
                                            if slot.is_none() {
                                                *slot = Some(dim);
                                            }
                                        }
                                    }
                                }
                                if let Some(prev) = view.animated_frame.replace(image) {
                                    prev.retire(&view.gc);
                                }
                                view.animated_error = None;
                            }
                            AnimatedFrameEvent::Error {
                                generation,
                                message,
                            } => {
                                if view.animated_player.is_none()
                                    || generation != view.animated_gen
                                {
                                    return;
                                }
                                view.animated_error = Some(message);
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();

        // 書籍オープン結果受信タスク（直列化キューからの完了反映・陳腐化結果の即破棄）
        let open_req_ref = Arc::clone(&open_req_gen);
        cx.spawn(async move |this, cx| {
            while let Ok(outcome) = open_rx.recv_async().await {
                let ok = this
                    .update(cx, |view, cx| {
                        let OpenBookOutcome {
                            req_id,
                            path,
                            default_view_mode,
                            auto_left_second,
                            result,
                        } = outcome;
                        if open_req_ref.load(Ordering::SeqCst) != req_id {
                            if let Ok((_, _, Some((img, _, _, _)))) = result {
                                img.retire(&view.gc);
                            }
                            return;
                        }
                        view.is_opening_book = false;
                        view.opening_path = None;
                        match result {
                            Ok((archive, saved_opt, first_page_opt)) => {
                                #[cfg(feature = "perf-log")]
                                crate::platform::perf_log::set_view(2);
                                view.release_active_resources(false);
                                let gen_id = view.generation.load(Ordering::SeqCst);
                                view.cached_book_title = Self::format_book_title(&path);
                                view.book_path = Some(path);
                                let total = archive.page_count();
                                view.total_pages = total;
                                view.dimensions = vec![None; total];
                                view.video_pages = archive
                                    .entries()
                                    .iter()
                                    .enumerate()
                                    .filter_map(|(i, e)| {
                                        if is_video_entry(&e.name) {
                                            Some(i)
                                        } else {
                                            None
                                        }
                                    })
                                    .collect();
                                view.view_mode = saved_opt
                                    .as_ref()
                                    .and_then(|s| s.view_mode)
                                    .unwrap_or(default_view_mode);
                                let has_saved_front_matter =
                                    saved_opt.as_ref().and_then(|s| s.front_matter).is_some();
                                view.front_matter =
                                    saved_opt.as_ref().and_then(|s| s.front_matter).or(
                                        if !auto_left_second {
                                            Some(FrontMatterSpec {
                                                body_start: 2,
                                                pair_prev_with_body: true,
                                            })
                                        } else {
                                            None
                                        },
                                    );
                                view.is_manual_offset_adjusted = has_saved_front_matter;
                                view.anchor_page = None;
                                view.archive = Some(Arc::clone(&archive));
                                view.status_message = None;

                                if let Some((img0, dim0, box0, is_anim0)) = first_page_opt {
                                    view.record_fallback_dimension(dim0);
                                    if let Some(slot) = view.dimensions.get_mut(0) {
                                        *slot = Some(dim0);
                                    }
                                    if is_anim0 {
                                        view.animated_pages.insert(0);
                                        view.confirmed_animated_pages.insert(0);
                                    } else {
                                        view.decoded_static_pages.insert(0);
                                    }
                                    if let Some(prev) = view.page_cache.insert(0, img0) {
                                        prev.retire(&view.gc);
                                    }
                                    view.page_cache_phys_size.insert(0, box0);
                                    view.report_page_cache_perf();
                                }

                                if archive.ugoira_metadata().is_some() {
                                    if let Some(meta) = archive.ugoira_metadata().cloned() {
                                        let ugoira_box = view.current_stage_target_box();
                                        view.ugoira_state = Some(UgoiraPlayerState::new_loading(
                                            gen_id,
                                            Arc::clone(&archive),
                                            meta,
                                            ugoira_box,
                                            view.ugoira_tx.clone(),
                                        ));
                                    }
                                    cx.notify();
                                    return;
                                }

                                view.recompute_spreads();
                                view.sync_media_or_prefetch();
                                view.spawn_dimension_scan(gen_id, req_id, Arc::clone(&archive), cx);

                                if auto_left_second && view.front_matter.is_none() && total >= 2 {
                                    view.spawn_front_matter_detection(gen_id, archive, cx);
                                }
                            }
                            Err(e) => {
                                view.emit_event(
                                    ReaderEvent::OpenFailed(format!(
                                        "{}: {}",
                                        i18n::t().reader_open_failed_prefix,
                                        i18n::format_core_error(&e)
                                    )),
                                    cx,
                                );
                                view.resume_background_scans_if_needed(req_id, cx);
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();

        let reader_bg_rgb = {
            let mgr = config_manager.lock();
            let cfg = mgr.config();
            cfg.reader_background
                .resolve_rgb(&cfg.reader_background_custom)
        };
        Self {
            focus_handle: cx.focus_handle(),
            config_manager,
            is_reader_active,
            gc: gc.clone(),
            theme,
            reader_bg_rgb,
            hooks,
            book_path: None,
            cached_book_title: SharedString::default(),
            archive: None,
            total_pages: 0,
            dimensions: Vec::new(),
            last_known_portrait_dim: None,
            video_pages: Vec::new(),
            animated_pages: HashSet::new(),
            decoded_static_pages: HashSet::new(),
            confirmed_animated_pages: HashSet::new(),
            view_mode: ViewMode::Spread,
            front_matter: None,
            is_manual_offset_adjusted: false,
            anchor_page: None,
            spreads: Vec::new(),
            page_in_paired_spread: Vec::new(),
            current_spread_idx: 0,
            page_cache: HashMap::new(),
            page_cache_phys_size: HashMap::new(),
            fsr_upscaler: crate::media::fsr_upscaler::FsrEasuUpscaler::new(),
            fsr_upscale_enabled: true,
            stage_scale_factor: 1.0,
            stage_phys_size: (0, 0),
            resize_debounce_gen,
            loading_pages: HashSet::new(),
            page_errors: HashMap::new(),
            status_message: None,
            generation,
            open_req_gen,
            is_opening_book: false,
            opening_path: None,
            open_book_queue,
            prefetch_queue,
            front_matter_cancel: None,
            dimension_scan_cancel: None,
            ugoira_state: None,
            ugoira_tx,
            video_player: None,
            video_gen: 0,
            video_frame: None,
            video_page_idx: None,
            video_error: None,
            video_target_box,
            video_tx,
            animated_player: None,
            animated_gen: 0,
            animated_frame: None,
            animated_page_idx: None,
            animated_error: None,
            animated_tx,
            show_top_hud: false,
            show_bottom_hud: false,
            is_settings_open: false,
            hovered_hud_btn: None,
            scrubber_hovered: false,
            is_scrubbing: false,
            scrubber_bounds: None,
            last_key_nav_at: Instant::now() - Duration::from_secs(1),
            last_wheel_at: Instant::now() - Duration::from_secs(1),
            last_scrub_sync_at: Instant::now() - Duration::from_secs(1),
            cursor_hide_deadline,
            cursor_hide_running,
        }
    }

    fn emit_event(&self, event: ReaderEvent, cx: &mut Context<Self>) {
        cx.emit(event);
    }

    pub fn set_theme(&mut self, theme: ThemeTokens, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn set_reader_background(&mut self, bg_rgb: u32, cx: &mut Context<Self>) {
        if self.reader_bg_rgb != bg_rgb {
            self.reader_bg_rgb = bg_rgb;
            cx.notify();
        }
    }

    pub(super) fn reader_status_text_color(&self, is_error: bool) -> Rgba {
        if is_light_rgb(self.reader_bg_rgb) {
            if is_error {
                rgb(0xdc2626)
            } else {
                rgb(0x475569)
            }
        } else if is_error {
            rgb(0xf87171)
        } else {
            rgb(0x94a3b8)
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    #[doc(hidden)]
    pub fn book_path(&self) -> Option<&PathBuf> {
        self.book_path.as_ref()
    }

    pub fn has_loaded_content(&self) -> bool {
        self.archive.is_some() || self.ugoira_state.is_some() || self.video_frame.is_some()
    }

    #[doc(hidden)]
    pub fn total_pages(&self) -> usize {
        self.total_pages
    }

    #[doc(hidden)]
    pub fn current_spread_idx(&self) -> usize {
        self.current_spread_idx
    }

    #[doc(hidden)]
    pub fn spread_count(&self) -> usize {
        self.spreads.len()
    }

    #[doc(hidden)]
    pub fn view_mode(&self) -> ViewMode {
        self.view_mode
    }

    #[doc(hidden)]
    pub fn is_opening_book(&self) -> bool {
        self.is_opening_book
    }

    #[doc(hidden)]
    pub fn is_top_hud_visible(&self) -> bool {
        self.show_top_hud
    }

    #[doc(hidden)]
    pub fn is_ugoira_active(&self) -> bool {
        self.ugoira_state.is_some()
    }

    fn record_fallback_dimension(&mut self, dim: ImageDimension) {
        if dim.width == 0 || dim.height == 0 {
            return;
        }
        let is_portrait = dim.height >= dim.width;
        match self.last_known_portrait_dim {
            None => self.last_known_portrait_dim = Some(dim),
            Some(prev) if is_portrait && prev.width > prev.height => {
                self.last_known_portrait_dim = Some(dim);
            }
            _ => {}
        }
    }

    fn format_book_title(path: &Path) -> SharedString {
        path.file_name()
            .map(|n| n.to_string_lossy())
            .map(|fname| {
                let parsed = BookNameParser::parse_fast(&fname);
                if parsed.title.is_empty() {
                    fname.into_owned()
                } else {
                    parsed.title
                }
            })
            .unwrap_or_default()
            .into()
    }

    pub fn open_book(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        // オープン進行中に同じ最新ターゲットパスが再度届いた場合のみ重複投入を抑止する。
        // ワーカー完了 (finish_in) 直後から UI 側の open_rx 受信までの隙間も opening_path で補う。
        let latest_target = effective_latest_target_path(
            self.open_book_queue.latest_target_path(),
            self.opening_path.as_deref(),
        );
        if should_suppress_duplicate_open(
            self.is_opening_book,
            latest_target.as_deref(),
            &path,
        ) {
            return;
        }

        let has_prev_content = self.archive.is_some()
            || self.ugoira_state.is_some()
            || self.video_frame.is_some();

        self.is_reader_active.store(true, Ordering::SeqCst);
        self.is_opening_book = true;
        self.opening_path = Some(path.clone());
        self.is_scrubbing = false;
        self.scrubber_hovered = false;

        let req_id = self.open_req_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if !has_prev_content {
            self.release_active_resources(false);
            self.cached_book_title = Self::format_book_title(&path);
            self.book_path = Some(path.clone());
            self.status_message = Some(i18n::t().reader_opening_book.to_string());
        } else {
            // 新本オープン中は旧本の待機中先読み・寸法スキャン・前付け判定を即キャンセルして I/O 競合を抑え、
            // 待機先読みワーカーの保持するリサイザ内部バッファも先に解放する
            for dropped in self.prefetch_queue.clear_pending_only() {
                self.loading_pages.remove(&dropped);
            }
            self.prefetch_queue.request_resizer_reset();
            if let Some(cancel) = self.dimension_scan_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            if let Some(cancel) = self.front_matter_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
        }
        self.show_top_hud = false;
        self.show_bottom_hud = false;
        self.is_settings_open = false;
        self.hovered_hud_btn = None;
        cx.notify();

        let (cache_dir, default_view_mode, auto_left_second) = {
            let mgr = self.config_manager.lock();
            let vm = path
                .parent()
                .and_then(|p| mgr.config().find_folder_view_mode(p))
                .unwrap_or_default();
            (
                mgr.effective_cache_dir(),
                vm,
                mgr.config().auto_left_second_page,
            )
        };

        self.open_book_queue.enqueue(OpenBookJob {
            req_id,
            path,
            cache_dir,
            default_view_mode,
            auto_left_second,
            target_box: self.current_stage_target_box(),
            enqueued_at: Instant::now(),
        });
    }

    pub(super) fn resume_background_scans_if_needed(&mut self, req_id: u64, cx: &mut Context<Self>) {
        let auto_left_second = self.config_manager.lock().config().auto_left_second_page;
        let (resume_prefetch, resume_dim_scan, resume_front_matter) =
            plan_resume_scans_after_open_failure(ResumeScansInput {
                is_reader_active: self.is_reader_active.load(Ordering::SeqCst),
                has_archive: self.archive.is_some(),
                has_ugoira: self.ugoira_state.is_some(),
                has_unresolved_dims: self.dimensions.iter().any(Option::is_none),
                dim_scan_running: self.dimension_scan_cancel.is_some(),
                auto_left_second,
                has_front_matter: self.front_matter.is_some(),
                front_matter_running: self.front_matter_cancel.is_some(),
                total_pages: self.total_pages,
            });
        if !resume_prefetch {
            return;
        }
        let Some(archive) = self.archive.clone() else {
            return;
        };
        let gen_id = self.generation.load(Ordering::SeqCst);
        self.sync_media_or_prefetch();
        if resume_dim_scan {
            self.spawn_dimension_scan(gen_id, req_id, Arc::clone(&archive), cx);
        }
        if resume_front_matter {
            self.spawn_front_matter_detection(gen_id, archive, cx);
        }
    }

    pub(super) fn recover_stale_gpu_frames_if_needed(&mut self) {
        self.fsr_upscaler.invalidate_if_stale();
        let stale_pages: Vec<usize> = self
            .page_cache
            .iter()
            .filter_map(|(&idx, frame)| {
                if !frame.is_valid_for_current_device() {
                    Some(idx)
                } else {
                    None
                }
            })
            .collect();
        if !stale_pages.is_empty() {
            for idx in stale_pages {
                if let Some(frame) = self.page_cache.remove(&idx) {
                    frame.retire(&self.gc);
                }
                self.page_cache_phys_size.remove(&idx);
            }
            self.report_page_cache_perf();
            self.sync_media_or_prefetch();
        }
        if let Some(frame) = self.video_frame.as_ref() {
            if !frame.is_valid_for_current_device() {
                if let Some(prev) = self.video_frame.take() {
                    prev.retire(&self.gc);
                }
            }
        }
        if let Some(frame) = self.animated_frame.as_ref() {
            if !frame.is_valid_for_current_device() {
                if let Some(prev) = self.animated_frame.take() {
                    prev.retire(&self.gc);
                }
            }
        }
        let ugoira_stale = self
            .ugoira_state
            .as_ref()
            .is_some_and(UgoiraPlayerState::has_stale_gpu_frame);
        if ugoira_stale {
            self.restart_ugoira_player();
        }
    }

    fn restart_ugoira_player(&mut self) {
        if let Some(archive) = self.archive.clone() {
            if let Some(meta) = archive.ugoira_metadata().cloned() {
                let gen_id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
                self.stop_ugoira();
                let ugoira_box = self.current_stage_target_box();
                self.ugoira_state = Some(UgoiraPlayerState::new_loading(
                    gen_id,
                    archive,
                    meta,
                    ugoira_box,
                    self.ugoira_tx.clone(),
                ));
            }
        }
    }

    fn restart_ugoira_if_resized(&mut self) -> bool {
        let target_box = self.current_stage_target_box();
        let needs_restart = self
            .ugoira_state
            .as_ref()
            .is_some_and(|st| st.needs_resize_restart(target_box));
        if needs_restart {
            self.restart_ugoira_player();
            return true;
        }
        false
    }

    pub fn close_book(&mut self) {
        self.close_book_inner(false);
    }

    pub fn close_book_sync(&mut self) {
        self.close_book_inner(true);
    }

    fn close_book_inner(&mut self, wait_archive: bool) {
        self.is_reader_active.store(false, Ordering::SeqCst);
        self.open_req_gen.fetch_add(1, Ordering::SeqCst);
        self.open_book_queue.clear_pending();
        self.is_opening_book = false;
        self.opening_path = None;
        self.release_active_resources(wait_archive);
        #[cfg(windows)]
        crate::media::gpu_context::GpuMediaContext::release();
        self.book_path = None;
        #[cfg(feature = "perf-log")]
        {
            crate::platform::perf_log::set_view(1);
            let payload = if wait_archive { "{\"sync\":true}" } else { "{}" };
            crate::platform::perf_log::record_event("book_close", payload);
            self.record_mem_diag(if wait_archive { "book_close_sync" } else { "book_close" });
        }
    }

    #[cfg(feature = "perf-log")]
    fn record_mem_diag(&self, stage: &str) {
        let (strong_stores, alive_weak, pending_cnt, pending_bytes, pending_cap) =
            manga_core::store::store_registry_stats();
        #[cfg(windows)]
        let gpu_init = crate::media::gpu_context::GpuMediaContext::is_initialized();
        #[cfg(not(windows))]
        let gpu_init = false;
        let detail = format!(
            "{{\"stage\":\"{stage}\",\"page_cache_cap\":{},\"dims_cap\":{},\"has_archive\":{},\"has_ugoira\":{},\"has_video\":{},\"has_anim\":{},\"stores\":{strong_stores},\"weak_stores\":{alive_weak},\"pending_thumbs\":{pending_cnt},\"pending_bytes\":{pending_bytes},\"pending_cap\":{pending_cap},\"gpu_ctx\":{gpu_init}}}",
            self.page_cache.capacity(),
            self.dimensions.capacity(),
            self.archive.is_some(),
            self.ugoira_state.is_some(),
            self.video_player.is_some(),
            self.animated_player.is_some(),
        );
        crate::platform::perf_log::record_event("mem_diag", &detail);
    }

    fn release_active_resources(&mut self, wait_archive: bool) {
        let new_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.prefetch_queue.clear_for_generation(new_gen);
        if let Some(tok) = self.front_matter_cancel.take() {
            tok.store(true, Ordering::Relaxed);
        }
        if let Some(tok) = self.dimension_scan_cancel.take() {
            tok.store(true, Ordering::Relaxed);
        }
        self.stop_ugoira();
        self.stop_video();
        self.stop_animated();
        if let Some(prev) = self.archive.take() {
            if wait_archive {
                prev.cancel_and_wait_background_work(Duration::from_millis(500));
            } else {
                std::thread::spawn(move || {
                    prev.cancel_and_wait_background_work(Duration::from_millis(500));
                });
            }
        }
        for (_, frame) in self.page_cache.drain() {
            frame.retire(&self.gc);
        }
        self.page_cache_phys_size.clear();
        self.fsr_upscaler.clear();
        self.report_page_cache_perf();
        self.loading_pages.clear();
        self.page_errors.clear();
        self.dimensions.clear();
        self.last_known_portrait_dim = None;
        self.video_pages.clear();
        self.animated_pages.clear();
        self.decoded_static_pages.clear();
        self.confirmed_animated_pages.clear();
        self.spreads.clear();
        self.page_in_paired_spread.clear();
        self.cached_book_title = SharedString::default();
        self.current_spread_idx = 0;
        self.front_matter = None;
        self.is_manual_offset_adjusted = false;
        self.anchor_page = None;
        self.status_message = None;
        self.is_settings_open = false;
        self.hovered_hud_btn = None;
        self.scrubber_hovered = false;
        self.is_scrubbing = false;
        self.scrubber_bounds = None;
        self.open_book_queue.request_resizer_reset();
        self.prefetch_queue.request_resizer_reset();
    }

    fn stop_ugoira(&mut self) {
        if let Some(mut st) = self.ugoira_state.take() {
            st.stop(&self.gc);
        }
    }

    fn stop_video(&mut self) {
        self.video_gen = self.video_gen.wrapping_add(1);
        if let Some(p) = self.video_player.take() {
            p.stop();
        }
        if let Some(prev) = self.video_frame.take() {
            prev.retire(&self.gc);
        }
        self.video_page_idx = None;
        self.video_error = None;
    }

    fn stop_animated(&mut self) {
        self.animated_gen = self.animated_gen.wrapping_add(1);
        if let Some(p) = self.animated_player.take() {
            p.stop();
        }
        if let Some(prev) = self.animated_frame.take() {
            prev.retire(&self.gc);
        }
        self.animated_page_idx = None;
        self.animated_error = None;
    }

    /// デコード結果のアニメーション判定を反映する。
    /// 状態が変化した場合（追加・プローブ仮判定からの解除・再生停止）は `true` を返す。
    fn apply_decoded_animation_flag(&mut self, page_idx: usize, is_animated: bool) -> bool {
        if is_animated {
            self.decoded_static_pages.remove(&page_idx);
            let inserted = self.animated_pages.insert(page_idx);
            let confirmed = self.confirmed_animated_pages.insert(page_idx);
            inserted || (confirmed && self.animated_page_idx != Some(page_idx))
        } else {
            self.confirmed_animated_pages.remove(&page_idx);
            self.decoded_static_pages.insert(page_idx);
            let removed = self.animated_pages.remove(&page_idx);
            let stopped = if self.animated_page_idx == Some(page_idx) {
                self.stop_animated();
                true
            } else {
                false
            };
            removed || stopped
        }
    }

    /// `spawn_dimension_scan` のプローブ結果を反映する。
    /// 既にフルデコードで静止画確定済みのページは仮判定（`is_animated = true`）で再登録しない。
    pub(super) fn apply_dimension_probe_results(
        &mut self,
        probed: Vec<manga_core::PageProbeResult>,
    ) -> bool {
        let prev_spreads = self.spreads.clone();
        let prev_idx = self.current_spread_idx;
        let prev_cur_dims: Vec<Option<manga_core::ImageDimension>> = prev_spreads
            .get(prev_idx)
            .map(|s| {
                s.page_indices()
                    .into_iter()
                    .map(|p| self.dimensions.get(p).copied().flatten())
                    .collect()
            })
            .unwrap_or_default();

        let mut animated_changed = false;
        for p in probed {
            if let Some(dim) = p.dimension {
                self.record_fallback_dimension(dim);
                if let Some(slot) = self.dimensions.get_mut(p.page_index) {
                    *slot = Some(dim);
                }
            }
            if p.is_animated
                && !self.decoded_static_pages.contains(&p.page_index)
                && self.animated_pages.insert(p.page_index)
            {
                animated_changed = true;
            }
        }
        self.recompute_spreads();
        let new_cur_dims: Vec<Option<manga_core::ImageDimension>> = self
            .spreads
            .get(self.current_spread_idx)
            .map(|s| {
                s.page_indices()
                    .into_iter()
                    .map(|p| self.dimensions.get(p).copied().flatten())
                    .collect()
            })
            .unwrap_or_default();
        if animated_changed
            || self.spreads != prev_spreads
            || self.current_spread_idx != prev_idx
            || new_cur_dims != prev_cur_dims
        {
            self.sync_media_or_prefetch();
            true
        } else {
            false
        }
    }

    fn apply_page_load_batch(&mut self, batch: Vec<PageLoadResult>) -> bool {
        let cur_gen = self.generation.load(Ordering::SeqCst);
        let mut cache_inserted = false;
        let mut needs_notify = false;
        let mut needs_resync = false;
        let mut dim_update_snapshot: Option<(Vec<PageSpread>, usize)> = None;

        for (gen_id, page_idx, res) in batch {
            if cur_gen != gen_id {
                if let PageLoadOutcome::Loaded(img, _, _, _) = res {
                    img.retire(&self.gc);
                }
                continue;
            }
            self.loading_pages.remove(&page_idx);
            let in_current = self
                .spreads
                .get(self.current_spread_idx)
                .is_some_and(|s| s.page_indices().contains(&page_idx));
            match res {
                PageLoadOutcome::Loaded(img, dim_opt, target_box, is_animated) => {
                    self.page_errors.remove(&page_idx);
                    let was_playing = self.animated_page_idx == Some(page_idx);
                    if self.apply_decoded_animation_flag(page_idx, is_animated) {
                        if dim_update_snapshot.is_none() {
                            dim_update_snapshot =
                                Some((self.spreads.clone(), self.current_spread_idx));
                        }
                        if in_current || was_playing {
                            needs_resync = true;
                            needs_notify = true;
                        }
                    }
                    let orig_dim = dim_opt
                        .or_else(|| self.dimensions.get(page_idx).copied().flatten());
                    if let Some(dim) = dim_opt {
                        self.record_fallback_dimension(dim);
                        if let Some(slot) = self.dimensions.get_mut(page_idx) {
                            if slot.is_none() {
                                if dim_update_snapshot.is_none() {
                                    dim_update_snapshot = Some((
                                        self.spreads.clone(),
                                        self.current_spread_idx,
                                    ));
                                }
                                *slot = Some(dim);
                            }
                        }
                    }
                    let target_box_matches = is_cached_frame_fresh_for_box(
                        &img,
                        target_box,
                        orig_dim,
                        self.target_box_for_page(page_idx),
                    );
                    if let Some(prev) = self.page_cache.insert(page_idx, img) {
                        prev.retire(&self.gc);
                    }
                    self.page_cache_phys_size.insert(page_idx, target_box);
                    cache_inserted = true;
                    if in_current {
                        needs_notify = true;
                    }
                    if !target_box_matches
                        && self.prefetch_queue.is_job_relevant(gen_id, page_idx)
                    {
                        needs_resync = true;
                    }
                }
                PageLoadOutcome::Failed(e) => {
                    self.page_errors.insert(
                        page_idx,
                        format!("{}: {}", i18n::t().reader_page_load_error_prefix, e),
                    );
                    if in_current {
                        needs_notify = true;
                    }
                }
                PageLoadOutcome::Skipped => {
                    if !self.is_opening_book
                        && in_current
                        && !self.page_cache.contains_key(&page_idx)
                    {
                        needs_resync = true;
                        needs_notify = true;
                    }
                }
            }
        }

        if let Some((prev_spreads, prev_idx)) = dim_update_snapshot {
            self.recompute_spreads();
            if self.spreads != prev_spreads || self.current_spread_idx != prev_idx {
                needs_notify = true;
                if self.spreads.get(self.current_spread_idx) != prev_spreads.get(prev_idx) {
                    needs_resync = true;
                }
            }
        }

        if cache_inserted {
            let anchor = self.current_anchor_page();
            let protected = self
                .spreads
                .get(self.current_spread_idx)
                .map(|s| s.page_indices())
                .unwrap_or_default();
            retain_page_cache_by_distance(
                &mut self.page_cache,
                &self.gc,
                PAGE_CACHE_LIMIT,
                PAGE_CACHE_MAX_BYTES,
                anchor,
                &protected,
            );
            self.page_cache_phys_size
                .retain(|&p, _| self.page_cache.contains_key(&p));
            self.report_page_cache_perf();
        }
        if needs_resync {
            self.sync_media_or_prefetch();
        }
        needs_notify
    }

    #[inline]
    fn report_page_cache_perf(&self) {
        #[cfg(feature = "perf-log")]
        {
            let bytes: u64 = self
                .page_cache
                .values()
                .map(VisualFrame::estimated_bytes)
                .sum();
            crate::platform::perf_log::set_page_cache(self.page_cache.len(), bytes);
        }
    }

    fn current_anchor_page(&self) -> usize {
        self.spreads
            .get(self.current_spread_idx)
            .and_then(|s| s.page_indices().into_iter().min())
            .unwrap_or(0)
    }

    fn current_first_page(&self) -> usize {
        match self.spreads.get(self.current_spread_idx) {
            Some(PageSpread::Single { page_index }) => *page_index,
            Some(PageSpread::Spread {
                right_page,
                left_page,
            }) => right_page.or(*left_page).unwrap_or(0),
            None => 0,
        }
    }

    fn recompute_spreads(&mut self) {
        if self.ugoira_state.is_some() {
            return;
        }
        if self.total_pages == 0 {
            self.spreads.clear();
            self.page_in_paired_spread.clear();
            self.current_spread_idx = 0;
            return;
        }
        let current_page = self.current_first_page();
        let auto_left = self.config_manager.lock().config().auto_left_second_page;
        let effective_fm = if !auto_left && !self.is_manual_offset_adjusted {
            Some(FrontMatterSpec {
                body_start: 2,
                pair_prev_with_body: true,
            })
        } else {
            self.front_matter
        };
        let mut force_single_pages = self.video_pages.clone();
        force_single_pages.extend(self.animated_pages.iter().copied());
        let engine = LayoutEngine::with_options(auto_left);
        #[cfg(feature = "perf-log")]
        let _perf_lay_t0 = Instant::now();
        self.spreads = engine.calculate_spreads_full(
            self.total_pages,
            &self.dimensions,
            self.view_mode,
            true,
            manga_core::layout::SpreadLayoutOptions {
                anchor_page: self.anchor_page,
                front_matter: effective_fm,
                video_pages: &force_single_pages,
            },
        );
        #[cfg(feature = "perf-log")]
        crate::platform::perf_log::record_agg("layout_spreads", _perf_lay_t0.elapsed());
        self.page_in_paired_spread = build_paired_spread_flags(self.total_pages, &self.spreads);
        self.current_spread_idx =
            LayoutEngine::find_spread_index(&self.spreads, current_page).unwrap_or(0);
    }

    fn current_stage_target_box(&self) -> Option<(u32, u32)> {
        let (w, h) = self.stage_phys_size;
        if w > 0 && h > 0 {
            Some((w, h))
        } else {
            None
        }
    }

    fn target_box_for_page(&self, page_idx: usize) -> Option<(u32, u32)> {
        let in_paired = self
            .page_in_paired_spread
            .get(page_idx)
            .copied()
            .unwrap_or(false);
        let page_dim = self.dimensions.get(page_idx).copied().flatten();
        compute_target_box_for_page(self.stage_phys_size, self.view_mode, in_paired, page_dim)
    }

    /// 初回表示前（`stage_phys_size == (0, 0)`）のみ、ウィンドウの物理サイズを先読み用ヒントとして設定する。
    pub fn seed_stage_phys_size_if_unset(&mut self, phys: (u32, u32)) {
        if self.stage_phys_size == (0, 0) && phys.0 > 0 && phys.1 > 0 {
            self.stage_phys_size = phys;
            self.video_target_box
                .store(pack_target_box(phys.0, phys.1), Ordering::Relaxed);
        }
    }

    fn update_stage_phys_size(&mut self, new_phys: (u32, u32), cx: &mut Context<Self>) {
        if new_phys.0 == 0 || new_phys.1 == 0 {
            return;
        }
        self.video_target_box
            .store(pack_target_box(new_phys.0, new_phys.1), Ordering::Relaxed);
        if self.stage_phys_size == new_phys {
            return;
        }
        let was_zero = self.stage_phys_size == (0, 0);
        self.stage_phys_size = new_phys;
        if self.archive.is_none() {
            return;
        }
        if was_zero {
            if self.ugoira_state.is_some() {
                self.restart_ugoira_if_resized();
            } else {
                self.sync_media_or_prefetch();
            }
            return;
        }
        let req_gen = self.resize_debounce_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let gen_ref = Arc::clone(&self.resize_debounce_gen);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(RESIZE_REDECODE_DEBOUNCE_MS))
                .await;
            if gen_ref.load(Ordering::SeqCst) != req_gen {
                return;
            }
            let _ = this.update(cx, |view, cx| {
                if view.archive.is_none() {
                    return;
                }
                if view.ugoira_state.is_some() {
                    if view.restart_ugoira_if_resized() {
                        cx.notify();
                    }
                } else {
                    view.sync_media_or_prefetch();
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Focusable for ReaderView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ReaderView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let viewport = window.viewport_size();
        let win_w = viewport.width;
        let win_h = viewport.height;
        let stage_w = f32::from(win_w);
        let stage_h = f32::from(win_h);
        let scale_factor = window.scale_factor();
        self.stage_scale_factor = scale_factor;
        self.fsr_upscale_enabled = self.config_manager.lock().config().enable_fsr_upscale;
        let phys_w = (stage_w * scale_factor).round().max(0.0) as u32;
        let phys_h = (stage_h * scale_factor).round().max(0.0) as u32;
        self.update_stage_phys_size((phys_w, phys_h), cx);
        self.recover_stale_gpu_frames_if_needed();

        let book_title = self.cached_book_title.clone();

        let is_ugoira = self.ugoira_state.is_some();
        let current_spread = self.spreads.get(self.current_spread_idx).cloned();

        let (current_page_text, hud_total_pages, scrubber_page, ugoira_status_text) =
            if let Some(st) = &self.ugoira_state {
                let status_text = if st.is_complete {
                    i18n::t().reader_ugoira_looping.to_string()
                } else if st.is_buffering {
                    i18n::fmt_ugoira_loading(st.decoded_count(), st.total_frames())
                } else {
                    i18n::fmt_ugoira_playing(st.decoded_count(), st.total_frames())
                };
                (
                    format!("{}", st.current_idx + 1),
                    st.total_frames().max(1),
                    0usize,
                    Some(status_text),
                )
            } else if let Some(ref spread) = current_spread {
                (
                    format_spread_current_page_text(Some(spread)),
                    self.total_pages,
                    get_scrubber_page_index(spread),
                    None,
                )
            } else {
                ("0".to_string(), self.total_pages, 0, None)
            };

        let stage = if let Some(msg) = &self.status_message {
            div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(self.reader_status_text_color(false))
                .child(msg.clone())
                .into_any_element()
        } else if let Some(ugoira) = &self.ugoira_state {
            if let Some(img_frame) = ugoira.current_image() {
                let fitted = img_frame
                    .dimensions()
                    .and_then(|(w, h)| fit_size_in_stage(w as f32, h as f32, stage_w, stage_h));
                let img_el = match fitted {
                    Some((w, h)) => img_frame.render_sized(w, h, ObjectFit::Fill),
                    None => img_frame.render_full(ObjectFit::Contain),
                };
                div()
                    .relative()
                    .flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(img_el)
                    .when_some(ugoira.error.clone(), |el, err| {
                        el.child(
                            div()
                                .absolute()
                                .bottom(px(84.))
                                .px(px(12.))
                                .py(px(6.))
                                .rounded(px(6.))
                                .bg(theme.danger_subtle)
                                .border_1()
                                .border_color(theme.danger)
                                .text_xs()
                                .text_color(theme.danger)
                                .child(err),
                        )
                    })
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(self.reader_status_text_color(ugoira.error.is_some()))
                    .child(
                        ugoira
                            .error
                            .clone()
                            .unwrap_or_else(|| i18n::t().reader_ugoira_extracting.to_string()),
                    )
                    .into_any_element()
            }
        } else if let Some(spread) = current_spread.clone() {
            match spread {
                PageSpread::Single { page_index } => div()
                    .flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(self.render_single_page_slot(page_index, stage_w, stage_h))
                    .into_any_element(),
                PageSpread::Spread {
                    right_page,
                    left_page,
                } => {
                    let left_dim = left_page.and_then(|lp| self.dimensions.get(lp).copied().flatten());
                    let right_dim =
                        right_page.and_then(|rp| self.dimensions.get(rp).copied().flatten());
                    let narrow_right_frame = compute_narrow_right_page_frame(
                        &spread,
                        left_dim,
                        right_dim,
                        stage_w,
                        stage_h,
                    );
                    let paired_sizes = if narrow_right_frame.is_none() {
                        match (left_page, right_page, left_dim, right_dim) {
                            (Some(_), Some(_), Some(ld), Some(rd)) => {
                                compute_paired_spread_sizes(ld, rd, stage_w, stage_h)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };

                    if let (Some(lp), Some(rp), Some(((lw, lh), (rw, rh)))) =
                        (left_page, right_page, paired_sizes)
                    {
                        div()
                            .flex()
                            .flex_row()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .child(
                                div()
                                    .w(px(lw))
                                    .h(px(lh))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .child(self.render_spread_exact_media(lp, lw, lh)),
                            )
                            .child(
                                div()
                                    .w(px(rw))
                                    .h(px(rh))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_start()
                                    .child(self.render_spread_exact_media(rp, rw, rh)),
                            )
                            .into_any_element()
                    } else {
                        let active_dim = left_page
                            .or(right_page)
                            .and_then(|p| self.dimensions.get(p).copied().flatten());
                        let dummy_blank_size = compute_dummy_blank_size(
                            &spread,
                            active_dim.map(|d| d.width as f32).unwrap_or(0.0),
                            active_dim.map(|d| d.height as f32).unwrap_or(0.0),
                            stage_w,
                            stage_h,
                            self.last_known_portrait_dim,
                        );

                        div()
                            .flex()
                            .flex_row()
                            .size_full()
                            .overflow_hidden()
                            // 左半面（進む側: 右寄せで中央綴じ目にピッタリ密着）
                            .child(
                                div()
                                    .flex_1()
                                    .h_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .child(if let Some(lp) = left_page {
                                        self.render_spread_half_media(lp, stage_w, stage_h, None)
                                    } else if let Some((bw, bh)) = dummy_blank_size {
                                        div()
                                            .w(px(bw))
                                            .h(px(bh))
                                            .bg(rgb(0xffffff))
                                            .flex_shrink_0()
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }),
                            )
                            // 右半面（前側: 左寄せで中央綴じ目にピッタリ密着）
                            .child(
                                div()
                                    .flex_1()
                                    .h_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_start()
                                    .child(if let Some(rp) = right_page {
                                        self.render_spread_half_media(
                                            rp,
                                            stage_w,
                                            stage_h,
                                            narrow_right_frame,
                                        )
                                    } else if let Some((bw, bh)) = dummy_blank_size {
                                        div()
                                            .w(px(bw))
                                            .h(px(bh))
                                            .bg(rgb(0xffffff))
                                            .flex_shrink_0()
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }),
                            )
                            .into_any_element()
                    }
                }
            }
        } else {
            div().size_full().into_any_element()
        };

        let show_top = self.show_top_hud && self.book_path.is_some();
        let show_bottom = (self.show_bottom_hud || self.should_pin_hud()) && self.total_pages > 0;

        let (back_key_hint, step_next_key, view_mode_key, fullscreen_key, cover_key_hint) =
            if show_top || show_bottom {
                let mgr = self.config_manager.lock();
                let kb = &mgr.config().key_bindings;
                (
                    kb.viewer_back_to_shelf
                        .first()
                        .map(|k| format_key_display(k)),
                    kb.viewer_step_next_page
                        .first()
                        .map(|k| format_key_display(k)),
                    kb.viewer_cycle_view_mode
                        .first()
                        .map(|k| format_key_display(k)),
                    kb.viewer_toggle_fullscreen
                        .first()
                        .map(|k| format_key_display(k)),
                    kb.viewer_set_cover_page
                        .first()
                        .map(|k| format_key_display(k)),
                )
            } else {
                (None, None, None, None, None)
            };

        let cover_options = if show_bottom {
            resolve_cover_menu_options(
                current_spread.as_ref(),
                self.current_first_page(),
                cover_key_hint,
            )
        } else {
            Vec::new()
        };

        let progress_ratio = if self.total_pages > 1 {
            (scrubber_page as f32 / (self.total_pages - 1) as f32).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let is_fullscreen = window.is_fullscreen();
        let is_maximized = window.is_maximized();

        let ent = cx.entity().clone();
        let ent_move = ent.clone();
        let ent_scrub_up = ent.clone();
        let ent_scrub_up_out = ent.clone();
        let ent_back = ent.clone();
        let ent_fs = ent.clone();
        let ent_hud = ent.clone();

        if let Some(player) = &self.video_player {
            player.set_paused((self.hooks.is_own_window_minimized)());
        }
        if let Some(player) = &self.animated_player {
            player.set_paused((self.hooks.is_own_window_minimized)());
        }
        if let Some(st) = &self.ugoira_state {
            st.set_paused((self.hooks.is_own_window_minimized)());
        }

        div()
            .id("reader-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_hover(cx.listener(|this, &hovered: &bool, _, cx| {
                if !hovered
                    && !this.is_scrubbing
                    && !this.should_pin_hud()
                    && (this.show_top_hud || this.show_bottom_hud)
                {
                    // タイトルバーの WindowControlArea 上に移動すると Windows から WM_MOUSELEAVE が送られるため、
                    // カーソルがまだウィンドウ領域内にある場合は上部 HUD を消さない
                    if this.show_top_hud && (this.hooks.is_cursor_inside_own_window)()
                    {
                        return;
                    }
                    this.show_top_hud = false;
                    this.show_bottom_hud = false;
                    cx.notify();
                }
            }))
            .on_mouse_move(move |ev, _window, cx| {
                ent_move.update(cx, |this, cx| {
                    if this.is_scrubbing {
                        if ev.pressed_button != Some(MouseButton::Left) {
                            this.is_scrubbing = false;
                            this.last_scrub_sync_at = Instant::now();
                            this.sync_media_or_prefetch();
                            cx.notify();
                            return;
                        }
                        this.seek_from_scrubber_x(ev.position.x, cx);
                        return;
                    }
                    let y = f32::from(ev.position.y);
                    let h = f32::from(win_h);
                    let next_top = y <= HUD_EDGE_ZONE_PX;
                    let next_bot = y >= (h - HUD_EDGE_ZONE_PX);
                    if this.show_top_hud != next_top || this.show_bottom_hud != next_bot {
                        this.show_top_hud = next_top;
                        this.show_bottom_hud = next_bot;
                        cx.notify();
                    }
                    this.schedule_cursor_hide(cx);
                });
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                ent_scrub_up.update(cx, |this, cx| {
                    if this.is_scrubbing {
                        this.is_scrubbing = false;
                        this.last_scrub_sync_at = Instant::now();
                        this.sync_media_or_prefetch();
                        cx.notify();
                    }
                });
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                ent_scrub_up_out.update(cx, |this, cx| {
                    if this.is_scrubbing {
                        this.is_scrubbing = false;
                        this.last_scrub_sync_at = Instant::now();
                        this.sync_media_or_prefetch();
                        cx.notify();
                    }
                });
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    if this.is_settings_open {
                        this.is_settings_open = false;
                        cx.notify();
                        return;
                    }
                    if ev.position.y <= px(HUD_EDGE_ZONE_PX) && this.show_top_hud {
                        return;
                    }
                    if ev.position.y >= win_h - px(HUD_EDGE_ZONE_PX)
                        && (this.show_bottom_hud || this.should_pin_hud())
                    {
                        return;
                    }
                    let ratio = f32::from(ev.position.x) / f32::from(win_w).max(1.0);
                    if ratio < 0.40 {
                        this.execute_action(ReaderAction::NextPage, window, cx);
                    } else if ratio > 0.60 {
                        this.execute_action(ReaderAction::PrevPage, window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    if this.is_settings_open {
                        this.is_settings_open = false;
                        cx.notify();
                        return;
                    }
                    if ev.position.y <= px(HUD_EDGE_ZONE_PX) && this.show_top_hud {
                        return;
                    }
                    if ev.position.y >= win_h - px(HUD_EDGE_ZONE_PX)
                        && (this.show_bottom_hud || this.should_pin_hud())
                    {
                        return;
                    }
                    let mb = this.config_manager.lock().config().mouse_bindings.clone();
                    if let Some(act) = resolve_mouse_button_action(MouseButton::Right, &mb) {
                        this.execute_action(act, window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _, window, cx| {
                    let mb = this.config_manager.lock().config().mouse_bindings.clone();
                    if let Some(act) = resolve_mouse_button_action(MouseButton::Middle, &mb) {
                        this.execute_action(act, window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| {
                    let mb = this.config_manager.lock().config().mouse_bindings.clone();
                    if let Some(act) = resolve_mouse_button_action(
                        MouseButton::Navigate(NavigationDirection::Back),
                        &mb,
                    ) {
                        this.execute_action(act, window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| {
                    let mb = this.config_manager.lock().config().mouse_bindings.clone();
                    if let Some(act) = resolve_mouse_button_action(
                        MouseButton::Navigate(NavigationDirection::Forward),
                        &mb,
                    ) {
                        this.execute_action(act, window, cx);
                    }
                }),
            )
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                if this.is_settings_open {
                    this.is_settings_open = false;
                    cx.notify();
                    return;
                }
                if this.last_wheel_at.elapsed() < Duration::from_millis(WHEEL_COOLDOWN_MS) {
                    return;
                }
                let mb = this.config_manager.lock().config().mouse_bindings.clone();
                let dy = f32::from(ev.delta.pixel_delta(px(20.)).y);
                if let Some(act) = resolve_wheel_action(dy, &mb) {
                    this.last_wheel_at = Instant::now();
                    this.execute_action(act, window, cx);
                }
            }))
            .relative()
            .size_full()
            .bg(rgb(self.reader_bg_rgb))
            .text_color(theme.text)
            .child(div().size_full().overflow_hidden().child(stage))
            // 上部フローティングバー
            .when(show_top, |el| {
                el.child(render_top_bar(
                    TopBarProps {
                        book_title,
                        back_key_hint,
                        fullscreen_key,
                        is_fullscreen,
                        is_maximized,
                        close_own_window: Arc::clone(&self.hooks.close_own_window),
                    },
                    theme,
                    move |window, cx| {
                        ent_back.update(cx, |this, cx| {
                            this.execute_action(ReaderAction::BackToShelf, window, cx);
                        });
                    },
                    move |window, cx| {
                        ent_fs.update(cx, |this, cx| {
                            this.execute_action(ReaderAction::ToggleFullscreen, window, cx);
                        });
                    },
                ))
            })
            // 下部アイランド型フローティングピル HUD
            .when(show_bottom, |el| {
                el.child(render_bottom_island_hud(
                    BottomHudProps {
                        current_page_text,
                        total_pages: hud_total_pages,
                        is_ugoira,
                        ugoira_status_text,
                        progress_ratio,
                        view_mode: self.view_mode,
                        is_settings_open: self.is_settings_open,
                        hovered_btn: self.hovered_hud_btn,
                        scrubber_hovered: self.scrubber_hovered,
                        step_next_key,
                        view_mode_key,
                        cover_options,
                    },
                    win_w,
                    theme,
                    move |action, window, cx| {
                        ent_hud.update(cx, |this, cx| {
                            this.handle_hud_action(action, window, cx);
                        });
                    },
                ))
            })
    }
}

impl Drop for ReaderView {
    fn drop(&mut self) {
        self.open_req_gen.fetch_add(1, Ordering::SeqCst);
        self.open_book_queue.close();
        if let Some(tok) = self.front_matter_cancel.take() {
            tok.store(true, Ordering::Relaxed);
        }
        if let Some(tok) = self.dimension_scan_cancel.take() {
            tok.store(true, Ordering::Relaxed);
        }
        self.prefetch_queue.close();
    }
}

#[derive(Clone, Copy, Debug)]
struct ResumeScansInput {
    is_reader_active: bool,
    has_archive: bool,
    has_ugoira: bool,
    has_unresolved_dims: bool,
    dim_scan_running: bool,
    auto_left_second: bool,
    has_front_matter: bool,
    front_matter_running: bool,
    total_pages: usize,
}

fn plan_resume_scans_after_open_failure(input: ResumeScansInput) -> (bool, bool, bool) {
    if !input.is_reader_active || !input.has_archive || input.has_ugoira {
        return (false, false, false);
    }
    let resume_dim_scan = input.has_unresolved_dims && !input.dim_scan_running;
    let resume_front_matter = input.auto_left_second
        && !input.has_front_matter
        && !input.front_matter_running
        && input.total_pages >= 2;
    (true, resume_dim_scan, resume_front_matter)
}


#[cfg(test)]
mod tests;
