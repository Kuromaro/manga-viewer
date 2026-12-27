use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{Frame, ImageBuffer, Rgba};
use manga_core::{decode_animated_frames_streaming, MangaArchive};
use smallvec::SmallVec;

use crate::image_util::{compute_downscale_target, unpack_target_box, VisualFrame};
use crate::ui::image_cache::TextureGcQueue;

const MAX_ANIMATED_FRAMES: usize = 2_000;
/// キャッシュ済みフレームの推定バイト予算上限（96 MiB）。超過時は自動でストリーミング再生へ切り替える。
const ANIMATED_CACHE_MAX_BYTES: u64 = 96 * 1024 * 1024;
/// キャッシュ済み GPU フレーム数上限（Windows NT 共有ハンドル / IDXGIKeyedMutex の枯渇防止）。
/// 超過分は `CpuBgra` キャッシュへフォールバックし、バイト予算超過時はストリーミングへ移行する。
const MAX_CACHED_GPU_FRAMES: usize = 128;
const ANIMATED_MAX_SIDE: u32 = 1920;
const MIN_FRAME_DELAY_MS: u64 = 16;
const DEFAULT_ZERO_DELAY_MS: u64 = 100;
const MAX_FRAME_DELAY_MS: u64 = 60_000;

/// フレーム表示遅延時間（ミリ秒）を安全な再生範囲へ正規化する。
/// 0ms 指定はブラウザ互換の 100ms として扱い、ビジーループを防ぐ。
pub fn normalize_frame_delay(delay_ms: u64) -> Duration {
    let clamped = if delay_ms == 0 {
        DEFAULT_ZERO_DELAY_MS
    } else {
        delay_ms.clamp(MIN_FRAME_DELAY_MS, MAX_FRAME_DELAY_MS)
    };
    Duration::from_millis(clamped)
}

/// アニメーション画像プレイヤーから UI スレッドへ通知されるイベント
pub enum AnimatedFrameEvent {
    Frame {
        generation: u64,
        image: VisualFrame,
    },
    Error {
        generation: u64,
        message: String,
    },
}

struct ControlState {
    cancelled: bool,
    paused: bool,
}

struct PlayerControl {
    cancelled: AtomicBool,
    state: Mutex<ControlState>,
    wake_cv: Condvar,
}

impl PlayerControl {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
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

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(mut state) = self.state.lock() {
            state.cancelled = true;
            self.wake_cv.notify_all();
        }
    }

    fn set_paused(&self, paused: bool) {
        if let Ok(mut state) = self.state.lock() {
            if state.paused != paused {
                state.paused = paused;
                if !paused {
                    self.wake_cv.notify_all();
                }
            }
        }
    }

    /// キャンセルで即座に起床できる待機。キャンセル済みなら `false` を返す。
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

    /// 最小化などで一時停止中の間ブロックする。解除・キャンセルの双方で即座に起床する。
    fn wait_while_paused(&self) -> bool {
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

/// アーカイブ内アニメーション GIF / WebP の自動ループ再生プレイヤー
pub struct AnimatedImagePlayer {
    control: Arc<PlayerControl>,
}

impl AnimatedImagePlayer {
    pub fn start(
        generation: u64,
        archive: Arc<MangaArchive>,
        page_index: usize,
        target_box: Arc<AtomicU64>,
        gc: TextureGcQueue,
        tx: flume::Sender<AnimatedFrameEvent>,
    ) -> Self {
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);

        std::thread::Builder::new()
            .name("animated-image".to_string())
            .spawn(move || {
                run_player_loop(generation, archive, page_index, target_box, ctrl_bg, gc, tx);
            })
            .expect("animated-image ワーカースレッドの起動に失敗しました");

        Self { control }
    }

    pub fn set_paused(&self, paused: bool) {
        self.control.set_paused(paused);
    }

    pub fn stop(&self) {
        self.control.cancel();
    }
}

impl Drop for AnimatedImagePlayer {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

#[derive(Clone)]
enum CachedFrame {
    #[cfg(windows)]
    Gpu(VisualFrame),
    CpuBgra {
        width: u32,
        height: u32,
        bgra: Arc<[u8]>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameCacheMode {
    None,
    GpuOrCpu,
    CpuOnly,
}

fn select_frame_cache_mode(
    fits_budget: bool,
    cached_gpu_frames: usize,
    max_cached_gpu_frames: usize,
) -> FrameCacheMode {
    if !fits_budget {
        FrameCacheMode::None
    } else if cached_gpu_frames < max_cached_gpu_frames {
        FrameCacheMode::GpuOrCpu
    } else {
        FrameCacheMode::CpuOnly
    }
}

impl CachedFrame {
    fn is_gpu(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Gpu(_) => true,
            Self::CpuBgra { .. } => false,
        }
    }

    fn is_valid_for_current_device(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Gpu(frame) => frame.is_valid_for_current_device(),
            Self::CpuBgra { .. } => true,
        }
    }

    fn estimated_bytes(&self) -> u64 {
        match self {
            #[cfg(windows)]
            Self::Gpu(frame) => frame.estimated_bytes(),
            Self::CpuBgra { bgra, .. } => bgra.len() as u64,
        }
    }

