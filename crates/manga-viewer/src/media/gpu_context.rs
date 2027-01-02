//! アプリ側専用の D3D11 デバイス管理および GPUI 共有テクスチャ生成モジュール。
//!
//! GPUI の `DirectXDevices` とはデバイスを分離し、`DXGI` 共有 NT ハンドル＋
//! `IDXGIKeyedMutex` で同期受け渡しすることで、UI 描画スレッドとの競合・
//! ステート汚染を防ぎつつゼロコピー描画を行う。

#[cfg(windows)]
mod win_impl {
    use std::sync::{Arc, OnceLock};

    use gpui::{
        active_adapter_luid, active_device_generation, WindowsSurfaceFormat, WindowsSurfaceHandle,
    };
    use parking_lot::Mutex;
    use windows::core::Interface;
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
        D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_P010,
        DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4, IDXGIKeyedMutex, IDXGIResource1,
        DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE,
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum AcquireSyncOutcome {
        Acquired,
        Timeout,
        Abandoned,
        Error,
    }

    fn try_acquire_keyed_mutex(
        mutex: &IDXGIKeyedMutex,
        key: u64,
        timeout_ms: u32,
    ) -> AcquireSyncOutcome {
        // WAIT_TIMEOUT (0x102) / WAIT_ABANDONED (0x80) は正の HRESULT のため
        // windows-rs の `.ok()` を通さず HRESULT 値を直接判定する。
        let hr = unsafe {
            (Interface::vtable(mutex).AcquireSync)(Interface::as_raw(mutex), key, timeout_ms)
        };
        match hr.0 {
            0 => AcquireSyncOutcome::Acquired,
            0x0000_0102 => AcquireSyncOutcome::Timeout,
            0x0000_0080 => AcquireSyncOutcome::Abandoned,
            _ => AcquireSyncOutcome::Error,
        }
    }

    /// 動画・うごイラ共有リングバッファ用フォーマット
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum VideoSharedFormat {
        Nv12,
        P010,
        Bgra8,
        Rgba8,
    }

    impl VideoSharedFormat {
        pub fn dxgi_format(self) -> DXGI_FORMAT {
            match self {
                Self::Nv12 => DXGI_FORMAT_NV12,
                Self::P010 => DXGI_FORMAT_P010,
                Self::Bgra8 => DXGI_FORMAT_B8G8R8A8_UNORM,
                Self::Rgba8 => DXGI_FORMAT_R8G8B8A8_UNORM,
            }
        }

        pub fn surface_format(self) -> WindowsSurfaceFormat {
            match self {
                Self::Nv12 => WindowsSurfaceFormat::Nv12,
                Self::P010 => WindowsSurfaceFormat::P010,
                Self::Bgra8 => WindowsSurfaceFormat::Bgra8Unorm,
                Self::Rgba8 => WindowsSurfaceFormat::Rgba8Unorm,
            }
        }
    }

    /// YUV 系フォーマット（NV12 / P010）で寸法を偶数へ切り上げる。
    pub(crate) fn align_video_dimension(val: u32, format: VideoSharedFormat) -> u32 {
        match format {
            VideoSharedFormat::Nv12 | VideoSharedFormat::P010 => val.saturating_add(1) & !1,
            VideoSharedFormat::Bgra8 | VideoSharedFormat::Rgba8 => val,
        }
    }

    /// 動画共有リングバッファの 1 スロット
    #[derive(Clone)]
    pub struct SharedVideoSlot {
        pub texture: ID3D11Texture2D,
        pub keyed_mutex: IDXGIKeyedMutex,
        pub handle: WindowsSurfaceHandle,
        pub width: u32,
        pub height: u32,
        pub format: VideoSharedFormat,
    }

