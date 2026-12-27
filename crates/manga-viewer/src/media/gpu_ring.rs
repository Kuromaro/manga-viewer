use std::time::Duration;

use crate::image_util::{bgra_buffer_to_render_image, VisualFrame};

/// 動画プレイヤー（`wmf_player.rs`）と揃えた GPU 共有リングバッファの固定スロット数。
#[cfg(windows)]
pub(crate) const SHARED_RGBA8_RING_SLOT_COUNT: usize = 6;

/// CPU `RGBA8` フレームを GPU 共有リング（固定 6 スロット）へ上書き転送する共通アップローダ。
/// 非 Windows または GPU 初期化・転送失敗時は CPU `RenderImage` へ自動フォールバックする。
pub(crate) struct Rgba8FrameUploader {
    #[cfg(windows)]
    gpu: Option<std::sync::Arc<crate::media::gpu_context::GpuMediaContext>>,
    #[cfg(windows)]
    ring: Vec<crate::media::gpu_context::SharedVideoSlot>,
    #[cfg(windows)]
    ring_idx: usize,
}

impl Rgba8FrameUploader {
    pub(crate) fn new() -> Self {
        Self {
            #[cfg(windows)]
            gpu: crate::media::gpu_context::GpuMediaContext::get_or_init(),
            #[cfg(windows)]
            ring: Vec::new(),
            #[cfg(windows)]
            ring_idx: 0,
        }
    }

    /// GPU 共有リング経路（D3D11）が利用可能かどうかを返す。
    #[inline]
    pub(crate) fn has_gpu(&self) -> bool {
        #[cfg(windows)]
        {
            self.gpu.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// `rgba` を GPU 共有リング（または CPU `RenderImage`）へ転送して描画フレームを返す。
    /// `wait_step` は空きスロット待機中に呼び出され、`false` を返すと即座に中断する。
    pub(crate) fn upload(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        mut wait_step: impl FnMut(Duration) -> bool,
    ) -> Option<VisualFrame> {
        #[cfg(windows)]
        {
            if let Some(vf) = self.try_upload_gpu(width, height, rgba, &mut wait_step) {
                return Some(vf);
            }
        }
        let _ = &mut wait_step;
        Self::build_cpu_frame(width, height, rgba)
    }

    pub(crate) fn build_cpu_frame(width: u32, height: u32, rgba: &[u8]) -> Option<VisualFrame> {
        let mut bgra = rgba.to_vec();
        let (pixels, _) = bgra.as_chunks_mut::<4>();
        for pixel in pixels {
            pixel.swap(0, 2);
        }
        bgra_buffer_to_render_image(width, height, bgra)
            .ok()
            .map(VisualFrame::CpuImage)
    }

    #[cfg(windows)]
    fn try_upload_gpu(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        wait_step: &mut impl FnMut(Duration) -> bool,
    ) -> Option<VisualFrame> {
        use std::sync::Arc;

        use crate::media::gpu_context::{GpuMediaContext, VideoSharedFormat};

        let gpu = match self.gpu.as_ref() {
            Some(ctx) => {
                match GpuMediaContext::get_or_init() {
                    Some(cur) => {
                        if cur.device_generation != ctx.device_generation {
                            self.ring.clear();
                            self.ring_idx = 0;
                            self.gpu = Some(cur);
                        }
                    }
                    None => {
                        self.ring.clear();
                        self.ring_idx = 0;
                        self.gpu = None;
                        return None;
                    }
                }
                Arc::clone(self.gpu.as_ref()?)
            }
            None => {
                let cur = GpuMediaContext::get_or_init()?;
                self.gpu = Some(Arc::clone(&cur));
                cur
            }
        };

        let needs_recreate = self.ring.is_empty()
            || self.ring[0].width != width
            || self.ring[0].height != height;
        if needs_recreate {
            match gpu.create_video_ring_slots(
                width,
                height,
                VideoSharedFormat::Rgba8,
                SHARED_RGBA8_RING_SLOT_COUNT,
            ) {
                Ok(slots) => {
                    self.ring = slots;
                    self.ring_idx = 0;
                }
                Err(_) => {
                    self.ring.clear();
                    self.ring_idx = 0;
                    self.gpu = None;
                    return None;
                }
            }
        }

        // UI スレッドが描画を終えて手放したスロット（`is_unique()`）を探して上書き再利用する
        let mut waited_ms = 0u32;
        let chosen_idx = loop {
            if let Some(rel) = (0..self.ring.len())
                .find(|&off| self.ring[(self.ring_idx + off) % self.ring.len()].is_available_for_write())
            {
                break (self.ring_idx + rel) % self.ring.len();
            }
            if waited_ms >= 20 {
                return None;
            }
            if !wait_step(Duration::from_millis(1)) {
                return None;
            }
            waited_ms += 1;
        };

        self.ring_idx = (chosen_idx + 1) % self.ring.len();
        let slot = &self.ring[chosen_idx];
        match slot.try_upload_rgba8(&gpu.context, rgba, width, height, 5) {
            Ok(true) => Some(VisualFrame::GpuSurface {
                handle: slot.handle.clone(),
                params: gpui::WindowsSurfaceParams {
                    format: gpui::WindowsSurfaceFormat::Rgba8Unorm,
                    color_space: gpui::WindowsSurfaceColorSpace::Srgb,
                    filter: gpui::WindowsSurfaceFilter::Mitchell,
                    ..Default::default()
                },
                width,
                height,
            }),
            Ok(false) => None,
            Err(_) => {
                // デバイスロストや Abandoned 発生時はリングと GPU 参照を破棄し、
                // has_gpu() を CPU フォールバック状態へ落として継続する（次回以降 get_or_init で再試行）。
                self.ring.clear();
                self.ring_idx = 0;
                self.gpu = None;
                None
            }
        }
    }
}

/// 動画（`wmf_player.rs`）と揃えたターゲット解像度解決。
/// - GPU 経路で `target_box` が有効な場合は `fallback_side` で頭打ちにせずそのまま返す。
/// - CPU フォールバック経路（`has_gpu == false`）では `fallback_side` 以下へ丸める。
/// - `target_box` 未指定・無効時は `(fallback_side, fallback_side)` を返す。
pub(crate) fn resolve_media_target_box(
    target_box: Option<(u32, u32)>,
    has_gpu: bool,
    fallback_side: u32,
) -> (u32, u32) {
    match target_box {
        Some((w, h)) if w > 0 && h > 0 => {
            if has_gpu {
                (w, h)
            } else {
                (w.min(fallback_side), h.min(fallback_side))
            }
        }
        _ => (fallback_side, fallback_side),
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_media_target_box;

    #[test]
    fn resolve_media_target_box_matches_video_policy() {
        assert_eq!(
            resolve_media_target_box(Some((3840, 2160)), true, 1920),
            (3840, 2160)
        );
        assert_eq!(
            resolve_media_target_box(Some((3840, 2160)), false, 1920),
            (1920, 1920)
        );
        assert_eq!(
            resolve_media_target_box(Some((1280, 720)), false, 1920),
            (1280, 720)
        );
        assert_eq!(resolve_media_target_box(None, true, 1920), (1920, 1920));
        assert_eq!(
            resolve_media_target_box(Some((0, 1080)), true, 1920),
            (1920, 1920)
        );
    }
}