    fn to_visual_frame(&self) -> Option<VisualFrame> {
        match self {
            #[cfg(windows)]
            Self::Gpu(frame) => Some(frame.clone()),
            Self::CpuBgra {
                width,
                height,
                bgra,
            } => {
                let buf: ImageBuffer<Rgba<u8>, Vec<u8>> =
                    ImageBuffer::from_raw(*width, *height, bgra.as_ref().to_vec())?;
                Some(VisualFrame::CpuImage(Arc::new(gpui::RenderImage::new(
                    SmallVec::from_elem(Frame::new(buf), 1),
                ))))
            }
        }
    }

    fn retire(self, gc: &TextureGcQueue) {
        #[cfg(windows)]
        if let Self::Gpu(frame) = self {
            frame.retire(gc);
        }
        #[cfg(not(windows))]
        let _ = gc;
    }
}

fn retire_cached_frames(frames: Vec<(CachedFrame, Duration)>, gc: &TextureGcQueue) {
    for (frame, _) in frames {
        frame.retire(gc);
    }
}

fn compute_effective_target_box(packed_target: u64) -> (u32, u32) {
    match unpack_target_box(packed_target) {
        Some((w, h)) => (w.min(ANIMATED_MAX_SIDE), h.min(ANIMATED_MAX_SIDE)),
        None => (ANIMATED_MAX_SIDE, ANIMATED_MAX_SIDE),
    }
}

fn resize_rgba_bilinear(
    src_w: u32,
    src_h: u32,
    src_rgba: &[u8],
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|p| p.checked_mul(4))?;
    if src_rgba.len() != expected {
        return None;
    }
    let src_img = ImageRef::new(src_w, src_h, src_rgba, PixelType::U8x4).ok()?;
    let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    thread_local! {
        static ANIM_RESIZER: std::cell::RefCell<Resizer> =
            std::cell::RefCell::new(Resizer::new());
    }
    ANIM_RESIZER
        .with(|cell| cell.borrow_mut().resize(&src_img, &mut dst_img, &options))
        .ok()?;
    Some(dst_img.into_vec())
}

fn rgba_to_bgra_vec(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = rgba.to_vec();
    let (pixels, _) = bgra.as_chunks_mut::<4>();
    for pixel in pixels {
        pixel.swap(0, 2);
    }
    bgra
}

fn build_frame_from_rgba(
    src_w: u32,
    src_h: u32,
    src_rgba: &[u8],
    max_box: (u32, u32),
    cache_mode: FrameCacheMode,
) -> Option<(VisualFrame, Option<CachedFrame>)> {
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|p| p.checked_mul(4))?;
    if src_w == 0 || src_h == 0 || src_rgba.len() != expected {
        return None;
    }

    let resized;
    let (w, h, rgba_slice): (u32, u32, &[u8]) =
        if let Some((dst_w, dst_h)) = compute_downscale_target(src_w, src_h, max_box.0, max_box.1) {
            if let Some(buf) = resize_rgba_bilinear(src_w, src_h, src_rgba, dst_w, dst_h) {
                resized = buf;
                (dst_w, dst_h, &resized)
            } else {
                (src_w, src_h, src_rgba)
            }
        } else {
            (src_w, src_h, src_rgba)
        };

    #[cfg(windows)]
    {
        if cache_mode != FrameCacheMode::CpuOnly {
            if let Some(gpu) = crate::media::gpu_context::GpuMediaContext::get_or_init() {
                if let Ok(handle) = gpu.upload_rgba8_shared(w, h, rgba_slice) {
                    let visual = VisualFrame::GpuSurface {
                        handle,
                        params: gpui::WindowsSurfaceParams {
                            format: gpui::WindowsSurfaceFormat::Rgba8Unorm,
                            color_space: gpui::WindowsSurfaceColorSpace::Srgb,
                            filter: gpui::WindowsSurfaceFilter::Mitchell,
                            ..Default::default()
                        },
                        width: w,
                        height: h,
                    };
                    let cached = (cache_mode == FrameCacheMode::GpuOrCpu)
                        .then(|| CachedFrame::Gpu(visual.clone()));
                    return Some((visual, cached));
                }
            }
        }
    }

    let bgra = rgba_to_bgra_vec(rgba_slice);
    let cached = (cache_mode != FrameCacheMode::None).then(|| CachedFrame::CpuBgra {
        width: w,
        height: h,
        bgra: Arc::from(bgra.as_slice()),
    });
    let buf: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_raw(w, h, bgra)?;
    let visual = VisualFrame::CpuImage(Arc::new(gpui::RenderImage::new(SmallVec::from_elem(
        Frame::new(buf),
        1,
    ))));
    Some((visual, cached))
}

fn pace_and_wait(
    control: &PlayerControl,
    last_present: Option<Instant>,
    prev_delay: Duration,
) -> bool {
    if !control.wait_while_paused() {
        return false;
    }
    if let Some(prev_at) = last_present {
        let elapsed = prev_at.elapsed();
        if elapsed < prev_delay && !control.wait_interruptible(prev_delay - elapsed) {
            return false;
        }
    }
    control.wait_while_paused()
}