    struct MutexGuard<'a>(&'a IDXGIKeyedMutex);

    impl Drop for MutexGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: AcquireSync 成功後にのみ生成され、対応する ReleaseSync(0) を必ず 1 回呼ぶ。
            unsafe {
                let _ = self.0.ReleaseSync(0);
            }
        }
    }

    impl SharedVideoSlot {
        /// UI 側やチャネルにこのスロットのクローンが残っていないか（安全に上書き可能か）を返す。
        #[inline]
        pub fn is_available_for_write(&self) -> bool {
            self.handle.is_unique()
        }

        /// デコード済み D3D11 テクスチャ（配列スライス含む）から GPU 内で共有スロットへゼロコピー転送する。
        /// ミューテックス待機タイムアウト時（描画スレッドが読み出し中など）は `Ok(false)` を返してドロップ可能にする。
        pub fn try_copy_from_subresource(
            &self,
            ctx: &ID3D11DeviceContext,
            src: &ID3D11Texture2D,
            src_subresource: u32,
            src_box: Option<&D3D11_BOX>,
            timeout_ms: u32,
        ) -> Result<bool, String> {
            match try_acquire_keyed_mutex(&self.keyed_mutex, 0, timeout_ms) {
                AcquireSyncOutcome::Acquired => {}
                AcquireSyncOutcome::Timeout => return Ok(false),
                AcquireSyncOutcome::Abandoned => {
                    // WAIT_ABANDONED は所有権が渡っているため、必ず ReleaseSync してエラー扱いで再構築させる。
                    unsafe {
                        let _ = self.keyed_mutex.ReleaseSync(0);
                    }
                    return Err("共有動画テクスチャの KeyedMutex が放棄されました".to_string());
                }
                AcquireSyncOutcome::Error => {
                    return Err("共有動画テクスチャの KeyedMutex 取得に失敗しました".to_string());
                }
            }
            let _guard = MutexGuard(&self.keyed_mutex);

            let box_ptr = src_box.map(|b| b as *const D3D11_BOX);
            // SAFETY: 同一デバイス上で GPU デコード出力スライスから共有スロットへコピーする。
            unsafe {
                ctx.CopySubresourceRegion(
                    &self.texture,
                    0,
                    0,
                    0,
                    0,
                    src,
                    src_subresource,
                    box_ptr,
                );
            }
            Ok(true)
        }

        /// CPU 側 RGBA8 バッファを共有スロットへ上書き転送する（NT 共有ハンドル・テクスチャを再利用）。
        /// ミューテックス待機タイムアウト時は `Ok(false)` を返す。
        pub fn try_upload_rgba8(
            &self,
            ctx: &ID3D11DeviceContext,
            rgba: &[u8],
            width: u32,
            height: u32,
            timeout_ms: u32,
        ) -> Result<bool, String> {
            if self.format != VideoSharedFormat::Rgba8
                || self.width != width
                || self.height != height
            {
                return Err("共有 RGBA8 スロットのフォーマットまたは寸法が一致しません".to_string());
            }
            let row_pitch = width
                .checked_mul(4)
                .ok_or_else(|| "画像行バイト数がオーバーフローしました".to_string())?;
            let expected_len = (row_pitch as usize)
                .checked_mul(height as usize)
                .ok_or_else(|| "画像バッファ長がオーバーフローしました".to_string())?;
            if rgba.len() != expected_len {
                return Err(format!(
                    "RGBA8 バッファ長が寸法と一致しません: {} != {}",
                    rgba.len(),
                    expected_len
                ));
            }
            match try_acquire_keyed_mutex(&self.keyed_mutex, 0, timeout_ms) {
                AcquireSyncOutcome::Acquired => {}
                AcquireSyncOutcome::Timeout => return Ok(false),
                AcquireSyncOutcome::Abandoned => {
                    unsafe {
                        let _ = self.keyed_mutex.ReleaseSync(0);
                    }
                    return Err("共有 RGBA8 テクスチャの KeyedMutex が放棄されました".to_string());
                }
                AcquireSyncOutcome::Error => {
                    return Err("共有 RGBA8 テクスチャの KeyedMutex 取得に失敗しました".to_string());
                }
            }
            let _guard = MutexGuard(&self.keyed_mutex);

            // SAFETY: 寸法・フォーマット・バッファ長を検証済みで KeyedMutex 0 番を保持している。
            unsafe {
                ctx.UpdateSubresource(
                    &self.texture,
                    0,
                    None,
                    rgba.as_ptr() as *const _,
                    row_pitch,
                    0,
                );
            }
            Ok(true)
        }
    }

    /// アプリ側専用の D3D11 デバイスコンテキスト（GPUI と同一アダプタ LUID）
    pub struct GpuMediaContext {
        pub device: ID3D11Device,
        pub context: ID3D11DeviceContext,
        pub device_generation: u64,
        pub video_supported: bool,
    }

    static SHARED_CTX: OnceLock<Mutex<Option<Arc<GpuMediaContext>>>> = OnceLock::new();

    impl GpuMediaContext {
        /// 診断用: 共有 `GpuMediaContext` が現在保持されているかを返す。
        #[cfg(feature = "perf-log")]
        pub fn is_initialized() -> bool {
            SHARED_CTX
                .get()
                .and_then(|slot| slot.try_lock().map(|g| g.is_some()))
                .unwrap_or(false)
        }

        /// 共有 `GpuMediaContext` を破棄し、保持中の `ID3D11Device` と関連共有 VRAM を解放する。
        /// 既に取得済みの `Arc<GpuMediaContext>` は安全に継続利用でき、次回 `get_or_init()` で再生成される。
        pub fn release() -> bool {
            let Some(slot) = SHARED_CTX.get() else {
                return false;
            };
            let dropped = slot.lock().take();
            dropped.is_some()
        }

        /// GPUI 側の D3D11 レンダラーが起動済みであれば、同一アダプタ上の `GpuMediaContext` を取得（遅延初期化・世代追従）。
        /// ヘッドレス E2E テスト等、D3D11 レンダラー未初期化環境では `None` を返す。
        pub fn get_or_init() -> Option<Arc<Self>> {
            let (low, high, generation) = active_adapter_luid()?;
            let slot = SHARED_CTX.get_or_init(|| Mutex::new(None));
            let mut guard = slot.lock();
            if let Some(existing) = guard.as_ref() {
                if existing.device_generation == generation && existing.is_device_alive() {
                    return Some(Arc::clone(existing));
                }
            }
            match Self::create_for_adapter_luid(low, high, generation) {
                Ok(ctx) => {
                    let arc = Arc::new(ctx);
                    *guard = Some(Arc::clone(&arc));
                    Some(arc)
                }
                Err(_) => {
                    *guard = None;
                    None
                }
            }
        }

        pub fn is_device_alive(&self) -> bool {
            if self.device_generation != active_device_generation() {
                return false;
            }
            // SAFETY: デバイス削除状態の読み取りのみ。
            unsafe { self.device.GetDeviceRemovedReason().is_ok() }
        }

        fn create_for_adapter_luid(low: u32, high: i32, generation: u64) -> Result<Self, String> {
            // SAFETY: DXGI Factory 1 を生成し IDXGIFactory4 へキャストする。
            let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }
                .map_err(|e| format!("CreateDXGIFactory1 失敗: {e}"))?;
            let luid = LUID {
                LowPart: low,
                HighPart: high,
            };
            // SAFETY: GPUI レンダラーと同一 LUID のアダプタを取得する。
            let adapter: IDXGIAdapter1 = unsafe { factory.EnumAdapterByLuid(luid) }
                .map_err(|e| format!("EnumAdapterByLuid 失敗: {e}"))?;

            let levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
            ];

            let (device, context, video_supported) =
                match create_d3d11_device(
                    &adapter,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                    &levels,
                ) {
                    Ok((d, c)) => (d, c, true),
                    Err(_) => {
                        let (d, c) = create_d3d11_device(
                            &adapter,
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            &levels,
                        )?;
                        (d, c, false)
                    }
                };

            // マルチスレッド保護を有効化（画像先読みプール＋動画デコードスレッドからの共有利用）
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                // SAFETY: デバイスコンテキストへの並列アクセスをドライバレベルで保護する。
                unsafe {
                    let _ = mt.SetMultithreadProtected(true);
                }
            }

            Ok(Self {
                device,
                context,
                device_generation: generation,
                video_supported,
            })
        }

        /// RGBA8 ピクセル列を共有 `ID3D11Texture2D` へ 1 回だけアップロードし、
        /// GPUI の `surface` 要素へ直接渡せる `WindowsSurfaceHandle` を返す（CPU スワップ・縮小ゼロ）。
        pub fn upload_rgba8_shared(
            &self,
            width: u32,
            height: u32,
            rgba: &[u8],
        ) -> Result<WindowsSurfaceHandle, String> {
            let row_bytes = width
                .checked_mul(4)
                .ok_or_else(|| "画像行バイト数がオーバーフローしました".to_string())?;
            let expected = (row_bytes as usize)
                .checked_mul(height as usize)
                .ok_or_else(|| "画像バッファ長がオーバーフローしました".to_string())?;
            if width == 0 || height == 0 || rgba.len() != expected {
                return Err(format!(
                    "RGBA8 バッファ長が不正です: {}x{}, expected={}, actual={}",
                    width,
                    height,
                    expected,
                    rgba.len()
                ));
            }

            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE
                    | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX)
                    .0 as u32,
            };

            let mut texture_opt: Option<ID3D11Texture2D> = None;
            // SAFETY: 共有テクスチャを作成する。
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture_opt)) }
                .map_err(|e| format!("共有 RGBA8 テクスチャ作成失敗: {e}"))?;
            let texture = texture_opt.ok_or_else(|| "CreateTexture2D が NULL".to_string())?;

            let keyed_mutex: IDXGIKeyedMutex = texture
                .cast()
                .map_err(|e| format!("IDXGIKeyedMutex 取得失敗: {e}"))?;
            let dxgi_res: IDXGIResource1 = texture
                .cast()
                .map_err(|e| format!("IDXGIResource1 取得失敗: {e}"))?;

            // SAFETY: 共有 NT HANDLE を発行し、所有権を `WindowsSurfaceHandle` へ移譲する。
            let raw_handle = unsafe {
                dxgi_res.CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                    None,
                )
            }
            .map_err(|e| format!("CreateSharedHandle 失敗: {e}"))?;

            // SAFETY: 所有権を即座に WindowsSurfaceHandle に渡してエラー時のハンドルリークを防止。
            let surface_handle = unsafe {
                WindowsSurfaceHandle::from_shared_handle(
                    raw_handle.0 as isize,
                    width,
                    height,
                    self.device_generation,
                    true,
                )
            };

            match try_acquire_keyed_mutex(&keyed_mutex, 0, 1000) {
                AcquireSyncOutcome::Acquired => {}
                AcquireSyncOutcome::Abandoned => {
                    unsafe {
                        let _ = keyed_mutex.ReleaseSync(0);
                    }
                    return Err("共有テクスチャ初回ロックが放棄されました".to_string());
                }
                AcquireSyncOutcome::Timeout | AcquireSyncOutcome::Error => {
                    return Err("共有テクスチャ初回ロック取得失敗".to_string());
                }
            }
            {
                let _guard = MutexGuard(&keyed_mutex);
                // SAFETY: rgba 長 == row_bytes * height を検証済み。
                unsafe {
                    self.context.UpdateSubresource(
                        &texture,
                        0,
                        None,
                        rgba.as_ptr() as *const core::ffi::c_void,
                        row_bytes,
                        0,
                    );
                }
            }

            Ok(surface_handle)
        }

        /// 動画再生用の共有リングバッファ（トリプルバッファ等）を生成する。
        pub fn create_video_ring_slots(
            &self,
            width: u32,
            height: u32,
            format: VideoSharedFormat,
            count: usize,
        ) -> Result<Vec<SharedVideoSlot>, String> {
            let tex_w = align_video_dimension(width, format);
            let tex_h = align_video_dimension(height, format);
            if tex_w == 0 || tex_h == 0 || count == 0 {
                return Err("動画リングバッファの寸法またはスロット数が不正です".to_string());
            }

            let desc = D3D11_TEXTURE2D_DESC {
                Width: tex_w,
                Height: tex_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: format.dxgi_format(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE
                    | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX)
                    .0 as u32,
            };

            let mut slots = Vec::with_capacity(count);
            for _ in 0..count {
                let mut tex_opt: Option<ID3D11Texture2D> = None;
                // SAFETY: 動画フォーマットの共有テクスチャを生成する。
                unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut tex_opt)) }
                    .map_err(|e| format!("動画共有テクスチャ作成失敗 ({format:?}): {e}"))?;
                let texture = tex_opt.ok_or_else(|| "CreateTexture2D が NULL".to_string())?;
                let keyed_mutex: IDXGIKeyedMutex = texture
                    .cast()
                    .map_err(|e| format!("IDXGIKeyedMutex 取得失敗: {e}"))?;
                let dxgi_res: IDXGIResource1 = texture
                    .cast()
                    .map_err(|e| format!("IDXGIResource1 取得失敗: {e}"))?;

                let raw_handle = unsafe {
                    dxgi_res.CreateSharedHandle(
                        None,
                        DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                        None,
                    )
                }
                .map_err(|e| format!("CreateSharedHandle 失敗: {e}"))?;

                let handle = unsafe {
                    WindowsSurfaceHandle::from_shared_handle(
                        raw_handle.0 as isize,
                        tex_w,
                        tex_h,
                        self.device_generation,
                        true,
                    )
                };

                slots.push(SharedVideoSlot {
                    texture,
                    keyed_mutex,
                    handle,
                    width: tex_w,
                    height: tex_h,
                    format,
                });
            }
            Ok(slots)
        }
    }

    fn create_d3d11_device(
        adapter: &IDXGIAdapter1,
        flags: D3D11_CREATE_DEVICE_FLAG,
        levels: &[windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL],
    ) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
        let mut device_opt = None;
        let mut context_opt = None;
        // SAFETY: 指定アダプタ上で D3D11 デバイスおよびイミディエイトコンテキストを作成する。
        unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                windows::Win32::Foundation::HMODULE::default(),
                flags,
                Some(levels),
                D3D11_SDK_VERSION,
                Some(&mut device_opt),
                None,
                Some(&mut context_opt),
            )
        }
        .map_err(|e| format!("D3D11CreateDevice 失敗: {e}"))?;
        let device = device_opt.ok_or_else(|| "D3D11Device が NULL".to_string())?;
        let context = context_opt.ok_or_else(|| "D3D11DeviceContext が NULL".to_string())?;
        Ok((device, context))
    }
}

#[cfg(windows)]
pub(crate) use win_impl::align_video_dimension;
#[cfg(windows)]
pub use win_impl::{GpuMediaContext, SharedVideoSlot, VideoSharedFormat};
