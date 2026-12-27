use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use manga_core::{MangaArchive, UgoiraFrame, UgoiraMetadata};

use crate::image_util::{
    compute_downscale_target, decode_bytes_to_rgba8_fitted, probe_image_dimensions, VisualFrame,
};
use crate::media::gpu_ring::{resolve_media_target_box, Rgba8FrameUploader};
use crate::ui::image_cache::TextureGcQueue;

const MAX_UGOIRA_FRAMES: usize = 2_000;
/// CPU 側 2 モード切替閾値およびストリーミング先読みバイト上限（96 MiB、`animated_player.rs` と統一）。
const UGOIRA_CACHE_MAX_BYTES: u64 = 96 * 1024 * 1024;
/// 未キャッシュのソリッド 7z で縮小フォールバック安全弁が発動する際の総予算上限（256 MiB）。
const UGOIRA_SOLID_FALLBACK_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// ストリーミングモード時の先読み最大フレーム数。
const UGOIRA_STREAM_LOOKAHEAD: usize = 12;
/// 動画プレイヤー（`wmf_player.rs`）と揃えた GPU 共有リングバッファは `media::gpu_ring::Rgba8FrameUploader` を利用する。
/// CPU フォールバック経路および `target_box` 未指定時の安全解像度上限（長辺）。
/// GPU 共有リング経路では動画（`wmf_player.rs`）と同様に物理表示サイズをそのまま利用する。
const UGOIRA_DOWNSCALE_SIDE: u32 = 1920;

/// うごイラプレイヤーから UI へ通知されるイベント
pub enum UgoiraEvent {
    Frame {
        generation: u64,
        index: usize,
        image: VisualFrame,
        decoded_count: usize,
        is_complete: bool,
        is_buffering: bool,
    },
    Status {
        generation: u64,
        decoded_count: usize,
        is_complete: bool,
        is_buffering: bool,
    },
    Error {
        generation: u64,
        message: String,
    },
}

/// CPU 側の保持・再生計画
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UgoiraPlaybackPlan {
    /// 全フレームを CPU RGBA8 へ保持し、2 周目以降はゼロデコードで GPU リングへ転送する
    FullCpuCache {
        effective_box: Option<(u32, u32)>,
    },
    /// ZIP や非ソリッド 7z の長尺・高解像度向け。先読みウィンドウのみ CPU 保持して循環再生する
    Streaming {
        effective_box: Option<(u32, u32)>,
        lookahead: usize,
    },
}

/// 第 1 フレーム寸法・ユニークフレーム数・ソリッド 7z 有無・GPU 利用可否から最適な再生モードを選択する。
fn choose_playback_plan(
    first_w: u32,
    first_h: u32,
    unique_pages: u64,
    target_box: Option<(u32, u32)>,
    has_gpu: bool,
    has_solid_blocks: bool,
    budget_bytes: u64,
) -> UgoiraPlaybackPlan {
    let base_box = resolve_media_target_box(target_box, has_gpu, UGOIRA_DOWNSCALE_SIDE);
    let (est_w, est_h) =
        compute_downscale_target(first_w, first_h, base_box.0, base_box.1).unwrap_or((first_w, first_h));
    let frame_bytes = (est_w.max(1) as u64)
        .saturating_mul(est_h.max(1) as u64)
        .saturating_mul(4);
    let est_total = frame_bytes.saturating_mul(unique_pages.max(1));

    if est_total <= budget_bytes {
        return UgoiraPlaybackPlan::FullCpuCache {
            effective_box: Some(base_box),
        };
    }

    // 未キャッシュのソリッド圧縮 7z は毎ループの再シーク・再解凍が高コストなため、縮小フォールバック安全弁で全枚キャッシュする
    if has_solid_blocks {
        let fallback_budget = budget_bytes.max(UGOIRA_SOLID_FALLBACK_MAX_BYTES);
        if est_total <= fallback_budget {
            return UgoiraPlaybackPlan::FullCpuCache {
                effective_box: Some(base_box),
            };
        }
        let scale = (fallback_budget as f64 / est_total as f64).sqrt();
        let budget_w = ((est_w as f64) * scale)
            .floor()
            .max(1.0)
            .min(base_box.0 as f64) as u32;
        let budget_h = ((est_h as f64) * scale)
            .floor()
            .max(1.0)
            .min(base_box.1 as f64) as u32;
        return UgoiraPlaybackPlan::FullCpuCache {
            effective_box: Some((budget_w, budget_h)),
        };
    }

    let lookahead = ((budget_bytes / frame_bytes.max(1)).max(2) as usize).min(UGOIRA_STREAM_LOOKAHEAD);
    UgoiraPlaybackPlan::Streaming {
        effective_box: Some(base_box),
        lookahead,
    }
}

struct DecodedRgbaFrame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl DecodedRgbaFrame {
    #[inline]
    fn byte_len(&self) -> u64 {
        (self.width as u64)
            .saturating_mul(self.height as u64)
            .saturating_mul(4)
    }
}

struct ControlState {
    cancelled: bool,
    paused: bool,
}

struct PlayerControl {
    cancelled: AtomicBool,
    paused: AtomicBool,
    state: Mutex<ControlState>,
    wake_cv: Condvar,
}

