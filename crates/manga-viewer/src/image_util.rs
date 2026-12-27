use std::io::Cursor;
use std::sync::Arc;

use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use gpui::{img, px, AnyElement, IntoElement, ObjectFit, RenderImage, Styled, StyledImage};
use image::{DynamicImage, Frame, ImageBuffer, ImageDecoder, ImageReader, Limits, Rgba};
use manga_core::{MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS};
use smallvec::SmallVec;

use crate::ui::image_cache::TextureGcQueue;

/// GPU 共有テクスチャ（ゼロコピー）と従来 CPU `RenderImage` を統一的に扱う描画フレーム。
#[derive(Clone)]
pub enum VisualFrame {
    #[cfg(windows)]
    GpuSurface {
        handle: gpui::WindowsSurfaceHandle,
        params: gpui::WindowsSurfaceParams,
        width: u32,
        height: u32,
    },
    CpuImage(Arc<RenderImage>),
}

impl VisualFrame {
    #[inline]
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        match self {
            #[cfg(windows)]
            Self::GpuSurface { width, height, .. } if *width > 0 && *height > 0 => {
                Some((*width, *height))
            }
            #[cfg(windows)]
            Self::GpuSurface { .. } => None,
            Self::CpuImage(img) => {
                let sz = img.size(0);
                if sz.width.0 > 0 && sz.height.0 > 0 {
                    Some((sz.width.0 as u32, sz.height.0 as u32))
                } else {
                    None
                }
            }
        }
    }

    #[inline]
    pub fn is_gpu(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::GpuSurface { .. } => true,
            Self::CpuImage(_) => false,
        }
    }

    /// 現在の D3D11 デバイス世代で描画可能か（デバイスロスト後の古いサーフェスでないか）を返す。
    #[inline]
    pub fn is_valid_for_current_device(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::GpuSurface { handle, .. } => handle.is_valid_for_current_device(),
            Self::CpuImage(_) => true,
        }
    }

    /// このフレームが保持する推定ピクセルバイト数（RGBA8 / BGRA8 相当）
    #[inline]
    pub fn estimated_bytes(&self) -> u64 {
        match self.dimensions() {
            Some((w, h)) => (w as u64).saturating_mul(h as u64).saturating_mul(4),
            None => 0,
        }
    }

    /// 破棄時に CPU `RenderImage` であれば `TextureGcQueue` へ積む。GPU サーフェスは `Drop` で自動回収される。
    pub fn retire(self, gc: &TextureGcQueue) {
        if let Self::CpuImage(img) = self {
            gc.push(img);
        }
    }

    /// 指定サイズ・フィットモードで GPUI 要素を構築する。
    pub fn render_sized(&self, w: f32, h: f32, object_fit: ObjectFit) -> AnyElement {
        match self {
            #[cfg(windows)]
            Self::GpuSurface { handle, params, .. } => {
                gpui::windows_surface(handle.clone(), *params)
                    .w(px(w))
                    .h(px(h))
                    .object_fit(object_fit)
                    .flex_shrink_0()
                    .into_any_element()
            }
            Self::CpuImage(render_img) => img(Arc::clone(render_img))
                .w(px(w))
                .h(px(h))
                .object_fit(object_fit)
                .flex_shrink_0()
                .into_any_element(),
        }
    }

    /// 親コンテナいっぱいにフィットさせて GPUI 要素を構築する。
    pub fn render_full(&self, object_fit: ObjectFit) -> AnyElement {
        match self {
            #[cfg(windows)]
            Self::GpuSurface { handle, params, .. } => {
                gpui::windows_surface(handle.clone(), *params)
                    .size_full()
                    .object_fit(object_fit)
                    .into_any_element()
            }
            Self::CpuImage(render_img) => img(Arc::clone(render_img))
                .size_full()
                .object_fit(object_fit)
                .into_any_element(),
        }
    }
}

const MAX_IMAGE_ALLOC_BYTES: u64 = 512 * 1024 * 1024;

/// ターゲット物理ボックス `(max_w, max_h)` にアスペクト比維持で収まる縮小後サイズを返す。
/// 拡大は行わず、すでに収まっている場合や無効な寸法の場合は `None` を返す。
pub fn compute_downscale_target(
    src_w: u32,
    src_h: u32,
    max_w: u32,
    max_h: u32,
) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 || max_w == 0 || max_h == 0 {
        return None;
    }
    if src_w <= max_w && src_h <= max_h {
        return None;
    }
    let scale = (max_w as f64 / src_w as f64).min(max_h as f64 / src_h as f64);
    if !scale.is_finite() || scale >= 1.0 {
        return None;
    }
    let dst_w = ((src_w as f64 * scale).round() as u32).max(1);
    let dst_h = ((src_h as f64 * scale).round() as u32).max(1);
    if dst_w >= src_w && dst_h >= src_h {
        return None;
    }
    Some((dst_w, dst_h))
}

/// 物理ターゲット寸法 `(w, h)` を単一の `u64` にパックする（ワーカースレッドとのロックフリー共有用）。
pub fn pack_target_box(w: u32, h: u32) -> u64 {
    ((w as u64) << 32) | (h as u64)
}

