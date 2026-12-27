//! アニメーション GIF / WebP 判定ユーティリティ
//!
//! 静止画と同一の `MediaType::Image` 扱いを維持しつつ、
//! リーダー上で単独表示・自動ループ再生を行うための高速ヘッダ／コンテナ判定を提供します。

use std::io::Cursor;

use image::{AnimationDecoder, ImageDecoder};

use crate::error::{CoreError, CoreResult};

use super::{build_image_decode_limits, is_macos_system_entry, MangaArchive, MAX_IMAGE_PIXELS};

/// サポート対象のアニメーション画像フォーマット
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimatedImageFormat {
    /// 複数フレームのアニメーション GIF (`GIF87a` / `GIF89a`)
    Gif,
    /// 複数フレームのアニメーション WebP (`RIFF`/`WEBP` + `ANIM`/`ANMF`)
    WebP,
}

/// 拡張子がアニメーション GIF / WebP の候補かどうかを判定する（高速プレフィルタ用）
#[inline]
pub fn is_animated_image_candidate_entry(path: &str) -> bool {
    if is_macos_system_entry(path) {
        return false;
    }
    let path_lower = path.to_ascii_lowercase();
    path_lower.ends_with(".gif") || path_lower.ends_with(".webp")
}

/// 先頭バイト列が GIF87a / GIF89a ヘッダかどうかを判定する
#[inline]
pub fn is_gif_header(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

/// 先頭バイト列が RIFF/WEBP ヘッダかどうかを判定する
#[inline]
pub fn is_webp_header(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

/// WebP ヘッダ（先頭数チャンク）にアニメーションフラグ（`VP8X` の bit 1 または `ANMF` チャンク）があるか判定する
pub fn webp_has_animation_flag(bytes: &[u8]) -> bool {
    if !is_webp_header(bytes) {
        return false;
    }
    let mut offset = 12usize;
    let mut steps = 0usize;
    while offset + 8 <= bytes.len() && steps < 16 {
        let fourcc = &bytes[offset..offset + 4];
        let payload_len = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        match fourcc {
            b"VP8X" if payload_len >= 10 && offset + 8 < bytes.len() => {
                // VP8X 先頭フラグバイトの bit 1 (0x02) がアニメーションフラグ
                return (bytes[offset + 8] & 0x02) != 0;
            }
            b"ANMF" | b"ANIM" => return true,
            b"VP8 " | b"VP8L" => return false,
            _ => {
                let padded = payload_len.saturating_add(payload_len & 1);
                match offset.checked_add(8).and_then(|o| o.checked_add(padded)) {
                    Some(next) if next > offset => offset = next,
                    _ => break,
                }
            }
        }
        steps += 1;
    }
    false
}

/// WebP バイト列内の `ANMF` チャンク数を上限 `cap` まで数える（RIFF 奇数長パディング対応）
pub fn count_webp_anmf_chunks_capped(bytes: &[u8], cap: usize) -> usize {
    if cap == 0 || !is_webp_header(bytes) {
        return 0;
    }
    let mut count = 0usize;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let fourcc = &bytes[offset..offset + 4];
        let payload_len = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        if fourcc == b"ANMF" && payload_len >= 16 {
            count += 1;
            if count >= cap {
                return count;
            }
        }
        let padded = payload_len.saturating_add(payload_len & 1);
        match offset.checked_add(8).and_then(|o| o.checked_add(padded)) {
            Some(next) if next > offset && next <= bytes.len() => offset = next,
            _ => break,
        }
    }
    count
}

/// GIF バイト列のブロックをゼロアロケーションで走査し、2 フレーム以上のアニメーションかどうかを判定する。
///
/// `is_truncated_prefix` が `true` のとき、トレーラ (`0x3B`) に到達する前に EOF となり
/// かつ検出フレーム数が 2 未満であれば、確定不能として `None` を返す。
pub fn probe_gif_is_animated(bytes: &[u8], is_truncated_prefix: bool) -> Option<bool> {
    if !is_gif_header(bytes) {
        return Some(false);
    }
    if bytes.len() < 13 {
        return if is_truncated_prefix {
            None
        } else {
            Some(false)
        };
    }

    let mut pos = 13usize;
    // Logical Screen Descriptor の packed field (offset 10)
    let lsd_packed = bytes[10];
    if (lsd_packed & 0x80) != 0 {
        let gct_size = 3usize * (1usize << ((lsd_packed & 0x07) + 1));
        pos = match pos.checked_add(gct_size) {
            Some(next) if next <= bytes.len() => next,
            _ => {
                return if is_truncated_prefix {
                    None
                } else {
                    Some(false)
                };
            }
        };
    }

    let mut frame_count = 0usize;
    while pos < bytes.len() {
        let introducer = bytes[pos];
        pos += 1;
        match introducer {
            // Trailer: ファイル終端
            0x3B => return Some(frame_count >= 2),
            // Extension Introducer: label 1バイト + サブブロック列
            0x21 => {
                if pos >= bytes.len() {
                    break;
                }
                pos += 1; // extension label
                pos = match skip_gif_sub_blocks(bytes, pos) {
                    Some(next) => next,
                    None => break,
                };
            }
            // Image Descriptor
            0x2C => {
                frame_count += 1;
                if frame_count >= 2 {
                    return Some(true);
                }
                // left(2) + top(2) + width(2) + height(2) + packed(1)
                if pos + 9 > bytes.len() {
                    break;
                }
                let img_packed = bytes[pos + 8];
                pos += 9;
                if (img_packed & 0x80) != 0 {
                    let lct_size = 3usize * (1usize << ((img_packed & 0x07) + 1));
                    pos = match pos.checked_add(lct_size) {
                        Some(next) if next <= bytes.len() => next,
                        _ => break,
                    };
                }
                // LZW Minimum Code Size (1 byte)
                if pos >= bytes.len() {
                    break;
                }
                pos += 1;
                pos = match skip_gif_sub_blocks(bytes, pos) {
                    Some(next) => next,
                    None => break,
                };
            }
            // 不明・破損バイト
            _ => return Some(frame_count >= 2),
        }
    }

    if is_truncated_prefix {
        None
    } else {
        Some(frame_count >= 2)
    }
}

#[inline]
fn skip_gif_sub_blocks(bytes: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        if pos >= bytes.len() {
            return None;
        }
        let block_size = bytes[pos] as usize;
        pos += 1;
        if block_size == 0 {
            return Some(pos);
        }
        let next = pos.checked_add(block_size)?;
        if next > bytes.len() {
            return None;
        }
        pos = next;
    }
}

