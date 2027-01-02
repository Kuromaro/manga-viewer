//! アーカイブ画像のヘッダ寸法取得・安全検証・高速デコード（wpd / zune-jpeg / image）

use std::io::Cursor;

use image::{DynamicImage, GenericImageView, ImageDecoder};

use crate::error::{CoreError, CoreResult};
use crate::layout::ImageDimension;

use super::{animated, MangaArchive, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS};

/// 画像バイト列のヘッダから幅・高さを高速取得する（ピクセル全体はデコードしない）
pub fn get_image_dimension_from_bytes(bytes: &[u8]) -> Option<ImageDimension> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let (width, height) = reader.into_dimensions().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(ImageDimension { width, height })
}

/// 画像デコード時のメモリ爆弾を防ぐための `image::Limits` を構築する
pub(crate) fn build_image_decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(512 * 1024 * 1024);
    limits
}

/// `decode_page_timed` が返す処理時間の内訳と画像形式ラベル。
#[derive(Debug, Clone, Copy, Default)]
pub struct PageDecodeTiming {
    /// アーカイブから画像バイト列を取り出すのにかかった時間（ミリ秒）
    pub extract_ms: f64,
    /// 画像バイト列のデコードにかかった時間（ミリ秒）
    pub decode_ms: f64,
    /// 推定された画像形式ラベル（`"jpg"` / `"png"` / `"webp_vp8"` / `"webp_vp8l"` / `"pdf"` 等）
    pub img_fmt: &'static str,
    /// WebP デコードに使用されたバックエンド（`"wpd"` / `"fallback"`、非 WebP 時は `None`）
    pub webp_decoder: Option<&'static str>,
}

fn detect_webp_subformat_label(bytes: &[u8]) -> &'static str {
    // RIFF(4) + size(4) + WEBP(4) 以降にチャンクが続く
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
            b"VP8 " => return "webp_vp8",
            b"VP8L" => return "webp_vp8l",
            b"ANMF" => return "webp_anim",
            _ => {
                // RIFF チャンクは奇数バイト長の末尾に 1 バイトのパディングを持つ
                let padded = payload_len.saturating_add(payload_len & 1);
                match offset.checked_add(8).and_then(|o| o.checked_add(padded)) {
                    Some(next) if next > offset => offset = next,
                    _ => break,
                }
            }
        }
        steps += 1;
    }
    "webp"
}

pub(super) fn detect_image_format_label(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "png"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        detect_webp_subformat_label(bytes)
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else if bytes.starts_with(b"BM") {
        "bmp"
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        match &bytes[8..12] {
            b"avif" | b"avis" => "avif",
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => "heif",
            _ => "other",
        }
    } else {
        "other"
    }
}