impl PlayerControl {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            state: Mutex::new(ControlState {
                cancelled: false,
                paused: false,
            }),
            wake_cv: Condvar::new(),
        }
    }

    #[inline]
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    #[inline]
    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(mut state) = self.state.lock() {
            state.cancelled = true;
            self.wake_cv.notify_all();
        }
    }

    fn set_paused(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::AcqRel) != paused {
            if let Ok(mut state) = self.state.lock() {
                state.paused = paused;
                if !paused {
                    self.wake_cv.notify_all();
                }
            }
        }
    }

    fn wait_interruptible(&self, duration: Duration) -> bool {
        if self.is_cancelled() {
            return false;
        }
        if duration.is_zero() {
            return true;
        }
        let Ok(guard) = self.state.lock() else {
            return !self.is_cancelled();
        };
        let (guard, _) = self
            .wake_cv
            .wait_timeout_while(guard, duration, |s| !s.cancelled)
            .unwrap_or_else(|e| e.into_inner());
        !guard.cancelled
    }

    fn wait_while_paused(&self) -> bool {
        if !self.is_paused() {
            return !self.is_cancelled();
        }
        let Ok(guard) = self.state.lock() else {
            return !self.is_cancelled();
        };
        let guard = self
            .wake_cv
            .wait_while(guard, |s| s.paused && !s.cancelled)
            .unwrap_or_else(|e| e.into_inner());
        !guard.cancelled
    }
}

struct FrameUploader(Rgba8FrameUploader);

impl FrameUploader {
    fn new() -> Self {
        Self(Rgba8FrameUploader::new())
    }

    #[inline]
    fn has_gpu(&self) -> bool {
        self.0.has_gpu()
    }

    fn upload(&mut self, frame: &DecodedRgbaFrame, control: &PlayerControl) -> Option<VisualFrame> {
        if control.is_cancelled() {
            return None;
        }
        self.0
            .upload(frame.width, frame.height, &frame.rgba, |d| {
                control.wait_interruptible(d)
            })
    }
}

struct FullCacheState {
    pages: HashMap<usize, Arc<DecodedRgbaFrame>>,
    decoded_unique: usize,
    error: Option<String>,
    workers_done: bool,
}

struct StreamWindowState {
    head_idx: usize,
    pages: HashMap<usize, Arc<DecodedRgbaFrame>>,
    in_flight: HashSet<usize>,
    total_bytes: u64,
    error: Option<String>,
}

impl StreamWindowState {
    fn evict_outside_window(&mut self, lookahead: usize, frames: &[UgoiraFrame]) {
        if frames.is_empty() {
            self.pages.clear();
            self.total_bytes = 0;
            return;
        }
        let span = lookahead.min(frames.len());
        let mut keep: HashSet<usize> = HashSet::with_capacity(span);
        for off in 0..span {
            let idx = (self.head_idx + off) % frames.len();
            keep.insert(frames[idx].page_index);
        }
        let mut evicted_bytes = 0u64;
        self.pages.retain(|page_idx, frame| {
            if keep.contains(page_idx) {
                true
            } else {
                evicted_bytes = evicted_bytes.saturating_add(frame.byte_len());
                false
            }
        });
        self.total_bytes = self.total_bytes.saturating_sub(evicted_bytes);
    }

    fn next_page_to_decode(
        &mut self,
        lookahead: usize,
        frames: &[UgoiraFrame],
        budget_bytes: u64,
    ) -> Option<usize> {
        let len = frames.len();
        if len == 0 {
            return None;
        }
        let span = lookahead.min(len);
        for off in 0..span {
            let idx = (self.head_idx + off) % len;
            let page_idx = frames[idx].page_index;
            if self.pages.contains_key(&page_idx) || self.in_flight.contains(&page_idx) {
                continue;
            }
            // 先頭フレーム（必須の 1 枚）だけは予算チェックをバイパスしてデッドロックを防ぐ
            if off > 0 && self.total_bytes >= budget_bytes {
                return None;
            }
            self.in_flight.insert(page_idx);
            return Some(page_idx);
        }
        None
    }
}

fn pace_wait(control: &PlayerControl, last_present: Option<Instant>, prev_delay: Duration) -> bool {
    if !control.wait_while_paused() {
        return false;
    }
    if let Some(last) = last_present {
        let elapsed = last.elapsed();
        if elapsed < prev_delay && !control.wait_interruptible(prev_delay - elapsed) {
            return false;
        }
    }
    control.wait_while_paused()
}

struct PlaybackContext<'a> {
    generation: u64,
    archive: Arc<MangaArchive>,
    frames: &'a [UgoiraFrame],
    delays: &'a [Duration],
    first_frame: Arc<DecodedRgbaFrame>,
    effective_box: Option<(u32, u32)>,
    control: &'a Arc<PlayerControl>,
    tx: &'a flume::Sender<UgoiraEvent>,
}

