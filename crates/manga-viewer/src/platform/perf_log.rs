//! AI 診断・改善判断向けの構造化 JSONL パフォーマンスロガー。
//!
//! - デフォルトビルド（`perf-log` feature 無効）では全 API が空のインライン関数になり、
//!   バイナリサイズ・実行時オーバーヘッドとも完全ゼロです。
//! - 有効ビルド（`cargo build --release --features perf-log`）かつ環境変数
//!   `MANGA_VIEWER_PERF_LOG` 指定時のみログ出力を行います。
//! - 処理時間は debug ビルドでは最適化されていないため、必ず release ビルドで計測してください。

#[cfg(feature = "perf-log")]
mod enabled {
    use std::collections::HashMap;
    use std::fs::{File, OpenOptions};
    use std::io::{BufWriter, Write};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use parking_lot::Mutex;

    const TICK_INTERVAL: Duration = Duration::from_millis(500);
    const AGG_FLUSH_EVERY_TICKS: u32 = 4; // 2 秒ごとに高頻度処理の集計を出力
    const MB: f64 = 1024.0 * 1024.0;

    static LIVE_ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
    static PEAK_ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

    #[inline]
    fn track_alloc(size: usize) {
        let next = LIVE_ALLOC_BYTES.fetch_add(size, Ordering::Relaxed).saturating_add(size);
        PEAK_ALLOC_BYTES.fetch_max(next, Ordering::Relaxed);
    }

