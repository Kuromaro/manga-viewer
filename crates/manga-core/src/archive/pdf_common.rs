//! `pdf.rs` と `pdf_lazy.rs` で共有する PDF ストリーム展開・色空間・生ピクセル復元ヘルパー。

use std::io::{Cursor, Read};
use std::path::PathBuf;

use image::DynamicImage;

use crate::error::{CoreError, CoreResult};

/// `/FlateDecode` の `/DecodeParms` に指定される Predictor パラメータ
#[derive(Debug, Clone, Copy)]
pub(super) struct FlatePredictParms {
    pub(super) predictor: i64,
    pub(super) colors: usize,
    pub(super) bpc: usize,
    pub(super) columns: usize,
}

/// PDF 画像の色空間表現（`lopdf` / 遅延パーサ共通）
#[derive(Debug, Clone)]
pub(super) enum PdfColorSpace {
    /// 標準色空間（`Some(1/3/4)` は明示チャネル数、`None` はデータ長から推定）
    Standard(Option<usize>),
    /// `/Indexed` RGB（または CMYK→RGB 変換済み）パレット
    IndexedRgb(Vec<[u8; 3]>),
    /// `/Indexed` グレースケールパレット
    IndexedGray(Vec<u8>),
}

/// 標準 PDF 色空間名からチャネル数（1 / 3 / 4）を判定する
pub(super) fn standard_color_space_channels(name: &[u8]) -> Option<usize> {
    if name.eq_ignore_ascii_case(b"DeviceCMYK") || name.eq_ignore_ascii_case(b"CMYK") {
        Some(4)
    } else if name.eq_ignore_ascii_case(b"DeviceRGB") || name.eq_ignore_ascii_case(b"RGB") {
        Some(3)
    } else if name.eq_ignore_ascii_case(b"DeviceGray") || name.eq_ignore_ascii_case(b"G") {
        Some(1)
    } else {
        None
    }
}

/// CMYK 4 バイトを RGB8 3 バイトに変換する
#[inline]
pub(super) fn cmyk_to_rgb(c: u8, m: u8, y: u8, k: u8) -> [u8; 3] {
    let (c, m, y, k) = (c as u32, m as u32, y as u32, k as u32);
    [
        255u32.saturating_sub((c * (255 - k) / 255) + k) as u8,
        255u32.saturating_sub((m * (255 - k) / 255) + k) as u8,
        255u32.saturating_sub((y * (255 - k) / 255) + k) as u8,
    ]
}

/// `/Indexed` の基底色空間名と lookup バイト列からパレットを構築する
pub(super) fn build_indexed_color_space(
    base_name: &[u8],
    entry_count: usize,
    lookup_bytes: &[u8],
) -> PdfColorSpace {
    if base_name.eq_ignore_ascii_case(b"DeviceRGB") || base_name.eq_ignore_ascii_case(b"RGB") {
        let mut palette = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let off = i * 3;
            if off + 2 < lookup_bytes.len() {
                palette.push([
                    lookup_bytes[off],
                    lookup_bytes[off + 1],
                    lookup_bytes[off + 2],
                ]);
            } else {
                palette.push([0, 0, 0]);
            }
        }
        PdfColorSpace::IndexedRgb(palette)
    } else if base_name.eq_ignore_ascii_case(b"DeviceGray") || base_name.eq_ignore_ascii_case(b"G")
    {
        let mut palette = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            palette.push(*lookup_bytes.get(i).unwrap_or(&0));
        }
        PdfColorSpace::IndexedGray(palette)
    } else if base_name.eq_ignore_ascii_case(b"DeviceCMYK")
        || base_name.eq_ignore_ascii_case(b"CMYK")
    {
        let mut palette = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let off = i * 4;
            if off + 3 < lookup_bytes.len() {
                palette.push(cmyk_to_rgb(
                    lookup_bytes[off],
                    lookup_bytes[off + 1],
                    lookup_bytes[off + 2],
                    lookup_bytes[off + 3],
                ));
            } else {
                palette.push([0, 0, 0]);
            }
        }
        PdfColorSpace::IndexedRgb(palette)
    } else {
        PdfColorSpace::Standard(None)
    }
}