fn run_full_cache_mode(
    ctx: PlaybackContext<'_>,
    unique_order: Vec<usize>,
    uploader: &mut FrameUploader,
) {
    let PlaybackContext {
        generation,
        archive,
        frames,
        delays,
        first_frame,
        effective_box,
        control,
        tx,
    } = ctx;
    let total_unique = unique_order.len();
    let total_frames = frames.len();
    let first_page_idx = frames[0].page_index;

    let mut initial_pages = HashMap::with_capacity(total_unique);
    initial_pages.insert(first_page_idx, first_frame.clone());

    let shared = Arc::new((
        Mutex::new(FullCacheState {
            pages: initial_pages,
            decoded_unique: 1,
            error: None,
            workers_done: total_unique <= 1,
        }),
        Condvar::new(),
    ));

    if let Some(vf) = uploader.upload(&first_frame, control) {
        if tx
            .send(UgoiraEvent::Frame {
                generation,
                index: 0,
                image: vf,
                decoded_count: 1,
                is_complete: total_unique <= 1,
                is_buffering: false,
            })
            .is_err()
        {
            return;
        }
    }
    if total_frames <= 1 {
        return;
    }

    let remaining_pages: Vec<usize> = unique_order.into_iter().skip(1).collect();
    let worker_count = if remaining_pages.is_empty() {
        0
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 6))
            .unwrap_or(4)
            .min(remaining_pages.len())
    };
    let next_cursor = std::sync::atomic::AtomicUsize::new(0);
    let active_workers = std::sync::atomic::AtomicUsize::new(worker_count);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let archive_ref = &archive;
            let remaining_ref = &remaining_pages;
            let cursor_ref = &next_cursor;
            let active_ref = &active_workers;
            let shared_ref = &shared;
            let control_ref = control;

            scope.spawn(move || {
                loop {
                    if !control_ref.wait_while_paused() {
                        break;
                    }
                    let pos = cursor_ref.fetch_add(1, Ordering::Relaxed);
                    let Some(&page_idx) = remaining_ref.get(pos) else {
                        break;
                    };
                    let bytes = match archive_ref.extract_page_bytes(page_idx) {
                        Ok(b) => b,
                        Err(e) => {
                            let (lock, cv) = shared_ref.as_ref();
                            if let Ok(mut st) = lock.lock() {
                                if st.error.is_none() {
                                    st.error = Some(format!("うごイラ抽出エラー: {e}"));
                                }
                            }
                            cv.notify_all();
                            break;
                        }
                    };
                    if control_ref.is_cancelled() {
                        break;
                    }
                    let decoded = match decode_bytes_to_rgba8_fitted(&bytes, effective_box) {
                        Ok((w, h, rgba)) => Arc::new(DecodedRgbaFrame {
                            width: w,
                            height: h,
                            rgba,
                        }),
                        Err(e) => {
                            let (lock, cv) = shared_ref.as_ref();
                            if let Ok(mut st) = lock.lock() {
                                if st.error.is_none() {
                                    st.error = Some(format!("うごイラデコードエラー: {e}"));
                                }
                            }
                            cv.notify_all();
                            break;
                        }
                    };
                    let (lock, cv) = shared_ref.as_ref();
                    if let Ok(mut st) = lock.lock() {
                        if st.pages.insert(page_idx, decoded).is_none() {
                            st.decoded_unique += 1;
                        }
                    }
                    cv.notify_all();
                }

                if active_ref.fetch_sub(1, Ordering::AcqRel) == 1 {
                    let (lock, cv) = shared_ref.as_ref();
                    if let Ok(mut st) = lock.lock() {
                        st.workers_done = true;
                    }
                    cv.notify_all();
                }
            });
        }

        // 再生ループ（バックグラウンド駆動・2 周目以降はゼロデコードで GPU 6 スロットへ転送）
        let mut last_present = Some(Instant::now());
        let mut prev_delay = delays[0];
        let mut idx = 1usize % total_frames;
        let mut was_buffering = false;

        loop {
            if control.is_cancelled() {
                break;
            }
            let page_idx = frames[idx].page_index;

            let (frame_opt, decoded_unique, is_complete, err_to_report) = {
                let (lock, cv) = shared.as_ref();
                let Ok(mut st) = lock.lock() else {
                    break;
                };
                loop {
                    if control.is_cancelled() {
                        return;
                    }
                    if let Some(err) = st.error.take() {
                        break (None, st.decoded_unique, st.workers_done, Some(err));
                    }
                    if let Some(f) = st.pages.get(&page_idx).cloned() {
                        break (Some(f), st.decoded_unique, st.workers_done, None);
                    }
                    if st.workers_done {
                        break (None, st.decoded_unique, true, None);
                    }
                    let cur_decoded = st.decoded_unique;
                    drop(st);
                    if !was_buffering {
                        was_buffering = true;
                        let _ = tx.send(UgoiraEvent::Status {
                            generation,
                            decoded_count: cur_decoded,
                            is_complete: false,
                            is_buffering: true,
                        });
                    }
                    st = match lock.lock() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    if st.pages.contains_key(&page_idx) || st.workers_done || st.error.is_some() {
                        continue;
                    }
                    let (g, _) = cv
                        .wait_timeout(st, Duration::from_millis(50))
                        .unwrap_or_else(|e| e.into_inner());
                    st = g;
                }
            };

            if let Some(err) = err_to_report {
                if !control.is_cancelled() {
                    let _ = tx.send(UgoiraEvent::Error {
                        generation,
                        message: err,
                    });
                }
                break;
            }

            let Some(frame) = frame_opt else {
                // 完了後に欠損があればスキップして次のフレームへ
                if is_complete {
                    idx = (idx + 1) % total_frames;
                    continue;
                }
                break;
            };

            if !pace_wait(control, last_present, prev_delay) {
                break;
            }
            if let Some(vf) = uploader.upload(&frame, control) {
                was_buffering = false;
                if tx
                    .send(UgoiraEvent::Frame {
                        generation,
                        index: idx,
                        image: vf,
                        decoded_count: decoded_unique,
                        is_complete,
                        is_buffering: false,
                    })
                    .is_err()
                {
                    break;
                }
                last_present = Some(Instant::now());
                prev_delay = delays[idx];
            }
            idx = (idx + 1) % total_frames;
        }
        // スコープ終了前に全ワーカーを必ず終了させる
        control.cancel();
    });
}