/// `pack_target_box` でパックされた `u64` から有効な物理ターゲット寸法を取り出す。
pub fn unpack_target_box(packed: u64) -> Option<(u32, u32)> {
    let w = (packed >> 32) as u32;
    let h = packed as u32;
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

/// 1回あたりのリサイズ画素数がこの閾値を超えた直後、または `Resizer` 内部バッファが
/// `RESIZER_RESET_MIN_BUFFER_BYTES` を超えた直後に内部バッファを解放し、
/// 中〜高解像度ページのワークバッファ常駐（`alpha_buffer` 等・数十〜数百 MiB）を防ぐ。
const RESIZER_RESET_MIN_PIXELS: u64 = 8_000_000;
const RESIZER_RESET_MIN_BUFFER_BYTES: usize = 8 * 1024 * 1024;

thread_local! {
    static MITCHELL_RESIZER: std::cell::RefCell<Resizer> =
        std::cell::RefCell::new(Resizer::new());
}

/// 現在スレッドの `MITCHELL_RESIZER` が保持する内部ワークバッファを破棄し、
/// ピーク時の高解像度縮小メモリを即時解放する。
pub fn reset_thread_local_resizer() {
    let _ = MITCHELL_RESIZER.try_with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            guard.reset_internal_buffers();
        }
    });
}

#[cfg(test)]
fn thread_local_resizer_buffer_bytes() -> usize {
    MITCHELL_RESIZER
        .try_with(|cell| cell.borrow().size_of_internal_buffers())
        .unwrap_or(0)
}

/// 指定ピクセル型の生バッファを Mitchell フィルタで `(dst_w, dst_h)` に高品質縮小する。
/// 入力バッファ長不一致やリサイズ失敗時はパニックせず実際に採用した寸法とバッファを返す。
fn resize_raw_mitchell(
    src_raw: Vec<u8>,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    pixel_type: PixelType,
    channels: usize,
) -> (u32, u32, Vec<u8>) {
    let expected_src = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|p| p.checked_mul(channels));
    let dst_len_ok = (dst_w as usize)
        .checked_mul(dst_h as usize)
        .and_then(|p| p.checked_mul(channels))
        .is_some();
    if src_w == 0
        || src_h == 0
        || dst_w == 0
        || dst_h == 0
        || !dst_len_ok
        || expected_src != Some(src_raw.len())
    {
        return (src_w, src_h, src_raw);
    }
    let Ok(src_img) = Image::from_vec_u8(src_w, src_h, src_raw, pixel_type) else {
        return (0, 0, Vec::new());
    };
    let mut dst_img = Image::new(dst_w, dst_h, pixel_type);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Mitchell));
    let src_pixels = (src_w as u64).saturating_mul(src_h as u64);
    let dst_pixels = (dst_w as u64).saturating_mul(dst_h as u64);
    let should_reset = src_pixels.max(dst_pixels) > RESIZER_RESET_MIN_PIXELS;
    let resized_ok = MITCHELL_RESIZER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let ok = guard.resize(&src_img, &mut dst_img, &options).is_ok();
        if should_reset || guard.size_of_internal_buffers() > RESIZER_RESET_MIN_BUFFER_BYTES {
            guard.reset_internal_buffers();
        }
        ok
    });
    if resized_ok {
        (dst_w, dst_h, dst_img.into_vec())
    } else {
        (src_w, src_h, src_img.into_vec())
    }
}

fn rgba_buffer_or_fallback(w: u32, h: u32, raw: Vec<u8>) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    if w == 0 || h == 0 {
        return ImageBuffer::new(1, 1);
    }
    ImageBuffer::from_raw(w, h, raw).unwrap_or_else(|| ImageBuffer::new(1, 1))
}

/// RGBA8 `ImageBuffer` を Mitchell フィルタで `(dst_w, dst_h)` に高品質縮小する。
/// 失敗時はパニックせず元サイズバッファ（不正時のみ 1x1 空画像）へフォールバックする。
fn resize_rgba_mitchell(
    rgba: ImageBuffer<Rgba<u8>, Vec<u8>>,
    dst_w: u32,
    dst_h: u32,
) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let src_w = rgba.width();
    let src_h = rgba.height();
    let (w, h, raw) = resize_raw_mitchell(
        rgba.into_raw(),
        src_w,
        src_h,
        dst_w,
        dst_h,
        PixelType::U8x4,
        4,
    );
    rgba_buffer_or_fallback(w, h, raw)
}

/// ターゲットボックスに収まる場合のみ指定ピクセル型で Mitchell 縮小する共通ヘルパー。
fn fit_raw_mitchell(
    src_raw: Vec<u8>,
    src_w: u32,
    src_h: u32,
    target_box: Option<(u32, u32)>,
    pixel_type: PixelType,
    channels: usize,
) -> (u32, u32, Vec<u8>) {
    let Some((dw, dh)) =
        target_box.and_then(|(mw, mh)| compute_downscale_target(src_w, src_h, mw, mh))
    else {
        return (src_w, src_h, src_raw);
    };
    resize_raw_mitchell(src_raw, src_w, src_h, dw, dh, pixel_type, channels)
}

/// `DynamicImage` を GPUI DirectX 11 アトラス用の BGRA `RenderImage` へ変換する。
#[allow(dead_code)]
pub fn dynamic_image_to_render_image(img: DynamicImage) -> Arc<RenderImage> {
    dynamic_image_to_render_image_fitted(img, None)
}

