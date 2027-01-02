use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::image_util::VisualFrame;

#[cfg(windows)]
mod d3d11;
#[cfg(windows)]
mod sw;

/// フレーム提示タイミング判定結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameTiming {
    /// 指定時間だけ待機して提示する
    Wait(Duration),
    /// 即座に提示する
    PresentNow,
    /// 大幅な遅延のためフレームを破棄して次へ追いつく
    Drop,
}

const FRAME_DROP_THRESHOLD: Duration = Duration::from_millis(16);
const MAX_CONSECUTIVE_DROPS: u32 = 5;

/// 実経過時間と目標 PTS 経過時間から待機・提示・ドロップを判定する
pub fn classify_frame_timing(
    elapsed: Duration,
    target_elapsed: Duration,
    consecutive_drops: u32,
) -> FrameTiming {
    if elapsed < target_elapsed {
        FrameTiming::Wait(target_elapsed - elapsed)
    } else if elapsed.saturating_sub(target_elapsed) > FRAME_DROP_THRESHOLD
        && consecutive_drops < MAX_CONSECUTIVE_DROPS
    {
        FrameTiming::Drop
    } else {
        FrameTiming::PresentNow
    }
}

/// 動画ソース（単体ファイルパス、メモリバイト列、またはアーカイブ内ページ遅延抽出）
#[derive(Clone)]
pub enum WmfVideoSource {
    File(PathBuf),
    Bytes(Vec<u8>),
    ArchivePage {
        archive: Arc<manga_core::MangaArchive>,
        page_index: usize,
    },
}

fn resolve_video_source(
    source: WmfVideoSource,
    cancel_flag: Option<&AtomicBool>,
) -> Result<WmfVideoSource, String> {
    match source {
        WmfVideoSource::ArchivePage {
            archive,
            page_index,
        } => {
            if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err("動画抽出がキャンセルされました".to_string());
            }
            let bytes = archive
                .extract_page_bytes(page_index)
                .map_err(|e| format!("動画抽出失敗: {}", e))?;
            Ok(WmfVideoSource::Bytes(bytes))
        }
        other => Ok(other),
    }
}

/// デコード済み動画フレーム通知（世代識別子付き）
pub enum VideoFrameEvent {
    Frame {
        generation: u64,
        image: VisualFrame,
    },
    Error {
        generation: u64,
        message: String,
    },
}

/// バックグラウンド動画再生プレイヤーの制御ハンドル
pub struct WmfVideoPlayer {
    cancelled: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
}

impl WmfVideoPlayer {
    pub fn start(
        generation: u64,
        source: WmfVideoSource,
        target_box: Arc<AtomicU64>,
        tx: flume::Sender<VideoFrameEvent>,
    ) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::clone(&cancelled);
        let pause_flag = Arc::clone(&paused);