fn run_streaming_mode(
    ctx: PlaybackContext<'_>,
    lookahead: usize,
    uploader: &mut FrameUploader,
) {
    let PlaybackContext {
        generation,
        archive,
        frames,
        delays,
        first_frame,
        effective_box,
        control,
        tx,
    } = ctx;
    let total_frames = frames.len();
    let first_page_idx = frames[0].page_index;
    let first_bytes = first_frame.byte_len();

    let mut initial_pages = HashMap::with_capacity(lookahead);
    initial_pages.insert(first_page_idx, first_frame.clone());

    let shared = Arc::new((
        Mutex::new(StreamWindowState {
            head_idx: 0,
            pages: initial_pages,
            in_flight: HashSet::new(),
            total_bytes: first_bytes,
            error: None,
        }),
        Condvar::new(),
    ));

    if let Some(vf) = uploader.upload(&first_frame, control) {
        if tx
            .send(UgoiraEvent::Frame {
                generation,
                index: 0,
                image: vf,
                decoded_count: 1,
                is_complete: false,
                is_buffering: false,
            })
            .is_err()
        {
            return;
        }
    }
    if total_frames <= 1 {
        let _ = tx.send(UgoiraEvent::Status {
            generation,
            decoded_count: 1,
            is_complete: true,
            is_buffering: false,
        });
        return;
    }

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 4))
        .unwrap_or(2)
        .min(lookahead.max(1));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let archive_ref = &archive;
            let frames_ref = frames;
            let shared_ref = &shared;
            let control_ref = control;

            scope.spawn(move || loop {
                if !control_ref.wait_while_paused() {
                    break;
                }
                let page_opt = {
                    let (lock, cv) = shared_ref.as_ref();
                    let Ok(mut st) = lock.lock() else {
                        break;
                    };
                    loop {
                        if control_ref.is_cancelled() {
                            return;
                        }
                        if st.error.is_some() {
                            return;
                        }
                        if let Some(p) =
                            st.next_page_to_decode(lookahead, frames_ref, UGOIRA_CACHE_MAX_BYTES)
                        {
                            break Some(p);
                        }
                        if control_ref.is_paused() {
                            break None;
                        }
                        let (g, _) = cv
                            .wait_timeout(st, Duration::from_millis(50))
                            .unwrap_or_else(|e| e.into_inner());
                        st = g;
                    }
                };
                let Some(page_idx) = page_opt else {
                    continue;
                };

                let res = archive_ref
                    .extract_page_bytes(page_idx)
                    .map_err(|e| format!("うごイラ抽出エラー: {e}"))
                    .and_then(|bytes| decode_bytes_to_rgba8_fitted(&bytes, effective_box));

                let (lock, cv) = shared_ref.as_ref();
                if let Ok(mut st) = lock.lock() {
                    st.in_flight.remove(&page_idx);
                    match res {
                        Ok((w, h, rgba)) => {
                            let f = Arc::new(DecodedRgbaFrame {
                                width: w,
                                height: h,
                                rgba,
                            });
                            let added = f.byte_len();
                            if let Some(prev) = st.pages.insert(page_idx, f) {
                                st.total_bytes = st.total_bytes.saturating_sub(prev.byte_len());
                            }
                            st.total_bytes = st.total_bytes.saturating_add(added);
                        }
                        Err(err) => {
                            if st.error.is_none() {
                                st.error = Some(err);
                            }
                        }
                    }
                    cv.notify_all();
                }
            });
        }

        // 再生ループ（ウィンドウ外フレームは即解放して RAM <= 96 MiB / VRAM 固定 6 枠を維持）
        let mut last_present = Some(Instant::now());
        let mut prev_delay = delays[0];
        let mut idx = 1usize % total_frames;
        let mut was_buffering = false;

        loop {
            if control.is_cancelled() {
                break;
            }
            let page_idx = frames[idx].page_index;

            let (frame_opt, buffered_count, err_opt) = {
                let (lock, cv) = shared.as_ref();
                let Ok(mut st) = lock.lock() else {
                    break;
                };
                st.head_idx = idx;
                st.evict_outside_window(lookahead, frames);
                cv.notify_all();

                loop {
                    if control.is_cancelled() {
                        return;
                    }
                    if let Some(err) = st.error.take() {
                        break (None, st.pages.len(), Some(err));
                    }
                    if let Some(f) = st.pages.get(&page_idx).cloned() {
                        break (Some(f), st.pages.len(), None);
                    }
                    let count = st.pages.len();
                    drop(st);
                    if !was_buffering {
                        was_buffering = true;
                        let _ = tx.send(UgoiraEvent::Status {
                            generation,
                            decoded_count: count,
                            is_complete: false,
                            is_buffering: true,
                        });
                    }
                    st = match lock.lock() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    if st.pages.contains_key(&page_idx) || st.error.is_some() {
                        continue;
                    }
                    let (g, _) = cv
                        .wait_timeout(st, Duration::from_millis(50))
                        .unwrap_or_else(|e| e.into_inner());
                    st = g;
                }
            };

            if let Some(err) = err_opt {
                if !control.is_cancelled() {
                    let _ = tx.send(UgoiraEvent::Error {
                        generation,
                        message: err,
                    });
                }
                break;
            }

            let Some(frame) = frame_opt else {
                continue;
            };
            if !pace_wait(control, last_present, prev_delay) {
                break;
            }
            if let Some(vf) = uploader.upload(&frame, control) {
                was_buffering = false;
                if tx
                    .send(UgoiraEvent::Frame {
                        generation,
                        index: idx,
                        image: vf,
                        decoded_count: buffered_count,
                        is_complete: false,
                        is_buffering: false,
                    })
                    .is_err()
                {
                    break;
                }
                last_present = Some(Instant::now());
                prev_delay = delays[idx];
            }

            idx = (idx + 1) % total_frames;
        }
        control.cancel();
    });
}