/// `DynamicImage` を必要に応じて Mitchell フィルタで物理サイズへ縮小し、BGRA `RenderImage` へ変換する。
/// RGB8 / Luma8 は元チャンネル数のまま縮小してから縮小後バッファだけを BGRA 化し、ピークメモリと計算量を抑える。
pub fn dynamic_image_to_render_image_fitted(
    img: DynamicImage,
    target_box: Option<(u32, u32)>,
) -> Arc<RenderImage> {
    let bgra = match img {
        DynamicImage::ImageLuma8(gray) => {
            let (src_w, src_h) = gray.dimensions();
            let (w, h, raw) =
                fit_raw_mitchell(gray.into_raw(), src_w, src_h, target_box, PixelType::U8, 1);
            let mut out = vec![0u8; raw.len().saturating_mul(4)];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            for (dst, g) in dst_pixels.iter_mut().zip(raw) {
                *dst = [g, g, g, 255];
            }
            rgba_buffer_or_fallback(w, h, out)
        }
        DynamicImage::ImageRgb8(rgb) => {
            let (src_w, src_h) = rgb.dimensions();
            let (w, h, raw) =
                fit_raw_mitchell(rgb.into_raw(), src_w, src_h, target_box, PixelType::U8x3, 3);
            let (src_pixels, _) = raw.as_chunks::<3>();
            let mut out = vec![0u8; src_pixels.len().saturating_mul(4)];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            for (dst, &[r, g, b]) in dst_pixels.iter_mut().zip(src_pixels) {
                *dst = [b, g, r, 255];
            }
            rgba_buffer_or_fallback(w, h, out)
        }
        other => {
            let mut rgba = other.into_rgba8();
            if let Some((max_w, max_h)) = target_box {
                if let Some((dst_w, dst_h)) =
                    compute_downscale_target(rgba.width(), rgba.height(), max_w, max_h)
                {
                    rgba = resize_rgba_mitchell(rgba, dst_w, dst_h);
                }
            }
            let (pixels, _) = rgba.as_chunks_mut::<4>();
            for pixel in pixels {
                pixel.swap(0, 2);
            }
            rgba
        }
    };
    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(bgra), 1)))
}

/// エンコード済み画像バイト列を寸法・メモリ上限付きでデコードし `RenderImage` へ変換する。
#[allow(dead_code)]
pub fn decode_bytes_to_render_image(bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    decode_bytes_to_render_image_fitted(bytes, None)
}

/// エンコード済み画像バイト列を寸法・メモリ上限付きでデコードし、必要に応じて長辺を Mitchell フィルタで縮小して `RenderImage` へ変換する。
#[allow(dead_code)]
pub fn decode_bytes_to_render_image_capped(
    bytes: &[u8],
    max_side: Option<u32>,
) -> Result<Arc<RenderImage>, String> {
    decode_bytes_to_render_image_fitted(bytes, max_side.map(|s| (s, s)))
}

/// エンコード済み画像バイト列を寸法・メモリ上限付きで `DynamicImage` へデコードする。
fn decode_bytes_to_dynamic_image(bytes: &[u8]) -> Result<DynamicImage, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);
    reader.limits(limits);

    let img = reader.decode().map_err(|e| e.to_string())?;
    let pixels = (img.width() as u64).saturating_mul(img.height() as u64);
    if pixels > MAX_IMAGE_PIXELS {
        return Err(format!(
            "画像画素数が上限を超えています: {}x{}",
            img.width(),
            img.height()
        ));
    }
    Ok(img)
}

/// エンコード済み画像バイト列を寸法・メモリ上限付きでデコードし、必要に応じてターゲット物理ボックスへ Mitchell フィルタで縮小して `RenderImage` へ変換する。
pub fn decode_bytes_to_render_image_fitted(
    bytes: &[u8],
    target_box: Option<(u32, u32)>,
) -> Result<Arc<RenderImage>, String> {
    let img = decode_bytes_to_dynamic_image(bytes)?;
    Ok(dynamic_image_to_render_image_fitted(img, target_box))
}

/// 横長画像が目標比率 `(target_w, target_h)` より横長な場合のみ、`ObjectFit::Cover` で中央に残る
/// 水平範囲 `(x_start, crop_w)` を返す。通常縦長・同比率では `None` を返す。
fn compute_landscape_cover_crop_x(
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 || target_w == 0 || target_h == 0 {
        return None;
    }
    if (src_w as u64).saturating_mul(target_h as u64)
        <= (src_h as u64).saturating_mul(target_w as u64)
    {
        return None;
    }
    let crop_w = ((src_h as u64)
        .saturating_mul(target_w as u64)
        .div_ceil(target_h as u64) as u32)
        .clamp(1, src_w);
    if crop_w >= src_w {
        return None;
    }
    Some(((src_w - crop_w) / 2, crop_w))
}

/// 水平範囲 `[x_start, x_start + crop_w)` を生ピクセルバッファから切り出す（リサイズが必要な例外パス専用）。
fn crop_raw_horizontal(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    x_start: u32,
    crop_w: u32,
    channels: usize,
) -> Vec<u8> {
    let row_src = (src_w as usize).saturating_mul(channels);
    let x_off = (x_start as usize).saturating_mul(channels);
    let row_dst = (crop_w as usize).saturating_mul(channels);
    let mut out = Vec::with_capacity(row_dst.saturating_mul(src_h as usize));
    for row in src.chunks_exact(row_src) {
        out.extend_from_slice(&row[x_off..x_off + row_dst]);
    }
    out
}

