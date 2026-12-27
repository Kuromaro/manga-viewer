use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::image_util::VisualFrame;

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
        win_impl::extract_first_frame_jpeg_win(source, max_width, max_height)
    }
    #[cfg(not(windows))]
    {
        let _ = (source, max_width, max_height);
        Err("動画サムネイル抽出は Windows 環境のみ対応しています".to_string())
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::OsStr;
    use std::io::Cursor;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use fast_image_resize::images::Image;
    use fast_image_resize::{PixelType, ResizeAlg, ResizeOptions, Resizer};
    use image::codecs::jpeg::JpegEncoder;
    use image::{ExtendedColorType, ImageEncoder};
    use windows::core::{Interface, GUID, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, S_FALSE, S_OK};
    use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_TEXTURE2D_DESC};
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType,
        IMFSample, IMFSourceReader, MFCreateAttributes, MFCreateDXGIDeviceManager,
        MFCreateMFByteStreamOnStream, MFCreateMediaType, MFCreateSourceReaderFromByteStream,
        MFCreateSourceReaderFromURL, MFShutdown, MFStartup, MFVideoFormat_NV12,
        MFVideoFormat_P010, MFVideoFormat_RGB32, MFMediaType_Video, MFSTARTUP_NOSOCKET,
        MFVideoArea, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
        MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
        MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
        MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
        MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::System::Threading::{
        CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
    };
    use windows::Win32::UI::Shell::SHCreateMemStream;

    use super::{classify_frame_timing, FrameTiming, VideoFrameEvent, WmfVideoSource};
    use crate::image_util::{bgra_buffer_to_render_image, VisualFrame};
    use crate::media::gpu_context::{GpuMediaContext, SharedVideoSlot, VideoSharedFormat};

    const MAX_RENDER_SIDE: u32 = 1920;
    const MAX_VIDEO_DIMENSION: u32 = 16_384;
    const MAX_VIDEO_PIXELS: u64 = 100_000_000;
    const VIDEO_RING_SLOT_COUNT: usize = 6;

    /// `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` による 1ms 精度待機ヘルパー
    struct HighResSleeper {
        timer: Option<HANDLE>,
    }

    impl HighResSleeper {
        fn new() -> Self {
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

        fn sleep(&self, dur: Duration) {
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

    struct ComMfGuard {
        com_initialized: bool,
        mf_started: bool,
    }

    impl ComMfGuard {
        fn init() -> Result<Self, String> {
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

    fn create_source_reader(source: &WmfVideoSource) -> Result<IMFSourceReader, String> {
        let mut attrs_opt: Option<IMFAttributes> = None;
        // SAFETY: MFCreateAttributes に有効な出力ポインタを渡す。
        unsafe { MFCreateAttributes(&mut attrs_opt, 1) }
            .map_err(|e| format!("MFCreateAttributes 失敗: {}", e))?;
        let attrs = attrs_opt.ok_or_else(|| "IMFAttributes の取得に失敗".to_string())?;
        // SAFETY: YUV -> RGB32 変換を有効化する属性を設定する。
        unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }
            .map_err(|e| format!("VIDEO_PROCESSING 属性設定失敗: {}", e))?;

        let reader = match source {
            WmfVideoSource::File(path) => {
                let wide: Vec<u16> = OsStr::new(path)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                // SAFETY: NUL 終端されたファイルパス文字列と属性を渡す。
                unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attrs) }
                    .map_err(|e| format!("動画ファイルオープン失敗: {}", e))?
            }
            WmfVideoSource::Bytes(bytes) => {
                if u32::try_from(bytes.len()).is_err() {
                    return Err("メモリ動画サイズが上限を超えています".to_string());
                }
                // SAFETY: メモリスライスから IStream を生成する。
                let stream = unsafe { SHCreateMemStream(Some(bytes)) }
                    .ok_or_else(|| "SHCreateMemStream 失敗".to_string())?;
                // SAFETY: IStream を IMFByteStream へラップする。
                let byte_stream = unsafe { MFCreateMFByteStreamOnStream(&stream) }
                    .map_err(|e| format!("MFCreateMFByteStreamOnStream 失敗: {}", e))?;
                // SAFETY: IMFByteStream からソースリーダーを構築する。
                unsafe { MFCreateSourceReaderFromByteStream(&byte_stream, &attrs) }
                    .map_err(|e| format!("メモリ動画オープン失敗: {}", e))?
            }
            WmfVideoSource::ArchivePage { .. } => {
                return Err("未解決のアーカイブ動画ソースです".to_string());
            }
        };

        let out_type: IMFMediaType =
            // SAFETY: 空のメディアタイプオブジェクトを生成する。
            unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType 失敗: {}", e))?;
        // SAFETY: 出力メディアタイプとして RGB32 (BGRA32 配列) を指定する。
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("MAJOR_TYPE 設定失敗: {}", e))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| format!("SUBTYPE 設定失敗: {}", e))?;
            reader
                .SetCurrentMediaType(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    None,
                    &out_type,
                )
                .map_err(|e| format!("非対応の動画コーデックです: {}", e))?;
        }

        Ok(reader)
    }

    fn read_video_geometry(reader: &IMFSourceReader) -> Result<(u32, u32, i32), String> {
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

    fn extract_bgra_pixels(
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

    fn downscale_bgra_if_needed(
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
                if can_reopen {
                    let resolved = super::resolve_video_source(source.clone(), Some(cancelled))?;
                    match run_d3d11va_playback_loop(
                        generation,
                        &gpu,
                        resolved,
                        false,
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
                            if cancelled.load(Ordering::Relaxed) {
                                return Ok(());
                            }
                        }
                        Err(D3d11PlaybackError::Fatal(msg)) => return Err(msg),
                    }
                } else {
                    match run_d3d11va_playback_loop(
                        generation,
                        &gpu,
                        source,
                        true,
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
                            return Err("動画デコーダのフォールバックソースが解放済みです".to_string());
                        }
                        Err(D3d11PlaybackError::Fatal(msg)) => return Err(msg),
                    }
                }
            }
        }
        let resolved = super::resolve_video_source(source, Some(cancelled))?;
        run_playback_loop(generation, resolved, cancelled, paused, target_box, tx)
    }

    enum D3d11PlaybackError {
        FallbackToSoftware(Option<WmfVideoSource>),
        Fatal(String),
    }

    fn align_video_dimension(val: u32, format: VideoSharedFormat) -> u32 {
        match format {
            VideoSharedFormat::Nv12 | VideoSharedFormat::P010 => (val + 1) & !1,
            VideoSharedFormat::Bgra8 | VideoSharedFormat::Rgba8 => val,
        }
    }

    fn create_source_reader_from_source(
        source: &WmfVideoSource,
        attrs: &IMFAttributes,
    ) -> Result<IMFSourceReader, String> {
        match source {
            WmfVideoSource::File(path) => {
                let wide: Vec<u16> = OsStr::new(path)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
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

    fn compute_aperture_uv_rect(
        area: Option<(f32, f32, f32, f32)>,
        logical_w: u32,
        logical_h: u32,
        tex_w: u32,
        tex_h: u32,
    ) -> [f32; 4] {
        if tex_w == 0 || tex_h == 0 {
            return [0.0, 0.0, 1.0, 1.0];
        }
        if let Some((x0, y0, w, h)) = area {
            if w > 0.0 && h > 0.0 && x0 >= 0.0 && y0 >= 0.0
                && x0 + w <= tex_w as f32 + 1.0
                && y0 + h <= tex_h as f32 + 1.0
            {
                return [
                    (x0 / tex_w as f32).clamp(0.0, 1.0),
                    (y0 / tex_h as f32).clamp(0.0, 1.0),
                    ((x0 + w) / tex_w as f32).clamp(0.0, 1.0),
                    ((y0 + h) / tex_h as f32).clamp(0.0, 1.0),
                ];
            }
        }
        // アパーチャ未設定時でもデコーダ出力がマクロブロック境界でパディングされていれば論理サイズへクロップ
        if logical_w > 0 && logical_h > 0 && (logical_w < tex_w || logical_h < tex_h) {
            return [
                0.0,
                0.0,
                (logical_w as f32 / tex_w as f32).clamp(0.0, 1.0),
                (logical_h as f32 / tex_h as f32).clamp(0.0, 1.0),
            ];
        }
        [0.0, 0.0, 1.0, 1.0]
    }

    fn read_aperture_uv_rect(
        media_type: &IMFMediaType,
        logical_w: u32,
        logical_h: u32,
        tex_w: u32,
        tex_h: u32,
    ) -> [f32; 4] {
        let mut area_bytes = [0u8; std::mem::size_of::<MFVideoArea>()];
        let mut blob_size = 0u32;
        let ok = unsafe {
            media_type.GetBlob(
                &MF_MT_MINIMUM_DISPLAY_APERTURE,
                &mut area_bytes,
                Some(&mut blob_size),
            )
        }
        .is_ok();
        let area = if ok && (blob_size as usize) >= std::mem::size_of::<MFVideoArea>() {
            // SAFETY: area_bytes は MFVideoArea と同サイズで GetBlob により初期化済み。
            let raw: MFVideoArea =
                unsafe { std::ptr::read_unaligned(area_bytes.as_ptr() as *const _) };
            let x0 = raw.OffsetX.value as f32 + raw.OffsetX.fract as f32 / 65536.0;
            let y0 = raw.OffsetY.value as f32 + raw.OffsetY.fract as f32 / 65536.0;
            let w = raw.Area.cx as f32;
            let h = raw.Area.cy as f32;
            Some((x0, y0, w, h))
        } else {
            None
        };
        compute_aperture_uv_rect(area, logical_w, logical_h, tex_w, tex_h)
    }

    fn classify_color_space(
        primaries: u32,
        transfer: u32,
        nominal_range: u32,
    ) -> (bool, gpui::WindowsSurfaceColorSpace) {
        // MFVideoPrimaries_BT2020 = 9, MFVideoTransFunc_2084 = 15, MFNominalRange_0_255 = 1
        let is_hdr = primaries == 9 && transfer == 15;
        if is_hdr {
            let cs = if nominal_range == 1 {
                gpui::WindowsSurfaceColorSpace::Bt2020PqHdrFull
            } else {
                gpui::WindowsSurfaceColorSpace::Bt2020PqHdr
            };
            (true, cs)
        } else if nominal_range == 1 {
            (false, gpui::WindowsSurfaceColorSpace::Bt709Full)
        } else {
            (false, gpui::WindowsSurfaceColorSpace::Bt709Limited)
        }
    }

    fn detect_video_color_space(
        media_type: &IMFMediaType,
    ) -> Option<(bool, gpui::WindowsSurfaceColorSpace)> {
        let primaries = unsafe { media_type.GetUINT32(&MF_MT_VIDEO_PRIMARIES) }.ok();
        let transfer = unsafe { media_type.GetUINT32(&MF_MT_TRANSFER_FUNCTION) }.ok();
        let nominal_range = unsafe { media_type.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE) }.ok();
        if primaries.is_none() && transfer.is_none() && nominal_range.is_none() {
            return None;
        }
        Some(classify_color_space(
            primaries.unwrap_or(0),
            transfer.unwrap_or(0),
            nominal_range.unwrap_or(2),
        ))
    }

    fn run_d3d11va_playback_loop(
        generation: u64,
        gpu: &GpuMediaContext,
        source: WmfVideoSource,
        keep_fallback: bool,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
        tx: &flume::Sender<VideoFrameEvent>,
    ) -> Result<(), D3d11PlaybackError> {
        let _guard = ComMfGuard::init().map_err(D3d11PlaybackError::Fatal)?;
        let mut reset_token = 0u32;
        let mut dev_mgr_opt: Option<IMFDXGIDeviceManager> = None;
        if unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut dev_mgr_opt) }.is_err() {
            return Err(D3d11PlaybackError::FallbackToSoftware(Some(source)));
        }
        let Some(dev_mgr) = dev_mgr_opt else {
            return Err(D3d11PlaybackError::FallbackToSoftware(Some(source)));
        };
        if unsafe { dev_mgr.ResetDevice(&gpu.device, reset_token) }.is_err() {
            return Err(D3d11PlaybackError::FallbackToSoftware(Some(source)));
        }

        let mut attrs_opt: Option<IMFAttributes> = None;
        if unsafe { MFCreateAttributes(&mut attrs_opt, 3) }.is_err() {
            return Err(D3d11PlaybackError::FallbackToSoftware(Some(source)));
        }
        let Some(attrs) = attrs_opt else {
            return Err(D3d11PlaybackError::FallbackToSoftware(Some(source)));
        };
        let attrs_ok = unsafe {
            attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &dev_mgr).is_ok()
                && attrs
                    .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                    .is_ok()
                && attrs
                    .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                    .is_ok()
        };
        if !attrs_ok {
            return Err(D3d11PlaybackError::FallbackToSoftware(Some(source)));
        }

        let reader = match create_source_reader_from_source(&source, &attrs) {
            Ok(r) => r,
            Err(_) => return Err(D3d11PlaybackError::FallbackToSoftware(Some(source))),
        };
        // `File` / `ArchivePage` は再オープン可能なため即解放し、`Bytes` のみ初回フレーム送出まで保持してフォールバックに備える
        let mut fallback_source = if matches!(source, WmfVideoSource::Bytes(_)) {
            Some(source)
        } else {
            None
        };

        let native_type = unsafe {
            reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
        }
        .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
        let (prefer_hdr, mut color_space) = detect_video_color_space(&native_type)
            .unwrap_or((false, gpui::WindowsSurfaceColorSpace::Bt709Limited));

        let chosen_format = if prefer_hdr {
            if set_reader_subtype(&reader, &MFVideoFormat_P010).is_ok() {
                VideoSharedFormat::P010
            } else {
                color_space = gpui::WindowsSurfaceColorSpace::Bt709Limited;
                set_reader_subtype(&reader, &MFVideoFormat_NV12)
                    .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
                VideoSharedFormat::Nv12
            }
        } else {
            set_reader_subtype(&reader, &MFVideoFormat_NV12)
                .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
            VideoSharedFormat::Nv12
        };

        let mut current_type = unsafe {
            reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
        }
        .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
        let (mut width, mut height, _) = read_video_geometry(&reader)
            .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
        let mut uv_rect = read_aperture_uv_rect(&current_type, width, height, width, height);
        let mut media_type_dirty = false;

        let mut ring: Vec<SharedVideoSlot> = gpu
            .create_video_ring_slots(width, height, chosen_format, VIDEO_RING_SLOT_COUNT)
            .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
        let mut ring_idx = 0usize;

        let sleeper = HighResSleeper::new();
        let mut base_wall: Option<Instant> = None;
        let mut base_pts_100ns: Option<i64> = None;
        let mut decoded_in_cycle = false;
        let mut sent_any_frame = false;
        let mut consecutive_drops = 0u32;

        while !cancelled.load(Ordering::Relaxed) {
            if !gpu.is_device_alive() {
                return Err(D3d11PlaybackError::FallbackToSoftware(fallback_source.take()));
            }
            if paused.load(Ordering::Relaxed) {
                base_wall = None;
                base_pts_100ns = None;
                consecutive_drops = 0;
                sleeper.sleep(Duration::from_millis(50));
                continue;
            }

            let mut flags: u32 = 0;
            let mut timestamp_100ns: i64 = 0;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp_100ns),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| {
                if !sent_any_frame {
                    D3d11PlaybackError::FallbackToSoftware(fallback_source.take())
                } else {
                    D3d11PlaybackError::Fatal(format!("ReadSample 失敗: {}", e))
                }
            })?;

            if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                let geom = read_video_geometry(&reader).map_err(|e| {
                    if !sent_any_frame {
                        D3d11PlaybackError::FallbackToSoftware(fallback_source.take())
                    } else {
                        D3d11PlaybackError::Fatal(e)
                    }
                })?;
                width = geom.0;
                height = geom.1;
                if let Ok(cur_mt) = unsafe {
                    reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                } {
                    if let Some((is_hdr, cs)) = detect_video_color_space(&cur_mt) {
                        if (chosen_format == VideoSharedFormat::P010 && is_hdr)
                            || (chosen_format == VideoSharedFormat::Nv12 && !is_hdr)
                        {
                            color_space = cs;
                        }
                    }
                    current_type = cur_mt;
                }
                // パディング付きテクスチャでの二重再確保を避けるため、実テクスチャ寸法確認時に反映する
                media_type_dirty = true;
            }

            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                if !decoded_in_cycle {
                    if !sent_any_frame {
                        return Err(D3d11PlaybackError::FallbackToSoftware(
                            fallback_source.take(),
                        ));
                    }
                    return Err(D3d11PlaybackError::Fatal(
                        "再生可能な動画フレームがありません".to_string(),
                    ));
                }
                let pos = PROPVARIANT::from(0i64);
                if unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pos) }.is_err() {
                    break;
                }
                base_wall = None;
                base_pts_100ns = None;
                decoded_in_cycle = false;
                consecutive_drops = 0;
                continue;
            }

            let Some(sample) = sample_opt else {
                continue;
            };

            // 高精度ペーシング＆フレームドロップ判定（コピー前に判定して GPU 帯域も節約）
            let mut drop_frame = false;
            let mut broke_for_pause = false;
            if let (Some(bw), Some(bp)) = (base_wall, base_pts_100ns) {
                if timestamp_100ns < bp || timestamp_100ns.saturating_sub(bp) > 10 * 10_000_000 {
                    base_wall = Some(Instant::now());
                    base_pts_100ns = Some(timestamp_100ns);
                    consecutive_drops = 0;
                } else {
                    let delta_100ns = timestamp_100ns.saturating_sub(bp).max(0) as u64;
                    let target_elapsed = Duration::from_micros(delta_100ns / 10);
                    loop {
                        if cancelled.load(Ordering::Relaxed) {
                            break;
                        }
                        if paused.load(Ordering::Relaxed) {
                            broke_for_pause = true;
                            break;
                        }
                        match classify_frame_timing(bw.elapsed(), target_elapsed, consecutive_drops)
                        {
                            FrameTiming::Wait(wait_dur) => {
                                sleeper.sleep(wait_dur.min(Duration::from_millis(25)));
                            }
                            FrameTiming::Drop => {
                                drop_frame = true;
                                consecutive_drops += 1;
                                break;
                            }
                            FrameTiming::PresentNow => {
                                consecutive_drops = 0;
                                break;
                            }
                        }
                    }
                }
            } else {
                base_wall = Some(Instant::now());
                base_pts_100ns = Some(timestamp_100ns);
            }

            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            if broke_for_pause {
                base_wall = None;
                base_pts_100ns = None;
                continue;
            }
            if drop_frame {
                decoded_in_cycle = true;
                continue;
            }

            let media_buf: IMFMediaBuffer = unsafe { sample.GetBufferByIndex(0) }
                .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
            let dxgi_buf: IMFDXGIBuffer = media_buf
                .cast()
                .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
            let mut raw_tex_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            unsafe { dxgi_buf.GetResource(&ID3D11Texture2D::IID, &mut raw_tex_ptr) }
                .map_err(|_| D3d11PlaybackError::FallbackToSoftware(fallback_source.take()))?;
            if raw_tex_ptr.is_null() {
                return Err(D3d11PlaybackError::FallbackToSoftware(fallback_source.take()));
            }
            // SAFETY: GetResource が AddRef 済み ID3D11Texture2D ポインタを返したことを検証済み。
            let src_tex: ID3D11Texture2D = unsafe { ID3D11Texture2D::from_raw(raw_tex_ptr) };
            let subresource = unsafe { dxgi_buf.GetSubresourceIndex() }.unwrap_or(0);

            // テクスチャ実フォーマット・実寸法（NV12/P010 は偶数アライメント後）を検証し必要時のみリングを更新
            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { src_tex.GetDesc(&mut src_desc) };
            if src_desc.Format != chosen_format.dxgi_format() {
                let msg = format!(
                    "デコーダ出力フォーマット不一致: expected={:?}, actual={:?}",
                    chosen_format.dxgi_format(),
                    src_desc.Format
                );
                return Err(if !sent_any_frame {
                    D3d11PlaybackError::FallbackToSoftware(fallback_source.take())
                } else {
                    D3d11PlaybackError::Fatal(msg)
                });
            }
            let target_w = align_video_dimension(src_desc.Width.max(1), chosen_format);
            let target_h = align_video_dimension(src_desc.Height.max(1), chosen_format);
            let size_changed = ring[0].width != target_w || ring[0].height != target_h;
            if size_changed {
                ring = gpu
                    .create_video_ring_slots(target_w, target_h, chosen_format, VIDEO_RING_SLOT_COUNT)
                    .map_err(|e| {
                        if !sent_any_frame {
                            D3d11PlaybackError::FallbackToSoftware(fallback_source.take())
                        } else {
                            D3d11PlaybackError::Fatal(e)
                        }
                    })?;
                ring_idx = 0;
            }
            if size_changed || media_type_dirty {
                uv_rect = read_aperture_uv_rect(&current_type, width, height, target_w, target_h);
                media_type_dirty = false;
            }

            // UI 表示中やチャネル滞留中のスロットを上書きしないよう、未使用スロットのみ選択する。
            // 全スロット使用中の場合は短時間だけ待機バックプレッシャーを入れて無駄な破棄・空回りを防ぐ。
            let mut found_rel_idx = (0..ring.len())
                .find(|&off| ring[(ring_idx + off) % ring.len()].is_available_for_write());
            if found_rel_idx.is_none() {
                for _ in 0..8 {
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(2));
                    found_rel_idx = (0..ring.len())
                        .find(|&off| ring[(ring_idx + off) % ring.len()].is_available_for_write());
                    if found_rel_idx.is_some() {
                        break;
                    }
                }
            }
            let Some(rel_idx) = found_rel_idx else {
                consecutive_drops += 1;
                decoded_in_cycle = true;
                continue;
            };
            let chosen_idx = (ring_idx + rel_idx) % ring.len();
            ring_idx = (chosen_idx + 1) % ring.len();
            let active_slot = &ring[chosen_idx];
            let copied = active_slot
                .try_copy_from_subresource(&gpu.context, &src_tex, subresource, None, 16)
                .map_err(|e| {
                    if !sent_any_frame {
                        D3d11PlaybackError::FallbackToSoftware(fallback_source.take())
                    } else {
                        D3d11PlaybackError::Fatal(e)
                    }
                })?;
            if !copied {
                consecutive_drops += 1;
                decoded_in_cycle = true;
                continue;
            }

            decoded_in_cycle = true;
            sent_any_frame = true;
            if !keep_fallback {
                fallback_source = None;
            }

            let display_w = ((uv_rect[2] - uv_rect[0]) * active_slot.width as f32)
                .round()
                .max(1.0) as u32;
            let display_h = ((uv_rect[3] - uv_rect[1]) * active_slot.height as f32)
                .round()
                .max(1.0) as u32;
            let frame = VisualFrame::GpuSurface {
                handle: active_slot.handle.clone(),
                params: gpui::WindowsSurfaceParams {
                    uv_rect,
                    transform_flags: 0,
                    format: chosen_format.surface_format(),
                    color_space,
                    filter: gpui::WindowsSurfaceFilter::Linear,
                    opacity: 1.0,
                    checkerboard_mode: 0,
                },
                width: display_w,
                height: display_h,
            };
            if tx
                .send(VideoFrameEvent::Frame {
                    generation,
                    image: frame,
                })
                .is_err()
            {
                break;
            }
        }

        Ok(())
    }

    fn set_reader_subtype(reader: &IMFSourceReader, subtype: &GUID) -> Result<(), String> {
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

    pub fn run_playback_loop(
        generation: u64,
        source: WmfVideoSource,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
        target_box: &AtomicU64,
        tx: &flume::Sender<VideoFrameEvent>,
    ) -> Result<(), String> {
        let _guard = ComMfGuard::init()?;
        let reader = create_source_reader(&source)?;
        // SHCreateMemStream が内部コピーを完了しているため Rust 側バッファを即時解放する
        drop(source);
        let (mut width, mut height, mut stride) = read_video_geometry(&reader)?;
        let mut resizer = Resizer::new();

        let mut base_wall: Option<Instant> = None;
        let mut base_pts_100ns: Option<i64> = None;
        let mut decoded_in_cycle = false;

        while !cancelled.load(Ordering::Relaxed) {
            if paused.load(Ordering::Relaxed) {
                base_wall = None;
                base_pts_100ns = None;
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }

            let mut flags: u32 = 0;
            let mut timestamp_100ns: i64 = 0;
            let mut sample_opt: Option<IMFSample> = None;
            // SAFETY: ReadSample へ有効な出力ポインタを渡す。
            unsafe {
                reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp_100ns),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("ReadSample 失敗: {}", e))?;

            if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                let geom = read_video_geometry(&reader)?;
                width = geom.0;
                height = geom.1;
                stride = geom.2;
            }

            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                if !decoded_in_cycle {
                    return Err("再生可能な動画フレームがありません".to_string());
                }
                // 先頭へシークしてループ再生（失敗時は無限スピン防止のため終了）
                let pos = PROPVARIANT::from(0i64);
                // SAFETY: GUID_NULL (= zeroed) で 100ns 単位の先頭シークを実行。
                if unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pos) }.is_err() {
                    break;
                }
                base_wall = None;
                base_pts_100ns = None;
                decoded_in_cycle = false;
                continue;
            }

            let Some(sample) = sample_opt else {
                continue;
            };

            let bgra = extract_bgra_pixels(&sample, width, height, stride)?;
            let (max_w, max_h) = crate::image_util::unpack_target_box(
                target_box.load(Ordering::Relaxed),
            )
            .map(|(tw, th)| (tw.min(MAX_RENDER_SIDE), th.min(MAX_RENDER_SIDE)))
            .unwrap_or((MAX_RENDER_SIDE, MAX_RENDER_SIDE));
            let (dw, dh, scaled_bgra) =
                downscale_bgra_if_needed(width, height, bgra, max_w, max_h, &mut resizer);
            if scaled_bgra.is_empty() {
                continue;
            }
            decoded_in_cycle = true;

            // タイムスタンプに基づくフレームペーシング（低 FPS 動画でも正確に待機し、PTS 逆行/異常ジャンプはリセット）
            let mut broke_for_pause = false;
            if let (Some(bw), Some(bp)) = (base_wall, base_pts_100ns) {
                if timestamp_100ns < bp {
                    base_wall = Some(Instant::now());
                    base_pts_100ns = Some(timestamp_100ns);
                } else {
                    let delta_100ns = timestamp_100ns.saturating_sub(bp).max(0) as u64;
                    if delta_100ns > 10 * 10_000_000 {
                        base_wall = Some(Instant::now());
                        base_pts_100ns = Some(timestamp_100ns);
                    } else {
                        let target_elapsed = Duration::from_micros(delta_100ns / 10);
                        loop {
                            if cancelled.load(Ordering::Relaxed) {
                                break;
                            }
                            if paused.load(Ordering::Relaxed) {
                                broke_for_pause = true;
                                break;
                            }
                            let elapsed = bw.elapsed();
                            if target_elapsed <= elapsed {
                                break;
                            }
                            let wait = (target_elapsed - elapsed).min(Duration::from_millis(50));
                            std::thread::sleep(wait);
                        }
                    }
                }
            } else {
                base_wall = Some(Instant::now());
                base_pts_100ns = Some(timestamp_100ns);
            }

            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            if broke_for_pause {
                base_wall = None;
                base_pts_100ns = None;
                continue;
            }

            let render_img = bgra_buffer_to_render_image(dw, dh, scaled_bgra)?;
            if tx
                .send(VideoFrameEvent::Frame {
                    generation,
                    image: VisualFrame::CpuImage(render_img),
                })
                .is_err()
            {
                break;
            }
        }

        Ok(())
    }

    pub fn extract_first_frame_jpeg_win(
        source: WmfVideoSource,
        max_width: u32,
        max_height: u32,
    ) -> Result<Vec<u8>, String> {
        let resolved = super::resolve_video_source(source, None)?;
        let _guard = ComMfGuard::init()?;
        let reader = create_source_reader(&resolved)?;
        drop(resolved);
        let (mut width, mut height, mut stride) = read_video_geometry(&reader)?;

        for _ in 0..16 {
            let mut flags: u32 = 0;
            let mut sample_opt: Option<IMFSample> = None;
            // SAFETY: 最初の有効動画サンプルを取得する。
            unsafe {
                reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    None,
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("ReadSample 失敗: {}", e))?;

            if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                let geom = read_video_geometry(&reader)?;
                width = geom.0;
                height = geom.1;
                stride = geom.2;
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                break;
            }
            let Some(sample) = sample_opt else {
                continue;
            };

            let bgra = extract_bgra_pixels(&sample, width, height, stride)?;
            let mut resizer = Resizer::new();
            let (dw, dh, scaled) = downscale_bgra_if_needed(
                width,
                height,
                bgra,
                max_width.max(64),
                max_height.max(64),
                &mut resizer,
            );
            if scaled.is_empty() {
                return Err("サムネイル縮小に失敗".to_string());
            }
            // BGRA -> RGB24 へ変換して JPEG エンコード
            let mut rgb = Vec::with_capacity((dw as usize) * (dh as usize) * 3);
            let (pixels, _) = scaled.as_chunks::<4>();
            for px in pixels {
                rgb.push(px[2]);
                rgb.push(px[1]);
                rgb.push(px[0]);
            }
            let mut out = Cursor::new(Vec::new());
            JpegEncoder::new_with_quality(&mut out, 85)
                .write_image(&rgb, dw, dh, ExtendedColorType::Rgb8)
                .map_err(|e| format!("JPEG エンコード失敗: {}", e))?;
            return Ok(out.into_inner());
        }

        Err("動画フレームを取得できませんでした".to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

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
            let uv = compute_aperture_uv_rect(Some((0.0, 0.0, 1920.0, 1080.0)), 1920, 1080, 1920, 1088);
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
