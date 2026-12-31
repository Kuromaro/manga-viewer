pub mod hud;
pub(crate) mod loader;
mod stage;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::archive::is_video_entry;
use manga_core::{
    get_scrubber_page_index, resolve_target_spread_from_scrubber, BookNameParser, ConfigManager,
    FrontMatterSpec, ImageDimension, LayoutEngine, MangaArchive, PageSpread, ViewMode,
};
use parking_lot::Mutex;

use crate::i18n;
use crate::image_util::{dynamic_image_to_visual_frame, pack_target_box, VisualFrame};
use crate::input_bindings::{
    format_key_display, resolve_mouse_button_action, resolve_reader_key_action,
    resolve_wheel_action, ReaderAction,
};
use crate::media::animated_player::{AnimatedFrameEvent, AnimatedImagePlayer};
use crate::media::ugoira_player::{UgoiraEvent, UgoiraPlayerState};
use crate::media::wmf_player::{VideoFrameEvent, WmfVideoPlayer};
use crate::reader::hud::{
    compute_dummy_blank_size, compute_narrow_right_page_frame, compute_paired_spread_sizes,
    fit_size_in_stage, format_spread_current_page_text, render_bottom_island_hud, render_top_bar,
    resolve_cover_menu_options, resolve_step_next_page_state, rtl_scrubber_target_page,
    BottomHudProps, HudAction, HudButtonId, TopBarProps,
};
use crate::reader::loader::load_book_settings_from_store;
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

pub(super) fn build_paired_spread_flags(total_pages: usize, spreads: &[PageSpread]) -> Vec<bool> {
    let mut flags = vec![false; total_pages];
    for spread in spreads {
        if let PageSpread::Spread {
            right_page,
            left_page,
        } = spread
        {
            if let Some(rp) = right_page {
                if let Some(slot) = flags.get_mut(*rp) {
                    *slot = true;
                }
            }
            if let Some(lp) = left_page {
                if let Some(slot) = flags.get_mut(*lp) {
                    *slot = true;
                }
            }
        }
    }
    flags
}

pub(super) fn compute_target_box_for_page(
    stage_box: (u32, u32),
    view_mode: ViewMode,
    in_paired_spread: bool,
    page_dim: Option<ImageDimension>,
) -> Option<(u32, u32)> {
    let (w, h) = stage_box;
    if w == 0 || h == 0 {
        return None;
    }
    if view_mode == ViewMode::Spread && in_paired_spread {
        if let Some(dim) = page_dim {
            if dim.width > 0 && dim.height > 0 && dim.width <= dim.height {
                return Some((w.div_ceil(2), h));
            }
        }
    }
    Some((w, h))
}

/// 元の画像寸法とターゲット物理ボックスから、期待されるキャッシュ済み描画寸法を返す。
pub(super) fn expected_fitted_dimensions(
    orig: ImageDimension,
    target_box: Option<(u32, u32)>,
) -> (u32, u32) {
    if let Some((max_w, max_h)) = target_box {
        if let Some((dst_w, dst_h)) =
            crate::image_util::compute_downscale_target(orig.width, orig.height, max_w, max_h)
        {
            return (dst_w, dst_h);
        }
    }
    (orig.width, orig.height)
}

/// キャッシュ済みフレームが現在の `desired_box` に対して再デコード不要か判定する。
pub(super) fn is_cached_frame_fresh_for_box(
    cached: &VisualFrame,
    cached_box: Option<(u32, u32)>,
    orig_dim: Option<ImageDimension>,
    desired_box: Option<(u32, u32)>,
) -> bool {
    if !cached.is_valid_for_current_device() {
        return false;
    }
    if cached.is_gpu() || cached_box == desired_box {
        return true;
    }
    if let (Some(orig), Some(actual)) = (orig_dim, cached.dimensions()) {
        if orig.width > 0 && orig.height > 0 {
            let expected = expected_fitted_dimensions(orig, desired_box);
            // 縮小方向でも GPUI 側でのバイリニア縮小によるモアレを防ぐため、
            // 期待寸法と一致する場合のみキャッシュを再利用する
            return actual == expected;
        }
    }
    false
}

struct PrefetchJob {
    gen_id: u64,
    archive: Arc<MangaArchive>,
    page_idx: usize,
    is_current: bool,
    target_box: Option<(u32, u32)>,
}

struct PrefetchQueueState {
    gen_id: u64,
    resizer_epoch: u64,
    closed: bool,
    active_targets: HashSet<usize>,
    in_flight: HashSet<(u64, usize)>,
    current: VecDeque<PrefetchJob>,
    prefetch: VecDeque<PrefetchJob>,
}

/// 現在ページ最優先・待機ジョブ昇格・キャンセル時即パージ・終了通知付きの共有先読みキュー。
/// `prefetch_gen` 更新による `loading_pages` 残留ブロックや旧本 `Arc<MangaArchive>` の滞留を防ぐ。
#[derive(Clone)]
struct PrefetchQueue {
    state: Arc<(std::sync::Mutex<PrefetchQueueState>, std::sync::Condvar)>,
}

impl PrefetchQueue {
    fn new() -> Self {
        Self {
            state: Arc::new((
                std::sync::Mutex::new(PrefetchQueueState {
                    gen_id: 0,
                    resizer_epoch: 0,
                    closed: false,
                    active_targets: HashSet::new(),
                    in_flight: HashSet::new(),
                    current: VecDeque::new(),
                    prefetch: VecDeque::new(),
                }),
                std::sync::Condvar::new(),
            )),
        }
    }

    /// 待機中の旧ジョブを破棄し、新しいターゲット集合・優先度付きジョブ群で置き換える。
    /// 同一 `gen_id` で破棄された待機ジョブのページ番号一覧を返す。
    fn replace_jobs(
        &self,
        gen_id: u64,
        active_targets: HashSet<usize>,
        jobs: Vec<PrefetchJob>,
    ) -> Vec<usize> {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        if state.closed {
            return Vec::new();
        }
        let mut dropped = Vec::new();
        for job in state.current.drain(..).chain(state.prefetch.drain(..)) {
            if job.gen_id == gen_id {
                dropped.push(job.page_idx);
            }
        }
        state.gen_id = gen_id;
        state.active_targets = active_targets;
        for job in jobs {
            if state.in_flight.contains(&(job.gen_id, job.page_idx)) {
                continue;
            }
            if job.is_current {
                state.current.push_back(job);
            } else {
                state.prefetch.push_back(job);
            }
        }
        self.state.1.notify_all();
        dropped
    }

    /// 世代更新時に待機中の全ジョブ（旧本 `Arc<MangaArchive>` 参照）を即解放する。
    fn clear_for_generation(&self, new_gen_id: u64) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        state.gen_id = new_gen_id;
        state.active_targets.clear();
        state.current.clear();
        state.prefetch.clear();
        self.state.1.notify_all();
    }

    /// 新しい本を開き始める間、旧本の待機中先読みジョブだけを破棄して帯域・メモリ競合を抑える。
    fn clear_pending_only(&self) -> Vec<usize> {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let dropped: Vec<usize> = state
            .current
            .drain(..)
            .chain(state.prefetch.drain(..))
            .map(|j| j.page_idx)
            .collect();
        state.active_targets.clear();
        dropped
    }

    /// キューを閉じて待機中の全ワーカースレッドを終了させ、待機ジョブ参照を即解放する。
    fn close(&self) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        state.closed = true;
        state.active_targets.clear();
        state.current.clear();
        state.prefetch.clear();
        self.state.1.notify_all();
    }

    /// 全ワーカースレッドにスレッドローカル `Resizer` 内部バッファの解放を要求する。
    fn request_resizer_reset(&self) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.resizer_epoch = guard.resizer_epoch.wrapping_add(1);
        self.state.1.notify_all();
    }

    #[cfg(test)]
    fn pop(&self) -> Option<PrefetchJob> {
        let mut seen = 0u64;
        self.pop_with_reset(&mut seen, || {})
    }

    fn pop_with_reset(
        &self,
        seen_resizer_epoch: &mut u64,
        mut on_reset: impl FnMut(),
    ) -> Option<PrefetchJob> {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if guard.closed {
                return None;
            }
            if *seen_resizer_epoch != guard.resizer_epoch {
                *seen_resizer_epoch = guard.resizer_epoch;
                drop(guard);
                on_reset();
                guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }
            if let Some(job) = guard.current.pop_front().or_else(|| guard.prefetch.pop_front()) {
                guard.in_flight.insert((job.gen_id, job.page_idx));
                return Some(job);
            }
            guard = self.state.1.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn finish_job(&self, gen_id: u64, page_idx: usize) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.in_flight.remove(&(gen_id, page_idx));
    }

    fn is_in_flight(&self, gen_id: u64, page_idx: usize) -> bool {
        let guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.in_flight.contains(&(gen_id, page_idx))
    }

    fn is_gen_current(&self, gen_id: u64) -> bool {
        let guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.gen_id == gen_id
    }

    fn is_job_relevant(&self, gen_id: u64, page_idx: usize) -> bool {
        let guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.gen_id == gen_id && guard.active_targets.contains(&page_idx)
    }
}

