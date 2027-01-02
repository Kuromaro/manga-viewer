//! ソフトウェア RGB32 動画再生および先頭フレーム JPEG 抽出経路

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use fast_image_resize::Resizer;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::{
    IMFSample, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use super::win_impl::{
    create_source_reader, downscale_bgra_if_needed, extract_bgra_pixels, read_video_geometry,
    ComMfGuard, MAX_RENDER_SIDE,
};
use super::{resolve_video_source, VideoFrameEvent, WmfVideoSource};
use crate::image_util::{bgra_buffer_to_render_image, VisualFrame};

pub(super) fn run_playback_loop(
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
        let (max_w, max_h) = crate::image_util::unpack_target_box(target_box.load(Ordering::Relaxed))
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

pub(super) fn extract_first_frame_jpeg_win(
    source: WmfVideoSource,
    max_width: u32,
    max_height: u32,
) -> Result<Vec<u8>, String> {
    let resolved = resolve_video_source(source, None)?;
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
        let rgb_cap = (dw as usize)
            .checked_mul(dh as usize)
            .and_then(|px| px.checked_mul(3))
            .ok_or_else(|| "サムネイル解像度が上限を超えています".to_string())?;
        let mut rgb = Vec::with_capacity(rgb_cap);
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
