#![allow(dead_code)]

use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{px, size, Entity, Modifiers, TestAppContext, VisualTestContext};
use manga_core::{ConfigManager, StoragePaths};
use manga_viewer::app::MangaApp;
use manga_viewer::platform::hooks::PlatformHooks;
use parking_lot::Mutex;
use tempfile::TempDir;
use zip::write::{SimpleFileOptions, ZipWriter};

pub struct TestLibraryEnv {
    pub _temp_dir: TempDir,
    pub manga_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub config_manager: Arc<Mutex<ConfigManager>>,
}

impl TestLibraryEnv {
    pub fn new() -> Self {
        let temp_dir = tempfile::tempdir().expect("create tempdir for E2E test");
        let manga_dir = temp_dir.path().join("manga");
        let config_base = temp_dir.path().join("app_data");
        fs::create_dir_all(&manga_dir).unwrap();
        fs::create_dir_all(&config_base).unwrap();

        let paths = StoragePaths::from_custom_base(&config_base, true);
        let mut config_mgr = ConfigManager::new(paths);
        config_mgr.update_effective_cache_dir();
        let cache_dir = config_mgr.effective_cache_dir();

        Self {
            _temp_dir: temp_dir,
            manga_dir,
            cache_dir,
            config_manager: Arc::new(Mutex::new(config_mgr)),
        }
    }

    pub fn write_zip_book(&self, file_name: &str, page_count: usize, pattern_id: u8) -> PathBuf {
        let path = self.manga_dir.join(file_name);
        write_test_zip(&path, page_count, pattern_id);
        path
    }

    pub fn write_corrupt_zip(&self, file_name: &str) -> PathBuf {
        let path = self.manga_dir.join(file_name);
        fs::write(&path, b"not a valid zip archive").unwrap();
        path
    }
}

pub fn write_test_zip(path: &Path, page_count: usize, pattern_id: u8) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    for i in 0..page_count {
        // 縦長 (40x60) の簡易 PNG ページを生成
        let mut png_bytes = Vec::new();
        {
            use std::io::Write as _;
            let mut raw_rgb = vec![0u8; 40 * 60 * 3];
            for y in 0..60usize {
                for x in 0..40usize {
                    let idx = (y * 40 + x) * 3;
                    let v = match pattern_id {
                        0 => ((x * 6) % 256) as u8,
                        1 => ((y * 4) % 256) as u8,
                        _ => (((x / 5 + y / 5) % 2) * 200) as u8,
                    };
                    raw_rgb[idx] = v;
                    raw_rgb[idx + 1] = ((i * 35) % 256) as u8;
                    raw_rgb[idx + 2] = 255u8.saturating_sub(v);
                }
            }
            // 外部 image クレートを増やさず最小限の無圧縮 PNG を構築する代わりに、
            // manga-core 経由ではなくテスト用 zlib/CRC で最小 PNG を生成する
            let width: u32 = 40;
            let height: u32 = 60;
            let mut scanlines = Vec::with_capacity((width * 3 + 1) as usize * height as usize);
            for y in 0..height as usize {
                scanlines.push(0u8); // filter type 0 (None)
                let start = y * width as usize * 3;
                let end = start + width as usize * 3;
                scanlines.extend_from_slice(&raw_rgb[start..end]);
            }

            // zlib (stored block)
            let mut zlib = Vec::new();
            zlib.push(0x78);
            zlib.push(0x01);
            let chunks: Vec<&[u8]> = scanlines.chunks(65535).collect();
            for (ci, chunk) in chunks.iter().enumerate() {
                let is_last = if ci + 1 == chunks.len() { 1u8 } else { 0u8 };
                zlib.push(is_last);
                let len = chunk.len() as u16;
                zlib.extend_from_slice(&len.to_le_bytes());
                zlib.extend_from_slice(&(!len).to_le_bytes());
                zlib.extend_from_slice(chunk);
            }
            let adler = adler32(&scanlines);
            zlib.extend_from_slice(&adler.to_be_bytes());

            png_bytes.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
            let mut ihdr = Vec::with_capacity(13);
            ihdr.extend_from_slice(&width.to_be_bytes());
            ihdr.extend_from_slice(&height.to_be_bytes());
            ihdr.push(8); // bit depth
            ihdr.push(2); // truecolor RGB
            ihdr.push(0); // compression
            ihdr.push(0); // filter
            ihdr.push(0); // interlace
            write_png_chunk(&mut png_bytes, b"IHDR", &ihdr);
            write_png_chunk(&mut png_bytes, b"IDAT", &zlib);
            write_png_chunk(&mut png_bytes, b"IEND", &[]);
            let _ = Cursor::new(&mut png_bytes).flush();
        }
        zip.start_file(format!("{:03}.png", i + 1), options).unwrap();
        zip.write_all(&png_bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_buf = Vec::with_capacity(4 + data.len());
    crc_buf.extend_from_slice(chunk_type);
    crc_buf.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

pub fn open_app_window(
    cx: &mut TestAppContext,
    env: &TestLibraryEnv,
    hooks: PlatformHooks,
    initial_arg: Option<PathBuf>,
) -> (Entity<MangaApp>, VisualTestContext) {
    cx.executor().allow_parking();
    let cfg = Arc::clone(&env.config_manager);
    let window = cx.open_window(size(px(1280.), px(820.)), move |window, cx| {
        MangaApp::new_with_hooks(cfg, initial_arg, hooks, window, cx)
    });
    let app = window.root(cx).expect("root MangaApp entity");
    let visual_cx = VisualTestContext::from_window(window.into(), cx);
    (app, visual_cx)
}

pub fn wait_until(
    cx: &mut VisualTestContext,
    timeout: Duration,
    mut pred: impl FnMut(&mut VisualTestContext) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        cx.run_until_parked();
        if pred(cx) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

pub fn click_selector(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("debug_bounds not found for selector `{selector}`"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

pub fn double_click_selector(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("debug_bounds not found for selector `{selector}`"));
    let position = bounds.center();
    let modifiers = Modifiers::default();
    cx.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers,
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position,
        modifiers,
        button: gpui::MouseButton::Left,
        click_count: 2,
    });
    cx.run_until_parked();
}

pub fn hover_point(cx: &mut VisualTestContext, x: f32, y: f32) {
    cx.simulate_mouse_move(gpui::point(px(x), px(y)), None, Modifiers::default());
    cx.run_until_parked();
}
