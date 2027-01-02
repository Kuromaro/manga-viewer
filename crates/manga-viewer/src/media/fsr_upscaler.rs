//! 静止画拡大表示時専用の GPU FSR 1.0 EASU (RCAS なし) アップスケーラ。
//!
//! 縮小表示（CPU Mitchell）には一切干渉せず、拡大表示時のみ現在表示中の
//! ページ（最大 2 枠: 見開き対応）を固定枠の GPU 共有テクスチャへ出力する。

/// 拡大補正（FSR 1.0 EASU）を適用すべきか判定する。
/// 縮小・等倍・無効寸法では `false` を返し、モアレ防止と不要な GPU 転送回避を保証する。
#[inline]
pub fn should_upscale_for_display(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> bool {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return false;
    }
    dst_w > src_w || dst_h > src_h
}

#[cfg(windows)]
mod win_impl {
    use std::mem::size_of;
    use std::sync::Arc;

    use gpui::{WindowsSurfaceColorSpace, WindowsSurfaceFilter, WindowsSurfaceFormat, WindowsSurfaceParams};
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Buffer, ID3D11ComputeShader, ID3D11Device, ID3D11ShaderResourceView, ID3D11Texture2D,
        ID3D11UnorderedAccessView, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_FLAG,
        D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_UNORDERED_ACCESS, D3D11_BUFFER_DESC,
        D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE,
        D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

    use crate::image_util::VisualFrame;
    use crate::media::gpu_context::{GpuMediaContext, SharedVideoSlot, VideoSharedFormat};