/// 起動時の解像度計画スナップショット（リサイズ再起動の要否判定に利用）
#[derive(Debug, Clone, Copy)]
struct UgoiraResizeInfo {
    first_dim: (u32, u32),
    initial_base_box: (u32, u32),
    solid_capped: bool,
    has_gpu: bool,
}

/// ウィンドウリサイズでうごイラの出力解像度が実際に大きくなる場合のみ再起動を要求する。
fn should_restart_ugoira_for_resize(
    info: UgoiraResizeInfo,
    cur_target_box: Option<(u32, u32)>,
) -> bool {
    if info.solid_capped {
        return false;
    }
    let cur_base =
        resolve_media_target_box(cur_target_box, info.has_gpu, UGOIRA_DOWNSCALE_SIDE);
    if cur_base.0 <= info.initial_base_box.0 && cur_base.1 <= info.initial_base_box.1 {
        return false;
    }
    let Some((out_w, out_h)) = compute_downscale_target(
        info.first_dim.0,
        info.first_dim.1,
        info.initial_base_box.0,
        info.initial_base_box.1,
    ) else {
        return false;
    };
    let (new_w, new_h) = compute_downscale_target(
        info.first_dim.0,
        info.first_dim.1,
        cur_base.0,
        cur_base.1,
    )
    .unwrap_or(info.first_dim);
    new_w > out_w || new_h > out_h
}

/// バックグラウンドでうごイラを再生し、固定 6 スロットの GPU 共有リング経由でフレームを供給するプレイヤー
pub struct UgoiraPlayer {
    control: Arc<PlayerControl>,
    resize_info: Arc<Mutex<Option<UgoiraResizeInfo>>>,
}

impl UgoiraPlayer {
    pub fn start(
        generation: u64,
        archive: Arc<MangaArchive>,
        meta: UgoiraMetadata,
        target_box: Option<(u32, u32)>,
        tx: flume::Sender<UgoiraEvent>,
    ) -> Self {
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        let resize_info = Arc::new(Mutex::new(None));
        let resize_info_bg = Arc::clone(&resize_info);

        let _ = std::thread::Builder::new()
            .name("ugoira-player".to_string())
            .spawn(move || {
                if meta.frames.is_empty() {
                    if !ctrl_bg.is_cancelled() {
                        let _ = tx.send(UgoiraEvent::Error {
                            generation,
                            message: "うごイラフレームが空です".to_string(),
                        });
                    }
                    return;
                }
                if meta.frames.len() > MAX_UGOIRA_FRAMES {
                    if !ctrl_bg.is_cancelled() {
                        let _ = tx.send(UgoiraEvent::Error {
                            generation,
                            message: format!(
                                "うごイラフレーム数が上限（{}）を超えています: {}",
                                MAX_UGOIRA_FRAMES,
                                meta.frames.len()
                            ),
                        });
                    }
                    return;
                }
                if ctrl_bg.is_cancelled() {
                    return;
                }

                let first_page_idx = meta.frames[0].page_index;
                let first_bytes = match archive.extract_page_bytes(first_page_idx) {
                    Ok(b) => b,
                    Err(e) => {
                        if !ctrl_bg.is_cancelled() {
                            let _ = tx.send(UgoiraEvent::Error {
                                generation,
                                message: format!("うごイラ抽出エラー: {e}"),
                            });
                        }
                        return;
                    }
                };
                if ctrl_bg.is_cancelled() {
                    return;
                }

                let (first_w, first_h) = match probe_image_dimensions(&first_bytes) {
                    Ok(dim) => dim,
                    Err(e) => {
                        if !ctrl_bg.is_cancelled() {
                            let _ = tx.send(UgoiraEvent::Error {
                                generation,
                                message: format!("うごイラデコードエラー: {e}"),
                            });
                        }
                        return;
                    }
                };

                let mut seen = HashSet::with_capacity(meta.frames.len());
                let mut unique_order = Vec::with_capacity(meta.frames.len());
                for f in &meta.frames {
                    if seen.insert(f.page_index) {
                        unique_order.push(f.page_index);
                    }
                }
                let unique_pages = unique_order.len() as u64;
                let needs_solid_fallback =
                    archive.has_solid_blocks() && !archive.are_all_solid_blocks_cached();
                let mut uploader = FrameUploader::new();
                let has_gpu = uploader.has_gpu();
                let initial_base_box =
                    resolve_media_target_box(target_box, has_gpu, UGOIRA_DOWNSCALE_SIDE);
                let plan = choose_playback_plan(
                    first_w,
                    first_h,
                    unique_pages,
                    target_box,
                    has_gpu,
                    needs_solid_fallback,
                    UGOIRA_CACHE_MAX_BYTES,
                );

                let effective_box = match plan {
                    UgoiraPlaybackPlan::FullCpuCache { effective_box } => effective_box,
                    UgoiraPlaybackPlan::Streaming { effective_box, .. } => effective_box,
                };
                let solid_capped = matches!(
                    plan,
                    UgoiraPlaybackPlan::FullCpuCache {
                        effective_box: Some((ew, eh)),
                    } if ew < initial_base_box.0 || eh < initial_base_box.1
                );
                if let Ok(mut guard) = resize_info_bg.lock() {
                    *guard = Some(UgoiraResizeInfo {
                        first_dim: (first_w, first_h),
                        initial_base_box,
                        solid_capped,
                        has_gpu,
                    });
                }

                let first_frame = match decode_bytes_to_rgba8_fitted(&first_bytes, effective_box) {
                    Ok((w, h, rgba)) => Arc::new(DecodedRgbaFrame {
                        width: w,
                        height: h,
                        rgba,
                    }),
                    Err(e) => {
                        if !ctrl_bg.is_cancelled() {
                            let _ = tx.send(UgoiraEvent::Error {
                                generation,
                                message: format!("うごイラデコードエラー: {e}"),
                            });
                        }
                        return;
                    }
                };
                if ctrl_bg.is_cancelled() {
                    return;
                }

                let delays: Vec<Duration> = meta
                    .frames
                    .iter()
                    .map(|f| Duration::from_millis(f.delay.max(10)))
                    .collect();

                let ctx = PlaybackContext {
                    generation,
                    archive,
                    frames: &meta.frames,
                    delays: &delays,
                    first_frame,
                    effective_box,
                    control: &ctrl_bg,
                    tx: &tx,
                };
                match plan {
                    UgoiraPlaybackPlan::FullCpuCache { .. } => {
                        run_full_cache_mode(ctx, unique_order, &mut uploader);
                    }
                    UgoiraPlaybackPlan::Streaming { lookahead, .. } => {
                        run_streaming_mode(ctx, lookahead, &mut uploader);
                    }
                }
            });

        Self {
            control,
            resize_info,
        }
    }