/// 本棚サムネイル向けに、`max_width:max_height` より横長な表紙は中央領域のみを切り出して
/// `BGRA RenderImage` へ変換する。通常パス（`src_h <= max_height`）では中間バッファ確保やリサイズを行わず、
/// 行スライス参照から直接 `BGRA` 化する。
fn dynamic_image_to_thumbnail_render_image(
    img: DynamicImage,
    max_width: u32,
    max_height: u32,
) -> Arc<RenderImage> {
    let (src_w, src_h) = (img.width(), img.height());
    let Some((x_start, crop_w)) =
        compute_landscape_cover_crop_x(src_w, src_h, max_width, max_height)
    else {
        return dynamic_image_to_render_image_fitted(img, Some((max_width, max_height)));
    };

    if let Some((dst_w, dst_h)) = compute_downscale_target(crop_w, src_h, max_width, max_height) {
        let bgra = match img {
            DynamicImage::ImageLuma8(gray) => {
                let cropped = crop_raw_horizontal(gray.as_raw(), src_w, src_h, x_start, crop_w, 1);
                let (w, h, raw) =
                    resize_raw_mitchell(cropped, crop_w, src_h, dst_w, dst_h, PixelType::U8, 1);
                let mut out = vec![0u8; raw.len().saturating_mul(4)];
                let (dst_pixels, _) = out.as_chunks_mut::<4>();
                for (dst, g) in dst_pixels.iter_mut().zip(raw) {
                    *dst = [g, g, g, 255];
                }
                rgba_buffer_or_fallback(w, h, out)
            }
            DynamicImage::ImageRgb8(rgb) => {
                let cropped = crop_raw_horizontal(rgb.as_raw(), src_w, src_h, x_start, crop_w, 3);
                let (w, h, raw) =
                    resize_raw_mitchell(cropped, crop_w, src_h, dst_w, dst_h, PixelType::U8x3, 3);
                let (src_pixels, _) = raw.as_chunks::<3>();
                let mut out = vec![0u8; src_pixels.len().saturating_mul(4)];
                let (dst_pixels, _) = out.as_chunks_mut::<4>();
                for (dst, &[r, g, b]) in dst_pixels.iter_mut().zip(src_pixels) {
                    *dst = [b, g, r, 255];
                }
                rgba_buffer_or_fallback(w, h, out)
            }
            other => {
                let rgba = other.into_rgba8();
                let cropped = crop_raw_horizontal(rgba.as_raw(), src_w, src_h, x_start, crop_w, 4);
                let (w, h, mut raw) =
                    resize_raw_mitchell(cropped, crop_w, src_h, dst_w, dst_h, PixelType::U8x4, 4);
                let (pixels, _) = raw.as_chunks_mut::<4>();
                for pixel in pixels {
                    pixel.swap(0, 2);
                }
                rgba_buffer_or_fallback(w, h, raw)
            }
        };
        return Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(bgra), 1)));
    }

    let bgra = match img {
        DynamicImage::ImageLuma8(gray) => {
            let row_src = src_w as usize;
            let x_off = x_start as usize;
            let w_usize = crop_w as usize;
            let mut out = vec![0u8; w_usize.saturating_mul(src_h as usize).saturating_mul(4)];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            let mut dst_iter = dst_pixels.iter_mut();
            for row in gray.as_raw().chunks_exact(row_src) {
                for (&g, dst) in row[x_off..x_off + w_usize].iter().zip(&mut dst_iter) {
                    *dst = [g, g, g, 255];
                }
            }
            rgba_buffer_or_fallback(crop_w, src_h, out)
        }
        DynamicImage::ImageRgb8(rgb) => {
            let row_src = (src_w as usize).saturating_mul(3);
            let x_off = (x_start as usize).saturating_mul(3);
            let row_dst = (crop_w as usize).saturating_mul(3);
            let mut out = vec![
                0u8;
                (crop_w as usize)
                    .saturating_mul(src_h as usize)
                    .saturating_mul(4)
            ];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            let mut dst_iter = dst_pixels.iter_mut();
            for row in rgb.as_raw().chunks_exact(row_src) {
                let (src_pixels, _) = row[x_off..x_off + row_dst].as_chunks::<3>();
                for (&[r, g, b], dst) in src_pixels.iter().zip(&mut dst_iter) {
                    *dst = [b, g, r, 255];
                }
            }
            rgba_buffer_or_fallback(crop_w, src_h, out)
        }
        other => {
            let rgba = other.into_rgba8();
            let row_src = (src_w as usize).saturating_mul(4);
            let x_off = (x_start as usize).saturating_mul(4);
            let row_dst = (crop_w as usize).saturating_mul(4);
            let mut out = vec![
                0u8;
                (crop_w as usize)
                    .saturating_mul(src_h as usize)
                    .saturating_mul(4)
            ];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            let mut dst_iter = dst_pixels.iter_mut();
            for row in rgba.as_raw().chunks_exact(row_src) {
                let (src_pixels, _) = row[x_off..x_off + row_dst].as_chunks::<4>();
                for (&[r, g, b, a], dst) in src_pixels.iter().zip(&mut dst_iter) {
                    *dst = [b, g, r, a];
                }
            }
            rgba_buffer_or_fallback(crop_w, src_h, out)
        }
    };
    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(bgra), 1)))
}