    const FSR_EASU_CSO: &[u8] = include_bytes!("shaders/fsr_easu.cso");

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FsrEasuParams {
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        _pad: [f32; 4],
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct CacheKey {
        page_idx: usize,
        src_size: (u32, u32),
        dst_size: (u32, u32),
        device_generation: u64,
    }

    struct SlotResources {
        device_generation: u64,
        src_size: (u32, u32),
        dst_size: (u32, u32),
        src_tex: ID3D11Texture2D,
        src_srv: ID3D11ShaderResourceView,
        dst_tex: ID3D11Texture2D,
        dst_uav: ID3D11UnorderedAccessView,
        shared_slot: SharedVideoSlot,
    }

    /// 最大 2 枠（見開き左右）の固定サイズで管理する FSR 1.0 EASU 実行器。
    pub struct FsrEasuUpscaler {
        gpu: Option<Arc<GpuMediaContext>>,
        device_generation: u64,
        cs: Option<ID3D11ComputeShader>,
        cb: Option<ID3D11Buffer>,
        /// 表示中のページ枠（最大 2 枠）
        slots: [Option<SlotResources>; 2],
        /// 各枠に格納中のキャッシュキー
        keys: [Option<CacheKey>; 2],
        /// 各枠の出力フレーム
        frames: [Option<VisualFrame>; 2],
        /// 次に上書きする枠インデックス
        next_slot: usize,
    }

    impl Default for FsrEasuUpscaler {
        fn default() -> Self {
            Self::new()
        }
    }

    impl FsrEasuUpscaler {
        pub fn new() -> Self {
            Self {
                gpu: None,
                device_generation: 0,
                cs: None,
                cb: None,
                slots: [None, None],
                keys: [None, None],
                frames: [None, None],
                next_slot: 0,
            }
        }

        /// キャッシュ済みフレームと GPU リソースをすべて解放する（`close_book` 時など）。
        pub fn clear(&mut self) {
            self.slots = [None, None];
            self.keys = [None, None];
            self.frames = [None, None];
            self.next_slot = 0;
        }

        /// デバイスロスト等で世代が変わった場合に内部リソースを破棄する。
        pub fn invalidate_if_stale(&mut self) {
            let current_gen = gpui::active_device_generation();
            if self.gpu.is_some() && self.device_generation != current_gen {
                self.gpu = None;
                self.cs = None;
                self.cb = None;
                self.clear();
            }
        }

        fn ensure_pipeline(&mut self) -> Option<Arc<GpuMediaContext>> {
            self.invalidate_if_stale();
            if let (Some(gpu), Some(_), Some(_)) = (&self.gpu, &self.cs, &self.cb) {
                if gpu.is_device_alive() {
                    return Some(Arc::clone(gpu));
                }
                self.gpu = None;
                self.cs = None;
                self.cb = None;
                self.clear();
            }

            let gpu = GpuMediaContext::get_or_init()?;
            if !gpu.is_device_alive() {
                return None;
            }
            let cs = create_cs(&gpu.device, FSR_EASU_CSO)?;
            let cb = create_cb(&gpu.device, size_of::<FsrEasuParams>() as u32)?;
            self.device_generation = gpu.device_generation;
            self.cs = Some(cs);
            self.cb = Some(cb);
            self.gpu = Some(Arc::clone(&gpu));
            Some(gpu)
        }

        /// 指定ページ・サイズの拡大フレームを取得する（キャッシュ一致時は即座に再利用）。
        /// 失敗時は `None` を返し、呼び出し側で通常の `CpuImage` 描画へフォールバックする。
        pub fn get_or_upscale_bgra(
            &mut self,
            page_idx: usize,
            src_bgra: &[u8],
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
        ) -> Option<VisualFrame> {
            if !super::should_upscale_for_display(src_w, src_h, dst_w, dst_h) {
                return None;
            }
            let expected_len = (src_w as usize)
                .checked_mul(src_h as usize)
                .and_then(|p| p.checked_mul(4))?;
            if src_bgra.len() != expected_len {
                return None;
            }

            let current_gen = gpui::active_device_generation();
            let req_key = CacheKey {
                page_idx,
                src_size: (src_w, src_h),
                dst_size: (dst_w, dst_h),
                device_generation: current_gen,
            };

            // 既存 2 枠に一致キーがあればそのまま再利用
            for i in 0..2 {
                if self.keys[i] == Some(req_key) {
                    if let Some(frame) = &self.frames[i] {
                        if frame.is_valid_for_current_device() {
                            return Some(frame.clone());
                        }
                    }
                }
            }

            let gpu = self.ensure_pipeline()?;
            let cs = self.cs.clone()?;
            let cb = self.cb.clone()?;

            // 同一 page_idx が既にどちらかの枠にあればその枠を再利用、なければラウンドロビン
            let slot_idx = self
                .keys
                .iter()
                .position(|k| k.is_some_and(|key| key.page_idx == page_idx))
                .unwrap_or_else(|| {
                    let idx = self.next_slot % 2;
                    self.next_slot = (idx + 1) % 2;
                    idx
                });

            let needs_realloc = !matches!(
                &self.slots[slot_idx],
                Some(s)
                    if s.device_generation == gpu.device_generation
                        && s.src_size == (src_w, src_h)
                        && s.dst_size == (dst_w, dst_h)
            );
            if needs_realloc {
                let src_tex = create_tex_bgra(
                    &gpu.device,
                    src_w,
                    src_h,
                    D3D11_BIND_SHADER_RESOURCE,
                )?;
                let src_srv = create_srv(&gpu.device, &src_tex)?;
                let dst_tex = create_tex_bgra(
                    &gpu.device,
                    dst_w,
                    dst_h,
                    D3D11_BIND_UNORDERED_ACCESS,
                )?;
                let dst_uav = create_uav(&gpu.device, &dst_tex)?;
                let mut shared_slots =
                    gpu.create_video_ring_slots(dst_w, dst_h, VideoSharedFormat::Bgra8, 1).ok()?;
                let shared_slot = shared_slots.pop()?;

                self.keys[slot_idx] = None;
                self.frames[slot_idx] = None;
                self.slots[slot_idx] = Some(SlotResources {
                    device_generation: gpu.device_generation,
                    src_size: (src_w, src_h),
                    dst_size: (dst_w, dst_h),
                    src_tex,
                    src_srv,
                    dst_tex,
                    dst_uav,
                    shared_slot,
                });
            }

            let slot = self.slots[slot_idx].as_ref()?;
            let params = FsrEasuParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                _pad: [0.0; 4],
            };

            let gx = dst_w.div_ceil(16);
            let gy = dst_h.div_ceil(16);
            let null_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            let null_uav: [Option<ID3D11UnorderedAccessView>; 1] = [None];

            let row_pitch = src_w.checked_mul(4)?;
            unsafe {
                gpu.context.UpdateSubresource(
                    &slot.src_tex,
                    0,
                    None,
                    src_bgra.as_ptr() as *const _,
                    row_pitch,
                    0,
                );
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                gpu.context
                    .Map(&cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                    .ok()?;
                std::ptr::copy_nonoverlapping(&params, mapped.pData as *mut FsrEasuParams, 1);
                gpu.context.Unmap(&cb, 0);

                gpu.context.CSSetShader(&cs, None);
                gpu.context
                    .CSSetConstantBuffers(0, Some(&[Some(cb)]));
                gpu.context
                    .CSSetShaderResources(0, Some(&[Some(slot.src_srv.clone())]));
                gpu.context.CSSetUnorderedAccessViews(
                    0,
                    1,
                    Some(&Some(slot.dst_uav.clone())),
                    None,
                );
                gpu.context.Dispatch(gx, gy, 1);
                gpu.context.CSSetShaderResources(0, Some(&null_srv));
                gpu.context
                    .CSSetUnorderedAccessViews(0, 1, Some(null_uav.as_ptr()), None);
            }

            if !matches!(
                slot.shared_slot
                    .try_copy_from_subresource(&gpu.context, &slot.dst_tex, 0, None, 100),
                Ok(true)
            ) {
                return None;
            }

            let frame = VisualFrame::GpuSurface {
                handle: slot.shared_slot.handle.clone(),
                params: WindowsSurfaceParams {
                    format: WindowsSurfaceFormat::Bgra8Unorm,
                    color_space: WindowsSurfaceColorSpace::Srgb,
                    filter: WindowsSurfaceFilter::Linear,
                    ..Default::default()
                },
                width: dst_w,
                height: dst_h,
            };
            self.keys[slot_idx] = Some(req_key);
            self.frames[slot_idx] = Some(frame.clone());
            Some(frame)
        }
    }

    fn create_cs(device: &ID3D11Device, bytes: &[u8]) -> Option<ID3D11ComputeShader> {
        let mut cs: Option<ID3D11ComputeShader> = None;
        unsafe { device.CreateComputeShader(bytes, None, Some(&mut cs)).ok()? };
        cs
    }

    fn create_cb(device: &ID3D11Device, byte_width: u32) -> Option<ID3D11Buffer> {
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: byte_width.div_ceil(16) * 16,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let mut buf: Option<ID3D11Buffer> = None;
        unsafe { device.CreateBuffer(&desc, None, Some(&mut buf)).ok()? };
        buf
    }

    fn create_tex_bgra(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        bind: D3D11_BIND_FLAG,
    ) -> Option<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)).ok()? };
        tex
    }

    fn create_srv(
        device: &ID3D11Device,
        tex: &ID3D11Texture2D,
    ) -> Option<ID3D11ShaderResourceView> {
        let mut srv: Option<ID3D11ShaderResourceView> = None;
        unsafe { device.CreateShaderResourceView(tex, None, Some(&mut srv)).ok()? };
        srv
    }

    fn create_uav(
        device: &ID3D11Device,
        tex: &ID3D11Texture2D,
    ) -> Option<ID3D11UnorderedAccessView> {
        let mut uav: Option<ID3D11UnorderedAccessView> = None;
        unsafe { device.CreateUnorderedAccessView(tex, None, Some(&mut uav)).ok()? };
        uav
    }
}

