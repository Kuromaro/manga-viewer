use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use manga_core::{decode_animated_frames_streaming, MangaArchive};

use crate::image_util::{compute_downscale_target, unpack_target_box, VisualFrame};
use crate::media::gpu_ring::{resolve_media_target_box, Rgba8FrameUploader};
use crate::ui::image_cache::TextureGcQueue;

const MAX_ANIMATED_FRAMES: usize = 2_000;
/// キャッシュ済みフレームの推定バイト予算上限（96 MiB）。超過時は自動でストリーミング再生へ切り替える。
const ANIMATED_CACHE_MAX_BYTES: u64 = 96 * 1024 * 1024;
/// CPU フォールバック経路および `target_box` 未指定時の安全解像度上限（長辺）。
/// GPU 共有リング経路では動画（`wmf_player.rs`）と同様に物理表示サイズをそのまま利用する。
const ANIMATED_MAX_SIDE: u32 = 1920;
/// `ANIM_RESIZER` の内部ワークバッファがこの閾値を超えた直後に解放し、高解像度アニメ縮小後の常駐を防ぐ。
const ANIM_RESIZER_RESET_MIN_BUFFER_BYTES: usize = 8 * 1024 * 1024;
const MIN_FRAME_DELAY_MS: u64 = 16;
const DEFAULT_ZERO_DELAY_MS: u64 = 100;
const MAX_FRAME_DELAY_MS: u64 = 60_000;

thread_local! {
    static ANIM_RESIZER: std::cell::RefCell<Resizer> =
        std::cell::RefCell::new(Resizer::new());
}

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
/// （CPU `RGBA8` 96 MiB キャッシュ / ストリーミング自動切替 ＋ 固定 6 スロット GPU 共有リング）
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
                let _ = &gc;
                run_player_loop_with_budget(
                    LoopParams {
                        generation,
                        archive,
                        page_index,
                        target_box,
                        control: ctrl_bg,
                        tx,
                        cache_max_bytes: ANIMATED_CACHE_MAX_BYTES,
                    },
                    &mut Rgba8FrameUploader::new(),
                    |_w, _h, _rgba| {},
                );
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
struct CachedRgbaFrame {
    width: u32,
    height: u32,
    rgba: Arc<[u8]>,
}

impl CachedRgbaFrame {
    #[inline]
    fn estimated_bytes(&self) -> u64 {
        self.rgba.len() as u64
    }
}

fn compute_effective_target_box(packed_target: u64, has_gpu: bool) -> (u32, u32) {
    resolve_media_target_box(unpack_target_box(packed_target), has_gpu, ANIMATED_MAX_SIDE)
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
    let ok = ANIM_RESIZER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let res = guard.resize(&src_img, &mut dst_img, &options).is_ok();
        if guard.size_of_internal_buffers() > ANIM_RESIZER_RESET_MIN_BUFFER_BYTES {
            guard.reset_internal_buffers();
        }
        res
    });
    ok.then(|| dst_img.into_vec())
}

#[cfg(test)]
fn anim_resizer_buffer_bytes() -> usize {
    ANIM_RESIZER
        .try_with(|cell| cell.borrow().size_of_internal_buffers())
        .unwrap_or(0)
}

#[cfg(test)]
fn reset_anim_resizer() {
    let _ = ANIM_RESIZER.try_with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            guard.reset_internal_buffers();
        }
    });
}