/// サムネイル用画像バイト列をデコードし、横長表紙をカード比率に合わせて中央クロップした
/// `RenderImage`（最大 `max_width × max_height`）へ変換する。
pub fn decode_thumbnail_to_render_image(
    bytes: &[u8],
    max_width: u32,
    max_height: u32,
) -> Result<Arc<RenderImage>, String> {
    let img = decode_bytes_to_dynamic_image(bytes)?;
    Ok(dynamic_image_to_thumbnail_render_image(
        img, max_width, max_height,
    ))
}

/// `DynamicImage` をターゲット物理ボックスへ Mitchell 縮小した `VisualFrame::CpuImage` へ変換する。
/// （静止画ページキャッシュを原稿解像度に依存しない O(1) メモリに保ち、高解像度原稿での VRAM 枯渇と黒瞬断を防ぐ）
pub fn dynamic_image_to_visual_frame(
    img: DynamicImage,
    target_box: Option<(u32, u32)>,
) -> VisualFrame {
    VisualFrame::CpuImage(dynamic_image_to_render_image_fitted(img, target_box))
}

/// 画像ヘッダのみを読み取り、フルデコード前に寸法 `(width, height)` を検証・取得する。
pub fn probe_image_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if w == 0 || h == 0 {
        return Err("画像寸法が 0 です".to_string());
    }
    if w > MAX_IMAGE_DIMENSION || h > MAX_IMAGE_DIMENSION {
        return Err(format!("画像寸法が上限を超えています: {}x{}", w, h));
    }
    let pixels = (w as u64).saturating_mul(h as u64);
    if pixels > MAX_IMAGE_PIXELS {
        return Err(format!("画像画素数が上限を超えています: {}x{}", w, h));
    }
    Ok((w, h))
}

/// エンコード済み画像バイト列をデコードし、必要に応じてターゲット物理ボックスへ Mitchell 縮小した
/// RGBA8 バッファ `(width, height, rgba)` を返す（うごイラの CPU 保持・GPU リング転送用）。
pub fn decode_bytes_to_rgba8_fitted(
    bytes: &[u8],
    target_box: Option<(u32, u32)>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let img = decode_bytes_to_dynamic_image(bytes)?;
    let rgba = match img {
        DynamicImage::ImageLuma8(gray) => {
            let (src_w, src_h) = gray.dimensions();
            let (w, h, raw) =
                fit_raw_mitchell(gray.into_raw(), src_w, src_h, target_box, PixelType::U8, 1);
            let mut out = vec![0u8; raw.len().saturating_mul(4)];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            for (dst, g) in dst_pixels.iter_mut().zip(raw) {
                *dst = [g, g, g, 255];
            }
            return Ok((w, h, out));
        }
        DynamicImage::ImageRgb8(rgb) => {
            let (src_w, src_h) = rgb.dimensions();
            let (w, h, raw) =
                fit_raw_mitchell(rgb.into_raw(), src_w, src_h, target_box, PixelType::U8x3, 3);
            let (src_pixels, _) = raw.as_chunks::<3>();
            let mut out = vec![0u8; src_pixels.len().saturating_mul(4)];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            for (dst, &[r, g, b]) in dst_pixels.iter_mut().zip(src_pixels) {
                *dst = [r, g, b, 255];
            }
            return Ok((w, h, out));
        }
        other => {
            let mut rgba = other.into_rgba8();
            if let Some((max_w, max_h)) = target_box {
                if let Some((dst_w, dst_h)) =
                    compute_downscale_target(rgba.width(), rgba.height(), max_w, max_h)
                {
                    rgba = resize_rgba_mitchell(rgba, dst_w, dst_h);
                }
            }
            rgba
        }
    };
    let (w, h) = rgba.dimensions();
    Ok((w, h, rgba.into_raw()))
}

/// `DynamicImage` を必要に応じて元チャンネル数のまま Mitchell 縮小し、RGBA8 バッファへ変換する（GPU アップロード用）。
#[cfg(windows)]
fn dynamic_image_to_rgba8_fitted(
    img: DynamicImage,
    target_box: Option<(u32, u32)>,
) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    match img {
        DynamicImage::ImageLuma8(gray) => {
            let (src_w, src_h) = gray.dimensions();
            let (w, h, raw) =
                fit_raw_mitchell(gray.into_raw(), src_w, src_h, target_box, PixelType::U8, 1);
            let mut out = vec![0u8; raw.len().saturating_mul(4)];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            for (dst, g) in dst_pixels.iter_mut().zip(raw) {
                *dst = [g, g, g, 255];
            }
            rgba_buffer_or_fallback(w, h, out)
        }
        DynamicImage::ImageRgb8(rgb) => {
            let (src_w, src_h) = rgb.dimensions();
            let (w, h, raw) =
                fit_raw_mitchell(rgb.into_raw(), src_w, src_h, target_box, PixelType::U8x3, 3);
            let (src_pixels, _) = raw.as_chunks::<3>();
            let mut out = vec![0u8; src_pixels.len().saturating_mul(4)];
            let (dst_pixels, _) = out.as_chunks_mut::<4>();
            for (dst, &[r, g, b]) in dst_pixels.iter_mut().zip(src_pixels) {
                *dst = [r, g, b, 255];
            }
            rgba_buffer_or_fallback(w, h, out)
        }
        other => {
            let mut rgba = other.into_rgba8();
            if let Some((max_w, max_h)) = target_box {
                if let Some((dst_w, dst_h)) =
                    compute_downscale_target(rgba.width(), rgba.height(), max_w, max_h)
                {
                    rgba = resize_rgba_mitchell(rgba, dst_w, dst_h);
                }
            }
            rgba
        }
    }
}