    #[inline]
    fn track_dealloc(size: usize) {
        let _ = LIVE_ALLOC_BYTES.try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
            Some(cur.saturating_sub(size))
        });
    }

    /// `perf-log` 有効時のみ `main.rs` に設置される軽量アロケーション計測ラッパー。
    /// `live_alloc_mb` / `peak_alloc_mb` と OS の `private_mb` / `ws_mb` を比較し、
    /// Rust ヒープ保持とアロケータ/ドライバ/OS 側保持を切り分ける。
    pub struct TrackingAllocator;

    unsafe impl std::alloc::GlobalAlloc for TrackingAllocator {
        unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
            let ptr = unsafe { std::alloc::System.alloc(layout) };
            if !ptr.is_null() {
                track_alloc(layout.size());
            }
            ptr
        }

        unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
            let ptr = unsafe { std::alloc::System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                track_alloc(layout.size());
            }
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
            track_dealloc(layout.size());
            unsafe { std::alloc::System.dealloc(ptr, layout) };
        }

        unsafe fn realloc(
            &self,
            ptr: *mut u8,
            layout: std::alloc::Layout,
            new_size: usize,
        ) -> *mut u8 {
            let new_ptr = unsafe { std::alloc::System.realloc(ptr, layout, new_size) };
            if !new_ptr.is_null() {
                if new_size > layout.size() {
                    track_alloc(new_size - layout.size());
                } else if new_size < layout.size() {
                    track_dealloc(layout.size() - new_size);
                }
            }
            new_ptr
        }
    }

    #[inline]
    fn alloc_snapshot_mb() -> (f64, f64) {
        let live = LIVE_ALLOC_BYTES.load(Ordering::Relaxed) as f64 / MB;
        let peak = PEAK_ALLOC_BYTES.load(Ordering::Relaxed) as f64 / MB;
        (live, peak)
    }

    #[derive(Clone, Copy, Default)]
    struct MemSnapshot {
        ws_mb: f64,
        private_mb: f64,
        peak_ws_mb: f64,
        vram_local_mb: f64,
        vram_budget_mb: f64,
        vram_shared_mb: f64,
    }

    #[derive(Clone, Copy, Default)]
    struct AggBucket {
        count: u64,
        min_ms: f64,
        max_ms: f64,
        sum_ms: f64,
    }

    impl AggBucket {
        fn record(&mut self, ms: f64) {
            if self.count == 0 {
                self.min_ms = ms;
                self.max_ms = ms;
            } else {
                if ms < self.min_ms {
                    self.min_ms = ms;
                }
                if ms > self.max_ms {
                    self.max_ms = ms;
                }
            }
            self.count += 1;
            self.sum_ms += ms;
        }
    }

    struct LoggerState {
        start: Instant,
        writer: Mutex<BufWriter<File>>,
        aggs: Mutex<HashMap<&'static str, AggBucket>>,
        stop: AtomicBool,
        // アプリ内部状態スナップショット（Atomic のみ・低オーバーヘッド）
        view_code: AtomicU8, // 0: startup, 1: shelf, 2: reader, 3: settings
        page_cache_len: AtomicUsize,
        page_cache_bytes: AtomicU64,
        thumb_cache_len: AtomicUsize,
        gc_pending_len: AtomicUsize,
    }

    static LOGGER: OnceLock<Arc<LoggerState>> = OnceLock::new();

    #[cfg(windows)]
    mod win_mem {
        use super::{MemSnapshot, MB};
        use gpui::active_adapter_luid;
        use windows::core::Interface;
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory4, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
            DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
        };

        #[repr(C)]
        #[derive(Default, Clone, Copy)]
        struct ProcessMemoryCountersEx {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
            private_usage: usize,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut core::ffi::c_void;
            fn K32GetProcessMemoryInfo(
                process: *mut core::ffi::c_void,
                ppsmemcounters: *mut ProcessMemoryCountersEx,
                cb: u32,
            ) -> i32;
        }

        fn query_vram(snap: &mut MemSnapshot) {
            let luid = active_adapter_luid();
            // SAFETY: 標準の DXGI 1.4 / 1.6 COM 呼び出し。失敗時は 0 のまま安全に返す。
            unsafe {
                let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory4>() else {
                    return;
                };
                let adapter_res = if let Some((low, high, _gen)) = luid {
                    let target = windows::Win32::Foundation::LUID {
                        LowPart: low,
                        HighPart: high,
                    };
                    factory.EnumAdapterByLuid::<IDXGIAdapter3>(target)
                } else {
                    factory
                        .EnumAdapters1(0)
                        .and_then(|a| a.cast::<IDXGIAdapter3>())
                };
                let Ok(adapter) = adapter_res else {
                    return;
                };
                let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if adapter
                    .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local)
                    .is_ok()
                {
                    snap.vram_local_mb = local.CurrentUsage as f64 / MB;
                    snap.vram_budget_mb = local.Budget as f64 / MB;
                }
                let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if adapter
                    .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
                    .is_ok()
                {
                    snap.vram_shared_mb = shared.CurrentUsage as f64 / MB;
                }
            }
        }

        pub fn snapshot() -> MemSnapshot {
            let mut snap = MemSnapshot::default();
            let mut pmc = ProcessMemoryCountersEx {
                cb: core::mem::size_of::<ProcessMemoryCountersEx>() as u32,
                ..Default::default()
            };
            // SAFETY: 現プロセスハンドルと正しい構造体サイズを渡している。
            let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
            if ok != 0 {
                snap.ws_mb = pmc.working_set_size as f64 / MB;
                snap.private_mb = pmc.private_usage as f64 / MB;
                snap.peak_ws_mb = pmc.peak_working_set_size as f64 / MB;
            }
            query_vram(&mut snap);
            snap
        }
    }

    #[cfg(not(windows))]
    mod win_mem {
        use super::MemSnapshot;
        pub fn snapshot() -> MemSnapshot {
            MemSnapshot::default()
        }
    }

    pub struct PerfLogGuard {
        state: Arc<LoggerState>,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for PerfLogGuard {
        fn drop(&mut self) {
            self.state.stop.store(true, Ordering::SeqCst);
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
            flush_aggs(&self.state);
            let (strong_stores, alive_weak, pending_cnt, pending_bytes, pending_cap) =
                manga_core::store::store_registry_stats();
            #[cfg(windows)]
            let gpu_init = crate::media::gpu_context::GpuMediaContext::is_initialized();
            #[cfg(not(windows))]
            let gpu_init = false;
            let pre_detail = format!(
                "{{\"stores\":{strong_stores},\"weak_stores\":{alive_weak},\"pending_thumbs\":{pending_cnt},\"pending_bytes\":{pending_bytes},\"pending_cap\":{pending_cap},\"gpu_ctx\":{gpu_init}}}"
            );
            write_line(&self.state, "app_exit_pre_gpu", None, &pre_detail);
            #[cfg(windows)]
            let gpu_dropped = crate::media::gpu_context::GpuMediaContext::release();
            #[cfg(not(windows))]
            let gpu_dropped = false;
            let exit_detail = format!("{{\"gpu_ctx_dropped\":{gpu_dropped}}}");
            write_line(&self.state, "app_exit", None, &exit_detail);
            let _ = self.state.writer.lock().flush();
        }
    }

    fn resolve_log_path_from(raw: &str, pid: u32) -> Option<PathBuf> {
        let trimmed = raw.trim().trim_matches('"').trim();
        if trimmed.is_empty() || trimmed == "0" || trimmed.eq_ignore_ascii_case("false") {
            return None;
        }
        let file_name = format!("manga-viewer-perf-{pid}.jsonl");
        if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") {
            return Some(std::env::temp_dir().join(file_name));
        }
        let path = PathBuf::from(trimmed);
        let ends_with_sep = trimmed.ends_with('/') || trimmed.ends_with('\\');
        if ends_with_sep || path.is_dir() {
            Some(path.join(file_name))
        } else {
            Some(path)
        }
    }

    fn resolve_log_path() -> Option<PathBuf> {
        let val = std::env::var("MANGA_VIEWER_PERF_LOG").ok()?;
        resolve_log_path_from(&val, std::process::id())
    }

    fn open_writable_log_file(path: &std::path::Path) -> Result<File, String> {
        if path.is_dir() {
            return Err(format!("指定されたパスはディレクトリです: {}", path.display()));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "親ディレクトリを作成できません ({}): {e}",
                        parent.display()
                    )
                })?;
            }
        }
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.permissions().readonly() {
                return Err(format!(
                    "出力先ファイルが読み取り専用のため書き込めません: {}",
                    path.display()
                ));
            }
        }
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(|e| format!("ログファイルを開けません ({}): {e}", path.display()))
    }

    fn view_name(code: u8) -> &'static str {
        match code {
            1 => "shelf",
            2 => "reader",
            3 => "settings",
            _ => "startup",
        }
    }

    fn try_write_line(
        state: &LoggerState,
        kind: &str,
        dur_ms: Option<f64>,
        detail_json: &str,
        force_flush: bool,
    ) -> std::io::Result<()> {
        let t_ms = state.start.elapsed().as_millis();
        let m = win_mem::snapshot();
        let (live_alloc_mb, peak_alloc_mb) = alloc_snapshot_mb();
        let view = view_name(state.view_code.load(Ordering::Relaxed));
        let pc_len = state.page_cache_len.load(Ordering::Relaxed);
        let pc_mb = state.page_cache_bytes.load(Ordering::Relaxed) as f64 / MB;
        let tc_len = state.thumb_cache_len.load(Ordering::Relaxed);
        let gc_len = state.gc_pending_len.load(Ordering::Relaxed);

        let dur_field = match dur_ms {
            Some(d) => format!("{d:.3}"),
            None => "null".to_string(),
        };

        let line = format!(
            "{{\"t_ms\":{t_ms},\"kind\":\"{kind}\",\"dur_ms\":{dur_field},\"view\":\"{view}\",\
\"ws_mb\":{ws:.2},\"private_mb\":{priv_m:.2},\"peak_ws_mb\":{pws:.2},\
\"live_alloc_mb\":{la:.2},\"peak_alloc_mb\":{pa:.2},\
\"vram_local_mb\":{vl:.2},\"vram_budget_mb\":{vb:.2},\"vram_shared_mb\":{vs:.2},\
\"page_cache_len\":{pc_len},\"page_cache_mb\":{pc_mb:.2},\
\"thumb_cache_len\":{tc_len},\"gc_pending_len\":{gc_len},\"detail\":{detail_json}}}\n",
            ws = m.ws_mb,
            priv_m = m.private_mb,
            pws = m.peak_ws_mb,
            la = live_alloc_mb,
            pa = peak_alloc_mb,
            vl = m.vram_local_mb,
            vb = m.vram_budget_mb,
            vs = m.vram_shared_mb,
        );

        let mut w = state.writer.lock();
        w.write_all(line.as_bytes())?;
        if force_flush || kind != "tick" {
            w.flush()?;
        }
        Ok(())
    }

    fn write_line(state: &LoggerState, kind: &str, dur_ms: Option<f64>, detail_json: &str) {
        let _ = try_write_line(state, kind, dur_ms, detail_json, false);
    }

    fn flush_aggs(state: &LoggerState) {
        let drained: Vec<(&'static str, AggBucket)> = {
            let mut map = state.aggs.lock();
            map.drain().collect()
        };
        for (kind, b) in drained {
            if b.count == 0 {
                continue;
            }
            let avg = b.sum_ms / (b.count as f64);
            let detail = format!(
                "{{\"agg\":true,\"count\":{},\"min_ms\":{:.3},\"avg_ms\":{:.3},\"max_ms\":{:.3},\"sum_ms\":{:.3}}}",
                b.count, b.min_ms, avg, b.max_ms, b.sum_ms
            );
            write_line(state, kind, Some(avg), &detail);
        }
    }

    pub fn init() -> Option<PerfLogGuard> {
        let path = resolve_log_path()?;
        let file = match open_writable_log_file(&path) {
            Ok(f) => f,
            Err(err) => {
                eprintln!("[perf-log] 出力先を初期化できないため計測を無効化します: {err}");
                return None;
            }
        };

        let build = if cfg!(debug_assertions) {
            eprintln!(
                "[perf-log] 警告: debug ビルドのため処理時間は参考値です。計測時は --release --features perf-log を使用してください。"
            );
            "debug"
        } else {
            "release"
        };

        let state = Arc::new(LoggerState {
            start: Instant::now(),
            writer: Mutex::new(BufWriter::with_capacity(16 * 1024, file)),
            aggs: Mutex::new(HashMap::new()),
            stop: AtomicBool::new(false),
            view_code: AtomicU8::new(0),
            page_cache_len: AtomicUsize::new(0),
            page_cache_bytes: AtomicU64::new(0),
            thumb_cache_len: AtomicUsize::new(0),
            gc_pending_len: AtomicUsize::new(0),
        });

        let start_detail = format!(
            "{{\"build\":\"{build}\",\"version\":\"{}\"}}",
            env!("CARGO_PKG_VERSION")
        );
        if let Err(err) = try_write_line(&state, "app_start", None, &start_detail, true) {
            eprintln!(
                "[perf-log] 初期書き込みに失敗したため計測を無効化します ({}): {err}",
                path.display()
            );
            return None;
        }
        eprintln!("[perf-log] JSONL 出力先: {}", path.display());
        let _ = LOGGER.set(Arc::clone(&state));

        let bg_state = Arc::clone(&state);
        let thread = std::thread::Builder::new()
            .name("perf-log".to_string())
            .spawn(move || {
                let mut tick_count: u32 = 0;
                while !bg_state.stop.load(Ordering::Relaxed) {
                    std::thread::sleep(TICK_INTERVAL);
                    if bg_state.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    tick_count = tick_count.wrapping_add(1);
                    if tick_count.is_multiple_of(AGG_FLUSH_EVERY_TICKS) {
                        flush_aggs(&bg_state);
                    }
                    write_line(&bg_state, "tick", None, "{}");
                    let _ = bg_state.writer.lock().flush();
                }
            })
            .ok();

        Some(PerfLogGuard { state, thread })
    }

    pub fn record_span(kind: &'static str, dur: Duration, detail_json: &str) {
        let Some(state) = LOGGER.get() else {
            return;
        };
        let ms = dur.as_secs_f64() * 1000.0;
        write_line(state, kind, Some(ms), detail_json);
    }

    pub fn record_event(kind: &'static str, detail_json: &str) {
        let Some(state) = LOGGER.get() else {
            return;
        };
        write_line(state, kind, None, detail_json);
    }

    pub fn record_agg(kind: &'static str, dur: Duration) {
        let Some(state) = LOGGER.get() else {
            return;
        };
        let ms = dur.as_secs_f64() * 1000.0;
        let mut map = state.aggs.lock();
        map.entry(kind).or_default().record(ms);
    }

    pub fn set_view(view: u8) {
        if let Some(state) = LOGGER.get() {
            state.view_code.store(view, Ordering::Relaxed);
        }
    }

    pub fn set_page_cache(len: usize, bytes: u64) {
        if let Some(state) = LOGGER.get() {
            state.page_cache_len.store(len, Ordering::Relaxed);
            state.page_cache_bytes.store(bytes, Ordering::Relaxed);
        }
    }

    pub fn set_thumb_cache(len: usize) {
        if let Some(state) = LOGGER.get() {
            state.thumb_cache_len.store(len, Ordering::Relaxed);
        }
    }

    pub fn set_gc_pending(len: usize) {
        if let Some(state) = LOGGER.get() {
            state.gc_pending_len.store(len, Ordering::Relaxed);
        }
    }

    /// プライバシー配慮: ファイル名ではなく安全な ASCII 英数字拡張子のみを取り出す。
    pub fn safe_ext(path: &std::path::Path) -> String {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| {
                s.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .take(16)
                    .map(|c| c.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    mod tests {
        use super::{open_writable_log_file, resolve_log_path_from};

        #[test]
        fn resolve_disabled_values() {
            assert_eq!(resolve_log_path_from("", 1234), None);
            assert_eq!(resolve_log_path_from("   ", 1234), None);
            assert_eq!(resolve_log_path_from("0", 1234), None);
            assert_eq!(resolve_log_path_from("false", 1234), None);
            assert_eq!(resolve_log_path_from("FALSE", 1234), None);
        }

        #[test]
        fn resolve_flag_uses_temp_dir() {
            let p = resolve_log_path_from("1", 4321).unwrap();
            assert_eq!(
                p.file_name().and_then(|n| n.to_str()),
                Some("manga-viewer-perf-4321.jsonl")
            );
            assert_eq!(p.parent(), Some(std::env::temp_dir().as_path()));
        }

        #[test]
        fn resolve_existing_directory_appends_default_filename() {
            let dir = tempfile::tempdir().unwrap();
            let raw = dir.path().to_string_lossy().to_string();
            let p = resolve_log_path_from(&raw, 999).unwrap();
            assert_eq!(p, dir.path().join("manga-viewer-perf-999.jsonl"));
        }

        #[test]
        fn resolve_nonexistent_dir_with_trailing_separator() {
            let dir = tempfile::tempdir().unwrap();
            let raw = format!("{}\\", dir.path().join("new_logs").display());
            let p = resolve_log_path_from(&raw, 777).unwrap();
            assert_eq!(
                p.file_name().and_then(|n| n.to_str()),
                Some("manga-viewer-perf-777.jsonl")
            );
        }

        #[test]
        fn resolve_explicit_file_path_keeps_filename() {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("custom.jsonl");
            let p = resolve_log_path_from(&target.to_string_lossy(), 111).unwrap();
            assert_eq!(p, target);
        }

        #[test]
        fn resolve_strips_surrounding_quotes() {
            let dir = tempfile::tempdir().unwrap();
            let quoted = format!("\"{}\"", dir.path().display());
            let p = resolve_log_path_from(&quoted, 55).unwrap();
            assert_eq!(p, dir.path().join("manga-viewer-perf-55.jsonl"));
        }

        #[test]
        fn open_creates_missing_parent_dir_and_file() {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("sub").join("deep").join("perf.jsonl");
            let f = open_writable_log_file(&target);
            assert!(f.is_ok(), "unexpected err: {:?}", f.err());
            assert!(target.exists());
        }

        #[test]
        fn open_rejects_directory_path() {
            let dir = tempfile::tempdir().unwrap();
            let err = open_writable_log_file(dir.path()).unwrap_err();
            assert!(err.contains("ディレクトリ"), "err={err}");
        }

        #[test]
        fn open_rejects_readonly_file() {
            struct ReadonlyGuard(std::path::PathBuf);
            impl Drop for ReadonlyGuard {
                fn drop(&mut self) {
                    if let Ok(meta) = std::fs::metadata(&self.0) {
                        let mut perms = meta.permissions();
                        #[cfg_attr(not(unix), allow(clippy::permissions_set_readonly_false))]
                        perms.set_readonly(false);
                        let _ = std::fs::set_permissions(&self.0, perms);
                    }
                }
            }
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("ro.jsonl");
            std::fs::write(&target, "x").unwrap();
            let mut perms = std::fs::metadata(&target).unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(&target, perms).unwrap();
            let _guard = ReadonlyGuard(target.clone());

            let err = open_writable_log_file(&target).unwrap_err();
            assert!(err.contains("読み取り専用"), "err={err}");
        }

        #[test]
        fn safe_ext_filters_json_special_chars_and_limits_length() {
            use std::path::Path;
            assert_eq!(super::safe_ext(Path::new("book.CBZ")), "cbz");
            assert_eq!(super::safe_ext(Path::new("a.c\"b\n\tz!")), "cbz");
            #[cfg(windows)]
            assert_eq!(super::safe_ext(Path::new("a.c\"b\\z")), "");
            #[cfg(not(windows))]
            assert_eq!(super::safe_ext(Path::new("a.c\"b\\z")), "cbz");
            assert_eq!(super::safe_ext(Path::new("no_ext")), "");
            assert_eq!(
                super::safe_ext(Path::new("long.abcdefghijklmnopqrstuvwxyz")),
                "abcdefghijklmnop"
            );
        }
    }
}

#[cfg(not(feature = "perf-log"))]
mod enabled {
    use std::path::Path;
    use std::time::Duration;

    pub struct PerfLogGuard;

    #[inline(always)]
    pub fn init() -> Option<PerfLogGuard> {
        None
    }

    #[inline(always)]
    pub fn record_span(_kind: &'static str, _dur: Duration, _detail_json: &str) {}

    #[inline(always)]
    pub fn record_event(_kind: &'static str, _detail_json: &str) {}

    #[inline(always)]
    pub fn record_agg(_kind: &'static str, _dur: Duration) {}

    #[inline(always)]
    pub fn set_view(_view: u8) {}

    #[inline(always)]
    pub fn set_page_cache(_len: usize, _bytes: u64) {}

    #[inline(always)]
    pub fn set_thumb_cache(_len: usize) {}

    #[inline(always)]
    pub fn set_gc_pending(_len: usize) {}

    #[inline(always)]
    pub fn safe_ext(_path: &Path) -> String {
        String::new()
    }
}

pub use enabled::*;
