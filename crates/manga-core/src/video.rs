//! Pure Rust 動画サムネイル抽出エンジン
//! 対応フォーマット:
//! - WebM (VP8 / WebP)
//! - MP4 (H.264 Baseline / Main)

use std::borrow::Cow;
use std::io::Cursor;
use std::path::PathBuf;

use media::codec::packet::PacketFlags;
use media::format::demuxer::DemuxerContext;
use media::MediaType;

use crate::error::CoreError;

/// 対応している動画コンテナ形式かどうかを先頭バイト列から判定
pub fn is_supported_video_container(data: &[u8]) -> bool {
    detect_video_container(data).is_some()
}

/// 動画コンテナの種類を検出（"mp4" または "webm"）
pub fn detect_video_container(data: &[u8]) -> Option<&'static str> {
    if data.len() < 12 {
        return None;
    }
    // WebM (EBML ヘッダ: 0x1A 0x45 0xDF 0xA3)
    if data.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some("webm");
    }
    // MP4 (ftyp box: 4バイト長 + b"ftyp")
    if &data[4..8] == b"ftyp" {
        return Some("mp4");
    }
    None
}

/// YUV420p ピクセルプレーンを RGB24 バッファへ変換（ITU-R BT.601 標準）
/// 不正・破損ストリームによるスライス境界外アクセス（パニック・DoS）を防止する安全ガード付き
pub fn yuv420_to_rgb(
    width: usize,
    height: usize,
    y_plane: &[u8],
    u_plane: &[u8],
    v_plane: &[u8],
    y_stride: usize,
    uv_stride: usize,
) -> Vec<u8> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let Ok(w32) = u32::try_from(width) else {
        return Vec::new();
    };
    let Ok(h32) = u32::try_from(height) else {
        return Vec::new();
    };
    if crate::archive::MangaArchive::validate_image_dimensions(w32, h32).is_err() {
        return Vec::new();
    }
    let Some(rgb_len) = width.checked_mul(height).and_then(|p| p.checked_mul(3)) else {
        return Vec::new();
    };

    let Some(required_y) = (height - 1)
        .checked_mul(y_stride)
        .and_then(|v| v.checked_add(width))
    else {
        return Vec::new();
    };
    let max_uv_row = (height - 1) / 2;
    let max_uv_col = (width - 1) / 2;
    let Some(required_uv) = max_uv_row
        .checked_mul(uv_stride)
        .and_then(|v| v.checked_add(max_uv_col))
        .and_then(|v| v.checked_add(1))
    else {
        return Vec::new();
    };

    if y_plane.len() < required_y || u_plane.len() < required_uv || v_plane.len() < required_uv {
        // バッファ長が不足している破損フレームは黒ベタ誤キャッシュを防ぐため空ベクタで拒否 (MV-080)
        return Vec::new();
    }

    let mut rgb = vec![0u8; rgb_len];
    for row in 0..height {
        let y_row = &y_plane[row * y_stride..];
        let uv_row_idx = (row / 2) * uv_stride;
        let u_row = &u_plane[uv_row_idx..];
        let v_row = &v_plane[uv_row_idx..];
        let rgb_row = &mut rgb[row * width * 3..(row + 1) * width * 3];
        for col in 0..width {
            // BT.601 リミテッドレンジ (Y: 16..235) 補正 (MV-080)
            let y = (y_row[col] as i32 - 16).max(0);
            let u = u_row[col / 2] as i32 - 128;
            let v = v_row[col / 2] as i32 - 128;

            let r = ((298 * y + 409 * v + 128) >> 8).clamp(0, 255) as u8;
            let g = ((298 * y - 100 * u - 208 * v + 128) >> 8).clamp(0, 255) as u8;
            let b = ((298 * y + 516 * u + 128) >> 8).clamp(0, 255) as u8;

            let idx = col * 3;
            rgb_row[idx] = r;
            rgb_row[idx + 1] = g;
            rgb_row[idx + 2] = b;
        }
    }
    rgb
}