    pub fn needs_resize_restart(&self, cur_target_box: Option<(u32, u32)>) -> bool {
        let Ok(guard) = self.resize_info.lock() else {
            return false;
        };
        guard
            .as_ref()
            .is_some_and(|&info| should_restart_ugoira_for_resize(info, cur_target_box))
    }

    pub fn set_paused(&self, paused: bool) {
        self.control.set_paused(paused);
    }

    pub fn stop(&self) {
        self.control.cancel();
    }
}

impl Drop for UgoiraPlayer {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

/// UI 側で最新 1 フレームのみ保持するうごイラ状態（GPU 共有リングの `is_unique()` を即座に返す）。
pub struct UgoiraPlayerState {
    pub generation: u64,
    total_frames: usize,
    decoded_count: usize,
    pub current_idx: usize,
    pub is_complete: bool,
    pub is_buffering: bool,
    pub error: Option<String>,
    current_frame: Option<VisualFrame>,
    player: Option<UgoiraPlayer>,
}

impl UgoiraPlayerState {
    pub fn new_loading(
        generation: u64,
        archive: Arc<MangaArchive>,
        meta: UgoiraMetadata,
        target_box: Option<(u32, u32)>,
        tx: flume::Sender<UgoiraEvent>,
    ) -> Self {
        let total_frames = meta.frames.len();
        let player = UgoiraPlayer::start(generation, archive, meta, target_box, tx);
        Self {
            generation,
            total_frames,
            decoded_count: 0,
            current_idx: 0,
            is_complete: false,
            is_buffering: false,
            error: None,
            current_frame: None,
            player: Some(player),
        }
    }

    #[cfg(test)]
    fn new_for_test(generation: u64, total_frames: usize) -> Self {
        Self {
            generation,
            total_frames,
            decoded_count: 0,
            current_idx: 0,
            is_complete: false,
            is_buffering: false,
            error: None,
            current_frame: None,
            player: None,
        }
    }

    pub fn total_frames(&self) -> usize {
        self.total_frames
    }

    pub fn decoded_count(&self) -> usize {
        self.decoded_count
    }

    pub fn current_image(&self) -> Option<VisualFrame> {
        self.current_frame.clone()
    }

    pub fn has_stale_gpu_frame(&self) -> bool {
        self.current_frame
            .as_ref()
            .is_some_and(|f| !f.is_valid_for_current_device())
    }