/// パニック時を含め `PrefetchQueue::in_flight` を確実に解除する RAII ガード
struct PrefetchJobGuard<'a> {
    queue: &'a PrefetchQueue,
    gen_id: u64,
    page_idx: usize,
}

impl Drop for PrefetchJobGuard<'_> {
    fn drop(&mut self) {
        self.queue.finish_job(self.gen_id, self.page_idx);
    }
}

enum PageLoadOutcome {
    Loaded(VisualFrame, Option<ImageDimension>, Option<(u32, u32)>, bool),
    Failed(String),
    Skipped,
}

struct OpenBookJob {
    req_id: u64,
    path: PathBuf,
    cache_dir: PathBuf,
    default_view_mode: ViewMode,
    auto_left_second: bool,
    target_box: Option<(u32, u32)>,
    enqueued_at: Instant,
}

type OpenBookPayload = (
    Arc<MangaArchive>,
    Option<manga_core::store::BookSettings>,
    Option<(VisualFrame, ImageDimension, Option<(u32, u32)>, bool)>,
);

struct OpenBookOutcome {
    req_id: u64,
    path: PathBuf,
    default_view_mode: ViewMode,
    auto_left_second: bool,
    result: Result<OpenBookPayload, manga_core::CoreError>,
}

struct OpenBookQueueState {
    pending: Option<OpenBookJob>,
    in_flight_path: Option<PathBuf>,
    resizer_epoch: u64,
    closed: bool,
}

/// 書籍オープン要求を専用単一スレッドで直列実行し、常に最新 1 件だけを保持する latest-wins キュー。
/// 高速切替時の `MangaArchive::open` 多重並列による HDD スラッシングを防ぐ。
struct OpenBookQueue {
    state: Arc<(std::sync::Mutex<OpenBookQueueState>, std::sync::Condvar)>,
    #[cfg(test)]
    worker: Option<std::thread::JoinHandle<()>>,
}

#[inline]
fn should_suppress_duplicate_open(
    is_opening_book: bool,
    latest_target_path: Option<&Path>,
    requested_path: &Path,
) -> bool {
    is_opening_book && latest_target_path == Some(requested_path)
}

type OpenStepsOutcome<A, S, F, E> = Option<Result<(A, S, Option<F>), E>>;

/// 各境界で `open_req_bg != req_id` を検査し、陳腐化時は後続処理をスキップして即破棄する。
fn execute_open_steps<A, S, D, F, E>(
    req_id: u64,
    open_req_bg: &AtomicU64,
    open_fn: impl FnOnce() -> Result<A, E>,
    load_settings_fn: impl FnOnce(&A) -> S,
    decode_first_fn: impl FnOnce(&A) -> Option<D>,
    build_frame_fn: impl FnOnce(D) -> Option<F>,
) -> OpenStepsOutcome<A, S, F, E> {
    if open_req_bg.load(Ordering::SeqCst) != req_id {
        return None;
    }
    let archive = match open_fn() {
        Ok(a) => a,
        Err(e) => {
            if open_req_bg.load(Ordering::SeqCst) != req_id {
                return None;
            }
            return Some(Err(e));
        }
    };
    if open_req_bg.load(Ordering::SeqCst) != req_id {
        drop(archive);
        return None;
    }
    let settings = load_settings_fn(&archive);
    if open_req_bg.load(Ordering::SeqCst) != req_id {
        drop(archive);
        return None;
    }
    let first = decode_first_fn(&archive).and_then(|img| {
        if open_req_bg.load(Ordering::SeqCst) != req_id {
            drop(img);
            return None;
        }
        let frame = build_frame_fn(img)?;
        if open_req_bg.load(Ordering::SeqCst) != req_id {
            drop(frame);
            return None;
        }
        Some(frame)
    });
    if open_req_bg.load(Ordering::SeqCst) != req_id {
        drop(first);
        drop(archive);
        return None;
    }
    Some(Ok((archive, settings, first)))
}

fn record_open_book_skipped(job: &OpenBookJob, queue_wait_ms: f64, reason: &'static str) {
    #[cfg(feature = "perf-log")]
    {
        let ext = crate::platform::perf_log::safe_ext(&job.path);
        crate::platform::perf_log::record_event(
            "archive_open_skipped",
            &format!(
                "{{\"req_id\":{},\"ext\":\"{ext}\",\"queue_wait_ms\":{queue_wait_ms:.3},\"reason\":\"{reason}\"}}",
                job.req_id
            ),
        );
    }
    #[cfg(not(feature = "perf-log"))]
    {
        let _ = (job, queue_wait_ms, reason);
    }
}

fn run_open_book_job(
    job: OpenBookJob,
    queue_wait_ms: f64,
    open_req_bg: &AtomicU64,
    tx: &flume::Sender<OpenBookOutcome>,
) {
    if open_req_bg.load(Ordering::SeqCst) != job.req_id {
        record_open_book_skipped(&job, queue_wait_ms, "stale_before_open");
        return;
    }

    let path = job.path.clone();
    let cache_dir = job.cache_dir.clone();
    let target_box = job.target_box;
    let req_id = job.req_id;
    #[cfg(feature = "perf-log")]
    let ext_for_log = crate::platform::perf_log::safe_ext(&path);

    let outcome = execute_open_steps(
        req_id,
        open_req_bg,
        || {
            #[cfg(feature = "perf-log")]
            let _perf_open_t0 = Instant::now();
            let res = MangaArchive::open(&path).map(Arc::new);
            #[cfg(feature = "perf-log")]
            {
                let superseded = open_req_bg.load(Ordering::SeqCst) != req_id;
                let size_mb = std::fs::metadata(&path)
                    .map(|m| m.len() as f64 / (1024.0 * 1024.0))
                    .unwrap_or(0.0);
                match &res {
                    Ok(archive) => {
                        crate::platform::perf_log::record_span(
                            "archive_open",
                            _perf_open_t0.elapsed(),
                            &format!(
                                "{{\"ext\":\"{ext_for_log}\",\"size_mb\":{size_mb:.2},\"pages\":{},\"req_id\":{req_id},\"queue_wait_ms\":{queue_wait_ms:.3},\"superseded\":{superseded}}}",
                                archive.page_count()
                            ),
                        );
                    }
                    Err(_) => {
                        crate::platform::perf_log::record_span(
                            "archive_open",
                            _perf_open_t0.elapsed(),
                            &format!(
                                "{{\"ext\":\"{ext_for_log}\",\"size_mb\":{size_mb:.2},\"pages\":0,\"req_id\":{req_id},\"queue_wait_ms\":{queue_wait_ms:.3},\"superseded\":{superseded},\"err\":true}}"
                            ),
                        );
                    }
                }
            }
            res
        },
        |_| load_book_settings_from_store(&cache_dir, &path),
        |archive| {
            if archive.ugoira_metadata().is_some()
                || archive.page_count() == 0
                || archive
                    .entries()
                    .first()
                    .is_some_and(|e| is_video_entry(&e.name))
            {
                return None;
            }
            #[cfg(feature = "perf-log")]
            let _perf_p0_t0 = Instant::now();
            let decoded_res = archive.decode_page_with_animation_flag(0);
            #[cfg(feature = "perf-log")]
            {
                let superseded = open_req_bg.load(Ordering::SeqCst) != req_id;
                let err_suffix = if decoded_res.is_err() {
                    ",\"err\":true"
                } else {
                    ""
                };
                crate::platform::perf_log::record_span(
                    "first_page_decode",
                    _perf_p0_t0.elapsed(),
                    &format!(
                        "{{\"req_id\":{req_id},\"ext\":\"{ext_for_log}\",\"superseded\":{superseded}{err_suffix}}}"
                    ),
                );
            }
            decoded_res.ok()
        },
        |(dyn_img, is_animated)| {
            let dim = ImageDimension::new(dyn_img.width(), dyn_img.height());
            Some((
                dynamic_image_to_visual_frame(dyn_img, target_box),
                dim,
                target_box,
                is_animated,
            ))
        },
    );

    if let Some(result) = outcome {
        let _ = tx.send(OpenBookOutcome {
            req_id,
            path: job.path,
            default_view_mode: job.default_view_mode,
            auto_left_second: job.auto_left_second,
            result,
        });
    }
}

impl OpenBookQueue {
    fn spawn(open_req_bg: Arc<AtomicU64>, tx: flume::Sender<OpenBookOutcome>) -> Self {
        Self::spawn_with_executor(move |job, queue_wait_ms| {
            run_open_book_job(job, queue_wait_ms, &open_req_bg, &tx);
        })
    }