pub(super) fn decode_bytes_with_timing(
    bytes: &[u8],
    timing: Option<&mut PageDecodeTiming>,
    extract_start: Option<std::time::Instant>,
) -> CoreResult<(DynamicImage, bool)> {
    let is_animated = animated::detect_animated_image_format(bytes).is_some();
    let (extract_ms, img_fmt, dec_start) = match timing {
        Some(_) => {
            let now = std::time::Instant::now();
            let ex = extract_start
                .map(|t0| now.duration_since(t0).as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            (ex, detect_image_format_label(bytes), Some(now))
        }
        None => (0.0, "", None),
    };
    let mut webp_decoder = None;
    let img = MangaArchive::decode_image_bytes_checked_with_webp_decoder(
        bytes,
        timing.as_ref().map(|_| &mut webp_decoder),
    )?;
    if let (Some(t), Some(t_dec)) = (timing, dec_start) {
        t.extract_ms = extract_ms;
        t.decode_ms = t_dec.elapsed().as_secs_f64() * 1000.0;
        t.img_fmt = img_fmt;
        t.webp_decoder = webp_decoder;
    }
    Ok((img, is_animated))
}

impl MangaArchive {
    /// 画像寸法と総ピクセル数が安全上限以内か検証する
    pub fn validate_image_dimensions(width: u32, height: u32) -> CoreResult<()> {
        if width == 0 || height == 0 {
            return Err(CoreError::ImageDimensionTooLarge {
                actual_width: width,
                actual_height: height,
                max_dimension: MAX_IMAGE_DIMENSION,
            });
        }
        if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
            return Err(CoreError::ImageDimensionTooLarge {
                actual_width: width,
                actual_height: height,
                max_dimension: MAX_IMAGE_DIMENSION,
            });
        }
        let pixels = (width as u64).saturating_mul(height as u64);
        if pixels > MAX_IMAGE_PIXELS {
            return Err(CoreError::ImagePixelsTooLarge { width, height });
        }
        Ok(())
    }

    pub(super) fn decode_webp_with_wpd(bytes: &[u8]) -> CoreResult<Option<DynamicImage>> {
        let mut decoder = wpd::api::Decoder::new();
        let frame_size_limit = u32::try_from(MAX_IMAGE_PIXELS).unwrap_or(u32::MAX);
        if decoder
            .set_options(wpd::api::Options {
                // リーダー側で複数ワーカースレッドが並列デコードするため、
                // 1ページデコード内の過剰なスレッド生成・オーバーサブスクライブを防ぐ
                n_threads: 1,
                frame_size_limit,
                ..wpd::api::Options::default()
            })
            .is_err()
        {
            return Ok(None);
        }
        match decoder.open_borrowed(bytes) {
            Ok(()) => {}
            Err(wpd::api::Error::TooLarge) => {
                // wpd は VP8X の 16384px 超過時に寸法を返さず Error::TooLarge を返すため、
                // 既存の ImageDimensionTooLarge エラー型と実寸法を保持する
                if bytes.len() >= 30
                    && &bytes[12..16] == b"VP8X"
                    && u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) == 10
                {
                    let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
                    let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
                    Self::validate_image_dimensions(w, h)?;
                }
                return Err(CoreError::Image(image::ImageError::Limits(
                    image::error::LimitError::from_kind(
                        image::error::LimitErrorKind::DimensionError,
                    ),
                )));
            }
            Err(wpd::api::Error::NoMemory) => {
                return Err(CoreError::ArchiveMemoryLimitExceeded(
                    "wpd failed to allocate memory while opening WebP header".to_string(),
                ));
            }
            Err(_) => return Ok(None),
        }

        let Ok(info) = decoder.info() else {
            return Ok(None);
        };
        if info.width <= 0 || info.height <= 0 {
            return Err(CoreError::ImageDimensionTooLarge {
                actual_width: info.width.max(0) as u32,
                actual_height: info.height.max(0) as u32,
                max_dimension: MAX_IMAGE_DIMENSION,
            });
        }
        let width = info.width as u32;
        let height = info.height as u32;
        Self::validate_image_dimensions(width, height)?;

        // 不透明な非可逆 WebP 静止画（VP8）のみ RGB（3ch）で出力し、後段 Mitchell リサイズ時の
        // alpha_buffer 確保・4ch 処理を省く。
        // - VP8L（ロスレス）は wpd の next_frame_into が RGBA/BGRA 専用であり、next_frame(Rgb) では
        //   内部 ARGB（4 B/px）+ output（3 B/px）+ rgb（3 B/px）= 10 B/px とコピー負荷が悪化するため、
        //   4 B/px 直接デコード経路（next_frame_into）を維持する。
        // - 透過またはアニメーション WebP は安全側で RGBA（4ch）を維持する。
        let use_rgb =
            !info.is_animation && !info.has_alpha && info.coding == wpd::api::Coding::Lossy;
        if use_rgb {
            if decoder.set_format(wpd::api::Format::Rgb).is_err() {
                return Ok(None);
            }
            let row_bytes = (width as usize)
                .checked_mul(3)
                .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;
            let total_bytes = row_bytes
                .checked_mul(height as usize)
                .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;

            let rgb = {
                let pic = match decoder.next_frame() {
                    Ok(Some(pic)) => pic,
                    Ok(None) => return Ok(None),
                    Err(wpd::api::Error::TooLarge) => {
                        Self::validate_image_dimensions(width, height)?;
                        return Err(CoreError::ImagePixelsTooLarge { width, height });
                    }
                    Err(wpd::api::Error::NoMemory) => {
                        return Err(CoreError::ArchiveMemoryLimitExceeded(format!(
                            "wpd failed to allocate memory while decoding WebP ({width}x{height})"
                        )));
                    }
                    Err(_) => return Ok(None),
                };
                if pic.width() != width as i32
                    || pic.height() != height as i32
                    || pic.format() != wpd::api::Format::Rgb
                    || pic.planes() != 1
                    || pic.rows(0) != info.height
                    || pic.has_alpha()
                {
                    return Ok(None);
                }

                let mut rgb = Vec::new();
                rgb.try_reserve_exact(total_bytes).map_err(|e| {
                    CoreError::ArchiveMemoryLimitExceeded(format!(
                        "WebP デコードバッファの確保に失敗しました ({width}x{height}): {e}"
                    ))
                })?;
                for y in 0..info.height {
                    let row = pic.row(0, y);
                    let Some(src) = row.get(..row_bytes) else {
                        return Ok(None);
                    };
                    rgb.extend_from_slice(src);
                }
                rgb
            };
            drop(decoder);

            return Ok(image::RgbImage::from_raw(width, height, rgb).map(DynamicImage::ImageRgb8));
        }

        if decoder.set_format(wpd::api::Format::Rgba).is_err() {
            return Ok(None);
        }
        let row_bytes = (width as usize)
            .checked_mul(4)
            .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;
        let total_bytes = row_bytes
            .checked_mul(height as usize)
            .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;

        let mut rgba = Vec::new();
        rgba.try_reserve_exact(total_bytes).map_err(|e| {
            CoreError::ArchiveMemoryLimitExceeded(format!(
                "WebP デコードバッファの確保に失敗しました ({width}x{height}): {e}"
            ))
        })?;
        rgba.resize(total_bytes, 0);

        let (pic_w, pic_h) = match decoder.next_frame_into(&mut rgba, row_bytes) {
            Ok(Some(pic)) => (pic.width(), pic.height()),
            Ok(None) => return Ok(None),
            Err(wpd::api::Error::TooLarge) => {
                Self::validate_image_dimensions(width, height)?;
                return Err(CoreError::ImagePixelsTooLarge { width, height });
            }
            Err(wpd::api::Error::NoMemory) => {
                return Err(CoreError::ArchiveMemoryLimitExceeded(format!(
                    "wpd failed to allocate memory while decoding WebP ({width}x{height})"
                )));
            }
            Err(_) => return Ok(None),
        };
        drop(decoder);

        if pic_w != width as i32 || pic_h != height as i32 {
            return Ok(None);
        }

        Ok(image::RgbaImage::from_raw(width, height, rgba).map(DynamicImage::ImageRgba8))
    }

    pub(crate) fn decode_image_bytes_checked(bytes: &[u8]) -> CoreResult<DynamicImage> {
        Self::decode_image_bytes_checked_with_webp_decoder(bytes, None)
    }

    pub(super) fn decode_image_bytes_checked_with_webp_decoder(
        bytes: &[u8],
        webp_decoder: Option<&mut Option<&'static str>>,
    ) -> CoreResult<DynamicImage> {
        // WebP は高速な wpd でデコードを試みる（非対応/軽微な構文逸脱のみ image クレートへフォールバック）
        if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            if let Some(img) = Self::decode_webp_with_wpd(bytes)? {
                if let Some(slot) = webp_decoder {
                    *slot = Some("wpd");
                }
                return Ok(img);
            }
            if let Some(slot) = webp_decoder {
                *slot = Some("fallback");
            }
        }

        // JPEG は高速な zune-jpeg で 1 パスヘッダ検証＋デコードを試みる
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            let options = zune_jpeg::zune_core::options::DecoderOptions::default()
                .set_max_width(MAX_IMAGE_DIMENSION as usize)
                .set_max_height(MAX_IMAGE_DIMENSION as usize);
            let mut decoder =
                zune_jpeg::JpegDecoder::new_with_options(Cursor::new(bytes), options);
            if decoder.decode_headers().is_ok() {
                if let Some((w, h)) = decoder.dimensions() {
                    Self::validate_image_dimensions(w as u32, h as u32)?;
                    if let Ok(pixels) = decoder.decode() {
                        let expected_pixels = w.saturating_mul(h);
                        let cs = decoder.output_colorspace();
                        match cs {
                            Some(zune_jpeg::zune_core::colorspace::ColorSpace::RGB)
                                if pixels.len() == expected_pixels.saturating_mul(3) =>
                            {
                                if let Some(buf) =
                                    image::RgbImage::from_raw(w as u32, h as u32, pixels)
                                {
                                    return Ok(DynamicImage::ImageRgb8(buf));
                                }
                            }
                            Some(zune_jpeg::zune_core::colorspace::ColorSpace::Luma)
                                if pixels.len() == expected_pixels =>
                            {
                                if let Some(buf) =
                                    image::GrayImage::from_raw(w as u32, h as u32, pixels)
                                {
                                    return Ok(DynamicImage::ImageLuma8(buf));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        reader.limits(build_image_decode_limits());
        let decoder = reader.into_decoder()?;
        let (w, h) = decoder.dimensions();
        Self::validate_image_dimensions(w, h)?;
        let img = DynamicImage::from_decoder(decoder)?;
        let (width, height) = img.dimensions();
        Self::validate_image_dimensions(width, height)?;

        Ok(img)
    }
}
