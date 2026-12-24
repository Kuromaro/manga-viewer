use std::io::Cursor;
use std::sync::Arc;

use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use gpui::{img, px, AnyElement, IntoElement, ObjectFit, RenderImage, Styled, StyledImage};
use image::{DynamicImage, Frame, ImageBuffer, ImageReader, Limits, Rgba};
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

/// RGBA8 `ImageBuffer` を Mitchell フィルタで `(dst_w, dst_h)` に高品質縮小する。
fn resize_rgba_mitchell(
    rgba: ImageBuffer<Rgba<u8>, Vec<u8>>,
    dst_w: u32,
    dst_h: u32,
) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let src_w = rgba.width();
    let src_h = rgba.height();
    let raw = rgba.into_raw();
    let Ok(src_img) = Image::from_vec_u8(src_w, src_h, raw, PixelType::U8x4) else {
        panic!("ImageBuffer raw length mismatch");
    };
    let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Mitchell));
    thread_local! {
        static MITCHELL_RESIZER: std::cell::RefCell<Resizer> =
            std::cell::RefCell::new(Resizer::new());
    }
    let resized_ok = MITCHELL_RESIZER
        .with(|cell| cell.borrow_mut().resize(&src_img, &mut dst_img, &options).is_ok());
    if resized_ok {
        if let Some(buf) = ImageBuffer::from_raw(dst_w, dst_h, dst_img.into_vec()) {
            return buf;
        }
    }
    ImageBuffer::from_raw(src_w, src_h, src_img.into_vec()).expect("restore original rgba buffer")
}

/// `DynamicImage` を GPUI DirectX 11 アトラス用の BGRA `RenderImage` へ変換する。
#[allow(dead_code)]
pub fn dynamic_image_to_render_image(img: DynamicImage) -> Arc<RenderImage> {
    dynamic_image_to_render_image_fitted(img, None)
}

/// `DynamicImage` を必要に応じて Mitchell フィルタで物理サイズへ縮小し、BGRA `RenderImage` へ変換する。
pub fn dynamic_image_to_render_image_fitted(
    img: DynamicImage,
    target_box: Option<(u32, u32)>,
) -> Arc<RenderImage> {
    let mut rgba = img.into_rgba8();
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
    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(rgba), 1)))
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

/// エンコード済み画像バイト列を寸法・メモリ上限付きでデコードし、必要に応じてターゲット物理ボックスへ Mitchell フィルタで縮小して `RenderImage` へ変換する。
pub fn decode_bytes_to_render_image_fitted(
    bytes: &[u8],
    target_box: Option<(u32, u32)>,
) -> Result<Arc<RenderImage>, String> {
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
    Ok(dynamic_image_to_render_image_fitted(img, target_box))
}

/// `DynamicImage` を可能な限り GPU 共有テクスチャ（元解像度・CPU スワップ/縮小なし）へ変換し、
/// 未初期化環境（ヘッドレス E2E 等）では `target_box` 縮小付き CPU `RenderImage` へフォールバックする。
pub fn dynamic_image_to_visual_frame(
    img: DynamicImage,
    target_box: Option<(u32, u32)>,
) -> VisualFrame {
    #[cfg(windows)]
    {
        if let Some(gpu) = crate::media::gpu_context::GpuMediaContext::get_or_init() {
            // `into_rgba8()` で既に RGBA8 の場合の一時複製を避ける
            let rgba = img.into_rgba8();
            let (w, h) = rgba.dimensions();
            if let Ok(handle) = gpu.upload_rgba8_shared(w, h, rgba.as_raw()) {
                return VisualFrame::GpuSurface {
                    handle,
                    params: gpui::WindowsSurfaceParams {
                        format: gpui::WindowsSurfaceFormat::Rgba8Unorm,
                        color_space: gpui::WindowsSurfaceColorSpace::Srgb,
                        filter: gpui::WindowsSurfaceFilter::Mitchell,
                        ..Default::default()
                    },
                    width: w,
                    height: h,
                };
            }
            return VisualFrame::CpuImage(dynamic_image_to_render_image_fitted(
                DynamicImage::ImageRgba8(rgba),
                target_box,
            ));
        }
    }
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

/// エンコード済み画像バイト列を `VisualFrame` へデコードする（GPU 優先・CPU フォールバック）。
/// `gpu_cap_box` はうごイラ等の VRAM 予算上限時のみ指定し、通常静止画では `None`（元解像度アップロード）。
pub fn decode_bytes_to_visual_frame(
    bytes: &[u8],
    cpu_target_box: Option<(u32, u32)>,
    gpu_cap_box: Option<(u32, u32)>,
) -> Result<VisualFrame, String> {
    // デコード前にヘッダから寸法・総画素数上限を確認し、巨大画像の無駄な展開を防ぐ
    let _ = probe_image_dimensions(bytes)?;

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);
    reader.limits(limits);

    let img = reader.decode().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        if let Some(gpu) = crate::media::gpu_context::GpuMediaContext::get_or_init() {
            let mut rgba = img.into_rgba8();
            if let Some((max_w, max_h)) = gpu_cap_box {
                if let Some((dst_w, dst_h)) =
                    compute_downscale_target(rgba.width(), rgba.height(), max_w, max_h)
                {
                    rgba = resize_rgba_mitchell(rgba, dst_w, dst_h);
                }
            }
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
}