    fn spawn_with_executor(mut executor: impl FnMut(OpenBookJob, f64) + Send + 'static) -> Self {
        let state = Arc::new((
            std::sync::Mutex::new(OpenBookQueueState {
                pending: None,
                in_flight_path: None,
                resizer_epoch: 0,
                closed: false,
            }),
            std::sync::Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        #[cfg_attr(not(test), allow(unused_variables))]
        let handle = std::thread::Builder::new()
            .name("open-book".to_string())
            .spawn(move || {
                let mut seen_resizer_epoch = 0u64;
                while let Some((job, queue_wait_ms)) = Self::pop_from(
                    &worker_state,
                    &mut seen_resizer_epoch,
                    crate::image_util::reset_thread_local_resizer,
                ) {
                    let _in_flight_guard = OpenBookJobGuard(&worker_state);
                    executor(job, queue_wait_ms);
                }
            })
            .expect("open-book ワーカースレッドの起動に失敗しました");
        Self {
            state,
            #[cfg(test)]
            worker: Some(handle),
        }
    }

    fn pop_from(
        state: &(std::sync::Mutex<OpenBookQueueState>, std::sync::Condvar),
        seen_resizer_epoch: &mut u64,
        mut on_reset: impl FnMut(),
    ) -> Option<(OpenBookJob, f64)> {
        let mut guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if guard.closed {
                return None;
            }
            if *seen_resizer_epoch != guard.resizer_epoch {
                *seen_resizer_epoch = guard.resizer_epoch;
                drop(guard);
                on_reset();
                guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }
            if let Some(job) = guard.pending.take() {
                let wait_ms = job.enqueued_at.elapsed().as_secs_f64() * 1000.0;
                guard.in_flight_path = Some(job.path.clone());
                return Some((job, wait_ms));
            }
            guard = state.1.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn finish_in(state: &(std::sync::Mutex<OpenBookQueueState>, std::sync::Condvar)) {
        let mut guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.in_flight_path = None;
    }
}

/// パニック時を含め `OpenBookQueue::in_flight_path` を確実に解除する RAII ガード
struct OpenBookJobGuard<'a>(&'a (std::sync::Mutex<OpenBookQueueState>, std::sync::Condvar));

impl Drop for OpenBookJobGuard<'_> {
    fn drop(&mut self) {
        OpenBookQueue::finish_in(self.0);
    }
}

impl OpenBookQueue {

    /// 待機スロットを最新ジョブで上書きする。上書きされた旧ジョブは破棄する。
    fn enqueue(&self, job: OpenBookJob) {
        let superseded = {
            let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return;
            }
            let prev = guard.pending.replace(job);
            self.state.1.notify_one();
            prev
        };
        if let Some(prev) = superseded {
            let wait_ms = prev.enqueued_at.elapsed().as_secs_f64() * 1000.0;
            record_open_book_skipped(&prev, wait_ms, "superseded_pending");
            drop(prev);
        }
    }

    /// 最新の要求対象パス（待機中ジョブ優先、なければ実行中ジョブ）を返す。
    fn latest_target_path(&self) -> Option<PathBuf> {
        let guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .pending
            .as_ref()
            .map(|j| j.path.clone())
            .or_else(|| guard.in_flight_path.clone())
    }

    /// 未着手の待機中オープン要求のみ破棄する（本を閉じて本棚へ戻る際に使用）。
    fn clear_pending(&self) {
        let dropped = {
            let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending.take()
        };
        if let Some(prev) = dropped {
            let wait_ms = prev.enqueued_at.elapsed().as_secs_f64() * 1000.0;
            record_open_book_skipped(&prev, wait_ms, "cancelled");
            drop(prev);
        }
    }

    /// ワーカースレッドにスレッドローカル `Resizer` 内部バッファの解放を要求する。
    fn request_resizer_reset(&self) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.resizer_epoch = guard.resizer_epoch.wrapping_add(1);
        self.state.1.notify_all();
    }

    /// キューを閉じて待機ジョブを解放し、ワーカースレッドを終了させる（非ブロッキング）。
    fn close(&self) {
        let dropped = {
            let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            let prev = guard.pending.take();
            self.state.1.notify_all();
            prev
        };
        drop(dropped);
    }

    #[cfg(test)]
    fn take_worker(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.worker.take()
    }
}

impl Drop for OpenBookQueue {
    fn drop(&mut self) {
        self.close();
    }
}

/// ページキャッシュ退避時の優先順位キー（小さいほど優先保持）。
/// `loader.rs` の先読み順序と一致させることで、先読み完了直後のページが範囲外の古い履歴より先に追い出されるのを防ぐ。
/// 0: 現在表示中ページ（保護）
/// 1: 前方先読み範囲（`max_p + 1 ..= max_p + PREFETCH_AHEAD`）
/// 2: 後方保持範囲（`min_p - PREFETCH_BEHIND .. min_p`）
/// 3: 上記以外の過去/遠方履歴
fn cache_retention_key(p: usize, protected: &[usize], min_p: usize, max_p: usize) -> (u8, usize) {
    if protected.contains(&p) {
        (0, 0)
    } else if p > max_p && p - max_p <= PREFETCH_AHEAD {
        (1, p - max_p)
    } else if p < min_p && min_p - p <= PREFETCH_BEHIND {
        (2, min_p - p)
    } else {
        (3, p.abs_diff(min_p).min(p.abs_diff(max_p)))
    }
}

fn retain_page_cache_by_distance(
    cache: &mut HashMap<usize, VisualFrame>,
    gc: &TextureGcQueue,
    max_keep: usize,
    max_bytes: u64,
    anchor: usize,
    protected: &[usize],
) {
    let min_p = protected.iter().copied().min().unwrap_or(anchor);
    let max_p = protected.iter().copied().max().unwrap_or(anchor);
    let mut keys: Vec<usize> = cache.keys().copied().collect();
    keys.sort_by_key(|&p| cache_retention_key(p, protected, min_p, max_p));

    let mut kept_count = 0usize;
    let mut kept_bytes = 0u64;
    let mut evict = Vec::new();
    for k in keys {
        let is_protected = protected.contains(&k);
        let bytes = cache.get(&k).map_or(0, VisualFrame::estimated_bytes);
        if is_protected || (kept_count < max_keep && kept_bytes.saturating_add(bytes) <= max_bytes)
        {
            kept_count += 1;
            kept_bytes = kept_bytes.saturating_add(bytes);
        } else {
            evict.push(k);
        }
    }
    for k in evict {
        if let Some(frame) = cache.remove(&k) {
            frame.retire(gc);
        }
    }
}

