use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use gpui::RenderImage;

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
        image: Arc<RenderImage>,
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
                let res = resolve_video_source(source, Some(&cancel_flag)).and_then(|resolved| {
                    win_impl::run_playback_loop(
                        generation,
                        resolved,
                        &cancel_flag,
                        &pause_flag,
                        &target_box,
                        &tx,
                    )
                });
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
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::{S_FALSE, S_OK};
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSourceReader,
        MFCreateAttributes, MFCreateMFByteStreamOnStream, MFCreateMediaType,
        MFCreateSourceReaderFromByteStream, MFCreateSourceReaderFromURL, MFShutdown, MFStartup,
        MFVideoFormat_RGB32, MFMediaType_Video, MFSTARTUP_NOSOCKET, MF_MT_DEFAULT_STRIDE,
        MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::UI::Shell::SHCreateMemStream;

    use super::{VideoFrameEvent, WmfVideoSource};
    use crate::image_util::bgra_buffer_to_render_image;

    const MAX_RENDER_SIDE: u32 = 1920;
    const MAX_VIDEO_DIMENSION: u32 = 16_384;
    const MAX_VIDEO_PIXELS: u64 = 100_000_000;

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
                    image: render_img,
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
    }
}