/// エンコード済み画像バイト列を `VisualFrame` へデコードする（GPU 優先・CPU フォールバック）。
/// `gpu_cap_box` はうごイラ等の VRAM 予算上限時のみ指定し、通常静止画では `None`（元解像度アップロード）。
pub fn decode_bytes_to_visual_frame(
    bytes: &[u8],
    cpu_target_box: Option<(u32, u32)>,
    gpu_cap_box: Option<(u32, u32)>,
) -> Result<VisualFrame, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);
    reader.limits(limits);

    let decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return Err("画像寸法が 0 です".to_string());
    }
    if w > MAX_IMAGE_DIMENSION || h > MAX_IMAGE_DIMENSION {
        return Err(format!("画像寸法が上限を超えています: {}x{}", w, h));
    }
    let pixels = (w as u64).saturating_mul(h as u64);
    if pixels > MAX_IMAGE_PIXELS {
        return Err(format!("画像画素数が上限を超えています: {}x{}", w, h));
    }

    let img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        if let Some(gpu) = crate::media::gpu_context::GpuMediaContext::get_or_init() {
            let rgba = dynamic_image_to_rgba8_fitted(img, gpu_cap_box);
            let (w, h) = rgba.dimensions();
            if let Ok(handle) = gpu.upload_rgba8_shared(w, h, rgba.as_raw()) {
                return Ok(VisualFrame::GpuSurface {
                    handle,
                    params: gpui::WindowsSurfaceParams {
                        format: gpui::WindowsSurfaceFormat::Rgba8Unorm,
                        color_space: gpui::WindowsSurfaceColorSpace::Srgb,
                        filter: gpui::WindowsSurfaceFilter::Mitchell,
                        ..Default::default()
                    },
                    width: w,
                    height: h,
                });
            }
            return Ok(VisualFrame::CpuImage(dynamic_image_to_render_image_fitted(
                DynamicImage::ImageRgba8(rgba),
                cpu_target_box,
            )));
        }
    }
    let _ = gpu_cap_box;
    Ok(VisualFrame::CpuImage(dynamic_image_to_render_image_fitted(
        img,
        cpu_target_box,
    )))
}