/// WebM の VP8 キーフレームに RIFF/WEBP ヘッダを付与して単体 WebP バイト列を構築
pub fn wrap_vp8_as_webp(vp8_data: &[u8]) -> Vec<u8> {
    let vp8_len = vp8_data.len();
    let pad = if !vp8_len.is_multiple_of(2) { 1 } else { 0 };
    let Ok(vp8_len_u32) = u32::try_from(vp8_len) else {
        return Vec::new();
    };
    let Some(riff_size_usize) = vp8_len.checked_add(12 + pad) else {
        return Vec::new();
    };
    let Ok(riff_size) = u32::try_from(riff_size_usize) else {
        return Vec::new();
    };

    let mut webp = Vec::with_capacity(20 + vp8_len + pad);
    webp.extend_from_slice(b"RIFF");
    webp.extend_from_slice(&riff_size.to_le_bytes());
    webp.extend_from_slice(b"WEBP");
    webp.extend_from_slice(b"VP8 ");
    webp.extend_from_slice(&vp8_len_u32.to_le_bytes());
    webp.extend_from_slice(vp8_data);
    if pad > 0 {
        webp.push(0);
    }
    webp
}

/// H.264 EBSP（エミュレーション防止バイト `0x00 0x00 0x03` 含む）を RBSP へ変換する
fn ebsp_to_rbsp<'a>(data: &'a [u8]) -> Cow<'a, [u8]> {
    let mut has_emulation = false;
    let mut i = 0;
    while i + 2 < data.len() {
        if data[i] == 0x00 && data[i + 1] == 0x00 && data[i + 2] == 0x03 {
            has_emulation = true;
            break;
        }
        i += 1;
    }
    if !has_emulation {
        return Cow::Borrowed(data);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut idx = 0;
    while idx < data.len() {
        if idx + 2 < data.len()
            && data[idx] == 0x00
            && data[idx + 1] == 0x00
            && data[idx + 2] == 0x03
        {
            out.push(0x00);
            out.push(0x00);
            idx += 3;
        } else {
            out.push(data[idx]);
            idx += 1;
        }
    }
    Cow::Owned(out)
}

/// MP4 `avcC` (`AVCDecoderConfigurationRecord`) から NAL 長バイト幅と SPS/PPS NAL バイト列を抽出する
fn parse_avcc_extradata(extradata: &[u8]) -> (usize, Vec<Vec<u8>>) {
    if extradata.len() < 7 || extradata[0] != 1 {
        return (4, Vec::new());
    }
    let length_size = ((extradata[4] & 0x03) as usize) + 1;
    let num_sps = (extradata[5] & 0x1F) as usize;
    let mut offset = 6usize;
    let mut param_nals = Vec::new();

    for _ in 0..num_sps {
        if offset + 2 > extradata.len() {
            return (length_size, param_nals);
        }
        let sps_len = u16::from_be_bytes([extradata[offset], extradata[offset + 1]]) as usize;
        offset += 2;
        if let Some(end) = offset.checked_add(sps_len) {
            if end <= extradata.len() && sps_len > 0 {
                param_nals.push(extradata[offset..end].to_vec());
                offset = end;
            } else {
                return (length_size, param_nals);
            }
        } else {
            return (length_size, param_nals);
        }
    }

    if offset >= extradata.len() {
        return (length_size, param_nals);
    }
    let num_pps = extradata[offset] as usize;
    offset += 1;
    for _ in 0..num_pps {
        if offset + 2 > extradata.len() {
            break;
        }
        let pps_len = u16::from_be_bytes([extradata[offset], extradata[offset + 1]]) as usize;
        offset += 2;
        if let Some(end) = offset.checked_add(pps_len) {
            if end <= extradata.len() && pps_len > 0 {
                param_nals.push(extradata[offset..end].to_vec());
                offset = end;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    (length_size, param_nals)
}

fn raw_nal_to_unit<'a>(nal_data: &'a [u8]) -> Option<rust_h264::nal::NalUnit<'a>> {
    if nal_data.is_empty() {
        return None;
    }
    let header = nal_data[0];
    if header & 0x80 != 0 {
        return None;
    }
    let nal_ref_idc = (header >> 5) & 0x03;
    let nal_unit_type = rust_h264::nal::NalUnitType::from(header & 0x1F);
    Some(rust_h264::nal::NalUnit {
        nal_ref_idc,
        nal_unit_type,
        rbsp: ebsp_to_rbsp(&nal_data[1..]),
    })
}

/// AVCC（length-prefixed）形式のビットストリームを NAL ユニットに分解
pub fn parse_avcc_to_nals_with_len_size<'a>(
    data: &'a [u8],
    length_size: usize,
) -> Vec<rust_h264::nal::NalUnit<'a>> {
    let mut nals = Vec::new();
    let len_bytes = if matches!(length_size, 1 | 2 | 4) {
        length_size
    } else {
        4
    };
    let mut offset = 0usize;
    while offset.checked_add(len_bytes).is_some_and(|e| e <= data.len()) {
        let len = match len_bytes {
            1 => data[offset] as usize,
            2 => u16::from_be_bytes([data[offset], data[offset + 1]]) as usize,
            _ => u32::from_be_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ]) as usize,
        };
        offset += len_bytes;
        let Some(end) = offset.checked_add(len) else {
            break;
        };
        if end > data.len() || len == 0 {
            break;
        }
        let nal_data = &data[offset..end];
        offset = end;
        if let Some(unit) = raw_nal_to_unit(nal_data) {
            nals.push(unit);
        }
    }
    nals
}