/// PNG Predictor (10..=15) の逆変換を行う（展開サイズ上限チェック付き）
pub(super) fn decode_png_predictor(
    data: &[u8],
    colors: usize,
    bpc: usize,
    columns: usize,
    max_limit: u64,
) -> Option<Vec<u8>> {
    let bits_per_pixel = colors.checked_mul(bpc)?;
    let bpp = bits_per_pixel.div_ceil(8).max(1);
    let row_bytes = columns.checked_mul(bits_per_pixel)?.div_ceil(8);
    if row_bytes == 0 {
        return Some(Vec::new());
    }
    let stride = row_bytes.checked_add(1)?;
    if !data.len().is_multiple_of(stride) {
        return None;
    }
    let rows = data.len() / stride;
    let out_len = row_bytes.checked_mul(rows)?;
    if out_len as u64 > max_limit {
        return None;
    }
    let mut out = Vec::with_capacity(out_len);
    for r in 0..rows {
        let filter = data[r * stride];
        let src = &data[r * stride + 1..(r + 1) * stride];
        let row_start = out.len();
        out.resize(row_start + row_bytes, 0);
        for i in 0..row_bytes {
            let raw = src[i];
            let left = if i >= bpp { out[row_start + i - bpp] } else { 0 };
            let up = if r > 0 {
                out[row_start - row_bytes + i]
            } else {
                0
            };
            let up_left = if r > 0 && i >= bpp {
                out[row_start - row_bytes + i - bpp]
            } else {
                0
            };
            let val = match filter {
                0 => raw,
                1 => raw.wrapping_add(left),
                2 => raw.wrapping_add(up),
                3 => raw.wrapping_add((((left as u16) + (up as u16)) / 2) as u8),
                4 => {
                    let p = (left as i32) + (up as i32) - (up_left as i32);
                    let pa = (p - left as i32).abs();
                    let pb = (p - up as i32).abs();
                    let pc = (p - up_left as i32).abs();
                    let pr = if pa <= pb && pa <= pc {
                        left
                    } else if pb <= pc {
                        up
                    } else {
                        up_left
                    };
                    raw.wrapping_add(pr)
                }
                _ => return None,
            };
            out[row_start + i] = val;
        }
    }
    Some(out)
}

/// TIFF Predictor 2 (Horizontal Differencing, 8bit) の逆変換を行う
pub(super) fn decode_tiff_predictor2(
    data: &mut [u8],
    colors: usize,
    bpc: usize,
    columns: usize,
) -> bool {
    if bpc != 8 || colors == 0 || columns == 0 {
        return false;
    }
    let row_bytes = match columns.checked_mul(colors) {
        Some(v) if v > 0 => v,
        _ => return false,
    };
    if !data.len().is_multiple_of(row_bytes) {
        return false;
    }
    for row in data.chunks_exact_mut(row_bytes) {
        for i in colors..row_bytes {
            row[i] = row[i].wrapping_add(row[i - colors]);
        }
    }
    true
}

/// FlateDecode ストリームを上限チェックおよび Predictor 逆変換付きで展開する
pub(super) fn decompress_flate_checked(
    compressed: &[u8],
    parms: Option<FlatePredictParms>,
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    let mut decoder = flate2::read::ZlibDecoder::new(Cursor::new(compressed));
    let mut buffer = Vec::with_capacity(compressed.len().min(4 * 1024 * 1024));
    (&mut decoder)
        .take(max_limit.saturating_add(1))
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > max_limit {
        return Err(CoreError::zip_bomb(entry_name, max_limit));
    }
    if let Some(p) = parms {
        if (10..=15).contains(&p.predictor) {
            return decode_png_predictor(&buffer, p.colors, p.bpc, p.columns, max_limit)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)));
        } else if p.predictor == 2 {
            if !decode_tiff_predictor2(&mut buffer, p.colors, p.bpc, p.columns) {
                return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
            }
        } else if p.predictor != 1 {
            return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
        }
    }
    Ok(buffer)
}