        std::thread::spawn(move || {
            #[cfg(windows)]
            {
                let res = win_impl::run_playback_loop_auto(
                    generation,
                    source,
                    &cancel_flag,
                    &pause_flag,
                    &target_box,
                    &tx,
                );
                if let Err(err) = res {
                    if !cancel_flag.load(Ordering::Relaxed) {
                        let _ = tx.send(VideoFrameEvent::Error {
                            generation,
                            message: err,
                        });
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let _ = (source, cancel_flag, pause_flag, target_box);
                let _ = tx.send(VideoFrameEvent::Error {
                    generation,
                    message: "動画インライン再生は Windows 環境のみ対応しています".to_string(),
                });
            }
        });

        Self { cancelled, paused }
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for WmfVideoPlayer {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// 動画の先頭フレームを抽出してサムネイル用 JPEG バイト列（最大指定サイズ以内）として返す
pub fn extract_first_frame_jpeg(
    source: WmfVideoSource,
    max_width: u32,
    max_height: u32,
) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    {
        sw::extract_first_frame_jpeg_win(source, max_width, max_height)
    }
    #[cfg(not(windows))]
    {
        let _ = (source, max_width, max_height);
        Err("動画サムネイル抽出は Windows 環境のみ対応しています".to_string())
    }
}

#[cfg(windows)]
mod win_impl {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Duration;

    use fast_image_resize::images::Image;
    use fast_image_resize::{PixelType, ResizeAlg, ResizeOptions, Resizer};
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, S_FALSE, S_OK};
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSourceReader,
        MFCreateAttributes, MFCreateMFByteStreamOnStream, MFCreateMediaType,
        MFCreateSourceReaderFromByteStream, MFCreateSourceReaderFromURL, MFMediaType_Video,
        MFShutdown, MFStartup, MFVideoFormat_RGB32, MFSTARTUP_NOSOCKET, MF_MT_DEFAULT_STRIDE,
        MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::System::Threading::{
        CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
    };
    use windows::Win32::UI::Shell::SHCreateMemStream;

    use super::d3d11::{run_d3d11va_playback_loop, D3d11PlaybackError};
    use super::sw::run_playback_loop;
    use super::{VideoFrameEvent, WmfVideoSource};
    use crate::media::gpu_context::GpuMediaContext;

    pub(super) const MAX_RENDER_SIDE: u32 = 1920;
    const MAX_VIDEO_DIMENSION: u32 = 16_384;
    const MAX_VIDEO_PIXELS: u64 = 100_000_000;

    /// `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` による 1ms 精度待機ヘルパー
    pub(super) struct HighResSleeper {
        timer: Option<HANDLE>,
    }

    impl HighResSleeper {
        pub(super) fn new() -> Self {
            // SAFETY: 高精度 WaitableTimer を作成。非対応 OS では None にフォールバックする。
            let timer = unsafe {
                CreateWaitableTimerExW(
                    None,
                    None,
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS.0,
                )
            }
            .ok();
            Self { timer }
        }

        pub(super) fn sleep(&self, dur: Duration) {
            if dur.is_zero() {
                return;
            }
            if let Some(handle) = self.timer {
                // 相対時間（負値・100ns 単位）
                let due_100ns = -((dur.as_nanos() / 100).max(1) as i64);
                // SAFETY: 有効なタイマーハンドルへ相対待機をセットして完了を待つ。
                let set_ok = unsafe { SetWaitableTimer(handle, &due_100ns, 0, None, None, false) }
                    .is_ok();
                if set_ok {
                    let wait_ms = (dur.as_millis() as u32).saturating_add(16);
                    unsafe {
                        let _ = WaitForSingleObject(handle, wait_ms);
                    }
                    return;
                }
            }
            std::thread::sleep(dur);
        }
    }

    impl Drop for HighResSleeper {
        fn drop(&mut self) {
            if let Some(handle) = self.timer.take() {
                // SAFETY: CreateWaitableTimerExW で取得したハンドルを 1 回だけ解放する。
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
        }
    }

    pub(super) struct ComMfGuard {
        com_initialized: bool,
        mf_started: bool,
    }

    impl ComMfGuard {
        pub(super) fn init() -> Result<Self, String> {
            // SAFETY: 専用 MTA ワーカースレッド上で COM を初期化する。
            let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if com_hr != S_OK && com_hr != S_FALSE {
                return Err(format!("CoInitializeEx 失敗: {:?}", com_hr));
            }
            let com_initialized = true;
            // SAFETY: Media Foundation ランタイムを初期化する。
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(|e| {
                unsafe { CoUninitialize() };
                format!("MFStartup 失敗: {}", e)
            })?;
            Ok(Self {
                com_initialized,
                mf_started: true,
            })
        }
    }

    impl Drop for ComMfGuard {
        fn drop(&mut self) {
            if self.mf_started {
                // SAFETY: MFStartup と対になる MFShutdown を呼ぶ。
                unsafe {
                    let _ = MFShutdown();
                }
            }
            if self.com_initialized {
                // SAFETY: CoInitializeEx と対になる CoUninitialize を呼ぶ。
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) fn create_source_reader(source: &WmfVideoSource) -> Result<IMFSourceReader, String> {
        let mut attrs_opt: Option<IMFAttributes> = None;
        // SAFETY: MFCreateAttributes に有効な出力ポインタを渡す。
        unsafe { MFCreateAttributes(&mut attrs_opt, 1) }
            .map_err(|e| format!("MFCreateAttributes 失敗: {}", e))?;
        let attrs = attrs_opt.ok_or_else(|| "IMFAttributes の取得に失敗".to_string())?;
        // SAFETY: YUV -> RGB32 変換を有効化する属性を設定する。
        unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }
            .map_err(|e| format!("VIDEO_PROCESSING 属性設定失敗: {}", e))?;

        let reader = create_source_reader_from_source(source, &attrs)?;
        set_reader_subtype(&reader, &MFVideoFormat_RGB32)
            .map_err(|e| format!("非対応の動画コーデックです: {}", e))?;
        Ok(reader)
    }

    pub(super) fn create_source_reader_from_source(
        source: &WmfVideoSource,
        attrs: &IMFAttributes,
    ) -> Result<IMFSourceReader, String> {
        match source {
            WmfVideoSource::File(path) => {
                let wide = crate::platform::windows::to_wide_null(path);
                unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), attrs) }
                    .map_err(|e| format!("動画ファイルオープン失敗: {}", e))
            }
            WmfVideoSource::Bytes(bytes) => {
                if u32::try_from(bytes.len()).is_err() {
                    return Err("メモリ動画サイズが上限を超えています".to_string());
                }
                let stream = unsafe { SHCreateMemStream(Some(bytes)) }
                    .ok_or_else(|| "SHCreateMemStream 失敗".to_string())?;
                let byte_stream = unsafe { MFCreateMFByteStreamOnStream(&stream) }
                    .map_err(|e| format!("MFCreateMFByteStreamOnStream 失敗: {}", e))?;
                unsafe { MFCreateSourceReaderFromByteStream(&byte_stream, attrs) }
                    .map_err(|e| format!("メモリ動画オープン失敗: {}", e))
            }
            WmfVideoSource::ArchivePage { .. } => {
                Err("未解決のアーカイブ動画ソースです".to_string())
            }
        }
    }

    pub(super) fn set_reader_subtype(
        reader: &IMFSourceReader,
        subtype: &GUID,
    ) -> Result<(), String> {
        let out_type: IMFMediaType =
            unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType 失敗: {}", e))?;
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("MAJOR_TYPE 設定失敗: {}", e))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, subtype)
                .map_err(|e| format!("SUBTYPE 設定失敗: {}", e))?;
            reader
                .SetCurrentMediaType(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    None,
                    &out_type,
                )
                .map_err(|e| format!("SetCurrentMediaType 失敗: {}", e))?;
        }
        Ok(())
    }

    pub(super) fn read_video_geometry(reader: &IMFSourceReader) -> Result<(u32, u32, i32), String> {
        // SAFETY: 設定済みの動画ストリームの現在メディアタイプを取得する。
        let current_type = unsafe {
            reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
        }
        .map_err(|e| format!("GetCurrentMediaType 失敗: {}", e))?;

        // SAFETY: MF_MT_FRAME_SIZE は上位 32bit 幅・下位 32bit 高さの u64 属性。
        let packed_size = unsafe { current_type.GetUINT64(&MF_MT_FRAME_SIZE) }
            .map_err(|e| format!("フレームサイズ取得失敗: {}", e))?;
        let width = (packed_size >> 32) as u32;
        let height = (packed_size & 0xFFFF_FFFF) as u32;
        if width == 0 || height == 0 {
            return Err("動画フレームサイズが 0 です".to_string());
        }
        let pixels = (width as u64).saturating_mul(height as u64);
        if width > MAX_VIDEO_DIMENSION || height > MAX_VIDEO_DIMENSION || pixels > MAX_VIDEO_PIXELS {
            return Err(format!("動画フレームサイズが上限超過: {}x{}", width, height));
        }

        // SAFETY: デフォルトストライド（未設定時は width * 4）。
        let default_stride = width
            .checked_mul(4)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| "動画ストライドがオーバーフローしました".to_string())?;
        let stride = unsafe { current_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
            .map(|v| v as i32)
            .unwrap_or(default_stride);

        Ok((width, height, stride))
    }

    pub(super) fn extract_bgra_pixels(
        sample: &IMFSample,
        width: u32,
        height: u32,
        stride: i32,
    ) -> Result<Vec<u8>, String> {
        // SAFETY: サンプルを連続バッファへ変換する。
        let buffer: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer() }
            .map_err(|e| format!("ConvertToContiguousBuffer 失敗: {}", e))?;

        let mut data_ptr: *mut u8 = std::ptr::null_mut();
        let mut current_len: u32 = 0;
        // SAFETY: Lock により連続バッファの読み取りポインタと長さを取得し、処理後に必ず Unlock する。
        unsafe {
            buffer
                .Lock(&mut data_ptr, None, Some(&mut current_len))
                .map_err(|e| format!("Buffer::Lock 失敗: {}", e))?;
        }

        let res = (|| {
            if data_ptr.is_null() {
                return Err("NULL バッファポインタ".to_string());
            }
            let abs_stride = stride.unsigned_abs() as usize;
            let row_bytes = (width as usize)
                .checked_mul(4)
                .ok_or_else(|| "行バイト数がオーバーフローしました".to_string())?;
            if abs_stride < row_bytes {
                return Err("ストライドが幅より小さいです".to_string());
            }
            let needed = abs_stride
                .checked_mul(height as usize)
                .ok_or_else(|| "フレームバッファ長がオーバーフローしました".to_string())?;
            if (current_len as usize) < needed {
                return Err("フレームバッファ長が不足しています".to_string());
            }

            // SAFETY: current_len >= needed かつ data_ptr != null を確認済み。
            let src = unsafe { std::slice::from_raw_parts(data_ptr, current_len as usize) };
            let out_len = row_bytes
                .checked_mul(height as usize)
                .ok_or_else(|| "出力バッファ長がオーバーフローしました".to_string())?;
            let mut out = vec![0u8; out_len];
            let is_bottom_up = stride < 0;
            for y in 0..(height as usize) {
                let src_row_idx = if is_bottom_up {
                    (height as usize - 1) - y
                } else {
                    y
                };
                let s_off = src_row_idx * abs_stride;
                let d_off = y * row_bytes;
                out[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
            }
            Ok(out)
        })();

        // SAFETY: Lock 成功後に必ず対応する Unlock を呼ぶ。
        unsafe {
            let _ = buffer.Unlock();
        }
        res
    }

    pub(super) fn downscale_bgra_if_needed(
        width: u32,
        height: u32,
        mut bgra: Vec<u8>,
        max_w: u32,
        max_h: u32,
        resizer: &mut Resizer,
    ) -> (u32, u32, Vec<u8>) {
        let Some((dst_w, dst_h)) =
            crate::image_util::compute_downscale_target(width, height, max_w, max_h)
        else {
            return (width, height, bgra);
        };
        let Ok(src_img) = Image::from_vec_u8(width, height, bgra, PixelType::U8x4) else {
            return (width, height, Vec::new());
        };
        let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
        // Media Foundation の RGB32 出力はアルファが 0 のことがあるため、
        // デフォルトの mul_div_alpha=true による RGB 黒潰れを防ぐため use_alpha(false) を指定する。
        let options = ResizeOptions::new()
            .use_alpha(false)
            .resize_alg(ResizeAlg::Convolution(
                fast_image_resize::FilterType::Mitchell,
            ));
        if resizer.resize(&src_img, &mut dst_img, &options).is_ok() {
            (dst_w, dst_h, dst_img.into_vec())
        } else {
            bgra = src_img.into_vec();
            (width, height, bgra)
        }
    }

    /// D3D11VA ハードウェアデコード経路を優先試行し、非対応環境または初回デコード前の失敗時は
    /// 従来のソフトウェア RGB32 再生ループへシームレスにフォールバックする。
    /// `ArchivePage` / `File` は必要になるまでバイト列を複製せず、再生中の二重保持を防ぐ。
    pub fn run_playback_loop_auto(
        generation: u64,
        source: WmfVideoSource,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
        target_box: &AtomicU64,
        tx: &flume::Sender<VideoFrameEvent>,
    ) -> Result<(), String> {
        let can_reopen = !matches!(source, WmfVideoSource::Bytes(_));
        if let Some(gpu) = GpuMediaContext::get_or_init() {
            if gpu.video_supported {
                let (d3d_source, reopen_source) = if can_reopen {
                    let resolved = super::resolve_video_source(source.clone(), Some(cancelled))?;
                    (resolved, Some(source))
                } else {
                    (source, None)
                };
                match run_d3d11va_playback_loop(
                    generation,
                    &gpu,
                    d3d_source,
                    !can_reopen,
                    cancelled,
                    paused,
                    tx,
                ) {
                    Ok(()) => return Ok(()),
                    Err(D3d11PlaybackError::FallbackToSoftware(Some(fallback_src))) => {
                        if cancelled.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        return run_playback_loop(
                            generation,
                            fallback_src,
                            cancelled,
                            paused,
                            target_box,
                            tx,
                        );
                    }
                    Err(D3d11PlaybackError::FallbackToSoftware(None)) => {
                        let Some(src) = reopen_source else {
                            return Err("動画デコーダのフォールバックソースが解放済みです".to_string());
                        };
                        if cancelled.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        let resolved = super::resolve_video_source(src, Some(cancelled))?;
                        return run_playback_loop(
                            generation,
                            resolved,
                            cancelled,
                            paused,
                            target_box,
                            tx,
                        );
                    }
                    Err(D3d11PlaybackError::Fatal(msg)) => return Err(msg),
                }
            }
        }
        let resolved = super::resolve_video_source(source, Some(cancelled))?;
        run_playback_loop(generation, resolved, cancelled, paused, target_box, tx)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::media::gpu_context::{align_video_dimension, VideoSharedFormat};
        use super::super::d3d11::{classify_color_space, compute_aperture_uv_rect};

        #[test]
        fn downscale_bgra_preserves_rgb_and_skips_when_within_bounds() {
            let width = 80u32;
            let height = 40u32;
            let mut bgra = Vec::with_capacity((width * height * 4) as usize);
            for y in 0..height {
                for x in 0..width {
                    // 左右で色を変えた非均一 BGRA（Media Foundation RGB32 相当 alpha = 0）
                    let b = if x < width / 2 { 120 } else { 20 };
                    let g = if y < height / 2 { 180 } else { 60 };
                    bgra.extend_from_slice(&[b, g, 220, 0]);
                }
            }
            let mut resizer = Resizer::new();
            let (dw, dh, scaled) =
                downscale_bgra_if_needed(width, height, bgra.clone(), 40, 20, &mut resizer);
            assert_eq!((dw, dh), (40, 20));
            assert_eq!(scaled.len(), (40 * 20 * 4) as usize);
            assert_eq!(&scaled[0..4], &[120, 180, 220, 0]);
            // 右上象限の代表画素も RGB が保持され alpha=0 のまま縮小されること（不透明化は bgra_buffer_to_render_image の責務）
            let right_idx = 35 * 4;
            assert_eq!(&scaled[right_idx..right_idx + 4], &[20, 180, 220, 0]);

            // 縮小不要パスではサイズとバッファが維持されること
            let (nw, nh, same) =
                downscale_bgra_if_needed(width, height, bgra.clone(), 160, 80, &mut resizer);
            assert_eq!((nw, nh), (width, height));
            assert_eq!(same, bgra);
        }

        #[test]
        fn classify_frame_timing_handles_wait_present_drop_and_cap() {
            use super::super::{classify_frame_timing, FrameTiming};

            // 予定時刻より前なら差分だけ待機
            assert_eq!(
                classify_frame_timing(Duration::from_millis(10), Duration::from_millis(16), 0),
                FrameTiming::Wait(Duration::from_millis(6))
            );
            // 予定時刻ちょうど〜16ms以内の遅れは即提示
            assert_eq!(
                classify_frame_timing(Duration::from_millis(16), Duration::from_millis(16), 0),
                FrameTiming::PresentNow
            );
            assert_eq!(
                classify_frame_timing(Duration::from_millis(32), Duration::from_millis(16), 0),
                FrameTiming::PresentNow
            );
            // 16ms超の遅れはドロップ
            assert_eq!(
                classify_frame_timing(Duration::from_millis(33), Duration::from_millis(16), 0),
                FrameTiming::Drop
            );
            // 連続ドロップ上限到達時はブラックアウト防止で提示へ倒す
            assert_eq!(
                classify_frame_timing(Duration::from_millis(100), Duration::from_millis(16), 5),
                FrameTiming::PresentNow
            );
        }

        #[test]
        fn align_video_dimension_aligns_yuv_formats_to_even() {
            assert_eq!(align_video_dimension(1919, VideoSharedFormat::Nv12), 1920);
            assert_eq!(align_video_dimension(1080, VideoSharedFormat::Nv12), 1080);
            assert_eq!(align_video_dimension(1081, VideoSharedFormat::P010), 1082);
            assert_eq!(align_video_dimension(1919, VideoSharedFormat::Bgra8), 1919);
        }

        #[test]
        fn compute_aperture_uv_rect_handles_crop_and_padding_fallback() {
            // 明示アパーチャあり（1920x1088 テクスチャ中 1920x1080）
            let uv = compute_aperture_uv_rect(
                Some((0.0, 0.0, 1920.0, 1080.0)),
                1920,
                1080,
                1920,
                1088,
            );
            assert_eq!(uv[0], 0.0);
            assert_eq!(uv[1], 0.0);
            assert_eq!(uv[2], 1.0);
            assert!((uv[3] - 1080.0 / 1088.0).abs() < 1e-6);

            // アパーチャなしでも logical_h < tex_h ならパディング除去へフォールバック
            let fallback = compute_aperture_uv_rect(None, 1920, 1080, 1920, 1088);
            assert_eq!(fallback, uv);

            // 一致時はフルレンジ
            assert_eq!(
                compute_aperture_uv_rect(None, 1920, 1080, 1920, 1080),
                [0.0, 0.0, 1.0, 1.0]
            );
        }

        #[test]
        fn classify_color_space_distinguishes_sdr_hdr_and_range() {
            assert_eq!(
                classify_color_space(9, 15, 2),
                (true, gpui::WindowsSurfaceColorSpace::Bt2020PqHdr)
            );
            assert_eq!(
                classify_color_space(9, 15, 1),
                (true, gpui::WindowsSurfaceColorSpace::Bt2020PqHdrFull)
            );
            assert_eq!(
                classify_color_space(1, 5, 1),
                (false, gpui::WindowsSurfaceColorSpace::Bt709Full)
            );
            assert_eq!(
                classify_color_space(1, 5, 2),
                (false, gpui::WindowsSurfaceColorSpace::Bt709Limited)
            );
        }
    }
}
