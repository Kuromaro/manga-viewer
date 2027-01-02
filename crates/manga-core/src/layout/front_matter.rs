//! 冒頭ページ（袖・見返し・横長帯）の高速自動分類

use serde::{Deserialize, Serialize};

use super::ImageDimension;

/// 冒頭ページの構成仕様（本文開始位置と直前ページのペア可否）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontMatterSpec {
    /// 本文1のページインデックス（0始まり、表紙単独表示のため 1 以上）
    pub body_start: usize,
    /// 直前ページ (body_start - 1) を本文1の右隣に見開き配置するか
    pub pair_prev_with_body: bool,
}

/// 冒頭ページ判定の内部クラス（方式C）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FastPageClass {
    Body,
    Endpaper,
    Flap,
    Landscape,
}

/// 方式Cによる冒頭判定の結果と計測・寸法メタデータ
#[derive(Debug, Clone)]
pub struct FrontMatterDetectionResult {
    /// 判定された冒頭ページの構成仕様
    pub spec: FrontMatterSpec,
    /// 判定過程でスキャンされたページの `(ページインデックス, 画像寸法)` 一覧
    pub scanned_dimensions: Vec<(usize, ImageDimension)>,
    /// ページデータ抽出に要した時間（ミリ秒）
    pub extract_ms: f64,
    /// 画像解析・分類に要した時間（ミリ秒）
    pub classify_ms: f64,
}

/// 方式C: 1枚目（index 0）は表紙としてスルーし、2枚目以降で横長画像はヘッダ判定のみで次へ送り、
/// 最初に現れた縦長画像に対してのみ高速袖・見返し判定を実行して `FrontMatterSpec` を確定する。
pub fn classify_front_matter<F>(
    total_pages: usize,
    fetch_page_bytes: F,
) -> Option<FrontMatterDetectionResult>
where
    F: FnMut(usize) -> Option<Vec<u8>>,
{
    classify_front_matter_with_video(total_pages, &[], fetch_page_bytes)
}

/// 動画ページをスキップしつつ、最初に現れた縦長画像で高速袖・見返し判定を実行して `FrontMatterSpec` を確定する。
pub fn classify_front_matter_with_video<F>(
    total_pages: usize,
    video_pages: &[usize],
    mut fetch_page_bytes: F,
) -> Option<FrontMatterDetectionResult>
where
    F: FnMut(usize) -> Option<Vec<u8>>,
{
    if total_pages <= 1 {
        return None;
    }

    let scan_end = total_pages.min(6);
    let mut scanned_dimensions = Vec::new();
    let mut extract_ms_total = 0.0f64;
    let mut classify_ms_total = 0.0f64;

    for idx in 1..scan_end {
        if video_pages.contains(&idx) {
            continue;
        }
        let t_ext = std::time::Instant::now();
        let Some(bytes) = fetch_page_bytes(idx) else {
            // 単一ページの抽出失敗で全体アボートせず次ページまたはフォールバックへ進む
            continue;
        };
        extract_ms_total += t_ext.elapsed().as_secs_f64() * 1000.0;

        // まずヘッダから解像度だけ取得し、横長ならデコードせず次ページへ送る
        if let Some(dim) = crate::get_image_dimension_from_bytes(&bytes) {
            scanned_dimensions.push((idx, dim));
            if dim.is_landscape() {
                continue;
            }
        }

        let t_cls = std::time::Instant::now();
        let (cls, decoded_dim) = classify_vertical_page_fast(&bytes);
        classify_ms_total += t_cls.elapsed().as_secs_f64() * 1000.0;

        if scanned_dimensions.last().map(|(i, _)| *i) != Some(idx) {
            if let Some(dim) = decoded_dim {
                scanned_dimensions.push((idx, dim));
            }
        }

        match cls {
            FastPageClass::Landscape => continue,
            FastPageClass::Body => {
                return Some(FrontMatterDetectionResult {
                    spec: FrontMatterSpec {
                        body_start: idx,
                        pair_prev_with_body: false,
                    },
                    scanned_dimensions,
                    extract_ms: (extract_ms_total * 10.0).round() / 10.0,
                    classify_ms: (classify_ms_total * 10.0).round() / 10.0,
                });
            }
            FastPageClass::Endpaper | FastPageClass::Flap => {
                return Some(FrontMatterDetectionResult {
                    spec: FrontMatterSpec {
                        body_start: (idx + 1).min(total_pages - 1),
                        pair_prev_with_body: idx + 1 < total_pages,
                    },
                    scanned_dimensions,
                    extract_ms: (extract_ms_total * 10.0).round() / 10.0,
                    classify_ms: (classify_ms_total * 10.0).round() / 10.0,
                });
            }
        }
    }

    Some(FrontMatterDetectionResult {
        spec: FrontMatterSpec {
            body_start: 1,
            pair_prev_with_body: false,
        },
        scanned_dimensions,
        extract_ms: (extract_ms_total * 10.0).round() / 10.0,
        classify_ms: (classify_ms_total * 10.0).round() / 10.0,
    })
}