/// 1bit / 2bit / 4bit パック済みピクセルデータを行末バイト境界パディングを考慮して展開する
pub(super) fn unpack_sub_byte_samples(
    data: &[u8],
    width: usize,
    height: usize,
    bits_per_component: u32,
) -> Option<Vec<u8>> {
    if !matches!(bits_per_component, 1 | 2 | 4) {
        return None;
    }
    let bpc = bits_per_component as usize;
    let row_bytes = width.saturating_mul(bpc).div_ceil(8);
    if data.len() < row_bytes.saturating_mul(height) {
        return None;
    }
    let mask = ((1u16 << bpc) - 1) as u8;
    let samples_per_byte = 8 / bpc;
    let mut out = Vec::with_capacity(width.saturating_mul(height));
    for y in 0..height {
        let row_start = y * row_bytes;
        for x in 0..width {
            let byte = data[row_start + (x / samples_per_byte)];
            let shift = 8 - bpc - ((x % samples_per_byte) * bpc);
            out.push((byte >> shift) & mask);
        }
    }
    Some(out)
}

/// `/Indexed` カラー空間のインデックス配列を解決する（8bit または 1/2/4bit パック済み対応）
pub(super) fn resolve_indexed_indices<'a>(
    decompressed: &'a [u8],
    unpacked_buf: &'a mut Option<Vec<u8>>,
    w: u32,
    h: u32,
    bits_per_component: u32,
    pixel_count: usize,
) -> Option<&'a [u8]> {
    if bits_per_component == 8 && decompressed.len() >= pixel_count {
        Some(&decompressed[..pixel_count])
    } else {
        *unpacked_buf =
            unpack_sub_byte_samples(decompressed, w as usize, h as usize, bits_per_component);
        unpacked_buf.as_deref()
    }
}

/// 生ピクセルバッファから `DynamicImage` を復元する（Indexed / 1,2,4bit Gray / CMYK8 / RGB8 / Gray8）
pub(super) fn decode_raw_pdf_pixels_common(
    color_space: &PdfColorSpace,
    bits_per_component: u32,
    inverted: bool,
    decompressed: Vec<u8>,
    w: u32,
    h: u32,
    entry_name: &str,
) -> CoreResult<DynamicImage> {
    let pixel_count = (w as usize).saturating_mul(h as usize);

    match color_space {
        PdfColorSpace::IndexedRgb(palette) if !palette.is_empty() => {
            let mut unpacked = None;
            let idxs = resolve_indexed_indices(
                &decompressed,
                &mut unpacked,
                w,
                h,
                bits_per_component,
                pixel_count,
            )
            .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            let mut rgb = Vec::with_capacity(pixel_count * 3);
            for &idx in idxs {
                let color = palette.get(idx as usize).copied().unwrap_or(palette[0]);
                rgb.extend_from_slice(&color);
            }
            let buf = image::RgbImage::from_raw(w, h, rgb)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            return Ok(DynamicImage::ImageRgb8(buf));
        }
        PdfColorSpace::IndexedGray(palette) if !palette.is_empty() => {
            let mut unpacked = None;
            let idxs = resolve_indexed_indices(
                &decompressed,
                &mut unpacked,
                w,
                h,
                bits_per_component,
                pixel_count,
            )
            .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            let gray: Vec<u8> = idxs
                .iter()
                .map(|&idx| palette.get(idx as usize).copied().unwrap_or(palette[0]))
                .collect();
            let buf = image::GrayImage::from_raw(w, h, gray)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            return Ok(DynamicImage::ImageLuma8(buf));
        }
        _ => {}
    }

    if matches!(bits_per_component, 1 | 2 | 4) {
        let samples =
            unpack_sub_byte_samples(&decompressed, w as usize, h as usize, bits_per_component)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
        let scale: u8 = match bits_per_component {
            1 => 255,
            2 => 85,
            4 => 17,
            _ => 1,
        };
        let gray: Vec<u8> = samples
            .into_iter()
            .map(|v| {
                let luma = v.saturating_mul(scale);
                if inverted { 255 - luma } else { luma }
            })
            .collect();
        let buf = image::GrayImage::from_raw(w, h, gray)
            .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
        return Ok(DynamicImage::ImageLuma8(buf));
    }

    let explicit_channels = match color_space {
        PdfColorSpace::Standard(ch) => *ch,
        _ => None,
    };
    let channels = explicit_channels.unwrap_or_else(|| {
        if decompressed.len() == pixel_count.saturating_mul(4) {
            4
        } else if decompressed.len() == pixel_count.saturating_mul(3) {
            3
        } else if decompressed.len() == pixel_count {
            1
        } else if decompressed.len() >= pixel_count.saturating_mul(4) {
            4
        } else if decompressed.len() >= pixel_count.saturating_mul(3) {
            3
        } else if decompressed.len() >= pixel_count {
            1
        } else {
            0
        }
    });

    match channels {
        4 if decompressed.len() >= pixel_count.saturating_mul(4) => {
            let mut rgb = Vec::with_capacity(pixel_count * 3);
            let cmyk_slice = &decompressed[..pixel_count.saturating_mul(4)];
            let (chunks, _) = cmyk_slice.as_chunks::<4>();
            for chunk in chunks {
                let (c, m, y, k) = if inverted {
                    (255 - chunk[0], 255 - chunk[1], 255 - chunk[2], 255 - chunk[3])
                } else {
                    (chunk[0], chunk[1], chunk[2], chunk[3])
                };
                rgb.extend_from_slice(&cmyk_to_rgb(c, m, y, k));
            }
            let buf = image::RgbImage::from_raw(w, h, rgb)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            Ok(DynamicImage::ImageRgb8(buf))
        }
        3 if decompressed.len() >= pixel_count.saturating_mul(3) => {
            let mut rgb = decompressed;
            rgb.truncate(pixel_count.saturating_mul(3));
            let buf = image::RgbImage::from_raw(w, h, rgb)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            Ok(DynamicImage::ImageRgb8(buf))
        }
        1 if decompressed.len() >= pixel_count => {
            let mut gray = decompressed;
            gray.truncate(pixel_count);
            if inverted {
                for px in &mut gray {
                    *px = 255 - *px;
                }
            }
            let buf = image::GrayImage::from_raw(w, h, gray)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            Ok(DynamicImage::ImageLuma8(buf))
        }
        _ => Err(CoreError::NoValidImages(PathBuf::from(entry_name))),
    }
}