/// 先頭バイト列（例: 2KB プレフィックス）からアニメーション画像かどうかを高速に一次判定する。
///
/// - `Some(true)`: プレフィックスだけで複数フレームのアニメーションと確定
/// - `Some(false)`: 静止画（または非 GIF/WebP）と確定
/// - `None`: プレフィックスだけでは確定不能（全体バイト列による二次判定が必要）
pub fn probe_animated_image_from_prefix(prefix: &[u8]) -> Option<bool> {
    if is_webp_header(prefix) {
        let has_anim_flag = webp_has_animation_flag(prefix);
        let has_multi_anmf = count_webp_anmf_chunks_capped(prefix, 2) >= 2;
        if has_anim_flag && has_multi_anmf {
            return Some(true);
        }
        if has_anim_flag || has_multi_anmf {
            // VP8X アニメフラグのみ、またはフラグ無し＋ANMF 複数チャンクの不正 WebP は二次判定へ委ねる
            return None;
        }
        return Some(false);
    }
    if is_gif_header(prefix) {
        return probe_gif_is_animated(prefix, true);
    }
    Some(false)
}

/// 完全な画像バイト列からアニメーションフォーマット（2フレーム以上の GIF / WebP）を判定する。
pub fn detect_animated_image_format(bytes: &[u8]) -> Option<AnimatedImageFormat> {
    if is_webp_header(bytes) {
        let has_anim_flag = webp_has_animation_flag(bytes);
        if !has_anim_flag && count_webp_anmf_chunks_capped(bytes, 2) < 2 {
            return None;
        }
        let is_anim = match wpd::api::info(bytes) {
            Ok(info) => info.is_animation && info.frame_count >= 2,
            Err(_) => count_webp_anmf_chunks_capped(bytes, 2) >= 2,
        };
        return is_anim.then_some(AnimatedImageFormat::WebP);
    }
    if is_gif_header(bytes) {
        return probe_gif_is_animated(bytes, false)
            .filter(|&v| v)
            .map(|_| AnimatedImageFormat::Gif);
    }
    None
}