type PageLoadResult = (u64, usize, PageLoadOutcome);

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
        let latest_target = self
            .open_book_queue
            .latest_target_path()
            .or_else(|| self.opening_path.clone());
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
            plan_resume_scans_after_open_failure(
                self.is_reader_active.load(Ordering::SeqCst),
                self.archive.is_some(),
                self.ugoira_state.is_some(),
                self.dimensions.iter().any(Option::is_none),
                self.dimension_scan_cancel.is_some(),
                auto_left_second,
                self.front_matter.is_some(),
                self.front_matter_cancel.is_some(),
                self.total_pages,
            );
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
        self.is_reader_active.store(false, Ordering::SeqCst);
        self.open_req_gen.fetch_add(1, Ordering::SeqCst);
        self.open_book_queue.clear_pending();
        self.is_opening_book = false;
        self.opening_path = None;
        self.release_active_resources(false);
        #[cfg(windows)]
        crate::media::gpu_context::GpuMediaContext::release();
        self.book_path = None;
        #[cfg(feature = "perf-log")]
        {
            crate::platform::perf_log::set_view(1);
            crate::platform::perf_log::record_event("book_close", "{}");
            self.record_mem_diag("book_close");
        }
    }

    pub fn close_book_sync(&mut self) {
        self.is_reader_active.store(false, Ordering::SeqCst);
        self.open_req_gen.fetch_add(1, Ordering::SeqCst);
        self.open_book_queue.clear_pending();
        self.is_opening_book = false;
        self.opening_path = None;
        self.release_active_resources(true);
        #[cfg(windows)]
        crate::media::gpu_context::GpuMediaContext::release();
        self.book_path = None;
        #[cfg(feature = "perf-log")]
        {
            crate::platform::perf_log::set_view(1);
            crate::platform::perf_log::record_event("book_close", "{\"sync\":true}");
            self.record_mem_diag("book_close_sync");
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

    fn execute_action(&mut self, action: ReaderAction, window: &mut Window, cx: &mut Context<Self>) {
        let is_nav_or_mode = matches!(
            action,
            ReaderAction::NextPage
                | ReaderAction::PrevPage
                | ReaderAction::StepNextPage
                | ReaderAction::FirstSpread
                | ReaderAction::LastSpread
                | ReaderAction::CycleViewMode
                | ReaderAction::SetCoverPage
        );
        if self.is_opening_book && is_nav_or_mode {
            return;
        }
        if self.ugoira_state.is_some()
            && matches!(
                action,
                ReaderAction::NextPage
                    | ReaderAction::PrevPage
                    | ReaderAction::StepNextPage
                    | ReaderAction::FirstSpread
                    | ReaderAction::LastSpread
                    | ReaderAction::CycleViewMode
            )
        {
            return;
        }
        match action {
            ReaderAction::NextPage => {
                self.is_settings_open = false;
                if self.current_spread_idx + 1 < self.spreads.len() {
                    self.current_spread_idx += 1;
                    self.sync_media_or_prefetch();
                    cx.notify();
                } else {
                    self.emit_event(
                        ReaderEvent::ShowToast {
                            message: i18n::t().reader_last_page.to_string(),
                            is_error: false,
                        },
                        cx,
                    );
                }
            }
            ReaderAction::PrevPage => {
                self.is_settings_open = false;
                if self.current_spread_idx > 0 {
                    self.current_spread_idx -= 1;
                    self.sync_media_or_prefetch();
                    cx.notify();
                } else {
                    self.emit_event(
                        ReaderEvent::ShowToast {
                            message: i18n::t().reader_first_page.to_string(),
                            is_error: false,
                        },
                        cx,
                    );
                }
            }
            ReaderAction::StepNextPage => {
                self.is_settings_open = false;
                if let Some(tok) = self.front_matter_cancel.take() {
                    tok.store(true, Ordering::Relaxed);
                }
                let current_spread = self.spreads.get(self.current_spread_idx);
                let Some((next_page_idx, next_fm, changed)) = resolve_step_next_page_state(
                    current_spread,
                    self.total_pages,
                    self.view_mode,
                    self.front_matter,
                ) else {
                    self.emit_event(
                        ReaderEvent::ShowToast {
                            message: i18n::t().reader_last_page.to_string(),
                            is_error: false,
                        },
                        cx,
                    );
                    return;
                };

                self.anchor_page = None;
                self.is_manual_offset_adjusted = true;
                self.front_matter = Some(next_fm);
                if changed {
                    self.persist_front_matter(next_fm);
                }
                self.recompute_spreads();
                self.current_spread_idx =
                    LayoutEngine::find_spread_index(&self.spreads, next_page_idx)
                        .unwrap_or(self.current_spread_idx);
                self.sync_media_or_prefetch();
                cx.notify();
            }
            ReaderAction::FirstSpread => {
                self.is_settings_open = false;
                if !self.spreads.is_empty() {
                    self.current_spread_idx = 0;
                    self.sync_media_or_prefetch();
                    cx.notify();
                }
            }
            ReaderAction::LastSpread => {
                self.is_settings_open = false;
                if !self.spreads.is_empty() {
                    self.current_spread_idx = self.spreads.len() - 1;
                    self.sync_media_or_prefetch();
                    cx.notify();
                }
            }
            ReaderAction::CycleViewMode => {
                self.view_mode = match self.view_mode {
                    ViewMode::Spread => ViewMode::Single,
                    ViewMode::Single => ViewMode::Spread,
                };
                self.persist_view_mode();
                self.recompute_spreads();
                self.sync_media_or_prefetch();
                let label = match self.view_mode {
                    ViewMode::Spread => i18n::t().reader_view_mode_spread_toast,
                    ViewMode::Single => i18n::t().reader_view_mode_single_toast,
                };
                self.emit_event(
                    ReaderEvent::ShowToast {
                        message: label.to_string(),
                        is_error: false,
                    },
                    cx,
                );
                cx.notify();
            }
            ReaderAction::SetCoverPage => {
                let page_idx = self.current_first_page();
                self.set_page_as_cover(page_idx, cx);
            }
            ReaderAction::ToggleFullscreen => {
                window.toggle_fullscreen();
            }
            ReaderAction::BackToShelf => {
                if window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                self.close_book();
                self.emit_event(ReaderEvent::BackToShelf, cx);
            }
            ReaderAction::NextBook => {
                self.is_settings_open = false;
                self.emit_event(ReaderEvent::OpenAdjacentBook(1), cx);
            }
            ReaderAction::PrevBook => {
                self.is_settings_open = false;
                self.emit_event(ReaderEvent::OpenAdjacentBook(-1), cx);
            }
        }
    }

    fn handle_hud_action(&mut self, action: HudAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            HudAction::StepNextPage => {
                self.execute_action(ReaderAction::StepNextPage, window, cx);
            }
            HudAction::ToggleSettingsMenu => {
                self.is_settings_open = !self.is_settings_open;
                cx.notify();
            }
            HudAction::CycleViewMode => {
                self.execute_action(ReaderAction::CycleViewMode, window, cx);
            }
            HudAction::SetCoverPage(page_idx) => {
                if self.is_opening_book {
                    return;
                }
                self.is_settings_open = false;
                self.set_page_as_cover(page_idx, cx);
                cx.notify();
            }
            HudAction::HoverButton(btn) => {
                if self.hovered_hud_btn != btn {
                    self.hovered_hud_btn = btn;
                    cx.notify();
                }
            }
            HudAction::HoverScrubber(hovered) => {
                if self.scrubber_hovered != hovered {
                    self.scrubber_hovered = hovered;
                    cx.notify();
                }
            }
            HudAction::ScrubStart(x) => {
                if self.is_opening_book || self.ugoira_state.is_some() {
                    return;
                }
                self.is_settings_open = false;
                self.is_scrubbing = true;
                self.seek_from_scrubber_x(x, cx);
            }
            HudAction::UpdateScrubberBounds(bounds) => {
                self.scrubber_bounds = Some(bounds);
            }
        }
    }

    fn should_pin_hud(&self) -> bool {
        self.is_settings_open || self.is_scrubbing
    }

    fn schedule_cursor_hide(&self, cx: &mut Context<Self>) {
        if self.show_top_hud || self.show_bottom_hud || self.should_pin_hud() {
            *self.cursor_hide_deadline.lock() = None;
            return;
        }
        *self.cursor_hide_deadline.lock() =
            Some(Instant::now() + Duration::from_millis(CURSOR_HIDE_DELAY_MS));
        if self
            .cursor_hide_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let deadline_ref = Arc::clone(&self.cursor_hide_deadline);
        let running_ref = Arc::clone(&self.cursor_hide_running);
        cx.spawn(async move |this, cx| {
            loop {
                let wait_dur = {
                    let mut guard = deadline_ref.lock();
                    let Some(dl) = *guard else {
                        running_ref.store(false, Ordering::SeqCst);
                        return;
                    };
                    let now = Instant::now();
                    if now >= dl {
                        *guard = None;
                        running_ref.store(false, Ordering::SeqCst);
                        break;
                    }
                    dl.duration_since(now)
                };
                cx.background_executor().timer(wait_dur).await;
            }
            let _ = this.update(cx, |view, _| {
                if !view.show_top_hud
                    && !view.show_bottom_hud
                    && !view.should_pin_hud()
                    && view.archive.is_some()
                {
                    (view.hooks.hide_cursor_now)();
                }
            });
        })
        .detach();
    }

    fn seek_from_scrubber_x(&mut self, pointer_x: Pixels, cx: &mut Context<Self>) {
        let Some(bounds) = self.scrubber_bounds else {
            return;
        };
        if self.total_pages == 0 || self.spreads.is_empty() {
            return;
        }
        let w = f32::from(bounds.size.width).max(1.0);
        let rel = (f32::from(pointer_x - bounds.left()) / w).clamp(0.0, 1.0);
        let target_page = rtl_scrubber_target_page(rel, self.total_pages);
        let next_idx = resolve_target_spread_from_scrubber(target_page, &self.spreads);
        if next_idx != self.current_spread_idx {
            self.current_spread_idx = next_idx;
            if self.last_scrub_sync_at.elapsed()
                >= Duration::from_millis(SCRUB_PREFETCH_THROTTLE_MS)
            {
                self.last_scrub_sync_at = Instant::now();
                self.sync_media_or_prefetch();
            }
            cx.notify();
        }
    }

    fn is_current_spread_ready(&self) -> bool {
        if self.ugoira_state.is_some() {
            return true;
        }
        if self.video_page_idx.is_some() {
            return self.video_frame.is_some() || self.video_error.is_some();
        }
        if let Some(ap) = self.animated_page_idx {
            return self.animated_frame.is_some()
                || self.animated_error.is_some()
                || self.page_cache.contains_key(&ap);
        }
        let Some(spread) = self.spreads.get(self.current_spread_idx) else {
            return true;
        };
        spread.page_indices().into_iter().all(|p| {
            self.page_cache.contains_key(&p) || self.page_errors.contains_key(&p)
        })
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_settings_open && event.keystroke.key.as_str() == "escape" {
            cx.stop_propagation();
            self.is_settings_open = false;
            cx.notify();
            return;
        }

        let kb = self.config_manager.lock().config().key_bindings.clone();
        let Some(action) = resolve_reader_key_action(&event.keystroke, &kb) else {
            return;
        };
        cx.stop_propagation();

        let is_page_move = matches!(
            action,
            ReaderAction::NextPage | ReaderAction::PrevPage | ReaderAction::StepNextPage
        );
        let is_nav = is_page_move
            || matches!(action, ReaderAction::NextBook | ReaderAction::PrevBook);
        if is_nav && event.is_held {
            let now = Instant::now();
            if now.duration_since(self.last_key_nav_at)
                < Duration::from_millis(KEY_REPEAT_THROTTLE_MS)
            {
                return;
            }
            if should_throttle_held_nav(
                is_page_move,
                self.is_current_spread_ready(),
                self.is_opening_book,
            ) {
                return;
            }
            self.last_key_nav_at = now;
        } else if is_nav {
            self.last_key_nav_at = Instant::now();
        }

        if !self.show_top_hud && !self.show_bottom_hud && !self.should_pin_hud() {
            (self.hooks.hide_cursor_now)();
        }
        self.execute_action(action, window, cx);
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

#[allow(clippy::too_many_arguments)]
fn plan_resume_scans_after_open_failure(
    is_reader_active: bool,
    has_archive: bool,
    has_ugoira: bool,
    has_unresolved_dims: bool,
    dim_scan_running: bool,
    auto_left_second: bool,
    has_front_matter: bool,
    front_matter_running: bool,
    total_pages: usize,
) -> (bool, bool, bool) {
    if !is_reader_active || !has_archive || has_ugoira {
        return (false, false, false);
    }
    let resume_dim_scan = has_unresolved_dims && !dim_scan_running;
    let resume_front_matter =
        auto_left_second && !has_front_matter && !front_matter_running && total_pages >= 2;
    (true, resume_dim_scan, resume_front_matter)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::retain_page_cache_by_distance;
    use crate::image_util::{bgra_buffer_to_render_image, VisualFrame};
    use crate::ui::image_cache::TextureGcQueue;

    fn dummy_visual(w: u32, h: u32) -> VisualFrame {
        let len = (w as usize) * (h as usize) * 4;
        VisualFrame::CpuImage(bgra_buffer_to_render_image(w, h, vec![0u8; len]).unwrap())
    }

    #[test]
    fn retain_page_cache_enforces_byte_budget_and_protects_current_pages() {
        let gc = TextureGcQueue::new();
        let mut cache = HashMap::new();
        // 100x100 RGBA8 = 40,000 bytes / 枚。予算 90,000 bytes なら保護外含め最大 2 枚まで残る
        cache.insert(0, dummy_visual(100, 100));
        cache.insert(5, dummy_visual(100, 100));
        cache.insert(6, dummy_visual(100, 100));
        cache.insert(10, dummy_visual(100, 100));

        retain_page_cache_by_distance(&mut cache, &gc, 24, 90_000, 5, &[5, 6]);
        assert!(cache.contains_key(&5));
        assert!(cache.contains_key(&6));
        assert!(!cache.contains_key(&0));
        assert!(!cache.contains_key(&10));
        assert_eq!(gc.pending_len(), 2);

        // 保護対象だけで予算を超えていても、表示中ページは退避しない
        let gc2 = TextureGcQueue::new();
        let mut cache2 = HashMap::new();
        cache2.insert(2, dummy_visual(100, 100));
        cache2.insert(3, dummy_visual(100, 100));
        cache2.insert(4, dummy_visual(100, 100));
        retain_page_cache_by_distance(&mut cache2, &gc2, 24, 50_000, 2, &[2, 3]);
        assert!(cache2.contains_key(&2));
        assert!(cache2.contains_key(&3));
        assert!(!cache2.contains_key(&4));
        assert_eq!(gc2.pending_len(), 1);
    }

    #[test]
    fn retain_page_cache_prefers_forward_prefetch_over_old_history() {
        let gc = TextureGcQueue::new();
        let mut cache = HashMap::new();
        // 0..=12 の 13 枚、現在スプレッド [5, 6]、上限 12 枚なら最古の 0 を退避して前方先読み末尾 12 を残す
        for p in 0..=12 {
            cache.insert(p, dummy_visual(100, 100));
        }

        retain_page_cache_by_distance(&mut cache, &gc, 12, u64::MAX, 5, &[5, 6]);
        assert_eq!(cache.len(), 12);
        assert!(!cache.contains_key(&0));
        assert!(cache.contains_key(&12));
        assert!(cache.contains_key(&4));
        assert!(cache.contains_key(&3));
        assert_eq!(gc.pending_len(), 1);

        // バイト予算超過時も、範囲外履歴(2, 3)より前方先読み(7, 12)と後方保持(4)を優先する
        let gc2 = TextureGcQueue::new();
        let mut cache2 = HashMap::new();
        for p in [2, 3, 4, 5, 6, 7, 12] {
            cache2.insert(p, dummy_visual(100, 100));
        }
        // 40,000 bytes/枚 × 5 枚 = 200,000 bytes
        retain_page_cache_by_distance(&mut cache2, &gc2, 12, 200_000, 5, &[5, 6]);
        assert_eq!(cache2.len(), 5);
        for kept in [4, 5, 6, 7, 12] {
            assert!(cache2.contains_key(&kept), "page {kept} should be kept");
        }
        assert!(!cache2.contains_key(&2));
        assert!(!cache2.contains_key(&3));
        assert_eq!(gc2.pending_len(), 2);
    }

    #[test]
    fn prefetch_queue_prioritizes_current_promotes_waiting_and_purges_stale_jobs() {
        use std::collections::HashSet;
        use std::sync::Arc;

        let queue = super::PrefetchQueue::new();
        let tmp_dir = tempfile::tempdir().unwrap();
        let zip_path = tmp_dir.path().join("book.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            zw.start_file("001.png", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut zw, b"dummy").unwrap();
            zw.finish().unwrap();
        }
        let archive = Arc::new(manga_core::MangaArchive::open(&zip_path).unwrap());

        let make_job = |gen_id, page_idx, is_current| super::PrefetchJob {
            gen_id,
            archive: Arc::clone(&archive),
            page_idx,
            is_current,
            target_box: None,
        };

        // 待機中の先読み (page 2, 3) のうち page 2 に到達して is_current=true へ昇格
        let initial_targets: HashSet<usize> = [1, 2, 3].into_iter().collect();
        let dropped = queue.replace_jobs(
            1,
            initial_targets,
            vec![
                make_job(1, 3, false),
                make_job(1, 1, false),
                make_job(1, 2, false),
            ],
        );
        assert!(dropped.is_empty());

        let promoted_targets: HashSet<usize> = [2, 3, 4].into_iter().collect();
        let dropped2 = queue.replace_jobs(
            1,
            promoted_targets.clone(),
            vec![
                make_job(1, 3, false),
                make_job(1, 4, false),
                make_job(1, 2, true),
            ],
        );
        assert!(dropped2.contains(&1));

        // 昇格された現在ページ (page 2) が先読みより先に pop されること
        let first = queue.pop().expect("promoted job should be popped");
        assert_eq!(first.page_idx, 2);
        assert!(queue.is_in_flight(1, 2));

        // in_flight の page 2 が新 active_targets に含まれていれば Skipped にならないこと
        let next_targets: HashSet<usize> = [2, 3].into_iter().collect();
        let _ = queue.replace_jobs(1, next_targets, vec![make_job(1, 3, false)]);
        assert!(queue.is_job_relevant(1, 2));

        queue.finish_job(1, 2);
        drop(first);

        // 世代更新時に待機中の古いジョブが即クリアされ、archive 参照が 0 になること
        let weak = Arc::downgrade(&archive);
        drop(archive);
        assert_eq!(weak.strong_count(), 1); // 待機中の page 3 のみ
        queue.clear_for_generation(2);
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn prefetch_queue_close_unblocks_waiting_worker_and_stops_accepting_jobs() {
        let queue = super::PrefetchQueue::new();
        let worker_queue = queue.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _ = started_tx.send(());
            worker_queue.pop().is_none()
        });
        started_rx.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        queue.close();
        assert!(handle.join().unwrap());
        assert!(queue.pop().is_none());
    }

    #[test]
    fn prefetch_queue_request_resizer_reset_wakes_worker_and_runs_callback() {
        let queue = super::PrefetchQueue::new();
        let worker_queue = queue.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (reset_tx, reset_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _ = started_tx.send(());
            let mut seen = 0u64;
            let res = worker_queue.pop_with_reset(&mut seen, || {
                let _ = reset_tx.send(());
            });
            (res.is_none(), seen)
        });
        started_rx.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        queue.request_resizer_reset();
        reset_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("waiting worker should invoke reset callback");
        queue.close();
        let (closed_none, seen) = handle.join().unwrap();
        assert!(closed_none);
        assert_eq!(seen, 1);
    }

    #[test]
    fn expected_fitted_dimensions_and_freshness_use_downscaled_target() {
        let orig = manga_core::ImageDimension::new(4000, 6000);
        // WQHD 見開き半面 (1280, 1440) -> (960, 1440) ≒ 5.27 MiB（元解像度 91.55 MiB より大幅に小さい）
        let (w, h) = super::expected_fitted_dimensions(orig, Some((1280, 1440)));
        assert_eq!((w, h), (960, 1440));
        let est_bytes = (w as u64) * (h as u64) * 4;
        assert!(est_bytes < 6 * 1024 * 1024);

        // 縦長ページは (2560, 1440) でも (1280, 1440) でも同じ (960, 1440) に収まるため再デコード不要
        let fitted = dummy_visual(960, 1440);
        assert!(super::is_cached_frame_fresh_for_box(
            &fitted,
            Some((2560, 1440)),
            Some(orig),
            Some((1280, 1440)),
        ));
        // ウィンドウ拡大で期待寸法が大きくなったら再デコード対象になること
        assert!(!super::is_cached_frame_fresh_for_box(
            &fitted,
            Some((1280, 1440)),
            Some(orig),
            Some((1920, 2160)),
        ));

        // フル幅や元解像度で保持済みのフレームも、縮小方向の desired_box では
        // Mitchell 縮小をやり直してモアレを防ぐため再デコード対象になること
        let full_orig = dummy_visual(4000, 6000);
        assert!(!super::is_cached_frame_fresh_for_box(
            &full_orig,
            None,
            Some(orig),
            Some((1280, 1440)),
        ));
        let wide_fitted = dummy_visual(1440, 2160);
        assert!(!super::is_cached_frame_fresh_for_box(
            &wide_fitted,
            Some((2560, 2160)),
            Some(orig),
            Some((1280, 1440)),
        ));
    }

    #[test]
    fn page_in_paired_spread_lookup_matches_target_box() {
        use manga_core::{ImageDimension, LayoutEngine, ViewMode};

        let dims = vec![
            Some(ImageDimension::new(1000, 1400)),
            Some(ImageDimension::new(1000, 1400)),
            Some(ImageDimension::new(1000, 1400)),
            Some(ImageDimension::new(2000, 1400)),
        ];
        // 表紙(0)単独、1-2見開き(縦長)、3単独(横長)
        let spreads = LayoutEngine::new().calculate_spreads(4, &dims, ViewMode::Spread, true);
        let flags = super::build_paired_spread_flags(4, &spreads);
        assert_eq!(flags, vec![false, true, true, false]);

        assert_eq!(
            super::compute_target_box_for_page((2000, 1400), ViewMode::Spread, flags[0], dims[0]),
            Some((2000, 1400))
        );
        assert_eq!(
            super::compute_target_box_for_page((2000, 1400), ViewMode::Spread, flags[1], dims[1]),
            Some((1000, 1400))
        );
        assert_eq!(
            super::compute_target_box_for_page((2000, 1400), ViewMode::Spread, flags[2], dims[2]),
            Some((1000, 1400))
        );
        assert_eq!(
            super::compute_target_box_for_page((2000, 1400), ViewMode::Spread, flags[3], dims[3]),
            Some((2000, 1400))
        );
        assert_eq!(
            super::compute_target_box_for_page((2000, 1400), ViewMode::Single, flags[1], dims[1]),
            Some((2000, 1400))
        );
        assert_eq!(
            super::compute_target_box_for_page((0, 1400), ViewMode::Spread, flags[1], dims[1]),
            None
        );
    }

    fn make_open_job(req_id: u64, path: &str) -> super::OpenBookJob {
        super::OpenBookJob {
            req_id,
            path: std::path::PathBuf::from(path),
            cache_dir: std::path::PathBuf::new(),
            default_view_mode: manga_core::ViewMode::Spread,
            auto_left_second: true,
            target_box: None,
            enqueued_at: std::time::Instant::now(),
        }
    }

    #[test]
    fn open_book_queue_serializes_and_keeps_only_latest_pending() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let executed = Arc::new(Mutex::new(Vec::<(u64, std::path::PathBuf)>::new()));
        let (a_started_tx, a_started_rx) = mpsc::channel();
        let (release_a_tx, release_a_rx) = mpsc::channel();
        let release_a_rx = Arc::new(Mutex::new(release_a_rx));
        let (d_done_tx, d_done_rx) = mpsc::channel();

        let active_w = Arc::clone(&active);
        let max_active_w = Arc::clone(&max_active);
        let executed_w = Arc::clone(&executed);
        let mut queue = super::OpenBookQueue::spawn_with_executor(move |job, _wait_ms| {
            let cur = active_w.fetch_add(1, Ordering::SeqCst) + 1;
            max_active_w.fetch_max(cur, Ordering::SeqCst);
            executed_w.lock().unwrap().push((job.req_id, job.path.clone()));
            if job.req_id == 1 {
                let _ = a_started_tx.send(());
                let _ = release_a_rx.lock().unwrap().recv();
            } else if job.req_id == 4 {
                let _ = d_done_tx.send(());
            }
            active_w.fetch_sub(1, Ordering::SeqCst);
        });

        queue.enqueue(make_open_job(1, "A.zip"));
        a_started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // A 実行中に B -> C -> D を連続投入すると、B・C は上書き破棄され D だけが残る
        queue.enqueue(make_open_job(2, "B.zip"));
        queue.enqueue(make_open_job(3, "C.zip"));
        queue.enqueue(make_open_job(4, "D.zip"));
        assert_eq!(
            queue.latest_target_path(),
            Some(std::path::PathBuf::from("D.zip"))
        );

        let _ = release_a_tx.send(());
        d_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.close();
        queue.take_worker().unwrap().join().unwrap();

        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        assert_eq!(
            *executed.lock().unwrap(),
            vec![
                (1, std::path::PathBuf::from("A.zip")),
                (4, std::path::PathBuf::from("D.zip")),
            ]
        );
    }

    #[test]
    fn open_book_queue_latest_target_and_duplicate_guard() {
        use std::path::Path;
        use std::sync::atomic::Ordering;
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        // is_opening_book == false のときは同一パスでも抑止しない
        assert!(!super::should_suppress_duplicate_open(
            false,
            Some(Path::new("A.zip")),
            Path::new("A.zip")
        ));
        assert!(!super::should_suppress_duplicate_open(
            false,
            None,
            Path::new("A.zip")
        ));

        // B が実行中 (in_flight) に A が来た場合 (A -> B -> A) は抑止しない
        let (b_started_tx, b_started_rx) = mpsc::channel();
        let (release_b_tx, release_b_rx) = mpsc::channel();
        let release_b_rx = Arc::new(Mutex::new(release_b_rx));
        let (a_done_tx, a_done_rx) = mpsc::channel();
        let executed = Arc::new(Mutex::new(Vec::<u64>::new()));
        let executed_w = Arc::clone(&executed);
        let worker_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_count_w = Arc::clone(&worker_count);

        let mut queue = super::OpenBookQueue::spawn_with_executor(move |job, _wait_ms| {
            worker_count_w.fetch_add(1, Ordering::SeqCst);
            executed_w.lock().unwrap().push(job.req_id);
            if job.req_id == 1 {
                let _ = b_started_tx.send(());
                let _ = release_b_rx.lock().unwrap().recv();
            } else if job.req_id == 2 {
                let _ = a_done_tx.send(());
            }
        });

        queue.enqueue(make_open_job(1, "B.zip"));
        b_started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // in_flight=B に対して B は抑止、A は許可される
        assert!(super::should_suppress_duplicate_open(
            true,
            queue.latest_target_path().as_deref(),
            Path::new("B.zip")
        ));
        assert!(!super::should_suppress_duplicate_open(
            true,
            queue.latest_target_path().as_deref(),
            Path::new("A.zip")
        ));

        // A を積んだ後は pending=A が優先され、A は抑止・B は許可される
        queue.enqueue(make_open_job(2, "A.zip"));
        assert_eq!(
            queue.latest_target_path(),
            Some(std::path::PathBuf::from("A.zip"))
        );
        assert!(super::should_suppress_duplicate_open(
            true,
            queue.latest_target_path().as_deref(),
            Path::new("A.zip")
        ));
        assert!(!super::should_suppress_duplicate_open(
            true,
            queue.latest_target_path().as_deref(),
            Path::new("B.zip")
        ));

        let _ = release_b_tx.send(());
        a_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.close();
        queue.take_worker().unwrap().join().unwrap();

        assert_eq!(*executed.lock().unwrap(), vec![1, 2]);
        assert_eq!(worker_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn execute_open_steps_skips_remaining_steps_when_req_id_is_stale() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

        // 1. open 前に陳腐化 -> open / settings / decode / build のいずれも呼ばれない
        let gen1 = AtomicU64::new(2);
        let called = AtomicBool::new(false);
        let res1 = super::execute_open_steps(
            1,
            &gen1,
            || {
                called.store(true, Ordering::SeqCst);
                Ok::<_, &str>("archive")
            },
            |_| {
                called.store(true, Ordering::SeqCst);
                "settings"
            },
            |_| {
                called.store(true, Ordering::SeqCst);
                Some("img")
            },
            |_| {
                called.store(true, Ordering::SeqCst);
                Some("frame")
            },
        );
        assert!(res1.is_none());
        assert!(!called.load(Ordering::SeqCst));

        // 2. open 完了直後に陳腐化 -> settings / decode / build は呼ばれない
        let gen2 = AtomicU64::new(1);
        let after_open = AtomicBool::new(false);
        let res2 = super::execute_open_steps(
            1,
            &gen2,
            || {
                gen2.store(2, Ordering::SeqCst);
                Ok::<_, &str>("archive")
            },
            |_| {
                after_open.store(true, Ordering::SeqCst);
                "settings"
            },
            |_| {
                after_open.store(true, Ordering::SeqCst);
                Some("img")
            },
            |_| {
                after_open.store(true, Ordering::SeqCst);
                Some("frame")
            },
        );
        assert!(res2.is_none());
        assert!(!after_open.load(Ordering::SeqCst));

        // 3. settings 読込中に陳腐化 -> decode_page(0) 相当 / build_frame は呼ばれない
        let gen3 = AtomicU64::new(1);
        let decode_called = AtomicBool::new(false);
        let res3 = super::execute_open_steps(
            1,
            &gen3,
            || Ok::<_, &str>("archive"),
            |_| {
                gen3.store(2, Ordering::SeqCst);
                "settings"
            },
            |_| {
                decode_called.store(true, Ordering::SeqCst);
                Some("img")
            },
            |_| {
                decode_called.store(true, Ordering::SeqCst);
                Some("frame")
            },
        );
        assert!(res3.is_none());
        assert!(!decode_called.load(Ordering::SeqCst));

        // 4. decode 中に陳腐化 -> build_frame は呼ばれない
        let gen4 = AtomicU64::new(1);
        let build_called = AtomicBool::new(false);
        let res4 = super::execute_open_steps(
            1,
            &gen4,
            || Ok::<_, &str>("archive"),
            |_| "settings",
            |_| {
                gen4.store(2, Ordering::SeqCst);
                Some("img")
            },
            |_| {
                build_called.store(true, Ordering::SeqCst);
                Some("frame")
            },
        );
        assert!(res4.is_none());
        assert!(!build_called.load(Ordering::SeqCst));

        // 5. build_frame 中に陳腐化 -> 結果は送信されない (None)
        let gen5 = AtomicU64::new(1);
        let res5 = super::execute_open_steps(
            1,
            &gen5,
            || Ok::<_, &str>("archive"),
            |_| "settings",
            |_| Some("img"),
            |_| {
                gen5.store(2, Ordering::SeqCst);
                Some("frame")
            },
        );
        assert!(res5.is_none());

        // 6. open が Err でも既に陳腐化していれば送信しない (None)
        let gen6 = AtomicU64::new(1);
        let res6 = super::execute_open_steps(
            1,
            &gen6,
            || {
                gen6.store(2, Ordering::SeqCst);
                Err::<&str, _>("io error")
            },
            |_| "settings",
            |_| Some("img"),
            |_| Some("frame"),
        );
        assert!(res6.is_none());

        // 7. 正常完了時は結果が返る
        let gen7 = AtomicU64::new(7);
        let res7 = super::execute_open_steps(
            7,
            &gen7,
            || Ok::<_, &str>("archive"),
            |_| "settings",
            |_| Some("img"),
            |_| Some("frame"),
        );
        assert_eq!(res7, Some(Ok(("archive", "settings", Some("frame")))));
    }

    #[test]
    fn open_book_queue_close_terminates_worker_and_drops_pending() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let executed = Arc::new(Mutex::new(Vec::<u64>::new()));
        let executed_w = Arc::clone(&executed);

        let mut queue = super::OpenBookQueue::spawn_with_executor(move |job, _wait_ms| {
            executed_w.lock().unwrap().push(job.req_id);
            let _ = started_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
        });

        queue.enqueue(make_open_job(1, "A.zip"));
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.enqueue(make_open_job(2, "B.zip"));

        // close で待機中の B を破棄し、A 解放後にワーカーが正常終了すること
        queue.close();
        assert_eq!(queue.latest_target_path(), Some(std::path::PathBuf::from("A.zip")));
        let _ = release_tx.send(());
        queue.take_worker().unwrap().join().unwrap();

        assert_eq!(*executed.lock().unwrap(), vec![1]);
        assert_eq!(queue.latest_target_path(), None);
        // close 後の enqueue は無視される
        queue.enqueue(make_open_job(3, "C.zip"));
        assert_eq!(queue.latest_target_path(), None);
    }

    #[test]
    fn open_book_queue_drop_terminates_worker_without_explicit_close() {
        use std::time::Duration;

        let mut queue = super::OpenBookQueue::spawn_with_executor(|_job, _wait_ms| {});
        let handle = queue.take_worker().unwrap();
        drop(queue);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = handle.join();
            let _ = done_tx.send(());
        });
        assert!(
            done_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "OpenBookQueue の Drop 時にワーカースレッドが終了するべき"
        );
    }

    #[test]
    fn open_book_queue_request_resizer_reset_wakes_worker_and_runs_callback() {
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::Duration;

        let state = Arc::new((
            Mutex::new(super::OpenBookQueueState {
                pending: None,
                in_flight_path: None,
                resizer_epoch: 0,
                closed: false,
            }),
            Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (reset_tx, reset_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _ = started_tx.send(());
            let mut seen = 0u64;
            let res = super::OpenBookQueue::pop_from(&worker_state, &mut seen, || {
                let _ = reset_tx.send(());
            });
            (res.is_none(), seen)
        });
        started_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(10));
        let queue = super::OpenBookQueue {
            state,
            worker: None,
        };
        queue.request_resizer_reset();
        reset_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("waiting open-book worker should invoke reset callback");
        queue.close();
        let (closed_none, seen) = handle.join().unwrap();
        assert!(closed_none);
        assert_eq!(seen, 1);
    }

    #[test]
    fn run_open_book_job_respects_stale_req_and_reports_active_error() {
        use std::sync::atomic::AtomicU64;

        let (tx, rx) = flume::unbounded();
        let req_gen = AtomicU64::new(2);

        // 1. 開始前に既に陳腐化しているジョブは送信されない
        super::run_open_book_job(
            make_open_job(1, "nonexistent_stale.zip"),
            0.0,
            &req_gen,
            &tx,
        );
        assert!(rx.try_recv().is_err());

        // 2. 最新 req_id のジョブで存在しないパスを開くと Err が送信される
        super::run_open_book_job(
            make_open_job(2, "nonexistent_active.zip"),
            0.5,
            &req_gen,
            &tx,
        );
        let outcome = rx.try_recv().expect("active error outcome should be sent");
        assert_eq!(outcome.req_id, 2);
        assert!(outcome.result.is_err());
    }

    #[test]
    fn duplicate_open_guard_suppresses_same_path_during_finish_to_rx_gap() {
        use std::path::{Path, PathBuf};

        // ワーカーの finish_in 後・open_rx 受信前で queue.latest_target_path() が None でも、
        // opening_path が Some(A) なら同一パス A の重複投入は抑止される
        let queue_latest: Option<PathBuf> = None;
        let opening_path: Option<PathBuf> = Some(PathBuf::from("A.zip"));
        let effective = queue_latest.or(opening_path);
        assert!(super::should_suppress_duplicate_open(
            true,
            effective.as_deref(),
            Path::new("A.zip")
        ));
        assert!(!super::should_suppress_duplicate_open(
            true,
            effective.as_deref(),
            Path::new("B.zip")
        ));
    }

    #[test]
    fn resume_scans_after_open_failure_plan() {
        // 旧本表示中でキャンセル済みスキャン（running=false）なら再開する
        assert_eq!(
            super::plan_resume_scans_after_open_failure(
                true, true, false, true, false, true, false, false, 10
            ),
            (true, true, true)
        );
        // 既に全寸法解決済み・前付け確定済みなら先読みのみ再開
        assert_eq!(
            super::plan_resume_scans_after_open_failure(
                true, true, false, false, false, true, true, false, 10
            ),
            (true, false, false)
        );
        // 非アクティブ・アーカイブなし・うごイラ中は再開しない
        assert_eq!(
            super::plan_resume_scans_after_open_failure(
                false, true, false, true, false, true, false, false, 10
            ),
            (false, false, false)
        );
        assert_eq!(
            super::plan_resume_scans_after_open_failure(
                true, false, false, true, false, true, false, false, 10
            ),
            (false, false, false)
        );
        assert_eq!(
            super::plan_resume_scans_after_open_failure(
                true, true, true, true, false, true, false, false, 10
            ),
            (false, false, false)
        );
        // 既に動作中（running=true）なら二重起動しない
        assert_eq!(
            super::plan_resume_scans_after_open_failure(
                true, true, false, true, true, true, false, true, 10
            ),
            (true, false, false)
        );
        // 単一ページ本や auto_left_second=false では前付け判定を再開しない
        assert_eq!(
            super::plan_resume_scans_after_open_failure(
                true, true, false, true, false, false, false, false, 10
            ),
            (true, true, false)
        );
        assert_eq!(
            super::plan_resume_scans_after_open_failure(
                true, true, false, true, false, true, false, false, 1
            ),
            (true, true, false)
        );
    }

    #[test]
    fn held_nav_throttle_waits_for_open_book_and_spread_ready() {
        // ページ送り: 現在見開きが未準備なら抑止、準備済みならオープン中でも許可（既存挙動維持）
        assert!(super::should_throttle_held_nav(true, false, false));
        assert!(super::should_throttle_held_nav(true, false, true));
        assert!(!super::should_throttle_held_nav(true, true, false));
        assert!(!super::should_throttle_held_nav(true, true, true));

        // 本送り（NextBook / PrevBook）: オープン進行中は抑止し、完了後は見開き準備状態に関わらず許可
        assert!(super::should_throttle_held_nav(false, true, true));
        assert!(super::should_throttle_held_nav(false, false, true));
        assert!(!super::should_throttle_held_nav(false, true, false));
        assert!(!super::should_throttle_held_nav(false, false, false));
    }

    #[gpui::test]
    async fn static_decode_clears_probed_animated_page_stops_player_and_recomputes_spreads(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;
        cx.executor().allow_parking();
        use std::io::Write;
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        use manga_core::{
            ConfigManager, ImageDimension, MangaArchive, PageSpread, StoragePaths, ThemeMode,
            ViewMode, WindowMaterial,
        };
        use parking_lot::Mutex;

        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("static_large_probe.zip");
        let mut png_bytes = Vec::new();
        image::RgbaImage::from_pixel(40, 60, image::Rgba([180, 180, 180, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for i in 1..=5 {
                zw.start_file(format!("{i:03}.png"), opts).unwrap();
                zw.write_all(&png_bytes).unwrap();
            }
            zw.finish().unwrap();
        }
        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());

        let paths = StoragePaths::from_custom_base(temp.path(), true);
        let mut cfg = ConfigManager::new(paths);
        cfg.config_mut().auto_left_second_page = false;
        let config_manager = Arc::new(Mutex::new(cfg));
        let is_reader_active = Arc::new(AtomicBool::new(true));
        let gc = crate::ui::image_cache::TextureGcQueue::new();
        let theme = crate::ui::theme::ThemeTokens::resolve_with_material_support(
            ThemeMode::Dark,
            WindowMaterial::Solid,
            false,
        );

        let reader = cx.new(|cx| {
            super::ReaderView::new_with_hooks(
                config_manager,
                is_reader_active,
                gc,
                theme,
                crate::platform::hooks::PlatformHooks::headless_test(),
                cx,
            )
        });

        let dummy_img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            40,
            60,
            image::Rgba([100, 150, 200, 255]),
        ));
        let loaded_frame = crate::image_util::dynamic_image_to_visual_frame(dummy_img, None);

        reader.update(cx, |view, _cx| {
            let gen_id = view.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            view.is_opening_book = false;
            view.archive = Some(Arc::clone(&archive));
            view.total_pages = 5;
            view.dimensions = vec![Some(ImageDimension::new(40, 60)); 5];
            view.view_mode = ViewMode::Spread;
            view.front_matter = None;
            view.is_manual_offset_adjusted = false;
            // >32 MiB のプローブ保留により page 2 がアニメ仮判定されている状態を模擬
            view.animated_pages.insert(2);
            view.recompute_spreads();
            assert_eq!(
                view.spreads,
                vec![
                    PageSpread::Single { page_index: 0 },
                    PageSpread::Single { page_index: 1 },
                    PageSpread::Single { page_index: 2 },
                    PageSpread::Spread {
                        right_page: Some(3),
                        left_page: Some(4),
                    },
                ]
            );

            // page 2 を表示し、アニメーションプレイヤー起動済みの状態を作る
            view.current_spread_idx = 2;
            view.sync_media_or_prefetch();
            let gen_before_stop = view.animated_gen;
            assert_eq!(view.animated_page_idx, Some(2));
            assert!(view.animated_player.is_some());

            // 本デコードが静止画（is_animated = false）と判明したバッチを反映
            let needs_notify = view.apply_page_load_batch(vec![(
                gen_id,
                2,
                super::PageLoadOutcome::Loaded(
                    loaded_frame,
                    Some(ImageDimension::new(40, 60)),
                    None,
                    false,
                ),
            )]);
            assert!(needs_notify);
            assert!(!view.animated_pages.contains(&2));
            assert!(view.animated_player.is_none());
            assert_eq!(view.animated_page_idx, None);
            assert!(view.animated_frame.is_none());
            assert!(view.animated_gen > gen_before_stop);
            assert!(view.page_cache.contains_key(&2));
            assert_eq!(
                view.spreads,
                vec![
                    PageSpread::Single { page_index: 0 },
                    PageSpread::Spread {
                        right_page: Some(1),
                        left_page: Some(2),
                    },
                    PageSpread::Spread {
                        right_page: Some(3),
                        left_page: Some(4),
                    },
                ]
            );
            assert_eq!(view.current_spread_idx, 1);

            // 再訪問・再同期してもアニメーションプレイヤーは再起動されない
            view.sync_media_or_prefetch();
            assert!(view.animated_player.is_none());
            assert_eq!(view.animated_page_idx, None);

            // page_cache から退避された後に遅延プローブ（>32 MiB 仮判定）が到着しても再登録されない
            view.page_cache.clear();
            let probe_changed = view.apply_dimension_probe_results(vec![
                manga_core::PageProbeResult {
                    page_index: 2,
                    dimension: Some(ImageDimension::new(40, 60)),
                    is_animated: true,
                },
            ]);
            assert!(!probe_changed);
            assert!(!view.animated_pages.contains(&2));
            assert!(view.animated_player.is_none());
            assert_eq!(view.animated_page_idx, None);
            assert_eq!(view.spreads.len(), 3);
        });
    }

    #[gpui::test]
    async fn static_decode_of_prefetched_page_clears_probed_flag_and_merges_current_spread(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;
        cx.executor().allow_parking();
        use std::io::Write;
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        use manga_core::{
            ConfigManager, ImageDimension, MangaArchive, PageSpread, StoragePaths, ThemeMode,
            ViewMode, WindowMaterial,
        };
        use parking_lot::Mutex;

        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("static_prefetch_probe.zip");
        let mut png_bytes = Vec::new();
        image::RgbaImage::from_pixel(40, 60, image::Rgba([180, 180, 180, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for i in 1..=5 {
                zw.start_file(format!("{i:03}.png"), opts).unwrap();
                zw.write_all(&png_bytes).unwrap();
            }
            zw.finish().unwrap();
        }
        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());

        let paths = StoragePaths::from_custom_base(temp.path(), true);
        let mut cfg = ConfigManager::new(paths);
        cfg.config_mut().auto_left_second_page = false;
        let config_manager = Arc::new(Mutex::new(cfg));
        let is_reader_active = Arc::new(AtomicBool::new(true));
        let gc = crate::ui::image_cache::TextureGcQueue::new();
        let theme = crate::ui::theme::ThemeTokens::resolve_with_material_support(
            ThemeMode::Dark,
            WindowMaterial::Solid,
            false,
        );

        let reader = cx.new(|cx| {
            super::ReaderView::new_with_hooks(
                config_manager,
                is_reader_active,
                gc,
                theme,
                crate::platform::hooks::PlatformHooks::headless_test(),
                cx,
            )
        });

        let dummy_img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            40,
            60,
            image::Rgba([100, 150, 200, 255]),
        ));
        let loaded_frame = crate::image_util::dynamic_image_to_visual_frame(dummy_img, None);

        reader.update(cx, |view, _cx| {
            let gen_id = view.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            view.is_opening_book = false;
            view.archive = Some(Arc::clone(&archive));
            view.total_pages = 5;
            view.dimensions = vec![Some(ImageDimension::new(40, 60)); 5];
            view.view_mode = ViewMode::Spread;
            view.front_matter = None;
            view.is_manual_offset_adjusted = false;
            view.animated_pages.insert(2);
            view.recompute_spreads();
            // 現在表示中はスプレッド1（page 1 単独）。page 2 は先読み対象（非再生中）
            view.current_spread_idx = 1;
            assert_eq!(view.spreads[1], PageSpread::Single { page_index: 1 });

            let needs_notify = view.apply_page_load_batch(vec![(
                gen_id,
                2,
                super::PageLoadOutcome::Loaded(
                    loaded_frame,
                    Some(ImageDimension::new(40, 60)),
                    None,
                    false,
                ),
            )]);
            assert!(needs_notify);
            assert!(!view.animated_pages.contains(&2));
            assert!(view.decoded_static_pages.contains(&2));
            assert_eq!(
                view.spreads[1],
                PageSpread::Spread {
                    right_page: Some(1),
                    left_page: Some(2),
                }
            );
            assert_eq!(view.current_spread_idx, 1);
            assert!(view.animated_player.is_none());

            // 既に静止画確定済みのページ 0 に対しても遅延プローブが仮判定を入れないこと
            view.decoded_static_pages.insert(0);
            let probe_changed = view.apply_dimension_probe_results(vec![
                manga_core::PageProbeResult {
                    page_index: 0,
                    dimension: Some(ImageDimension::new(40, 60)),
                    is_animated: true,
                },
            ]);
            assert!(!probe_changed);
            assert!(!view.animated_pages.contains(&0));
        });
    }
}
