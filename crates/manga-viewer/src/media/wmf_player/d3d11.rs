//! D3D11VA ハードウェアデコード再生経路

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{Interface, GUID};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_TEXTURE2D_DESC};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
    MFCreateAttributes, MFCreateDXGIDeviceManager, MFVideoArea, MFVideoFormat_NV12,
    MFVideoFormat_P010, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_TRANSFER_FUNCTION,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use super::win_impl::{
    create_source_reader_from_source, read_video_geometry, set_reader_subtype, ComMfGuard,
    HighResSleeper,
};
use super::{classify_frame_timing, FrameTiming, VideoFrameEvent, WmfVideoSource};
use crate::image_util::VisualFrame;
use crate::media::gpu_context::{
    align_video_dimension, GpuMediaContext, SharedVideoSlot, VideoSharedFormat,
};

const VIDEO_RING_SLOT_COUNT: usize = 6;

pub(super) enum D3d11PlaybackError {
    FallbackToSoftware(Option<WmfVideoSource>),
    Fatal(String),
}

pub(super) fn compute_aperture_uv_rect(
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
        if w > 0.0
            && h > 0.0
            && x0 >= 0.0
            && y0 >= 0.0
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

pub(super) fn classify_color_space(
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

pub(super) fn run_d3d11va_playback_loop(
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
                    match classify_frame_timing(bw.elapsed(), target_elapsed, consecutive_drops) {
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