    pub fn needs_resize_restart(&self, cur_target_box: Option<(u32, u32)>) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| p.needs_resize_restart(cur_target_box))
    }

    pub fn set_paused(&self, paused: bool) {
        if let Some(player) = &self.player {
            player.set_paused(paused);
        }
    }

    pub fn apply_frame(
        &mut self,
        index: usize,
        image: VisualFrame,
        decoded_count: usize,
        is_complete: bool,
        is_buffering: bool,
        gc: &TextureGcQueue,
    ) {
        if let Some(prev) = self.current_frame.replace(image) {
            prev.retire(gc);
        }
        self.current_idx = index;
        self.decoded_count = decoded_count;
        self.is_complete = is_complete;
        self.is_buffering = is_buffering;
    }

    pub fn apply_status(&mut self, decoded_count: usize, is_complete: bool, is_buffering: bool) {
        self.decoded_count = decoded_count;
        self.is_complete = is_complete;
        self.is_buffering = is_buffering;
    }

    pub fn stop(&mut self, gc: &TextureGcQueue) {
        if let Some(player) = self.player.take() {
            player.stop();
        }
        if let Some(prev) = self.current_frame.take() {
            prev.retire(gc);
        }
        self.decoded_count = 0;
        self.current_idx = 0;
        self.is_complete = false;
        self.is_buffering = false;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    use manga_core::UgoiraFrame;

    use crate::image_util::{bgra_buffer_to_render_image, VisualFrame};
    use crate::ui::image_cache::TextureGcQueue;

    use super::{
        choose_playback_plan, should_restart_ugoira_for_resize, DecodedRgbaFrame,
        StreamWindowState, UgoiraPlaybackPlan, UgoiraPlayerState, UgoiraResizeInfo,
        UGOIRA_CACHE_MAX_BYTES, UGOIRA_STREAM_LOOKAHEAD,
    };

    fn dummy_frame() -> VisualFrame {
        VisualFrame::CpuImage(bgra_buffer_to_render_image(1, 1, vec![0, 0, 0, 255]).unwrap())
    }

    #[test]
    fn choose_playback_plan_handles_budget_and_solid_fallback() {
        // 予算内（800x800 x 30 = ~73.2 MiB <= 96 MiB）-> FullCpuCache（縮小なし）
        let small = choose_playback_plan(
            800,
            800,
            30,
            Some((1600, 1600)),
            true,
            false,
            UGOIRA_CACHE_MAX_BYTES,
        );
        assert_eq!(
            small,
            UgoiraPlaybackPlan::FullCpuCache {
                effective_box: Some((1600, 1600))
            }
        );

        // GPU 経路では 4K の target_box を 1920 で頭打ちにしない（動画と同一ポリシー）
        let uhd_gpu = choose_playback_plan(
            2400,
            2400,
            3,
            Some((3840, 2160)),
            true,
            false,
            UGOIRA_CACHE_MAX_BYTES,
        );
        assert_eq!(
            uhd_gpu,
            UgoiraPlaybackPlan::FullCpuCache {
                effective_box: Some((3840, 2160))
            }
        );

        // CPU フォールバック経路では 1920 で頭打ちにする（動画と同一ポリシー）
        let uhd_cpu = choose_playback_plan(
            2400,
            2400,
            3,
            Some((3840, 2160)),
            false,
            false,
            UGOIRA_CACHE_MAX_BYTES,
        );
        assert_eq!(
            uhd_cpu,
            UgoiraPlaybackPlan::FullCpuCache {
                effective_box: Some((1920, 1920))
            }
        );

        // 予算超過＋ZIP / 非ソリッド 7z -> Streaming（画質維持・先読み上限あり）
        let stream = choose_playback_plan(
            1000,
            1400,
            100,
            Some((1000, 1400)),
            true,
            false,
            UGOIRA_CACHE_MAX_BYTES,
        );
        assert_eq!(
            stream,
            UgoiraPlaybackPlan::Streaming {
                effective_box: Some((1000, 1400)),
                lookahead: UGOIRA_STREAM_LOOKAHEAD,
            }
        );

        // 予算超過＋未キャッシュのソリッド 7z -> 縮小フォールバック安全弁（256 MiB 上限で FullCpuCache）
        let solid = choose_playback_plan(
            1000,
            1400,
            100,
            Some((1000, 1400)),
            true,
            true,
            UGOIRA_CACHE_MAX_BYTES,
        );
        match solid {
            UgoiraPlaybackPlan::FullCpuCache {
                effective_box: Some((w, h)),
            } => {
                assert!(w < 1000 && h < 1400);
                let est = (w as u64) * (h as u64) * 4 * 100;
                assert!(est <= super::UGOIRA_SOLID_FALLBACK_MAX_BYTES);
                assert!(est > UGOIRA_CACHE_MAX_BYTES);
            }
            other => panic!("expected solid fallback FullCpuCache, got {other:?}"),
        }

        // target_box が縮小していれば同じ原稿でも FullCpuCache に収まる
        let resized = choose_playback_plan(
            2000,
            2800,
            40,
            Some((600, 840)),
            true,
            false,
            UGOIRA_CACHE_MAX_BYTES,
        );
        assert_eq!(
            resized,
            UgoiraPlaybackPlan::FullCpuCache {
                effective_box: Some((600, 840))
            }
        );
    }

    #[test]
    fn should_restart_ugoira_for_resize_only_when_output_grows() {
        let info = UgoiraResizeInfo {
            first_dim: (2400, 2400),
            initial_base_box: (1024, 684),
            solid_capped: false,
            has_gpu: true,
        };
        // 拡大時は出力解像度が上がるため再起動する
        assert!(should_restart_ugoira_for_resize(info, Some((2560, 1440))));
        // 縮小・同一サイズは再起動しない
        assert!(!should_restart_ugoira_for_resize(info, Some((1024, 684))));
        assert!(!should_restart_ugoira_for_resize(info, Some((800, 600))));

        // 元解像度から縮小されていなかった場合は拡大しても再起動しない
        let unscaled = UgoiraResizeInfo {
            first_dim: (800, 800),
            initial_base_box: (1024, 1024),
            solid_capped: false,
            has_gpu: true,
        };
        assert!(!should_restart_ugoira_for_resize(unscaled, Some((3840, 2160))));

        // ソリッド 7z の 256 MiB 上限で頭打ちになっている場合は再起動しない
        let capped = UgoiraResizeInfo {
            first_dim: (2400, 2400),
            initial_base_box: (1920, 1080),
            solid_capped: true,
            has_gpu: true,
        };
        assert!(!should_restart_ugoira_for_resize(capped, Some((3840, 2160))));

        // CPU フォールバック経路では 1920 超への拡大でも再起動しない
        let cpu_at_cap = UgoiraResizeInfo {
            first_dim: (2400, 2400),
            initial_base_box: (1920, 1920),
            solid_capped: false,
            has_gpu: false,
        };
        assert!(!should_restart_ugoira_for_resize(cpu_at_cap, Some((3840, 2160))));
    }

    #[test]
    fn stream_window_evicts_past_frames_and_respects_budget() {
        let frames: Vec<UgoiraFrame> = (0..5)
            .map(|i| UgoiraFrame {
                file: format!("{i:04}.jpg"),
                page_index: i,
                delay: 50,
            })
            .collect();
        let make_frame = || {
            Arc::new(DecodedRgbaFrame {
                width: 4,
                height: 4,
                rgba: vec![0u8; 4 * 4 * 4], // 64 bytes
            })
        };
        let mut st = StreamWindowState {
            head_idx: 0,
            pages: HashMap::new(),
            in_flight: HashSet::new(),
            total_bytes: 0,
            error: None,
        };
        st.pages.insert(0, make_frame());
        st.pages.insert(1, make_frame());
        st.total_bytes = 128;

        // 予算 128 bytes なので先読みは止まる
        assert_eq!(st.next_page_to_decode(3, &frames, 128), None);

        // head_idx が 2 に進むと 0, 1 が即座に解放され bytes が 0 に戻る
        st.head_idx = 2;
        st.evict_outside_window(3, &frames);
        assert!(st.pages.is_empty());
        assert_eq!(st.total_bytes, 0);

        // head_idx 自身の必須フレームが先頭で取得される
        assert_eq!(st.next_page_to_decode(3, &frames, 64), Some(2));
    }

    #[test]
    fn state_keeps_only_latest_frame_and_retires_previous_to_gc() {
        let gc = TextureGcQueue::new();
        let mut st = UgoiraPlayerState::new_for_test(1, 3);

        st.apply_frame(0, dummy_frame(), 1, false, false, &gc);
        assert!(st.current_image().is_some());
        assert_eq!(gc.pending_len(), 0);

        st.apply_frame(1, dummy_frame(), 2, false, false, &gc);
        assert_eq!(st.current_idx, 1);
        assert_eq!(gc.pending_len(), 1);

        st.stop(&gc);
        assert_eq!(gc.pending_len(), 2);
        assert!(st.current_image().is_none());
    }

    #[test]
    fn streaming_mode_loops_over_zip_frames_using_cpu_or_gpu_uploader() {
        use std::io::Write;
        use std::time::{Duration, Instant};

        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("ugoira_stream.zip");
        let mut png_bytes_list = Vec::new();
        for color in [[255u8, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]] {
            let mut png = Vec::new();
            image::RgbImage::from_pixel(8, 8, image::Rgb(color))
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            png_bytes_list.push(png);
        }
        let json = br#"{"frames":[{"file":"0000.png","delay":15},{"file":"0001.png","delay":15},{"file":"0002.png","delay":15},{"file":"0003.png","delay":15}]}"#;
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (i, png) in png_bytes_list.iter().enumerate() {
                zw.start_file(format!("{i:04}.png"), opts).unwrap();
                zw.write_all(png).unwrap();
            }
            zw.start_file("animation.json", opts).unwrap();
            zw.write_all(json).unwrap();
            zw.finish().unwrap();
        }

        let archive = Arc::new(manga_core::MangaArchive::open(&zip_path).unwrap());
        assert!(!archive.has_solid_blocks());
        let meta = archive.ugoira_metadata().unwrap().clone();
        let delays: Vec<Duration> = meta
            .frames
            .iter()
            .map(|f| Duration::from_millis(f.delay.max(10)))
            .collect();
        let first_bytes = archive.extract_page_bytes(meta.frames[0].page_index).unwrap();
        let (w, h, rgba) =
            crate::image_util::decode_bytes_to_rgba8_fitted(&first_bytes, Some((8, 8))).unwrap();
        let first_frame = Arc::new(DecodedRgbaFrame {
            width: w,
            height: h,
            rgba,
        });
        let (tx, rx) = flume::unbounded();
        let control = Arc::new(super::PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        let handle = std::thread::spawn(move || {
            let mut uploader = super::FrameUploader::new();
            super::run_streaming_mode(
                super::PlaybackContext {
                    generation: 7,
                    archive,
                    frames: &meta.frames,
                    delays: &delays,
                    first_frame,
                    effective_box: Some((8, 8)),
                    control: &ctrl_bg,
                    tx: &tx,
                },
                2,
                &mut uploader,
            );
        });

        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while received.len() < 7 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(super::UgoiraEvent::Frame {
                    generation,
                    index,
                    image,
                    ..
                }) => {
                    assert_eq!(generation, 7);
                    assert_eq!(image.dimensions(), Some((8, 8)));
                    received.push(index);
                    // GPU 共有リングスロットの is_unique() を即座に戻すためドロップする
                    drop(image);
                }
                Ok(super::UgoiraEvent::Error { message, .. }) => {
                    panic!("unexpected streaming error: {message}");
                }
                Ok(super::UgoiraEvent::Status { .. }) | Err(_) => {}
            }
        }
        control.cancel();
        handle.join().unwrap();
        assert!(
            received.len() >= 7,
            "ストリーミングモードで 2 周目以降も再生すべき: received={received:?}"
        );
        assert_eq!(&received[..4], &[0, 1, 2, 3]);
    }
}
