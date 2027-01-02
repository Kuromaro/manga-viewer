use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use manga_core::archive::is_video_entry;
use manga_core::{ImageDimension, MangaArchive, ViewMode};

use crate::image_util::{dynamic_image_to_visual_frame, VisualFrame};
use crate::reader::loader::load_book_settings_from_store;

pub(super) struct PrefetchJob {
    pub(super) gen_id: u64,
    pub(super) archive: Arc<MangaArchive>,
    pub(super) page_idx: usize,
    pub(super) is_current: bool,
    pub(super) target_box: Option<(u32, u32)>,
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
pub(super) struct PrefetchQueue {
    state: Arc<(std::sync::Mutex<PrefetchQueueState>, std::sync::Condvar)>,
}

impl PrefetchQueue {
    pub(super) fn new() -> Self {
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
    pub(super) fn replace_jobs(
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
    pub(super) fn clear_for_generation(&self, new_gen_id: u64) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        state.gen_id = new_gen_id;
        state.active_targets.clear();
        state.current.clear();
        state.prefetch.clear();
        self.state.1.notify_all();
    }

    /// 新しい本を開き始める間、旧本の待機中先読みジョブだけを破棄して帯域・メモリ競合を抑える。
    pub(super) fn clear_pending_only(&self) -> Vec<usize> {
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
    pub(super) fn close(&self) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        state.closed = true;
        state.active_targets.clear();
        state.current.clear();
        state.prefetch.clear();
        self.state.1.notify_all();
    }

    /// 全ワーカースレッドにスレッドローカル `Resizer` 内部バッファの解放を要求する。
    pub(super) fn request_resizer_reset(&self) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.resizer_epoch = guard.resizer_epoch.wrapping_add(1);
        self.state.1.notify_all();
    }

    #[cfg(test)]
    pub(super) fn pop(&self) -> Option<PrefetchJob> {
        let mut seen = 0u64;
        self.pop_with_reset(&mut seen, || {})
    }

    pub(super) fn pop_with_reset(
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

    pub(super) fn finish_job(&self, gen_id: u64, page_idx: usize) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.in_flight.remove(&(gen_id, page_idx));
    }

    pub(super) fn is_in_flight(&self, gen_id: u64, page_idx: usize) -> bool {
        let guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.in_flight.contains(&(gen_id, page_idx))
    }

    pub(super) fn is_gen_current(&self, gen_id: u64) -> bool {
        let guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.gen_id == gen_id
    }

    pub(super) fn is_job_relevant(&self, gen_id: u64, page_idx: usize) -> bool {
        let guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.gen_id == gen_id && guard.active_targets.contains(&page_idx)
    }
}

/// パニック時を含め `PrefetchQueue::in_flight` を確実に解除する RAII ガード
pub(super) struct PrefetchJobGuard<'a> {
    pub(super) queue: &'a PrefetchQueue,
    pub(super) gen_id: u64,
    pub(super) page_idx: usize,
}

impl Drop for PrefetchJobGuard<'_> {
    fn drop(&mut self) {
        self.queue.finish_job(self.gen_id, self.page_idx);
    }
}

pub(super) enum PageLoadOutcome {
    Loaded(VisualFrame, Option<ImageDimension>, Option<(u32, u32)>, bool),
    Failed(String),
    Skipped,
}

pub(super) struct OpenBookJob {
    pub(super) req_id: u64,
    pub(super) path: PathBuf,
    pub(super) cache_dir: PathBuf,
    pub(super) default_view_mode: ViewMode,
    pub(super) auto_left_second: bool,
    pub(super) target_box: Option<(u32, u32)>,
    pub(super) enqueued_at: Instant,
}

type OpenBookPayload = (
    Arc<MangaArchive>,
    Option<manga_core::store::BookSettings>,
    Option<(VisualFrame, ImageDimension, Option<(u32, u32)>, bool)>,
);

pub(super) struct OpenBookOutcome {
    pub(super) req_id: u64,
    pub(super) path: PathBuf,
    pub(super) default_view_mode: ViewMode,
    pub(super) auto_left_second: bool,
    pub(super) result: Result<OpenBookPayload, manga_core::CoreError>,
}

pub(super) struct OpenBookQueueState {
    pub(super) pending: Option<OpenBookJob>,
    pub(super) in_flight_path: Option<PathBuf>,
    pub(super) resizer_epoch: u64,
    pub(super) closed: bool,
}

/// 書籍オープン要求を専用単一スレッドで直列実行し、常に最新 1 件だけを保持する latest-wins キュー。
/// 高速切替時の `MangaArchive::open` 多重並列による HDD スラッシングを防ぐ。
pub(super) struct OpenBookQueue {
    pub(super) state: Arc<(std::sync::Mutex<OpenBookQueueState>, std::sync::Condvar)>,
    #[cfg(test)]
    pub(super) worker: Option<std::thread::JoinHandle<()>>,
}

#[inline]
pub(super) fn effective_latest_target_path(
    queue_latest: Option<PathBuf>,
    opening_path: Option<&Path>,
) -> Option<PathBuf> {
    queue_latest.or_else(|| opening_path.map(Path::to_path_buf))
}

#[inline]
pub(super) fn should_suppress_duplicate_open(
    is_opening_book: bool,
    latest_target_path: Option<&Path>,
    requested_path: &Path,
) -> bool {
    is_opening_book && latest_target_path == Some(requested_path)
}

type OpenStepsOutcome<A, S, F, E> = Option<Result<(A, S, Option<F>), E>>;

/// 各境界で `open_req_bg != req_id` を検査し、陳腐化時は後続処理をスキップして即破棄する。
pub(super) fn execute_open_steps<A, S, D, F, E>(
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

pub(super) fn run_open_book_job(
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
    pub(super) fn spawn(open_req_bg: Arc<AtomicU64>, tx: flume::Sender<OpenBookOutcome>) -> Self {
        Self::spawn_with_executor(move |job, queue_wait_ms| {
            run_open_book_job(job, queue_wait_ms, &open_req_bg, &tx);
        })
    }

    pub(super) fn spawn_with_executor(mut executor: impl FnMut(OpenBookJob, f64) + Send + 'static) -> Self {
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

    pub(super) fn pop_from(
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

    pub(super) fn finish_in(state: &(std::sync::Mutex<OpenBookQueueState>, std::sync::Condvar)) {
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
    pub(super) fn enqueue(&self, job: OpenBookJob) {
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
    pub(super) fn latest_target_path(&self) -> Option<PathBuf> {
        let guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .pending
            .as_ref()
            .map(|j| j.path.clone())
            .or_else(|| guard.in_flight_path.clone())
    }

    /// 未着手の待機中オープン要求のみ破棄する（本を閉じて本棚へ戻る際に使用）。
    pub(super) fn clear_pending(&self) {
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
    pub(super) fn request_resizer_reset(&self) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.resizer_epoch = guard.resizer_epoch.wrapping_add(1);
        self.state.1.notify_all();
    }

    /// キューを閉じて待機ジョブを解放し、ワーカースレッドを終了させる（非ブロッキング）。
    pub(super) fn close(&self) {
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
    pub(super) fn take_worker(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.worker.take()
    }
}

impl Drop for OpenBookQueue {
    fn drop(&mut self) {
        self.close();
    }
}

pub(super) type PageLoadResult = (u64, usize, PageLoadOutcome);