fn estimate_output_bytes(src_w: u32, src_h: u32, max_box: (u32, u32)) -> u64 {
    let (w, h) = compute_downscale_target(src_w, src_h, max_box.0, max_box.1)
        .unwrap_or((src_w, src_h));
    (w as u64).saturating_mul(h as u64).saturating_mul(4)
}

/// ウィンドウ拡大時に、縮小キャッシュ済みの実出力寸法が実際に大きくなる場合のみ再構築を要求する。
fn should_rebuild_cache_for_resize(
    downscaled_pair: Option<((u32, u32), (u32, u32))>,
    initial_box: (u32, u32),
    cur_box: (u32, u32),
) -> bool {
    if cur_box.0 <= initial_box.0 && cur_box.1 <= initial_box.1 {
        return false;
    }
    let Some(((src_w, src_h), (out_w, out_h))) = downscaled_pair else {
        return false;
    };
    let (new_w, new_h) = compute_downscale_target(src_w, src_h, cur_box.0, cur_box.1)
        .unwrap_or((src_w, src_h));
    new_w > out_w || new_h > out_h
}

fn run_player_loop(
    generation: u64,
    archive: Arc<MangaArchive>,
    page_index: usize,
    target_box: Arc<AtomicU64>,
    control: Arc<PlayerControl>,
    gc: TextureGcQueue,
    tx: flume::Sender<AnimatedFrameEvent>,
) {
    run_player_loop_with_budget(
        generation,
        archive,
        page_index,
        target_box,
        control,
        gc,
        tx,
        ANIMATED_CACHE_MAX_BYTES,
        MAX_CACHED_GPU_FRAMES,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_player_loop_with_budget(
    generation: u64,
    archive: Arc<MangaArchive>,
    page_index: usize,
    target_box: Arc<AtomicU64>,
    control: Arc<PlayerControl>,
    gc: TextureGcQueue,
    tx: flume::Sender<AnimatedFrameEvent>,
    cache_max_bytes: u64,
    cache_max_gpu_frames: usize,
) {
    run_player_loop_core(
        generation,
        archive,
        page_index,
        target_box,
        control,
        gc,
        tx,
        cache_max_bytes,
        cache_max_gpu_frames,
        |w, h, rgba, max_box, cache_mode| {
            let (visual, cached_opt) = build_frame_from_rgba(w, h, rgba, max_box, cache_mode)?;
            let cached_with_kind = cached_opt.map(|cf| {
                let is_gpu = cf.is_gpu();
                (cf, is_gpu)
            });
            Some((visual, cached_with_kind))
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn run_player_loop_core<F>(
    generation: u64,
    archive: Arc<MangaArchive>,
    page_index: usize,
    target_box: Arc<AtomicU64>,
    control: Arc<PlayerControl>,
    gc: TextureGcQueue,
    tx: flume::Sender<AnimatedFrameEvent>,
    cache_max_bytes: u64,
    cache_max_gpu_frames: usize,
    mut build_frame: F,
) where
    F: FnMut(
        u32,
        u32,
        &[u8],
        (u32, u32),
        FrameCacheMode,
    ) -> Option<(VisualFrame, Option<(CachedFrame, bool)>)>,
{
    if control.is_cancelled() {
        return;
    }

    let bytes = match archive.extract_page_bytes(page_index) {
        Ok(b) => b,
        Err(e) => {
            if !control.is_cancelled() {
                let _ = tx.send(AnimatedFrameEvent::Error {
                    generation,
                    message: format!("アニメーション画像の読み込みに失敗しました: {e}"),
                });
            }
            return;
        }
    };
    drop(archive);

    if control.is_cancelled() {
        return;
    }

    let mut last_present: Option<Instant> = None;
    let mut prev_delay = Duration::ZERO;

    // パス1: デコードしつつ予算内ならキャッシュ（リサイズで拡大された場合のみ新解像度で再構築）
    loop {
        let mut cached: Option<Vec<(CachedFrame, Duration)>> = Some(Vec::new());
        let mut cached_bytes: u64 = 0;
        let mut cached_gpu_frames: usize = 0;
        let mut emitted_pass1: usize = 0;
        let mut send_disconnected = false;
        let mut downscaled_pair: Option<((u32, u32), (u32, u32))> = None;
        let initial_box = compute_effective_target_box(target_box.load(Ordering::Relaxed));

        let pass1_res =
            decode_animated_frames_streaming(&bytes, MAX_ANIMATED_FRAMES, |w, h, rgba, delay_ms| {
                if !pace_and_wait(&control, last_present, prev_delay) {
                    return false;
                }
                if let Some((out_w, out_h)) =
                    compute_downscale_target(w, h, initial_box.0, initial_box.1)
                {
                    if downscaled_pair.is_none_or(|((prev_sw, prev_sh), _)| {
                        w.saturating_mul(h) > prev_sw.saturating_mul(prev_sh)
                    }) {
                        downscaled_pair = Some(((w, h), (out_w, out_h)));
                    }
                }
                let delay = normalize_frame_delay(delay_ms);
                let est_bytes = estimate_output_bytes(w, h, initial_box);
                let fits_budget = cached.is_some()
                    && cached_bytes.saturating_add(est_bytes) <= cache_max_bytes;
                if cached.is_some() && !fits_budget {
                    if let Some(drained) = cached.take() {
                        retire_cached_frames(drained, &gc);
                    }
                    cached_gpu_frames = 0;
                }
                let cache_mode =
                    select_frame_cache_mode(fits_budget, cached_gpu_frames, cache_max_gpu_frames);
                let Some((visual, cached_opt)) =
                    build_frame(w, h, rgba, initial_box, cache_mode)
                else {
                    return true;
                };

                if let Some(cached_vec) = cached.as_mut() {
                    if let Some((cf, counts_as_gpu)) = cached_opt {
                        let est = cf.estimated_bytes();
                        let gpu_allowed =
                            !counts_as_gpu || cached_gpu_frames < cache_max_gpu_frames;
                        if cached_bytes.saturating_add(est) <= cache_max_bytes && gpu_allowed {
                            cached_bytes = cached_bytes.saturating_add(est);
                            if counts_as_gpu {
                                cached_gpu_frames += 1;
                            }
                            cached_vec.push((cf, delay));
                        } else {
                            cf.retire(&gc);
                            let drained = std::mem::take(cached_vec);
                            retire_cached_frames(drained, &gc);
                            cached = None;
                            cached_gpu_frames = 0;
                        }
                    } else {
                        let drained = std::mem::take(cached_vec);
                        retire_cached_frames(drained, &gc);
                        cached = None;
                        cached_gpu_frames = 0;
                    }
                }

                if control.is_cancelled() {
                    visual.retire(&gc);
                    return false;
                }

                if tx
                    .send(AnimatedFrameEvent::Frame {
                        generation,
                        image: visual,
                    })
                    .is_err()
                {
                    send_disconnected = true;
                    return false;
                }
                emitted_pass1 += 1;
                last_present = Some(Instant::now());
                prev_delay = delay;
                true
            });

        if let Err(e) = pass1_res {
            if let Some(c) = cached.take() {
                retire_cached_frames(c, &gc);
            }
            if emitted_pass1 == 0 && !control.is_cancelled() {
                let _ = tx.send(AnimatedFrameEvent::Error {
                    generation,
                    message: format!("アニメーション画像のデコードに失敗しました: {e}"),
                });
            }
            return;
        }

        if control.is_cancelled() || send_disconnected || emitted_pass1 <= 1 {
            if let Some(c) = cached.take() {
                retire_cached_frames(c, &gc);
            }
            return;
        }

        // キャッシュヒットループ（予算内のアニメーションをゼロデコードで循環再生）
        let mut needs_streaming = true;
        let mut resize_rebuild = false;
        if let Some(frames) = cached.take() {
            let mut device_lost = false;
            'cache_loop: loop {
                for (cf, delay) in &frames {
                    if !pace_and_wait(&control, last_present, prev_delay) {
                        needs_streaming = false;
                        break 'cache_loop;
                    }
                    if downscaled_pair.is_some() {
                        let cur_box =
                            compute_effective_target_box(target_box.load(Ordering::Relaxed));
                        if should_rebuild_cache_for_resize(downscaled_pair, initial_box, cur_box) {
                            resize_rebuild = true;
                            needs_streaming = false;
                            break 'cache_loop;
                        }
                    }
                    if !cf.is_valid_for_current_device() {
                        device_lost = true;
                        break 'cache_loop;
                    }
                    let Some(visual) = cf.to_visual_frame() else {
                        device_lost = true;
                        break 'cache_loop;
                    };
                    if tx
                        .send(AnimatedFrameEvent::Frame {
                            generation,
                            image: visual,
                        })
                        .is_err()
                    {
                        needs_streaming = false;
                        break 'cache_loop;
                    }
                    last_present = Some(Instant::now());
                    prev_delay = *delay;
                }
            }
            retire_cached_frames(frames, &gc);
            if resize_rebuild && !control.is_cancelled() {
                continue;
            }
            if !device_lost && !needs_streaming {
                return;
            }
        }
        break;
    }

    // ストリーミングループ（大容量アニメーションまたはデバイスロスト後の O(1) VRAM 再生）
    while !control.is_cancelled() {
        let mut emitted = 0usize;
        let mut disconnected = false;
        let res =
            decode_animated_frames_streaming(&bytes, MAX_ANIMATED_FRAMES, |w, h, rgba, delay_ms| {
                if !pace_and_wait(&control, last_present, prev_delay) {
                    return false;
                }
                let cur_box = compute_effective_target_box(target_box.load(Ordering::Relaxed));
                let Some((visual, _)) =
                    build_frame(w, h, rgba, cur_box, FrameCacheMode::None)
                else {
                    return true;
                };
                if control.is_cancelled() {
                    visual.retire(&gc);
                    return false;
                }
                if tx
                    .send(AnimatedFrameEvent::Frame {
                        generation,
                        image: visual,
                    })
                    .is_err()
                {
                    disconnected = true;
                    return false;
                }
                emitted += 1;
                last_present = Some(Instant::now());
                prev_delay = normalize_frame_delay(delay_ms);
                true
            });

        if disconnected || res.is_err() || emitted <= 1 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_frame_delays_safely() {
        assert_eq!(normalize_frame_delay(0), Duration::from_millis(100));
        assert_eq!(normalize_frame_delay(5), Duration::from_millis(16));
        assert_eq!(normalize_frame_delay(16), Duration::from_millis(16));
        assert_eq!(normalize_frame_delay(50), Duration::from_millis(50));
        assert_eq!(normalize_frame_delay(1_000_000), Duration::from_millis(60_000));
    }

    #[test]
    fn resize_rebuild_triggers_only_when_fitted_output_actually_grows() {
        let pair = Some(((1000, 1000), (800, 800)));
        // 高さ律速のまま横幅だけ広がっても実出力寸法は 800x800 のままなので再構築しない
        assert!(!should_rebuild_cache_for_resize(
            pair,
            (1200, 800),
            (1400, 800)
        ));
        // 高さも広がり実出力が 900x900 になる場合は再構築する
        assert!(should_rebuild_cache_for_resize(
            pair,
            (1200, 800),
            (1400, 900)
        ));
        // 縮小なしキャッシュまたは縮小方向のリサイズは再構築しない
        assert!(!should_rebuild_cache_for_resize(
            None,
            (1200, 800),
            (1920, 1080)
        ));
        assert!(!should_rebuild_cache_for_resize(
            pair,
            (1200, 800),
            (1000, 700)
        ));
    }

    #[test]
    fn player_control_cancel_wakes_immediately() {
        let ctrl = Arc::new(PlayerControl::new());
        let ctrl_thread = Arc::clone(&ctrl);
        let started = Instant::now();
        let handle = std::thread::spawn(move || ctrl_thread.wait_interruptible(Duration::from_secs(10)));
        std::thread::sleep(Duration::from_millis(20));
        ctrl.cancel();
        let result = handle.join().unwrap();
        assert!(!result);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn player_control_unpause_wakes_immediately() {
        let ctrl = Arc::new(PlayerControl::new());
        ctrl.set_paused(true);
        let ctrl_thread = Arc::clone(&ctrl);
        let (entered_tx, entered_rx) = flume::bounded(1);
        let handle = std::thread::spawn(move || {
            let _ = entered_tx.send(());
            let ok = ctrl_thread.wait_while_paused();
            (ok, Instant::now())
        });
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        std::thread::sleep(Duration::from_millis(15));
        let unpaused_at = Instant::now();
        ctrl.set_paused(false);
        let (ok, woke_at) = handle.join().unwrap();
        assert!(ok);
        assert!(
            woke_at.duration_since(unpaused_at) < Duration::from_millis(60),
            "一時停止解除から即時起床するべき: elapsed={:?}",
            woke_at.duration_since(unpaused_at)
        );
    }

    #[test]
    fn animated_player_streams_when_cache_budget_exceeded() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_stream.zip");

        let mut gif_bytes = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for rgba in [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]] {
                let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
                let frame = image::Frame::from_parts(
                    img,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(16, 1),
                );
                enc.encode_frame(frame).unwrap();
            }
        }
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("001.gif", opts).unwrap();
            zw.write_all(&gif_bytes).unwrap();
            zw.finish().unwrap();
        }

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(0));
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        // 1 フレーム = 64 バイト。96 バイト上限で 2 フレーム目にキャッシュ破棄 -> ストリーミングループへ移行
        let handle = std::thread::spawn(move || {
            run_player_loop_with_budget(
                9,
                archive,
                0,
                target_box,
                ctrl_bg,
                gc,
                tx,
                96,
                MAX_CACHED_GPU_FRAMES,
            );
        });

        let mut received = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while received < 7 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AnimatedFrameEvent::Frame { generation, image }) => {
                    assert_eq!(generation, 9);
                    assert_eq!(image.dimensions(), Some((4, 4)));
                    received += 1;
                }
                Ok(AnimatedFrameEvent::Error { message, .. }) => {
                    panic!("unexpected streaming error: {message}");
                }
                Err(_) => {}
            }
        }
        control.cancel();
        handle.join().unwrap();
        assert!(
            received >= 7,
            "ストリーミングループへ移行して2周目以降も再生すべき: actual={received}"
        );
    }

    #[test]
    fn animated_player_rebuilds_cache_when_target_box_grows() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_resize.zip");

        let mut gif_bytes = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for rgba in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                let img = image::RgbaImage::from_pixel(32, 32, image::Rgba(rgba));
                let frame = image::Frame::from_parts(
                    img,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(20, 1),
                );
                enc.encode_frame(frame).unwrap();
            }
        }
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("001.gif", opts).unwrap();
            zw.write_all(&gif_bytes).unwrap();
            zw.finish().unwrap();
        }

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(crate::image_util::pack_target_box(8, 8)));
        let player = AnimatedImagePlayer::start(
            3,
            archive,
            0,
            Arc::clone(&target_box),
            gc,
            tx,
        );

        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        match first {
            AnimatedFrameEvent::Frame { image, .. } => {
                assert_eq!(image.dimensions(), Some((8, 8)));
            }
            AnimatedFrameEvent::Error { message, .. } => panic!("{message}"),
        }

        // ウィンドウ拡大を模擬してターゲットサイズを 32x32 へ更新
        target_box.store(
            crate::image_util::pack_target_box(32, 32),
            Ordering::Relaxed,
        );

        let mut saw_resized = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while !saw_resized && Instant::now() < deadline {
            if let Ok(AnimatedFrameEvent::Frame { image, .. }) =
                rx.recv_timeout(Duration::from_millis(200))
            {
                if image.dimensions() == Some((32, 32)) {
                    saw_resized = true;
                }
            }
        }
        player.stop();
        assert!(
            saw_resized,
            "target_box 拡大後にキャッシュが新解像度 32x32 で再構築されるべき"
        );
    }

    #[test]
    fn rgba_to_bgra_swaps_red_and_blue_preserving_green_and_alpha() {
        let out = rgba_to_bgra_vec(&[10, 20, 30, 40, 255, 0, 128, 200]);
        assert_eq!(out, vec![30, 20, 10, 40, 128, 0, 255, 200]);
    }

    #[test]
    fn animated_player_loops_gif_from_zip_and_stops_cleanly() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_loop.zip");

        let mut gif_bytes = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for rgba in [
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
            ] {
                let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
                let frame = image::Frame::from_parts(
                    img,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(20, 1),
                );
                enc.encode_frame(frame).unwrap();
            }
        }
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("001.gif", opts).unwrap();
            zw.write_all(&gif_bytes).unwrap();
            zw.finish().unwrap();
        }

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(0));
        let player = AnimatedImagePlayer::start(7, archive, 0, target_box, gc, tx);

        let mut received = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while received < 4 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AnimatedFrameEvent::Frame { generation, image }) => {
                    assert_eq!(generation, 7);
                    assert_eq!(image.dimensions(), Some((4, 4)));
                    received += 1;
                }
                Ok(AnimatedFrameEvent::Error { message, .. }) => {
                    panic!("unexpected animated player error: {message}");
                }
                Err(_) => {}
            }
        }
        player.stop();
        assert!(
            received >= 4,
            "3フレーム GIF がループして4フレーム以上届くべき: actual={received}"
        );
    }

    #[test]
    fn animated_player_stops_after_single_frame_without_looping() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("single_frame.zip");

        let mut gif_bytes = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([120, 60, 30, 255]));
            let frame = image::Frame::from_parts(
                img,
                0,
                0,
                image::Delay::from_numer_denom_ms(20, 1),
            );
            enc.encode_frame(frame).unwrap();
        }
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("001.gif", opts).unwrap();
            zw.write_all(&gif_bytes).unwrap();
            zw.finish().unwrap();
        }

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(0));
        let player = AnimatedImagePlayer::start(1, archive, 0, target_box, gc, tx);

        let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(ev, AnimatedFrameEvent::Frame { generation: 1, .. }));
        // 1フレームのみの場合はループせずチャネルが閉じる（または追加フレームが来ない）
        assert!(rx.recv_timeout(Duration::from_millis(120)).is_err());
        player.stop();
    }

    #[test]
    fn select_frame_cache_mode_respects_budget_and_gpu_cap() {
        assert_eq!(select_frame_cache_mode(false, 0, 10), FrameCacheMode::None);
        assert_eq!(select_frame_cache_mode(false, 10, 10), FrameCacheMode::None);
        assert_eq!(
            select_frame_cache_mode(true, 0, 2),
            FrameCacheMode::GpuOrCpu
        );
        assert_eq!(
            select_frame_cache_mode(true, 1, 2),
            FrameCacheMode::GpuOrCpu
        );
        assert_eq!(
            select_frame_cache_mode(true, 2, 2),
            FrameCacheMode::CpuOnly
        );
        assert_eq!(
            select_frame_cache_mode(true, 3, 2),
            FrameCacheMode::CpuOnly
        );
        assert_eq!(
            select_frame_cache_mode(true, 0, 0),
            FrameCacheMode::CpuOnly
        );
    }

    fn write_test_gif_zip(path: &std::path::Path, colors: &[[u8; 4]]) {
        use std::io::Write;
        let mut gif_bytes = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for &rgba in colors {
                let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
                let frame = image::Frame::from_parts(
                    img,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(16, 1),
                );
                enc.encode_frame(frame).unwrap();
            }
        }
        let f = std::fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zw.start_file("001.gif", opts).unwrap();
        zw.write_all(&gif_bytes).unwrap();
        zw.finish().unwrap();
    }

    #[test]
    fn animated_player_caps_cached_gpu_frames_and_falls_back_to_cpu() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_gpu_cap.zip");
        write_test_gif_zip(
            &zip_path,
            &[
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [255, 255, 0, 255],
                [255, 0, 255, 255],
            ],
        );

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(0));
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        // バイト予算は十分大きい（1 MiB）が、GPU キャッシュ上限は 2 フレーム
        let handle = std::thread::spawn(move || {
            run_player_loop_with_budget(
                12,
                archive,
                0,
                target_box,
                ctrl_bg,
                gc,
                tx,
                1024 * 1024,
                2,
            );
        });

        let mut is_gpu_flags = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while is_gpu_flags.len() < 10 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AnimatedFrameEvent::Frame { generation, image }) => {
                    assert_eq!(generation, 12);
                    assert_eq!(image.dimensions(), Some((4, 4)));
                    is_gpu_flags.push(image.is_gpu());
                }
                Ok(AnimatedFrameEvent::Error { message, .. }) => {
                    panic!("unexpected gpu-cap test error: {message}");
                }
                Err(_) => {}
            }
        }
        control.cancel();
        handle.join().unwrap();

        assert_eq!(is_gpu_flags.len(), 10, "2周分の10フレームが届くべき");
        #[cfg(windows)]
        let has_gpu = crate::media::gpu_context::GpuMediaContext::get_or_init().is_some();
        #[cfg(not(windows))]
        let has_gpu = false;
        if has_gpu {
            assert_eq!(
                is_gpu_flags,
                vec![true, true, false, false, false, true, true, false, false, false],
                "GPUキャッシュは上限2フレームで打ち切られ、3フレーム目以降はCpuBgraキャッシュへフォールバックするべき"
            );
        } else {
            assert!(is_gpu_flags.iter().all(|&g| !g));
        }
    }

    #[test]
    fn animated_player_zero_gpu_cap_caches_all_frames_as_cpu() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_zero_gpu_cap.zip");
        write_test_gif_zip(
            &zip_path,
            &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
        );

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(0));
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        let handle = std::thread::spawn(move || {
            run_player_loop_with_budget(
                13,
                archive,
                0,
                target_box,
                ctrl_bg,
                gc,
                tx,
                1024 * 1024,
                0,
            );
        });

        let mut is_gpu_flags = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while is_gpu_flags.len() < 6 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AnimatedFrameEvent::Frame { generation, image }) => {
                    assert_eq!(generation, 13);
                    assert_eq!(image.dimensions(), Some((4, 4)));
                    is_gpu_flags.push(image.is_gpu());
                }
                Ok(AnimatedFrameEvent::Error { message, .. }) => {
                    panic!("unexpected zero-gpu-cap test error: {message}");
                }
                Err(_) => {}
            }
        }
        control.cancel();
        handle.join().unwrap();

        assert_eq!(is_gpu_flags.len(), 6, "2周分の6フレームが届くべき");
        assert!(
            is_gpu_flags.iter().all(|&g| !g),
            "cache_max_gpu_frames=0 のときは全フレーム CpuBgra としてキャッシュするべき: {is_gpu_flags:?}"
        );
    }

    fn make_tagged_cpu_visual(w: u32, h: u32, tag_bgra: [u8; 4]) -> (VisualFrame, CachedFrame) {
        let count = (w as usize) * (h as usize);
        let mut bgra = Vec::with_capacity(count * 4);
        for _ in 0..count {
            bgra.extend_from_slice(&tag_bgra);
        }
        let buf: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_raw(w, h, bgra.clone()).unwrap();
        let visual = VisualFrame::CpuImage(Arc::new(gpui::RenderImage::new(SmallVec::from_elem(
            Frame::new(buf),
            1,
        ))));
        let cached = CachedFrame::CpuBgra {
            width: w,
            height: h,
            bgra: Arc::from(bgra.as_slice()),
        };
        (visual, cached)
    }

    fn first_pixel_of_cpu_visual(image: &VisualFrame) -> [u8; 4] {
        match image {
            VisualFrame::CpuImage(render) => {
                let bytes = render.as_bytes(0).unwrap();
                [bytes[0], bytes[1], bytes[2], bytes[3]]
            }
            #[cfg(windows)]
            VisualFrame::GpuSurface { .. } => panic!("expected CpuImage sentinel"),
        }
    }

    #[test]
    fn animated_player_gpu_cap_transitions_to_cpu_cache_and_replays_without_redecode() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_gpu_cap_det.zip");
        write_test_gif_zip(
            &zip_path,
            &[
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [255, 255, 0, 255],
                [255, 0, 255, 255],
            ],
        );

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(0));
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        let seen_modes = Arc::new(Mutex::new(Vec::<FrameCacheMode>::new()));
        let seen_modes_bg = Arc::clone(&seen_modes);

        let handle = std::thread::spawn(move || {
            run_player_loop_core(
                21,
                archive,
                0,
                target_box,
                ctrl_bg,
                gc,
                tx,
                1024 * 1024,
                2,
                |w, h, _rgba, _box, mode| {
                    seen_modes_bg.lock().unwrap().push(mode);
                    let simulated_gpu = mode == FrameCacheMode::GpuOrCpu;
                    let tag = if simulated_gpu {
                        [0, 0, 255, 255] // GPU sentinel
                    } else {
                        [255, 0, 0, 255] // CPU sentinel
                    };
                    let (visual, cached) = make_tagged_cpu_visual(w, h, tag);
                    let cached_opt =
                        (mode != FrameCacheMode::None).then_some((cached, simulated_gpu));
                    Some((visual, cached_opt))
                },
            );
        });

        let mut tags = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while tags.len() < 10 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AnimatedFrameEvent::Frame { generation, image }) => {
                    assert_eq!(generation, 21);
                    tags.push(first_pixel_of_cpu_visual(&image) == [0, 0, 255, 255]);
                }
                Ok(AnimatedFrameEvent::Error { message, .. }) => {
                    panic!("unexpected deterministic gpu-cap error: {message}");
                }
                Err(_) => {}
            }
        }
        control.cancel();
        handle.join().unwrap();

        assert_eq!(
            *seen_modes.lock().unwrap(),
            vec![
                FrameCacheMode::GpuOrCpu,
                FrameCacheMode::GpuOrCpu,
                FrameCacheMode::CpuOnly,
                FrameCacheMode::CpuOnly,
                FrameCacheMode::CpuOnly,
            ],
            "pass1 の2フレーム目以降は CpuOnly へ遷移し、2周目は再デコードしないべき"
        );
        assert_eq!(
            tags,
            vec![true, true, false, false, false, true, true, false, false, false],
            "2周分の再生で GPU2フレーム + CPU3フレームの順が維持されるべき"
        );
    }

    #[test]
    fn animated_player_gpu_cap_then_byte_budget_exceeded_drops_cache_and_streams() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_gpu_cap_budget.zip");
        write_test_gif_zip(
            &zip_path,
            &[
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [255, 255, 0, 255],
            ],
        );

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(0));
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        let seen_modes = Arc::new(Mutex::new(Vec::<FrameCacheMode>::new()));
        let seen_modes_bg = Arc::clone(&seen_modes);

        // 1 フレーム = 4x4x4 = 64 bytes。予算 192 bytes (3 フレーム) かつ GPU 上限 2 フレーム
        let handle = std::thread::spawn(move || {
            run_player_loop_core(
                22,
                archive,
                0,
                target_box,
                ctrl_bg,
                gc,
                tx,
                192,
                2,
                |w, h, _rgba, _box, mode| {
                    seen_modes_bg.lock().unwrap().push(mode);
                    let simulated_gpu = mode == FrameCacheMode::GpuOrCpu;
                    let (visual, cached) = make_tagged_cpu_visual(w, h, [1, 2, 3, 255]);
                    let cached_opt =
                        (mode != FrameCacheMode::None).then_some((cached, simulated_gpu));
                    Some((visual, cached_opt))
                },
            );
        });

        let mut received = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while received < 6 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AnimatedFrameEvent::Frame { generation, .. }) => {
                    assert_eq!(generation, 22);
                    received += 1;
                }
                Ok(AnimatedFrameEvent::Error { message, .. }) => {
                    panic!("unexpected gpu-cap-budget error: {message}");
                }
                Err(_) => {}
            }
        }
        control.cancel();
        handle.join().unwrap();

        let modes = seen_modes.lock().unwrap().clone();
        assert!(modes.len() >= 6, "ストリーミング移行で再デコードが走るべき: {modes:?}");
        assert_eq!(
            &modes[..4],
            &[
                FrameCacheMode::GpuOrCpu,
                FrameCacheMode::GpuOrCpu,
                FrameCacheMode::CpuOnly,
                FrameCacheMode::None,
            ]
        );
        assert!(
            modes[3..].iter().all(|&m| m == FrameCacheMode::None),
            "予算超過後はすべてストリーミング (None) になるべき: {modes:?}"
        );
    }

    #[test]
    fn animated_player_zero_gpu_cap_requests_cpu_only_even_when_gpu_available() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_zero_gpu_det.zip");
        write_test_gif_zip(
            &zip_path,
            &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
        );

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(0));
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        let seen_modes = Arc::new(Mutex::new(Vec::<FrameCacheMode>::new()));
        let seen_modes_bg = Arc::clone(&seen_modes);

        let handle = std::thread::spawn(move || {
            run_player_loop_core(
                23,
                archive,
                0,
                target_box,
                ctrl_bg,
                gc,
                tx,
                1024 * 1024,
                0,
                |w, h, _rgba, _box, mode| {
                    seen_modes_bg.lock().unwrap().push(mode);
                    let (visual, cached) = make_tagged_cpu_visual(w, h, [9, 9, 9, 255]);
                    Some((visual, Some((cached, mode == FrameCacheMode::GpuOrCpu))))
                },
            );
        });

        let mut received = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while received < 6 && Instant::now() < deadline {
            if let Ok(AnimatedFrameEvent::Frame { generation, .. }) =
                rx.recv_timeout(Duration::from_millis(200))
            {
                assert_eq!(generation, 23);
                received += 1;
            }
        }
        control.cancel();
        handle.join().unwrap();

        assert_eq!(received, 6);
        assert_eq!(
            *seen_modes.lock().unwrap(),
            vec![
                FrameCacheMode::CpuOnly,
                FrameCacheMode::CpuOnly,
                FrameCacheMode::CpuOnly,
            ]
        );
    }
}