#[inline]
fn delay_to_ms(delay: image::Delay) -> u64 {
    let (num, den) = delay.numer_denom_ms();
    num.checked_div(den).unwrap_or(0) as u64
}

fn decode_animated_webp_with_wpd<F>(
    bytes: &[u8],
    max_frames: usize,
    on_frame: &mut F,
) -> CoreResult<Option<bool>>
where
    F: FnMut(u32, u32, &[u8], u64) -> bool,
{
    let mut decoder = wpd::api::Decoder::new();
    let frame_size_limit = u32::try_from(MAX_IMAGE_PIXELS).unwrap_or(u32::MAX);
    if decoder
        .set_options(wpd::api::Options {
            n_threads: 1,
            frame_size_limit,
            ..wpd::api::Options::default()
        })
        .is_err()
    {
        return Ok(None);
    }
    // wpd の next_frame_into は RGBA / BGRA のみ対応しており、コールバック契約および
    // 背景色・部分フレーム透過合成の安全性からアニメーションは RGBA（4ch）固定とする。
    if decoder.set_format(wpd::api::Format::Rgba).is_err() {
        return Ok(None);
    }
    if decoder.set_animation(wpd::api::Animation::Composited).is_err() {
        return Ok(None);
    }
    match decoder.open_borrowed(bytes) {
        Ok(()) => {}
        Err(wpd::api::Error::NoMemory) => {
            return Err(CoreError::ArchiveMemoryLimitExceeded(
                "wpd failed to allocate memory while opening animated WebP".to_string(),
            ));
        }
        Err(_) => return Ok(None),
    }

    let Ok(info) = decoder.info() else {
        return Ok(None);
    };
    if info.width <= 0 || info.height <= 0 {
        return Ok(None);
    }
    let width = info.width as u32;
    let height = info.height as u32;
    MangaArchive::validate_image_dimensions(width, height)?;

    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;
    let total_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;

    let mut rgba = Vec::new();
    rgba.try_reserve_exact(total_bytes).map_err(|e| {
        CoreError::ArchiveMemoryLimitExceeded(format!(
            "アニメーション WebP バッファの確保に失敗しました ({width}x{height}): {e}"
        ))
    })?;
    rgba.resize(total_bytes, 0);

    let mut emitted = 0usize;
    while emitted < max_frames {
        match decoder.next_frame_into(&mut rgba, row_bytes) {
            Ok(Some(pic)) => {
                if pic.width() != width as i32 || pic.height() != height as i32 {
                    if emitted == 0 {
                        return Ok(None);
                    }
                    return Ok(Some(true));
                }
                let delay_ms = pic.duration().max(0) as u64;
                emitted += 1;
                if !on_frame(width, height, &rgba, delay_ms) {
                    return Ok(Some(false));
                }
            }
            Ok(None) => return Ok(Some(true)),
            Err(wpd::api::Error::NoMemory) => {
                return Err(CoreError::ArchiveMemoryLimitExceeded(format!(
                    "wpd failed to allocate memory while decoding animated WebP ({width}x{height})"
                )));
            }
            Err(_) => {
                if emitted == 0 {
                    return Ok(None);
                }
                return Ok(Some(true));
            }
        }
    }

    Ok(Some(true))
}