/// AVCC（length-prefixed）形式のビットストリームを NAL ユニットに分解（4 バイト長前提）
pub fn parse_avcc_to_nals<'a>(data: &'a [u8]) -> Vec<rust_h264::nal::NalUnit<'a>> {
    parse_avcc_to_nals_with_len_size(data, 4)
}

/// Pure Rust で動画（WebM / MP4）の先頭キーフレームをデコードし、JPEG サムネイルを生成（パニック隔離付き）
pub fn extract_video_thumbnail_bytes(
    data: &[u8],
    max_w: u32,
    max_h: u32,
) -> Result<Vec<u8>, CoreError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        extract_video_thumbnail_bytes_inner(data, max_w, max_h)
    }))
    .unwrap_or_else(|_| {
        Err(CoreError::UnsupportedFormat(PathBuf::from(
            "Video decoder panicked on untrusted input",
        )))
    })
}

fn extract_video_thumbnail_bytes_inner(
    data: &[u8],
    max_w: u32,
    max_h: u32,
) -> Result<Vec<u8>, CoreError> {
    let container = detect_video_container(data).ok_or_else(|| {
        CoreError::UnsupportedFormat(PathBuf::from("Unsupported or unrecognised video container"))
    })?;

    let cursor = Cursor::new(data);
    let mut ctx = DemuxerContext::new(cursor, container).map_err(|e| {
        CoreError::UnsupportedFormat(PathBuf::from(format!("Demuxer init error: {}", e)))
    })?;

    ctx.read_header().map_err(|e| {
        CoreError::UnsupportedFormat(PathBuf::from(format!("Container header read error: {}", e)))
    })?;

    // 映像トラックを探索
    let video_track = ctx
        .tracks()
        .into_iter()
        .find(|t| t.media_type() == MediaType::Video)
        .ok_or_else(|| CoreError::NoValidImages(PathBuf::from("No video track found in container")))?;

    let video_track_idx = video_track.index();
    let codec_name = video_track.codec_id.as_str().unwrap_or("UNKNOWN").to_string();
    let extradata_bytes: Vec<u8> = match &video_track.params.codec {
        media::codec::CodecParametersType::Decoder(dec) => match &dec.extra_data {
            Some(media::codec::decoder::ExtraData::Raw(bytes)) => bytes.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };

    // 先頭キーフレームパケットを走査（映像トラックパケット100個・全体1,000パケットまで探索: MV-079）
    let mut target_packet = None;
    let mut video_packets_seen = 0usize;
    for _ in 0..1000 {
        match ctx.read_packet() {
            Ok(pkt) => {
                if pkt.track_index == Some(video_track_idx) {
                    video_packets_seen += 1;
                    if pkt.flags.contains(PacketFlags::Key) {
                        target_packet = Some(pkt);
                        break;
                    }
                    if video_packets_seen >= 100 {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }

    let packet = target_packet.ok_or_else(|| {
        CoreError::NoValidImages(PathBuf::from("No video keyframe packet found in container"))
    })?;

    let packet_data = packet.data();
    if packet_data.is_empty() {
        return Err(CoreError::NoValidImages(PathBuf::from("Empty video packet data")));
    }

    // コーデック別デコード
    match codec_name.as_str() {
        "VP8" => {
            // WebM VP8 キーフレームは WebP RIFF ヘッダを付加して image クレートでデコード
            let webp_bytes = wrap_vp8_as_webp(packet_data);
            if webp_bytes.is_empty() {
                return Err(CoreError::NoValidImages(PathBuf::from("Invalid VP8 keyframe length")));
            }
            let dim_reader = image::ImageReader::new(Cursor::new(&webp_bytes))
                .with_guessed_format()
                .map_err(CoreError::Io)?;
            let (w, h) = dim_reader.into_dimensions().map_err(CoreError::Image)?;
            crate::archive::MangaArchive::validate_image_dimensions(w, h)?;
            let mut reader = image::ImageReader::new(Cursor::new(&webp_bytes))
                .with_guessed_format()
                .map_err(CoreError::Io)?;
            reader.limits(crate::archive::build_image_decode_limits());
            let img = reader.decode().map_err(CoreError::Image)?;
            let rgb = img.into_rgb8();
            crate::archive::MangaArchive::resize_rgb8_and_encode_jpeg(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                max_w,
                max_h,
            )
        }
        "H264" => {
            // rust_h264 デコーダによる H.264 NAL デコード
            let mut decoder = rust_h264::decoder::Decoder::new();
            let (nal_len_size, param_nals) = parse_avcc_extradata(&extradata_bytes);
            for raw_param in &param_nals {
                if let Some(unit) = raw_nal_to_unit(raw_param) {
                    let _ = decoder.decode_nal(&unit);
                }
            }

            // AVCC または Annex B（4バイト/3バイト開始コード）を判定して NAL に分解
            let is_annex_b = (packet_data.len() > 4 && packet_data.starts_with(&[0, 0, 0, 1]))
                || (packet_data.len() > 3
                    && packet_data.starts_with(&[0, 0, 1])
                    && extradata_bytes.is_empty());
            let nals = if is_annex_b {
                rust_h264::nal::parse_annex_b(packet_data)
            } else {
                parse_avcc_to_nals_with_len_size(packet_data, nal_len_size)
            };

            let mut decoded_frame = None;
            for nal in &nals {
                if let Ok(Some(frame)) = decoder.decode_nal(nal) {
                    decoded_frame = Some(frame);
                    break;
                }
            }

            let frame = if let Some(f) = decoded_frame {
                f
            } else if let Some(f) = decoder.flush() {
                f
            } else {
                return Err(CoreError::NoValidImages(PathBuf::from("H.264 frame decoding produced no output")));
            };

            let width = frame.width as usize;
            let height = frame.height as usize;
            crate::archive::MangaArchive::validate_image_dimensions(frame.width, frame.height)?;
            let rgb = yuv420_to_rgb(
                width,
                height,
                &frame.y,
                &frame.u,
                &frame.v,
                width,
                width.div_ceil(2),
            );

            crate::archive::MangaArchive::resize_rgb8_and_encode_jpeg(
                &rgb,
                width as u32,
                height as u32,
                max_w,
                max_h,
            )
        }
        "VP9" => {
            // rvp9-decoder による VP9 パケットデコード
            let mut vp9_decoder = rvp9_decoder::Decoder::new();
            let packet_frames = vp9_decoder.parse_packet(packet_data).map_err(|e| {
                CoreError::NoValidImages(PathBuf::from(format!("VP9 parse packet error: {}", e)))
            })?;

            let mut target_frame_buf = None;
            for frame_item in packet_frames {
                if let Ok(frame_buf) = vp9_decoder.decode_frame(&frame_item) {
                    target_frame_buf = Some(frame_buf);
                    break;
                }
            }

            let frame_buf = target_frame_buf.ok_or_else(|| {
                CoreError::NoValidImages(PathBuf::from("VP9 frame decoding produced no output"))
            })?;

            let y = frame_buf.y_plane();
            let u = frame_buf.u_plane();
            let v = frame_buf.v_plane();
            let width = y.width();
            let height = y.height();
            crate::archive::MangaArchive::validate_image_dimensions(
                u32::try_from(width).unwrap_or(u32::MAX),
                u32::try_from(height).unwrap_or(u32::MAX),
            )?;
            let uv_w = width.div_ceil(2);
            let uv_h = height.div_ceil(2);
            if u.width() != uv_w
                || v.width() != uv_w
                || u.height() != uv_h
                || v.height() != uv_h
                || u.stride() != v.stride()
                || y.data().len() < y.stride().saturating_mul(height)
                || u.data().len() < u.stride().saturating_mul(uv_h)
                || v.data().len() < v.stride().saturating_mul(uv_h)
            {
                return Err(CoreError::UnsupportedFormat(PathBuf::from(
                    "Unsupported VP9 chroma format or invalid plane stride",
                )));
            }

            let rgb = yuv420_to_rgb(
                width,
                height,
                y.data(),
                u.data(),
                v.data(),
                y.stride(),
                u.stride(),
            );

            crate::archive::MangaArchive::resize_rgb8_and_encode_jpeg(
                &rgb,
                width as u32,
                height as u32,
                max_w,
                max_h,
            )
        }
        _ => Err(CoreError::UnsupportedFormat(PathBuf::from(format!(
            "Unsupported video codec in Pure Rust: {}",
            codec_name
        )))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_supported_video_container() {
        let fake_webm = [0x1A, 0x45, 0xDF, 0xA3, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(detect_video_container(&fake_webm), Some("webm"));
        assert!(is_supported_video_container(&fake_webm));

        let fake_mp4 = [0x00, 0x00, 0x00, 0x20, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm'];
        assert_eq!(detect_video_container(&fake_mp4), Some("mp4"));
        assert!(is_supported_video_container(&fake_mp4));

        let fake_other = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B];
        assert_eq!(detect_video_container(&fake_other), None);
        assert!(!is_supported_video_container(&fake_other));
    }

    #[test]
    fn test_wrap_vp8_as_webp() {
        let dummy_vp8 = b"dummy_vp8_payload_data";
        let webp = wrap_vp8_as_webp(dummy_vp8);
        assert!(webp.starts_with(b"RIFF"));
        let riff_size = u32::from_le_bytes(webp[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_size, webp.len() - 8);
        assert_eq!(&webp[8..12], b"WEBP");
        assert_eq!(&webp[12..16], b"VP8 ");
        let declared_len = u32::from_le_bytes(webp[16..20].try_into().unwrap()) as usize;
        assert_eq!(declared_len, dummy_vp8.len());
        assert_eq!(&webp[20..], dummy_vp8);

        // 奇数長ペイロード時は RIFF チャンク境界のため 0x00 パディングが 1 バイト付くこと
        let odd_vp8 = b"abc";
        let odd_webp = wrap_vp8_as_webp(odd_vp8);
        assert_eq!(odd_webp.len(), 20 + odd_vp8.len() + 1);
        assert_eq!(
            u32::from_le_bytes(odd_webp[4..8].try_into().unwrap()) as usize,
            odd_webp.len() - 8
        );
        assert_eq!(&odd_webp[20..23], odd_vp8);
        assert_eq!(odd_webp[23], 0);
    }

    #[test]
    fn test_yuv420_to_rgb() {
        let width = 2;
        let height = 2;
        // 完全な黒 (Y=0, U=128, V=128)
        let y = [0, 0, 0, 0];
        let u = [128];
        let v = [128];
        let rgb = yuv420_to_rgb(width, height, &y, &u, &v, width, width / 2);
        assert_eq!(rgb.len(), 12);
        for byte in rgb {
            assert_eq!(byte, 0);
        }
    }

    #[test]
    fn test_yuv420_to_rgb_handles_truncated_or_odd_buffers_without_panic() {
        // 1. バッファが不足している破損データは黒ベタ誤キャッシュを防ぐため空ベクタを返すこと (MV-080)
        let truncated_y = [0, 0]; // 2x2 には4バイト必要だが2バイトしかない
        let u = [128];
        let v = [128];
        let rgb = yuv420_to_rgb(2, 2, &truncated_y, &u, &v, 2, 1);
        assert!(rgb.is_empty());

        // 2. 1x1 の極小奇数サイズでもゼロ除算やパニックを起こさないこと（BT.601 リミテッドレンジ補正後 98）
        let y_1x1 = [100];
        let u_1x1 = [128];
        let v_1x1 = [128];
        let rgb_1x1 = yuv420_to_rgb(1, 1, &y_1x1, &u_1x1, &v_1x1, 1, 1);
        assert_eq!(rgb_1x1.len(), 3);
        assert_eq!(rgb_1x1[0], 98);

        // 3. 幅または高さが0の場合は空バッファを返すこと
        assert!(yuv420_to_rgb(0, 10, &[], &[], &[], 0, 0).is_empty());
        assert!(yuv420_to_rgb(10, 0, &[], &[], &[], 10, 5).is_empty());
    }

    #[test]
    fn test_yuv420_to_rgb_color_and_stride_padding() {
        // y_stride=4 (幅2 + パディング2), uv_stride=2 (幅1 + パディング1)
        let y = [180, 180, 0, 0, 180, 180, 0, 0];
        let u = [90, 0];
        let v = [220, 0];
        let rgb = yuv420_to_rgb(2, 2, &y, &u, &v, 4, 2);
        assert_eq!(rgb.len(), 12);
        // V > 128 なので赤成分が青成分より大きく、パディングの 0 に汚染されていないこと
        assert!(rgb[0] > rgb[2], "expected warm red-ish color, got {:?}", &rgb[0..3]);
        assert_eq!(&rgb[0..3], &rgb[9..12]);
    }

    #[test]
    fn test_resize_and_encode_jpeg() {
        let width = 4;
        let height = 4;
        let rgb = vec![120u8; (width * height * 3) as usize];
        let jpeg =
            crate::archive::MangaArchive::resize_rgb8_and_encode_jpeg(&rgb, width, height, 2, 2)
                .unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let decoded = image::load_from_memory(&jpeg).unwrap().into_rgb8();
        assert_eq!(decoded.dimensions(), (2, 2));
    }

    #[test]
    fn test_avcc_and_ebsp_parsing_edge_cases() {
        // EBSP 0x00 0x00 0x03 0x01 -> RBSP 0x00 0x00 0x01
        let rbsp = ebsp_to_rbsp(&[0x00, 0x00, 0x03, 0x01, 0x02]);
        assert_eq!(rbsp.as_ref(), &[0x00, 0x00, 0x01, 0x02]);

        // forbidden_zero_bit (0x80) が立っている NAL は拒否
        assert!(raw_nal_to_unit(&[0x85, 0x01]).is_none());

        // 1/2/4 バイト長プレフィックス・切り詰め・長さ0
        let nals_1 = parse_avcc_to_nals_with_len_size(&[0x02, 0x65, 0x88, 0x00, 0x65], 1);
        assert_eq!(nals_1.len(), 1);
        let nals_2 = parse_avcc_to_nals_with_len_size(&[0x00, 0x02, 0x67, 0x42, 0x00, 0x05, 0x68], 2);
        assert_eq!(nals_2.len(), 1);
        let nals_4 = parse_avcc_to_nals(&[0x00, 0x00, 0x00, 0x02, 0x68, 0xCE]);
        assert_eq!(nals_4.len(), 1);
    }

    #[test]
    fn test_extract_video_thumbnail_bytes_rejects_invalid_inputs() {
        assert!(matches!(
            extract_video_thumbnail_bytes(b"", 160, 160),
            Err(CoreError::UnsupportedFormat(_))
        ));
        assert!(matches!(
            extract_video_thumbnail_bytes(b"not a video container at all", 160, 160),
            Err(CoreError::UnsupportedFormat(_))
        ));
    }
}