/// 既に BGRA32 配列で並んでいる生バッファ（Media Foundation 出力等）から `RenderImage` を生成する。
pub fn bgra_buffer_to_render_image(
    width: u32,
    height: u32,
    mut bgra: Vec<u8>,
) -> Result<Arc<RenderImage>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| "画像サイズがオーバーフローしました".to_string())?;
    if bgra.len() != expected {
        return Err(format!(
            "BGRA バッファ長が不正です: expected={}, actual={}",
            expected,
            bgra.len()
        ));
    }
    // Media Foundation の RGB32 はアルファチャネルが 0 のことがあるため 255 に統一する
    let (pixels, _) = bgra.as_chunks_mut::<4>();
    for pixel in pixels {
        pixel[3] = 255;
    }
    let buf: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_raw(width, height, bgra)
        .ok_or_else(|| "ImageBuffer 構築に失敗しました".to_string())?;
    Ok(Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(buf), 1))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_rgba_to_bgra_render_image() {
        let mut buf: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(1, 1);
        buf.put_pixel(0, 0, Rgba([10, 20, 30, 255]));
        let render = dynamic_image_to_render_image(DynamicImage::ImageRgba8(buf));
        assert_eq!(render.as_bytes(0).unwrap(), &[30, 20, 10, 255]);
    }

    #[test]
    fn preserves_bgra_and_forces_opaque_alpha() {
        let render = bgra_buffer_to_render_image(1, 1, vec![30, 20, 10, 0]).unwrap();
        assert_eq!(render.as_bytes(0).unwrap(), &[30, 20, 10, 255]);
    }

    #[test]
    fn computes_downscale_target_without_upscaling() {
        assert_eq!(compute_downscale_target(1000, 2000, 500, 1000), Some((500, 1000)));
        assert_eq!(compute_downscale_target(1000, 2000, 2000, 2000), None);
        assert_eq!(compute_downscale_target(1000, 2000, 0, 1000), None);
        assert_eq!(compute_downscale_target(3000, 2000, 1200, 1000), Some((1200, 800)));
    }

    #[test]
    fn packs_and_unpacks_target_box() {
        let packed = pack_target_box(1920, 1080);
        assert_eq!(unpack_target_box(packed), Some((1920, 1080)));
        assert_eq!(unpack_target_box(pack_target_box(0, 1080)), None);
        assert_eq!(unpack_target_box(0), None);
    }

    #[test]
    fn downscales_dynamic_image_with_mitchell_to_target_box() {
        let buf: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(400, 200, Rgba([10, 20, 30, 255]));
        let render =
            dynamic_image_to_render_image_fitted(DynamicImage::ImageRgba8(buf), Some((100, 100)));
        let sz = render.size(0);
        assert_eq!((sz.width.0, sz.height.0), (100, 50));
        // バッファ全体が BGRA 変換済みであること
        let bytes = render.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), 100 * 50 * 4);
        assert!(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [30, 20, 10, 255]));
    }

    #[test]
    fn downscales_rgb8_and_luma8_without_expanding_before_resize() {
        let rgb_buf: ImageBuffer<image::Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(400, 200, image::Rgb([12, 34, 56]));
        let rgb_render =
            dynamic_image_to_render_image_fitted(DynamicImage::ImageRgb8(rgb_buf), Some((100, 100)));
        let rgb_sz = rgb_render.size(0);
        assert_eq!((rgb_sz.width.0, rgb_sz.height.0), (100, 50));
        assert!(rgb_render
            .as_bytes(0)
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [56, 34, 12, 255]));

        let gray_buf: ImageBuffer<image::Luma<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(400, 200, image::Luma([77]));
        let gray_render = dynamic_image_to_render_image_fitted(
            DynamicImage::ImageLuma8(gray_buf),
            Some((100, 100)),
        );
        let gray_sz = gray_render.size(0);
        assert_eq!((gray_sz.width.0, gray_sz.height.0), (100, 50));
        assert!(gray_render
            .as_bytes(0)
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [77, 77, 77, 255]));
    }

    #[test]
    fn decode_bytes_to_visual_frame_single_pass_handles_png_jpeg_and_luma() {
        let mut png_bytes = Vec::new();
        ImageBuffer::from_pixel(40, 20, Rgba([10u8, 20, 30, 255]))
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();
        let f_png = decode_bytes_to_visual_frame(&png_bytes, Some((20, 20)), Some((20, 20))).unwrap();
        assert_eq!(f_png.dimensions(), Some((20, 10)));

        let mut jpg_bytes = Vec::new();
        ImageBuffer::from_pixel(40, 20, image::Rgb([15u8, 25, 35]))
            .write_to(&mut Cursor::new(&mut jpg_bytes), image::ImageFormat::Jpeg)
            .unwrap();
        let f_jpg = decode_bytes_to_visual_frame(&jpg_bytes, Some((20, 20)), Some((20, 20))).unwrap();
        assert_eq!(f_jpg.dimensions(), Some((20, 10)));

        let mut luma_bytes = Vec::new();
        ImageBuffer::from_pixel(40, 20, image::Luma([88u8]))
            .write_to(&mut Cursor::new(&mut luma_bytes), image::ImageFormat::Png)
            .unwrap();
        let f_luma =
            decode_bytes_to_visual_frame(&luma_bytes, Some((20, 20)), Some((20, 20))).unwrap();
        assert_eq!(f_luma.dimensions(), Some((20, 10)));

        #[cfg(windows)]
        {
            let rgba = dynamic_image_to_rgba8_fitted(
                DynamicImage::ImageRgb8(ImageBuffer::from_pixel(40, 20, image::Rgb([12, 34, 56]))),
                Some((20, 20)),
            );
            assert_eq!(rgba.dimensions(), (20, 10));
            assert_eq!(rgba.get_pixel(0, 0).0, [12, 34, 56, 255]);

            let rgba_g = dynamic_image_to_rgba8_fitted(
                DynamicImage::ImageLuma8(ImageBuffer::from_pixel(40, 20, image::Luma([77]))),
                Some((20, 20)),
            );
            assert_eq!(rgba_g.dimensions(), (20, 10));
            assert_eq!(rgba_g.get_pixel(0, 0).0, [77, 77, 77, 255]);
        }
    }

    #[test]
    fn resize_raw_mitchell_returns_fallback_without_panicking_on_invalid_inputs() {
        let short_buf = vec![0u8; 3];
        let (w, h, out) =
            resize_raw_mitchell(short_buf.clone(), 10, 10, 5, 5, PixelType::U8x4, 4);
        assert_eq!((w, h, out), (10, 10, short_buf));

        let valid_buf = vec![42u8; 4 * 4 * 4];
        let (w2, h2, out2) =
            resize_raw_mitchell(valid_buf.clone(), 4, 4, 0, 2, PixelType::U8x4, 4);
        assert_eq!((w2, h2, out2), (4, 4, valid_buf));
    }

    #[test]
    fn resizer_retains_small_buffers_and_resets_after_large_or_explicit_reset() {
        reset_thread_local_resizer();
        assert_eq!(thread_local_resizer_buffer_bytes(), 0);

        // 閾値以下（U8x4: alpha_buffer + convolution_buffer を確保）は再利用のため保持する
        let small_rgba = vec![128u8; 400 * 300 * 4];
        let (sw, sh, sout) =
            resize_raw_mitchell(small_rgba, 400, 300, 200, 150, PixelType::U8x4, 4);
        assert_eq!((sw, sh), (200, 150));
        assert_eq!(sout.len(), 200 * 150 * 4);
        assert!(thread_local_resizer_buffer_bytes() >= 400 * 300 * 4);

        // 明示的リセットで即座に解放される
        reset_thread_local_resizer();
        assert_eq!(thread_local_resizer_buffer_bytes(), 0);

        // 閾値ちょうど（8_000_000 px == RESIZER_RESET_MIN_PIXELS）は保持する
        let exact = vec![64u8; 4000 * 2000];
        let (ew, eh, eout) = resize_raw_mitchell(exact, 4000, 2000, 1000, 500, PixelType::U8, 1);
        assert_eq!((ew, eh), (1000, 500));
        assert_eq!(eout.len(), 1000 * 500);
        assert!(thread_local_resizer_buffer_bytes() > 0);

        // 閾値超（8_004_000 px > 8_000_000 px）のリサイズ直後に自動解放される
        let large = vec![64u8; 4000 * 2001];
        let (lw, lh, lout) = resize_raw_mitchell(large, 4000, 2001, 1000, 500, PixelType::U8, 1);
        assert_eq!((lw, lh), (1000, 500));
        assert_eq!(lout.len(), 1000 * 500);
        assert_eq!(thread_local_resizer_buffer_bytes(), 0);

        // 画素数は 8_000_000 以下でも内部バッファが 8 MiB を超える中解像度 U8x4（alpha_buffer 確保）は自動解放される
        let mid_rgba = vec![96u8; 1559 * 2197 * 4];
        let (mw, mh, mout) =
            resize_raw_mitchell(mid_rgba, 1559, 2197, 1057, 1490, PixelType::U8x4, 4);
        assert_eq!((mw, mh), (1057, 1490));
        assert_eq!(mout.len(), 1057 * 1490 * 4);
        assert_eq!(thread_local_resizer_buffer_bytes(), 0);
    }

    #[test]
    fn thumbnail_crops_landscape_center_and_caps_oversized_images() {
        // 横長 RGB8（600x340）: 左赤・中央緑・右青 -> 中央 240x340 の緑のみ BGRA で保持
        let rgb = ImageBuffer::from_fn(600, 340, |x, _| {
            if x < 180 {
                image::Rgb([255u8, 0, 0])
            } else if x < 420 {
                image::Rgb([10u8, 200, 30])
            } else {
                image::Rgb([0u8, 0, 255])
            }
        });
        let render = dynamic_image_to_thumbnail_render_image(DynamicImage::ImageRgb8(rgb), 240, 340);
        let sz = render.size(0);
        assert_eq!((sz.width.0, sz.height.0), (240, 340));
        let bytes = render.as_bytes(0).unwrap();
        assert_eq!(&bytes[0..4], &[30, 200, 10, 255]);
        let last = bytes.len() - 4;
        assert_eq!(&bytes[last..last + 4], &[30, 200, 10, 255]);

        // 小さい横長 RGB8（300x200）: 縦拡大せず左右のみ中央クロップ（142x200）
        assert_eq!(compute_landscape_cover_crop_x(300, 200, 240, 340), Some((79, 142)));
        let small = ImageBuffer::from_pixel(300, 200, image::Rgb([1, 2, 3]));
        let small_render =
            dynamic_image_to_thumbnail_render_image(DynamicImage::ImageRgb8(small), 240, 340);
        assert_eq!(
            (small_render.size(0).width.0, small_render.size(0).height.0),
            (142, 200)
        );

        // 通常縦長（240x340）および細縦長（170x340）はクロップせずそのまま
        assert_eq!(compute_landscape_cover_crop_x(240, 340, 240, 340), None);
        assert_eq!(compute_landscape_cover_crop_x(170, 340, 240, 340), None);

        // 例外サイズ（1000x680、高さ > 340）はクロップ＋縮小で 240x340 に収まる
        let oversized = ImageBuffer::from_fn(1000, 680, |x, _| {
            if x < 260 {
                image::Rgb([255u8, 0, 0])
            } else if x < 740 {
                image::Rgb([20u8, 40, 200])
            } else {
                image::Rgb([0u8, 255, 0])
            }
        });
        let oversized_render =
            dynamic_image_to_thumbnail_render_image(DynamicImage::ImageRgb8(oversized), 240, 340);
        assert_eq!(
            (
                oversized_render.size(0).width.0,
                oversized_render.size(0).height.0
            ),
            (240, 340)
        );
        let ov_bytes = oversized_render.as_bytes(0).unwrap();
        assert_eq!(&ov_bytes[0..4], &[200, 40, 20, 255]);

        // Luma8・Rgba8 横長 PNG のエンドツーエンド確認（BGRA 順とアルファ維持）
        let mut luma_png = Vec::new();
        ImageBuffer::from_fn(600, 340, |x, _| {
            image::Luma([if (180..420).contains(&x) { 123u8 } else { 0u8 }])
        })
        .write_to(&mut Cursor::new(&mut luma_png), image::ImageFormat::Png)
        .unwrap();
        let luma_render = decode_thumbnail_to_render_image(&luma_png, 240, 340).unwrap();
        assert_eq!(
            (luma_render.size(0).width.0, luma_render.size(0).height.0),
            (240, 340)
        );
        assert_eq!(&luma_render.as_bytes(0).unwrap()[0..4], &[123, 123, 123, 255]);

        let mut rgba_png = Vec::new();
        ImageBuffer::from_fn(600, 340, |x, _| {
            if (180..420).contains(&x) {
                Rgba([11u8, 22, 33, 200])
            } else {
                Rgba([255u8, 0, 0, 255])
            }
        })
        .write_to(&mut Cursor::new(&mut rgba_png), image::ImageFormat::Png)
        .unwrap();
        let rgba_render = decode_thumbnail_to_render_image(&rgba_png, 240, 340).unwrap();
        assert_eq!(
            (rgba_render.size(0).width.0, rgba_render.size(0).height.0),
            (240, 340)
        );
        assert_eq!(&rgba_render.as_bytes(0).unwrap()[0..4], &[33, 22, 11, 200]);
    }
}