fn decode_animated_webp_with_image<F>(
    bytes: &[u8],
    max_frames: usize,
    on_frame: &mut F,
) -> CoreResult<bool>
where
    F: FnMut(u32, u32, &[u8], u64) -> bool,
{
    let mut decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))?;
    decoder.set_limits(build_image_decode_limits())?;
    let (w, h) = decoder.dimensions();
    MangaArchive::validate_image_dimensions(w, h)?;

    for (emitted, frame_res) in decoder.into_frames().enumerate() {
        if emitted >= max_frames {
            break;
        }
        let frame = match frame_res {
            Ok(f) => f,
            Err(e) => {
                if emitted == 0 {
                    return Err(CoreError::Image(e));
                }
                break;
            }
        };
        let delay_ms = delay_to_ms(frame.delay());
        let buf = frame.buffer();
        let (fw, fh) = buf.dimensions();
        if MangaArchive::validate_image_dimensions(fw, fh).is_err() {
            if emitted == 0 {
                return Err(CoreError::ImageDimensionTooLarge {
                    actual_width: fw,
                    actual_height: fh,
                    max_dimension: super::MAX_IMAGE_DIMENSION,
                });
            }
            break;
        }
        if !on_frame(fw, fh, buf.as_raw(), delay_ms) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn decode_animated_gif_with_image<F>(
    bytes: &[u8],
    max_frames: usize,
    on_frame: &mut F,
) -> CoreResult<bool>
where
    F: FnMut(u32, u32, &[u8], u64) -> bool,
{
    let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))?;
    decoder.set_limits(build_image_decode_limits())?;
    let (w, h) = decoder.dimensions();
    MangaArchive::validate_image_dimensions(w, h)?;

    for (emitted, frame_res) in decoder.into_frames().enumerate() {
        if emitted >= max_frames {
            break;
        }
        let frame = match frame_res {
            Ok(f) => f,
            Err(e) => {
                if emitted == 0 {
                    return Err(CoreError::Image(e));
                }
                break;
            }
        };
        let delay_ms = delay_to_ms(frame.delay());
        let buf = frame.buffer();
        let (fw, fh) = buf.dimensions();
        if MangaArchive::validate_image_dimensions(fw, fh).is_err() {
            if emitted == 0 {
                return Err(CoreError::ImageDimensionTooLarge {
                    actual_width: fw,
                    actual_height: fh,
                    max_dimension: super::MAX_IMAGE_DIMENSION,
                });
            }
            break;
        }
        if !on_frame(fw, fh, buf.as_raw(), delay_ms) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// アニメーション GIF / WebP のバイト列を 1 パスで逐次デコードし、
/// キャンバス合成済みの各フレームを `(width, height, rgba, delay_ms)` でコールバックへ渡す。
///
/// コールバックが `false` を返した時点で即座にデコードを打ち切り、`Ok(false)` を返す。
/// 全フレーム（または `max_frames`）を供給して完了した場合は `Ok(true)` を返す。
pub fn decode_animated_frames_streaming<F>(
    bytes: &[u8],
    max_frames: usize,
    mut on_frame: F,
) -> CoreResult<bool>
where
    F: FnMut(u32, u32, &[u8], u64) -> bool,
{
    if max_frames == 0 {
        return Ok(true);
    }
    if is_webp_header(bytes) {
        if let Some(completed) = decode_animated_webp_with_wpd(bytes, max_frames, &mut on_frame)? {
            return Ok(completed);
        }
        return decode_animated_webp_with_image(bytes, max_frames, &mut on_frame);
    }
    if is_gif_header(bytes) {
        return decode_animated_gif_with_image(bytes, max_frames, &mut on_frame);
    }
    Err(CoreError::Image(image::ImageError::Unsupported(
        image::error::UnsupportedError::from_format_and_kind(
            image::error::ImageFormatHint::Unknown,
            image::error::UnsupportedErrorKind::GenericFeature(
                "Unsupported animated image format".to_string(),
            ),
        ),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_gif_frame_block(payload_len: usize, with_lct: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(0x2C); // Image Descriptor
        out.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0]); // left, top, w=1, h=1
        if with_lct {
            out.push(0x80); // LCT flag, size=0 -> 2 colors = 6 bytes
            out.extend_from_slice(&[0u8; 6]);
        } else {
            out.push(0x00);
        }
        out.push(0x02); // LZW min code size
        let mut rem = payload_len;
        while rem > 0 {
            let chunk = rem.min(255);
            out.push(chunk as u8);
            out.extend(std::iter::repeat_n(0x42u8, chunk));
            rem -= chunk;
        }
        out.push(0x00); // block terminator
        out
    }

    fn make_test_gif(frame_count: usize, payload_per_frame: usize, with_gct: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GIF89a");
        buf.extend_from_slice(&[1, 0, 1, 0]); // w=1, h=1
        if with_gct {
            buf.push(0x81); // GCT flag, size=1 -> 4 colors = 12 bytes
            buf.extend_from_slice(&[0, 0]);
            buf.extend_from_slice(&[0u8; 12]);
        } else {
            buf.push(0x00);
            buf.extend_from_slice(&[0, 0]);
        }
        // Graphic Control Extension (delay 10cs)
        buf.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00, 0x0A, 0x00, 0x00, 0x00]);
        for i in 0..frame_count {
            buf.extend_from_slice(&make_gif_frame_block(payload_per_frame, i % 2 == 1));
        }
        buf.push(0x3B); // trailer
        buf
    }

    fn make_riff_chunk(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut c = Vec::with_capacity(8 + payload.len() + (payload.len() & 1));
        c.extend_from_slice(fourcc);
        c.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        c.extend_from_slice(payload);
        if payload.len() & 1 == 1 {
            c.push(0);
        }
        c
    }

    fn make_test_webp(vp8x_flags: u8, anmf_count: usize, odd_padding_chunk: bool) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(b"WEBP");
        let mut vp8x_payload = [0u8; 10];
        vp8x_payload[0] = vp8x_flags;
        vp8x_payload[4] = 0; // width - 1 = 0 -> 1px
        vp8x_payload[7] = 0; // height - 1 = 0 -> 1px
        body.extend_from_slice(&make_riff_chunk(b"VP8X", &vp8x_payload));
        if odd_padding_chunk {
            body.extend_from_slice(&make_riff_chunk(b"EXIF", b"abc"));
        }
        if anmf_count > 0 {
            body.extend_from_slice(&make_riff_chunk(b"ANIM", &[0, 0, 0, 0, 0, 0]));
        }
        for _ in 0..anmf_count {
            // ANMF header (16 bytes) + dummy VP8L chunk (17 bytes -> odd padding test)
            let mut anmf = vec![0u8; 16];
            anmf[12] = 10; // duration 10ms
            anmf.extend_from_slice(&[b'V', b'P', b'8', b'L', 1, 0, 0, 0, 0x2f, 0]);
            body.extend_from_slice(&make_riff_chunk(b"ANMF", &anmf));
        }
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn gif_detection_handles_static_animated_and_truncated_prefix() {
        let static_gif = make_test_gif(1, 32, true);
        assert_eq!(probe_animated_image_from_prefix(&static_gif), Some(false));
        assert_eq!(detect_animated_image_format(&static_gif), None);

        let small_anim = make_test_gif(2, 32, true);
        assert_eq!(probe_animated_image_from_prefix(&small_anim), Some(true));
        assert_eq!(
            detect_animated_image_format(&small_anim),
            Some(AnimatedImageFormat::Gif)
        );

        // 先頭2KB内に2フレーム目が届かない大きなアニメーション GIF
        let large_anim = make_test_gif(2, 4096, true);
        assert_eq!(probe_animated_image_from_prefix(&large_anim[..2048]), None);
        assert_eq!(
            detect_animated_image_format(&large_anim),
            Some(AnimatedImageFormat::Gif)
        );

        // トレーラなしで1フレームだけ（破損・切り詰め）
        let mut truncated = make_test_gif(1, 32, false);
        truncated.pop(); // remove trailer
        assert_eq!(probe_gif_is_animated(&truncated, true), None);
        assert_eq!(probe_gif_is_animated(&truncated, false), Some(false));
        assert_eq!(detect_animated_image_format(&truncated), None);
    }

    #[test]
    fn webp_detection_handles_static_single_anmf_multi_anmf_and_padding() {
        let static_vp8x = make_test_webp(0x00, 0, true);
        assert_eq!(probe_animated_image_from_prefix(&static_vp8x), Some(false));
        assert_eq!(detect_animated_image_format(&static_vp8x), None);

        let single_anmf = make_test_webp(0x02, 1, false);
        // プレフィックス上は VP8X アニメフラグがあるため一次判定は確定不能
        assert_eq!(probe_animated_image_from_prefix(&single_anmf), None);
        // フルバイト列でフレーム数1のため静止画扱い
        assert_eq!(detect_animated_image_format(&single_anmf), None);

        let multi_anmf = make_test_webp(0x02, 2, true);
        assert_eq!(probe_animated_image_from_prefix(&multi_anmf), Some(true));
        assert_eq!(
            detect_animated_image_format(&multi_anmf),
            Some(AnimatedImageFormat::WebP)
        );

        // プレフィックスに 1 個目の ANMF しか含まれない場合
        let mut huge_anmf_webp = make_test_webp(0x02, 2, false);
        // 確認: count_webp_anmf_chunks_capped は切り詰めプレフィックスでもパニックしない
        assert_eq!(count_webp_anmf_chunks_capped(&huge_anmf_webp[..30], 2), 0);
        assert_eq!(
            probe_animated_image_from_prefix(&huge_anmf_webp[..30]),
            None
        );
        huge_anmf_webp.truncate(12);
        assert_eq!(count_webp_anmf_chunks_capped(&huge_anmf_webp, 2), 0);

        // VP8X アニメフラグなしでも有効な ANMF が2個以上あれば二次判定へ委ね、プレフィックス/フル判定を整合させる
        let no_flag_multi_anmf = make_test_webp(0x00, 2, false);
        assert_eq!(
            probe_animated_image_from_prefix(&no_flag_multi_anmf),
            None
        );
        assert_eq!(
            detect_animated_image_format(&no_flag_multi_anmf),
            Some(AnimatedImageFormat::WebP)
        );

        // payload_len < 16 の不正な ANMF チャンクはカウントしない
        let mut bad_anmf_body = Vec::new();
        bad_anmf_body.extend_from_slice(b"WEBP");
        bad_anmf_body.extend_from_slice(&make_riff_chunk(b"ANMF", &[0u8; 8]));
        bad_anmf_body.extend_from_slice(&make_riff_chunk(b"ANMF", &[0u8; 8]));
        let mut bad_anmf = Vec::with_capacity(8 + bad_anmf_body.len());
        bad_anmf.extend_from_slice(b"RIFF");
        bad_anmf.extend_from_slice(&(bad_anmf_body.len() as u32).to_le_bytes());
        bad_anmf.extend_from_slice(&bad_anmf_body);
        assert_eq!(count_webp_anmf_chunks_capped(&bad_anmf, 2), 0);
    }

    #[test]
    fn non_animated_headers_and_corrupt_inputs_return_false_safely() {
        assert_eq!(probe_animated_image_from_prefix(b""), Some(false));
        assert_eq!(
            probe_animated_image_from_prefix(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(false)
        );
        assert_eq!(detect_animated_image_format(b"GIF89a"), None);
        assert_eq!(detect_animated_image_format(b"RIFF\x00\x00\x00\x00WEBP"), None);
    }

    #[test]
    fn candidate_entry_filters_correctly() {
        assert!(is_animated_image_candidate_entry("001.gif"));
        assert!(is_animated_image_candidate_entry("dir/002.GIF"));
        assert!(is_animated_image_candidate_entry("dir/003.webp"));
        assert!(is_animated_image_candidate_entry("dir/004.WebP"));
        assert!(!is_animated_image_candidate_entry("dir/005.jpg"));
        assert!(!is_animated_image_candidate_entry("dir/006.png"));
        assert!(!is_animated_image_candidate_entry("__MACOSX/._001.gif"));
        assert!(!is_animated_image_candidate_entry("dir/._002.webp"));
    }
}