fn decode_fallback(image_bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    let Ok(dim_reader) = image::ImageReader::new(std::io::Cursor::new(image_bytes)).with_guessed_format() else {
        return (Vec::new(), 0, 0);
    };
    let Ok((w, h)) = dim_reader.into_dimensions() else {
        return (Vec::new(), 0, 0);
    };
    if crate::archive::MangaArchive::validate_image_dimensions(w, h).is_err() {
        return (Vec::new(), 0, 0);
    }
    let Ok(mut reader) = image::ImageReader::new(std::io::Cursor::new(image_bytes)).with_guessed_format() else {
        return (Vec::new(), 0, 0);
    };
    reader.limits(crate::archive::build_image_decode_limits());
    match reader.decode() {
        Ok(img) => {
            let rgb = img.into_rgb8();
            let (rw, rh) = rgb.dimensions();
            if crate::archive::MangaArchive::validate_image_dimensions(rw, rh).is_err() {
                return (Vec::new(), 0, 0);
            }
            (rgb.into_raw(), rw, rh)
        }
        Err(_) => (Vec::new(), 0, 0),
    }
}

fn decode_vertical_page_rgb8(image_bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    if !image_bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return decode_fallback(image_bytes);
    }
    let cursor = std::io::Cursor::new(image_bytes);
    let options = zune_jpeg::zune_core::options::DecoderOptions::default()
        .set_max_width(crate::archive::MAX_IMAGE_DIMENSION as usize)
        .set_max_height(crate::archive::MAX_IMAGE_DIMENSION as usize);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(cursor, options);
    let header_ok = decoder.decode_headers().is_ok()
        && decoder
            .dimensions()
            .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)))
            .map(|(w32, h32)| {
                crate::archive::MangaArchive::validate_image_dimensions(w32, h32).is_ok()
            })
            .unwrap_or(false);
    if !header_ok {
        return (Vec::new(), 0, 0);
    }
    let Ok(pixels) = decoder.decode() else {
        return decode_fallback(image_bytes);
    };
    let Some((w32, h32)) = decoder
        .dimensions()
        .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)))
    else {
        return decode_fallback(image_bytes);
    };
    let rgb_len = (w32 as u64).saturating_mul(h32 as u64).saturating_mul(3);
    let gray_len = (w32 as u64).saturating_mul(h32 as u64);
    if (pixels.len() as u64) == rgb_len {
        (pixels, w32, h32)
    } else if (pixels.len() as u64) == gray_len {
        let mut rgb = Vec::with_capacity(rgb_len as usize);
        for g in pixels {
            rgb.extend_from_slice(&[g, g, g]);
        }
        (rgb, w32, h32)
    } else {
        decode_fallback(image_bytes)
    }
}

/// 見返し判定（外周5%を除外した内側90%領域・2パス目早期break）
fn is_uniform_endpaper(rgb_pixels: &[u8], width: u32, height: u32, stride: usize) -> bool {
    let step = (width.max(height) / 80).max(1) as usize;
    let margin_x = (width as usize) / 20;
    let margin_y = (height as usize) / 20;
    let end_x = (width as usize)
        .saturating_sub(margin_x)
        .max(margin_x + 1)
        .min(width as usize);
    let end_y = (height as usize)
        .saturating_sub(margin_y)
        .max(margin_y + 1)
        .min(height as usize);

    let mut total_sampled = 0u64;
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    let mut sum_b = 0u64;

    for y in (margin_y..end_y).step_by(step) {
        let row_offset = y * stride;
        for x in (margin_x..end_x).step_by(step) {
            total_sampled += 1;
            let px_offset = row_offset + x * 3;
            sum_r += rgb_pixels[px_offset] as u64;
            sum_g += rgb_pixels[px_offset + 1] as u64;
            sum_b += rgb_pixels[px_offset + 2] as u64;
        }
    }

    if total_sampled == 0 {
        return false;
    }

    let mean_r = (sum_r / total_sampled) as u8;
    let mean_g = (sum_g / total_sampled) as u8;
    let mean_b = (sum_b / total_sampled) as u8;

    let mut non_uniform_count = 0u64;
    let mut outlier_count = 0u64;
    let total_f = total_sampled as f32;

    for y in (margin_y..end_y).step_by(step) {
        let row_offset = y * stride;
        for x in (margin_x..end_x).step_by(step) {
            let px_offset = row_offset + x * 3;
            let max_diff = rgb_pixels[px_offset]
                .abs_diff(mean_r)
                .max(rgb_pixels[px_offset + 1].abs_diff(mean_g))
                .max(rgb_pixels[px_offset + 2].abs_diff(mean_b));

            if max_diff > 20 {
                non_uniform_count += 1;
                if (total_sampled - non_uniform_count) as f32 / total_f < 0.98 {
                    return false;
                }
            }
            if max_diff >= 40 {
                outlier_count += 1;
                if outlier_count as f32 / total_f >= 0.003 {
                    return false;
                }
            }
        }
    }

    true
}