#[cfg(windows)]
pub use win_impl::FsrEasuUpscaler;

#[cfg(not(windows))]
#[derive(Default)]
pub struct FsrEasuUpscaler;

#[cfg(not(windows))]
impl FsrEasuUpscaler {
    pub fn new() -> Self {
        Self
    }
    pub fn clear(&mut self) {}
    pub fn invalidate_if_stale(&mut self) {}
    pub fn get_or_upscale_bgra(
        &mut self,
        _page_idx: usize,
        _src_bgra: &[u8],
        _src_w: u32,
        _src_h: u32,
        _dst_w: u32,
        _dst_h: u32,
    ) -> Option<crate::image_util::VisualFrame> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::should_upscale_for_display;

    #[test]
    fn upscale_condition_only_triggers_when_enlarged() {
        assert!(!should_upscale_for_display(0, 800, 1000, 1600));
        assert!(!should_upscale_for_display(554, 800, 0, 1600));
        assert!(!should_upscale_for_display(1200, 1800, 800, 1200)); // 縮小
        assert!(!should_upscale_for_display(1200, 1800, 1200, 1800)); // 等倍
        assert!(should_upscale_for_display(554, 800, 1108, 1600)); // 拡大
        assert!(should_upscale_for_display(1000, 800, 1001, 800)); // 片辺のみ拡大
    }

    #[test]
    fn upscaler_rejects_mismatched_buffer_len_and_clears_safely() {
        let mut upscaler = super::FsrEasuUpscaler::new();
        let short_bgra = vec![0u8; 8];
        assert!(upscaler
            .get_or_upscale_bgra(0, &short_bgra, 4, 4, 8, 8)
            .is_none());
        upscaler.clear();
        upscaler.invalidate_if_stale();
    }
}