/// `/SMask` のアルファ合成と `/Rotate` 回転を `DynamicImage` に適用する
pub(super) fn apply_smask_and_rotation(
    mut img: DynamicImage,
    smask: Option<Vec<u8>>,
    rotation: u16,
) -> DynamicImage {
    if let Some(alpha) = smask {
        let mut rgba = img.into_rgba8();
        for (px, a) in rgba.pixels_mut().zip(alpha) {
            px.0[3] = a;
        }
        img = DynamicImage::ImageRgba8(rgba);
    }
    match rotation {
        90 => img.rotate90(),
        180 => img.rotate180(),
        270 => img.rotate270(),
        _ => img,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::write::ZlibEncoder;
    use flate2::Compression;

    use super::*;

    fn zlib_compress(data: &[u8]) -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn decode_tiff_predictor2_reconstructs_and_rejects_invalid() {
        let mut data = vec![10u8, 20, 30, 5, 250, 10]; // 2 RGB pixels: (10,20,30), (15,14,40)
        assert!(decode_tiff_predictor2(&mut data, 3, 8, 2));
        assert_eq!(data, vec![10, 20, 30, 15, 14, 40]);

        let mut bad_bpc = vec![1u8, 2];
        assert!(!decode_tiff_predictor2(&mut bad_bpc, 1, 4, 2));
        let mut bad_len = vec![1u8, 2, 3];
        assert!(!decode_tiff_predictor2(&mut bad_len, 2, 8, 2));
    }

    #[test]
    fn decode_png_predictor_covers_all_filters_and_limits() {
        // 5 行 × (filter + 2 bytes, colors=1, bpc=8, columns=2)
        // Row0 None:    [10, 20]
        // Row1 Sub:     [5, 3]    -> [5, 8]
        // Row2 Up:      [2, 4]    -> [7, 12]
        // Row3 Average: [1, 1]    -> [1 + 7/2 = 4, 1 + (4+12)/2 = 9]
        // Row4 Paeth:   [0, 1]    -> [4, 10]
        let encoded = vec![
            0, 10, 20,
            1, 5, 3,
            2, 2, 4,
            3, 1, 1,
            4, 0, 1,
        ];
        let decoded = decode_png_predictor(&encoded, 1, 8, 2, 1024).unwrap();
        assert_eq!(decoded, vec![10, 20, 5, 8, 7, 12, 4, 9, 4, 10]);

        // 不正フィルタ (5)
        assert!(decode_png_predictor(&[5, 1, 2], 1, 8, 2, 1024).is_none());
        // 上限超過
        assert!(decode_png_predictor(&[0, 1, 2], 1, 8, 2, 1).is_none());
    }

    #[test]
    fn unpack_sub_byte_2bit_handles_odd_width_padding() {
        // width=3, height=2, 2bit -> 1 row = ceil(6/8) = 1 byte
        // Row0: 0b00_01_10_11 (0, 1, 2, pad)
        // Row1: 0b11_10_01_00 (3, 2, 1, pad)
        let packed = [0b00_01_10_11, 0b11_10_01_00];
        let unpacked = unpack_sub_byte_samples(&packed, 3, 2, 2).unwrap();
        assert_eq!(unpacked, vec![0, 1, 2, 3, 2, 1]);
    }

    #[test]
    fn build_indexed_color_space_supports_gray_cmyk_and_zero_pad() {
        let gray = build_indexed_color_space(b"DeviceGray", 3, &[10, 200]);
        match gray {
            PdfColorSpace::IndexedGray(p) => assert_eq!(p, vec![10, 200, 0]),
            _ => panic!("expected IndexedGray"),
        }
        let cmyk = build_indexed_color_space(b"DeviceCMYK", 2, &[0, 0, 0, 255]);
        match cmyk {
            PdfColorSpace::IndexedRgb(p) => assert_eq!(p, vec![[0, 0, 0], [0, 0, 0]]),
            _ => panic!("expected IndexedRgb"),
        }
    }

    #[test]
    fn decompress_flate_checked_handles_predictor_1_2_and_unsupported() {
        let raw = vec![10u8, 20, 30, 5, 6, 7];
        let comp = zlib_compress(&raw);
        let p1 = FlatePredictParms {
            predictor: 1,
            colors: 3,
            bpc: 8,
            columns: 2,
        };
        assert_eq!(decompress_flate_checked(&comp, Some(p1), "p1", 1024).unwrap(), raw);
        let p2 = FlatePredictParms {
            predictor: 2,
            ..p1
        };
        assert_eq!(
            decompress_flate_checked(&comp, Some(p2), "p2", 1024).unwrap(),
            vec![10, 20, 30, 15, 26, 37]
        );
        let p_bad = FlatePredictParms {
            predictor: 99,
            ..p1
        };
        assert!(decompress_flate_checked(&comp, Some(p_bad), "p99", 1024).is_err());
    }

    #[test]
    fn decode_raw_pdf_pixels_common_supports_inverted_gray_cmyk_and_inferred() {
        let gray = decode_raw_pdf_pixels_common(
            &PdfColorSpace::Standard(Some(1)),
            8,
            true,
            vec![0, 255, 100, 200],
            2,
            2,
            "gray",
        )
        .unwrap()
        .into_luma8();
        assert_eq!(gray.as_raw().as_slice(), &[255, 0, 155, 55]);

        // inverted=true の CMYK (255,255,255,255) -> (0,0,0,0) -> 白 RGB(255,255,255)
        let cmyk = decode_raw_pdf_pixels_common(
            &PdfColorSpace::Standard(Some(4)),
            8,
            true,
            vec![255, 255, 255, 255],
            1,
            1,
            "cmyk",
        )
        .unwrap()
        .into_rgb8();
        assert_eq!(cmyk.get_pixel(0, 0).0, [255, 255, 255]);

        // Standard(None) で 1x1x3バイト -> RGB 推定
        let inferred = decode_raw_pdf_pixels_common(
            &PdfColorSpace::Standard(None),
            8,
            false,
            vec![12, 34, 56],
            1,
            1,
            "inf",
        )
        .unwrap()
        .into_rgb8();
        assert_eq!(inferred.get_pixel(0, 0).0, [12, 34, 56]);
    }
}