/// 袖判定（8%/15%条件による走査打ち切り）
fn classify_flap_by_margins(rgb_pixels: &[u8], width: u32, height: u32, stride: usize) -> FastPageClass {
    let y_step = (height / 100).max(1) as usize;
    let x_step = (width / 200).max(1) as usize;
    let total_y_samples = (0..height as usize).step_by(y_step).count();
    let max_allowed_non_margin = (total_y_samples as f32 * 0.02).floor() as usize;

    let is_margin_col = |x: usize| -> bool {
        let mut non_margin_count = 0usize;
        for y in (0..height as usize).step_by(y_step) {
            let px_offset = y * stride + x * 3;
            let r = rgb_pixels[px_offset] as u32;
            let g = rgb_pixels[px_offset + 1] as u32;
            let b = rgb_pixels[px_offset + 2] as u32;

            let luminance = ((r * 77 + g * 150 + b * 29) >> 8) as u8;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let chroma = (max_c - min_c) as u8;

            let is_offwhite = luminance >= 210 && chroma <= 20;
            let is_black = luminance <= 35;

            if !(is_offwhite || is_black) {
                non_margin_count += 1;
                if non_margin_count > max_allowed_non_margin {
                    return false;
                }
            }
        }
        true
    };

    let width_f = width as f32;
    let mut left_margin_cols = 0usize;
    for x in (0..width as usize).step_by(x_step) {
        if is_margin_col(x) {
            left_margin_cols += 1;
            if (left_margin_cols * x_step) as f32 / width_f >= 0.15 {
                break;
            }
        } else {
            break;
        }
    }
    let left_ratio = (left_margin_cols * x_step) as f32 / width_f;

    if left_ratio > 0.08 && left_ratio < 0.15 {
        return FastPageClass::Body;
    }

    let mut right_margin_cols = 0usize;
    if left_ratio >= 0.15 {
        for x in (0..width as usize).rev().step_by(x_step) {
            if is_margin_col(x) {
                right_margin_cols += 1;
                if (right_margin_cols * x_step) as f32 / width_f > 0.08 {
                    return FastPageClass::Body;
                }
            } else {
                return FastPageClass::Flap;
            }
        }
        FastPageClass::Flap
    } else {
        for x in (0..width as usize).rev().step_by(x_step) {
            if is_margin_col(x) {
                right_margin_cols += 1;
                if (right_margin_cols * x_step) as f32 / width_f >= 0.15 {
                    return FastPageClass::Flap;
                }
            } else {
                return FastPageClass::Body;
            }
        }
        FastPageClass::Body
    }
}

/// 縦長ページ画像に対する高速袖・見返し判定（見返し2パス目早期break・袖8%/15%打ち切り）
pub(super) fn classify_vertical_page_fast(
    image_bytes: &[u8],
) -> (FastPageClass, Option<ImageDimension>) {
    let (rgb_pixels, width, height) = decode_vertical_page_rgb8(image_bytes);
    let expected_rgb_len = (width as u64).saturating_mul(height as u64).saturating_mul(3);
    if width == 0 || height == 0 || (rgb_pixels.len() as u64) < expected_rgb_len {
        return (FastPageClass::Body, None);
    }

    let dim_val = ImageDimension::new(width, height);
    let dim = Some(dim_val);
    if dim_val.is_landscape() {
        return (FastPageClass::Landscape, dim);
    }

    let stride = (width * 3) as usize;
    if is_uniform_endpaper(&rgb_pixels, width, height, stride) {
        return (FastPageClass::Endpaper, dim);
    }

    (classify_flap_by_margins(&rgb_pixels, width, height, stride), dim)
}