fn fit_and_upload_rgba(
    src_w: u32,
    src_h: u32,
    src_rgba: &[u8],
    max_box: (u32, u32),
    keep_cpu_copy: bool,
    control: &PlayerControl,
    uploader: &mut Rgba8FrameUploader,
) -> Option<(VisualFrame, Option<CachedRgbaFrame>)> {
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

    let cached = keep_cpu_copy.then(|| CachedRgbaFrame {
        width: w,
        height: h,
        rgba: Arc::from(rgba_slice),
    });
    let visual = uploader.upload(w, h, rgba_slice, |d| control.wait_interruptible(d))?;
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

struct LoopParams {
    generation: u64,
    archive: Arc<MangaArchive>,
    page_index: usize,
    target_box: Arc<AtomicU64>,
    control: Arc<PlayerControl>,
    tx: flume::Sender<AnimatedFrameEvent>,
    cache_max_bytes: u64,
}

fn run_player_loop_with_budget<F>(
    params: LoopParams,
    uploader: &mut Rgba8FrameUploader,
    mut on_decoded: F,
) where
    F: FnMut(u32, u32, &[u8]),
{
    let LoopParams {
        generation,
        archive,
        page_index,
        target_box,
        control,
        tx,
        cache_max_bytes,
    } = params;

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

    // パス1: デコードしつつ予算内なら CPU RGBA8 へキャッシュし、表示時は固定 6 スロット GPU 共有リングへ転送する
    loop {
        let mut cached: Option<Vec<(CachedRgbaFrame, Duration)>> = Some(Vec::new());
        let mut cached_bytes: u64 = 0;
        let mut emitted_pass1: usize = 0;
        let mut send_disconnected = false;
        let mut downscaled_pair: Option<((u32, u32), (u32, u32))> = None;
        let initial_box =
            compute_effective_target_box(target_box.load(Ordering::Relaxed), uploader.has_gpu());

        let pass1_res =
            decode_animated_frames_streaming(&bytes, MAX_ANIMATED_FRAMES, |w, h, rgba, delay_ms| {
                if !pace_and_wait(&control, last_present, prev_delay) {
                    return false;
                }
                on_decoded(w, h, rgba);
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
                    cached = None;
                }
                let Some((visual, cached_opt)) = fit_and_upload_rgba(
                    w,
                    h,
                    rgba,
                    initial_box,
                    fits_budget,
                    &control,
                    uploader,
                ) else {
                    return !control.is_cancelled();
                };

                if let Some(cached_vec) = cached.as_mut() {
                    if let Some(cf) = cached_opt {
                        let est = cf.estimated_bytes();
                        if cached_bytes.saturating_add(est) <= cache_max_bytes {
                            cached_bytes = cached_bytes.saturating_add(est);
                            cached_vec.push((cf, delay));
                        } else {
                            cached = None;
                        }
                    } else {
                        cached = None;
                    }
                }

                if control.is_cancelled() {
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
            if emitted_pass1 == 0 && !control.is_cancelled() {
                let _ = tx.send(AnimatedFrameEvent::Error {
                    generation,
                    message: format!("アニメーション画像のデコードに失敗しました: {e}"),
                });
            }
            return;
        }

        if control.is_cancelled() || send_disconnected || emitted_pass1 <= 1 {
            return;
        }

        // キャッシュヒットループ（予算内のアニメーションをゼロデコードで固定 6 スロット GPU 共有リングへ転送）
        if let Some(frames) = cached.take() {
            'cache_loop: loop {
                for (cf, delay) in &frames {
                    if !pace_and_wait(&control, last_present, prev_delay) {
                        return;
                    }
                    if downscaled_pair.is_some() {
                        let cur_box = compute_effective_target_box(
                            target_box.load(Ordering::Relaxed),
                            uploader.has_gpu(),
                        );
                        if should_rebuild_cache_for_resize(downscaled_pair, initial_box, cur_box) {
                            break 'cache_loop;
                        }
                    }
                    let Some(visual) = uploader.upload(cf.width, cf.height, &cf.rgba, |d| {
                        control.wait_interruptible(d)
                    }) else {
                        if control.is_cancelled() {
                            return;
                        }
                        continue;
                    };
                    if tx
                        .send(AnimatedFrameEvent::Frame {
                            generation,
                            image: visual,
                        })
                        .is_err()
                    {
                        return;
                    }
                    last_present = Some(Instant::now());
                    prev_delay = *delay;
                }
            }
            if !control.is_cancelled() {
                continue;
            }
            return;
        }
        break;
    }

    // ストリーミングループ（大容量アニメーションを固定 6 スロット GPU 共有リング再利用で O(1) VRAM 再生）
    while !control.is_cancelled() {
        let mut emitted = 0usize;
        let mut disconnected = false;
        let res =
            decode_animated_frames_streaming(&bytes, MAX_ANIMATED_FRAMES, |w, h, rgba, delay_ms| {
                if !pace_and_wait(&control, last_present, prev_delay) {
                    return false;
                }
                on_decoded(w, h, rgba);
                let cur_box = compute_effective_target_box(
                    target_box.load(Ordering::Relaxed),
                    uploader.has_gpu(),
                );
                let Some((visual, _)) =
                    fit_and_upload_rgba(w, h, rgba, cur_box, false, &control, uploader)
                else {
                    return !control.is_cancelled();
                };
                if control.is_cancelled() {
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

    fn write_test_gif_zip(path: &std::path::Path, size: (u32, u32), colors: &[[u8; 4]]) {
        use std::io::Write;
        let mut gif_bytes = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for &rgba in colors {
                let img = image::RgbaImage::from_pixel(size.0, size.1, image::Rgba(rgba));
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
    fn anim_resizer_resets_buffers_above_threshold() {
        reset_anim_resizer();
        assert_eq!(anim_resizer_buffer_bytes(), 0);

        // 小サイズは再利用のため内部バッファを保持する
        let small = vec![128u8; 400 * 300 * 4];
        let small_out = resize_rgba_bilinear(400, 300, &small, 200, 150).unwrap();
        assert_eq!(small_out.len(), 200 * 150 * 4);
        assert!(anim_resizer_buffer_bytes() > 0);

        // 8 MiB を超える中〜高解像度 U8x4 のリサイズ直後に自動解放される
        let large = vec![96u8; 1600 * 2200 * 4];
        let large_out = resize_rgba_bilinear(1600, 2200, &large, 1000, 1375).unwrap();
        assert_eq!(large_out.len(), 1000 * 1375 * 4);
        assert_eq!(anim_resizer_buffer_bytes(), 0);
    }

    #[test]
    fn player_control_cancel_wakes_immediately() {
        let ctrl = Arc::new(PlayerControl::new());
        let ctrl_thread = Arc::clone(&ctrl);
        let started = Instant::now();
        let handle =
            std::thread::spawn(move || ctrl_thread.wait_interruptible(Duration::from_secs(10)));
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
    fn animated_player_caches_rgba_within_budget_without_redecode() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_cache_rgba.zip");
        write_test_gif_zip(
            &zip_path,
            (4, 4),
            &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
        );

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let target_box = Arc::new(AtomicU64::new(0));
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        let decoded_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let decoded_bg = Arc::clone(&decoded_count);

        let handle = std::thread::spawn(move || {
            let mut uploader = Rgba8FrameUploader::new();
            run_player_loop_with_budget(
                LoopParams {
                    generation: 11,
                    archive,
                    page_index: 0,
                    target_box,
                    control: ctrl_bg,
                    tx,
                    cache_max_bytes: 1024 * 1024,
                },
                &mut uploader,
                |_, _, _| {
                    decoded_bg.fetch_add(1, Ordering::Relaxed);
                },
            );
        });

        let mut received = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while received < 6 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AnimatedFrameEvent::Frame { generation, image }) => {
                    assert_eq!(generation, 11);
                    assert_eq!(image.dimensions(), Some((4, 4)));
                    received += 1;
                    drop(image);
                }
                Ok(AnimatedFrameEvent::Error { message, .. }) => {
                    panic!("unexpected cache test error: {message}");
                }
                Err(_) => {}
            }
        }
        control.cancel();
        handle.join().unwrap();
        assert_eq!(received, 6);
        assert_eq!(
            decoded_count.load(Ordering::Relaxed),
            3,
            "予算内キャッシュは 1 周目のみデコードし 2 周目はゼロデコードであるべき"
        );
    }

    #[test]
    fn animated_player_streams_when_cache_budget_exceeded() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_stream.zip");
        write_test_gif_zip(
            &zip_path,
            (4, 4),
            &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
        );

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let target_box = Arc::new(AtomicU64::new(0));
        let control = Arc::new(PlayerControl::new());
        let ctrl_bg = Arc::clone(&control);
        let decoded_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let decoded_bg = Arc::clone(&decoded_count);

        // 1 フレーム = 64 バイト。96 バイト上限で 2 フレーム目にキャッシュ破棄 -> ストリーミングループへ移行
        let handle = std::thread::spawn(move || {
            let mut uploader = Rgba8FrameUploader::new();
            run_player_loop_with_budget(
                LoopParams {
                    generation: 9,
                    archive,
                    page_index: 0,
                    target_box,
                    control: ctrl_bg,
                    tx,
                    cache_max_bytes: 96,
                },
                &mut uploader,
                |_, _, _| {
                    decoded_bg.fetch_add(1, Ordering::Relaxed);
                },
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
                    drop(image);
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
        assert!(
            decoded_count.load(Ordering::Relaxed) >= 7,
            "予算超過後は毎ループ再デコードされるべき"
        );
    }

    #[test]
    fn animated_player_rebuilds_cache_when_target_box_grows() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_resize.zip");
        write_test_gif_zip(&zip_path, (32, 32), &[[255, 0, 0, 255], [0, 0, 255, 255]]);

        let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());
        let (tx, rx) = flume::bounded(2);
        let gc = TextureGcQueue::new();
        let target_box = Arc::new(AtomicU64::new(crate::image_util::pack_target_box(8, 8)));
        let player =
            AnimatedImagePlayer::start(3, archive, 0, Arc::clone(&target_box), gc, tx);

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
    fn animated_player_loops_gif_from_zip_and_stops_cleanly() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("anim_loop.zip");
        write_test_gif_zip(
            &zip_path,
            (4, 4),
            &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
        );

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
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("single_frame.zip");
        write_test_gif_zip(&zip_path, (4, 4), &[[120, 60, 30, 255]]);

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
}
