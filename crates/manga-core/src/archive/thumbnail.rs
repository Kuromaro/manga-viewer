//! サムネイル生成・高速リサイズ・64-bit dHash 算出

use std::cell::RefCell;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use fast_image_resize::images::ImageRef;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, GenericImageView, ImageFormat};

use crate::error::{CoreError, CoreResult};

use super::{
    build_image_decode_limits, is_video_entry, pdf, sevenz, single_video, zip, FastInspectResult,
    MangaArchive, MediaType, SupportedFormat, MAX_IMAGE_DIMENSION,
};

thread_local! {
    /// スレッドローカルで再利用する高速リサイザー（毎回の初期化アロケーションを排除）
    static THUMB_RESIZER: RefCell<Resizer> = RefCell::new(Resizer::new());
}

/// サムネイル JPEG エンコード品質（画質と容量・速度の最適バランス）
const THUMBNAIL_JPEG_QUALITY: u8 = 85;

impl MangaArchive {
    /// 生画像バイト列から JPEG サムネイルと 64-bit dHash を一括生成する（JPEG 再デコード回避）
    pub fn encode_raw_bytes_to_jpeg_with_dhash(
        raw_bytes: Vec<u8>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<(Vec<u8>, Option<u64>)> {
        let reader = image::ImageReader::new(Cursor::new(&raw_bytes)).with_guessed_format()?;
        let format = reader.format();

        let (width, height) = reader.into_dimensions()?;
        Self::validate_image_dimensions(width, height)?;
        if format == Some(ImageFormat::Jpeg) && height <= max_height {
            if let Ok((rgb, _, _)) = Self::decode_to_rgb8(&raw_bytes, format) {
                let dhash = Self::compute_dhash_from_rgb8(&rgb, width, height);
                return Ok((raw_bytes, dhash));
            }
        }

        let (rgb_bytes, src_w, src_h) = Self::decode_to_rgb8(&raw_bytes, format)?;
        Self::resize_rgb8_to_jpeg_and_dhash(&rgb_bytes, src_w, src_h, max_width, max_height)
    }

    /// 生画像バイト列から JPEG サムネイルを生成する共通ヘルパー
    pub fn encode_raw_bytes_to_jpeg(
        raw_bytes: Vec<u8>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<Vec<u8>> {
        let (jpeg, _) = Self::encode_raw_bytes_to_jpeg_with_dhash(raw_bytes, max_width, max_height)?;
        Ok(jpeg)
    }

    /// 任意の画像バイト列を3チャンネル RGB8 バッファへ高速デコードする
    fn decode_to_rgb8(
        raw_bytes: &[u8],
        format: Option<ImageFormat>,
    ) -> CoreResult<(Vec<u8>, u32, u32)> {
        if format == Some(ImageFormat::Jpeg) || raw_bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            let options = zune_jpeg::zune_core::options::DecoderOptions::default()
                .set_max_width(MAX_IMAGE_DIMENSION as usize)
                .set_max_height(MAX_IMAGE_DIMENSION as usize);
            let mut decoder =
                zune_jpeg::JpegDecoder::new_with_options(Cursor::new(raw_bytes), options);
            if decoder.decode_headers().is_ok() {
                if let Some((w, h)) = decoder.dimensions() {
                    Self::validate_image_dimensions(w as u32, h as u32)?;
                    if let Ok(pixels) = decoder.decode() {
                        let src_w = w as u32;
                        let src_h = h as u32;
                        let expected_rgb_len = w.saturating_mul(h).saturating_mul(3);
                        if pixels.len() == expected_rgb_len {
                            return Ok((pixels, src_w, src_h));
                        } else if pixels.len() == w.saturating_mul(h) {
                            let mut rgb = Vec::with_capacity(expected_rgb_len);
                            for g in pixels {
                                rgb.extend_from_slice(&[g, g, g]);
                            }
                            return Ok((rgb, src_w, src_h));
                        }
                    }
                }
            }
        }

        let dim_reader = image::ImageReader::new(Cursor::new(raw_bytes)).with_guessed_format()?;
        let (w, h) = dim_reader.into_dimensions()?;
        Self::validate_image_dimensions(w, h)?;

        let mut reader = image::ImageReader::new(Cursor::new(raw_bytes)).with_guessed_format()?;
        reader.limits(build_image_decode_limits());
        let img = reader.decode()?;
        let (src_w, src_h) = img.dimensions();
        Self::validate_image_dimensions(src_w, src_h)?;
        let rgb_raw = Self::flatten_image_to_rgb8_on_white(img);
        Ok((rgb_raw, src_w, src_h))
    }

    /// 透過チャンネル付き画像を白背景 (255, 255, 255) へアルファ合成した RGB8 バイト列へ変換する (MV-073)
    fn flatten_image_to_rgb8_on_white(img: image::DynamicImage) -> Vec<u8> {
        if !img.color().has_alpha() {
            return img.into_rgb8().into_raw();
        }
        let rgba = img.into_rgba8();
        let (w, h) = rgba.dimensions();
        let mut rgb = Vec::with_capacity((w as usize).saturating_mul(h as usize).saturating_mul(3));
        for px in rgba.pixels() {
            let [r, g, b, a] = px.0;
            if a == 255 {
                rgb.extend_from_slice(&[r, g, b]);
            } else if a == 0 {
                rgb.extend_from_slice(&[255, 255, 255]);
            } else {
                let alpha = a as u16;
                let inv = 255u16 - alpha;
                rgb.push(((r as u16 * alpha + 255 * inv) / 255) as u8);
                rgb.push(((g as u16 * alpha + 255 * inv) / 255) as u8);
                rgb.push(((b as u16 * alpha + 255 * inv) / 255) as u8);
            }
        }
        rgb
    }

    /// 高速サムネイル生成
    pub fn generate_fast_thumbnail(
        path: impl AsRef<Path>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<Vec<u8>> {
        let raw_bytes = Self::extract_first_image_fast(path)?;
        Self::encode_raw_bytes_to_jpeg(raw_bytes, max_width, max_height)
    }

    /// アーカイブを走査し、ページ数・メディア種別判定・先頭画像サムネイル生成を行う
    pub fn inspect_and_generate_fast_thumbnail(
        path: impl AsRef<Path>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<FastInspectResult> {
        let path = path.as_ref();
        let format = SupportedFormat::from_path(path);
        if path.extension().is_some() && format.is_none() {
            return Err(CoreError::UnsupportedFormat(path.to_path_buf()));
        }
        if format == Some(SupportedFormat::Pdf) {
            let (extracted, page_count) =
                pdf::extract_pdf_first_image_and_count_for_thumbnail(path)?;
            let (thumb, cover_dhash) = match extracted {
                pdf::PdfExtractedImage::EncodedBytes(raw_bytes) => {
                    Self::encode_raw_bytes_to_jpeg_with_dhash(raw_bytes, max_width, max_height)?
                }
                pdf::PdfExtractedImage::Decoded(img) => {
                    let (src_w, src_h) = img.dimensions();
                    Self::validate_image_dimensions(src_w, src_h)?;
                    let rgb = Self::flatten_image_to_rgb8_on_white(img);
                    Self::resize_rgb8_to_jpeg_and_dhash(
                        &rgb,
                        src_w,
                        src_h,
                        max_width,
                        max_height,
                    )?
                }
            };
            return Ok(FastInspectResult {
                thumbnail_bytes: Some(thumb),
                page_count,
                media_type: MediaType::Image,
                cover_dhash,
            });
        }
        if format.is_some_and(SupportedFormat::is_single_video) {
            return single_video::extract_single_video_thumbnail_fast(path, max_width, max_height);
        }
        if matches!(format, Some(SupportedFormat::SevenZ | SupportedFormat::Cb7)) {
            return sevenz::inspect_sevenz_and_generate_fast_thumbnail(path, max_width, max_height);
        }

        zip::inspect_zip_and_generate_fast_thumbnail(path, max_width, max_height)
    }

    /// 単体動画ファイルから高速サムネイル生成
    pub fn extract_single_video_thumbnail_fast(
        path: impl AsRef<Path>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<FastInspectResult> {
        single_video::extract_single_video_thumbnail_fast(path, max_width, max_height)
    }

    /// 指定ページのサムネイル生成
    pub fn generate_page_thumbnail(
        &self,
        page_index: usize,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<Vec<u8>> {
        let entry = self
            .entries
            .get(page_index)
            .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;
        let raw_bytes = self.extract_page_bytes(page_index)?;
        if is_video_entry(&entry.name) {
            crate::video::extract_video_thumbnail_bytes(&raw_bytes, max_width, max_height)
        } else {
            Self::encode_raw_bytes_to_jpeg(raw_bytes, max_width, max_height)
        }
    }

    /// 表紙画像（先頭ページ）から高速にサムネイルを生成する
    pub fn generate_thumbnail(&self, max_width: u32, max_height: u32) -> CoreResult<Vec<u8>> {
        self.generate_page_thumbnail(0, max_width, max_height)
    }

    /// RGB8 バイト列をスレッドローカル Resizer（Bilinear）で高速縮小し、直接 JPEG エンコードと dHash 算出を行う
    pub(crate) fn resize_rgb8_to_jpeg_and_dhash(
        src_rgb: &[u8],
        src_w: u32,
        src_h: u32,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<(Vec<u8>, Option<u64>)> {
        if src_w == 0 || src_h == 0 || max_width == 0 || max_height == 0 {
            return Err(CoreError::NoValidImages(PathBuf::from("Zero dimension image")));
        }
        // 縦サイズ（max_height）を基準にアスペクト比を維持して縮小する（拡大はしない）
        let ratio = (max_height as f64 / src_h as f64).min(1.0);
        let dst_w = ((src_w as f64 * ratio).round() as u32).max(1);
        let dst_h = ((src_h as f64 * ratio).round() as u32).max(1);

        let (resized_buf, owned_buf);
        if dst_w == src_w && dst_h == src_h {
            resized_buf = src_rgb;
        } else {
            let resize_opts =
                ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
            let src_image = ImageRef::new(src_w, src_h, src_rgb, PixelType::U8x3).map_err(|e| {
                CoreError::Image(image::ImageError::Parameter(
                    image::error::ParameterError::from_kind(
                        image::error::ParameterErrorKind::Generic(e.to_string()),
                    ),
                ))
            })?;
            let mut dst_image =
                fast_image_resize::images::Image::new(dst_w, dst_h, PixelType::U8x3);

            THUMB_RESIZER
                .with(|resizer_cell| {
                    resizer_cell
                        .borrow_mut()
                        .resize(&src_image, &mut dst_image, Some(&resize_opts))
                })
                .map_err(|e| {
                    CoreError::Image(image::ImageError::Parameter(
                        image::error::ParameterError::from_kind(
                            image::error::ParameterErrorKind::Generic(e.to_string()),
                        ),
                    ))
                })?;
            owned_buf = dst_image.into_vec();
            resized_buf = &owned_buf;
        }

        let dhash = Self::compute_dhash_from_rgb8(resized_buf, dst_w, dst_h);

        let mut output_bytes = Vec::with_capacity(16 * 1024);
        let mut encoder =
            JpegEncoder::new_with_quality(&mut output_bytes, THUMBNAIL_JPEG_QUALITY);
        encoder.encode(
            resized_buf,
            dst_w,
            dst_h,
            ExtendedColorType::Rgb8,
        )?;

        Ok((output_bytes, dhash))
    }

    /// RGB8 バイト列をスレッドローカル Resizer（Bilinear）で高速縮小し直接 JPEG エンコードする
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn resize_rgb8_and_encode_jpeg(
        src_rgb: &[u8],
        src_w: u32,
        src_h: u32,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<Vec<u8>> {
        let (jpeg, _) =
            Self::resize_rgb8_to_jpeg_and_dhash(src_rgb, src_w, src_h, max_width, max_height)?;
        Ok(jpeg)
    }

    /// RGB8 バイト列から表紙ビジュアル類似判定用の 64-bit dHash (9x8 水平輝度勾配ハッシュ) を算出する
    /// 単色・白紙・黒ベタ画像（輝度ダイナミックレンジ 16 未満）は誤検知防止のため None を返す
    pub fn compute_dhash_from_rgb8(
        src_rgb: &[u8],
        src_w: u32,
        src_h: u32,
    ) -> Option<u64> {
        if src_w == 0 || src_h == 0 {
            return None;
        }
        let resize_opts =
            ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
        let src_image = ImageRef::new(src_w, src_h, src_rgb, PixelType::U8x3).ok()?;
        let mut dst_image = fast_image_resize::images::Image::new(9, 8, PixelType::U8x3);

        THUMB_RESIZER
            .with(|resizer_cell| {
                resizer_cell
                    .borrow_mut()
                    .resize(&src_image, &mut dst_image, Some(&resize_opts))
            })
            .ok()?;

        let buf = dst_image.buffer();
        if buf.len() < 9 * 8 * 3 {
            return None;
        }

        let mut luma = [0u8; 72];
        let mut min_l = 255u8;
        let mut max_l = 0u8;

        for i in 0..72 {
            let r = buf[i * 3] as u32;
            let g = buf[i * 3 + 1] as u32;
            let b = buf[i * 3 + 2] as u32;
            let y = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
            luma[i] = y;
            if y < min_l {
                min_l = y;
            }
            if y > max_l {
                max_l = y;
            }
        }

        // 単色無地（白紙や黒ベタ等）は誤マッチを防ぐため除外
        if max_l.saturating_sub(min_l) < 16 {
            return None;
        }

        let mut hash = 0u64;
        for row in 0..8 {
            for col in 0..8 {
                let idx = row * 9 + col;
                if luma[idx] > luma[idx + 1] {
                    hash |= 1u64 << (row * 8 + col);
                }
            }
        }
        // 単色無地以外の画像で dHash が 0 になった場合はセンチネル(0)と衝突しないよう 1 へ正規化 (MV-062)
        Some(if hash == 0 { 1 } else { hash })
    }

    /// 任意の画像バイト列（JPEG/PNG/WebP等）から 64-bit dHash を算出する
    pub fn compute_dhash_from_image_bytes(raw_bytes: &[u8]) -> Option<u64> {
        let reader = image::ImageReader::new(Cursor::new(raw_bytes))
            .with_guessed_format()
            .ok()?;
        let format = reader.format();
        let (rgb_bytes, w, h) = Self::decode_to_rgb8(raw_bytes, format).ok()?;
        Self::compute_dhash_from_rgb8(&rgb_bytes, w, h)
    }

    /// 64-bit dHash をフロントエンド転送用の16桁16進数文字列に変換する
    #[inline]
    pub fn format_dhash_hex(hash: u64) -> String {
        format!("{:016x}", hash)
    }
}
