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
    pub config_base: PathBuf,
    pub cache_dir: PathBuf,
    pub config_manager: Arc<Mutex<ConfigManager>>,
}

impl Drop for TestLibraryEnv {
    fn drop(&mut self) {
        let _ = manga_core::store::clear_cache_stores(&self.cache_dir);
    }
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
            config_base,
            cache_dir,
            config_manager: Arc::new(Mutex::new(config_mgr)),
        }
    }

    pub fn write_zip_book(&self, file_name: &str, page_count: usize, pattern_id: u8) -> PathBuf {
        let path = self.manga_dir.join(file_name);
        write_test_zip(&path, page_count, pattern_id);
        path
    }

    pub fn write_epub_book(&self, file_name: &str) -> PathBuf {
        let path = self.manga_dir.join(file_name);
        write_test_epub(&path);
        path
    }

    pub fn write_pdf_book(&self, file_name: &str, page_sizes: &[(u32, u32)]) -> PathBuf {
        let path = self.manga_dir.join(file_name);
        write_test_pdf(&path, page_sizes);
        path
    }

    pub fn write_ugoira_book(&self, file_name: &str, frame_count: usize) -> PathBuf {
        let path = self.manga_dir.join(file_name);
        write_test_ugoira(&path, frame_count);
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
            // 無圧縮 PNG（zlib stored block）をテスト用ヘルパーで直接生成する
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
        }
        zip.start_file(format!("{:03}.png", i + 1), options).unwrap();
        zip.write_all(&png_bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn encode_solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbaImage::from_pixel(width, height, image::Rgba(rgba))
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn encode_solid_jpeg(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbImage::from_pixel(width, height, image::Rgb(rgb))
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .unwrap();
    out
}

/// spine 順がファイル名昇順と逆になる 2 ページ EPUB を生成する
pub fn write_test_epub(path: &Path) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("mimetype", stored).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();

    zip.start_file("META-INF/container.xml", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
    )
    .unwrap();

    zip.start_file("OEBPS/content.opf", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:e2e-test-epub</dc:identifier>
    <dc:title>E2E Test EPUB</dc:title>
    <dc:language>ja</dc:language>
  </metadata>
  <manifest>
    <item id="p1" href="z_cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="p2" href="a_page2.xhtml" media-type="application/xhtml+xml"/>
    <item id="img1" href="z_cover.png" media-type="image/png"/>
    <item id="img2" href="a_page2.png" media-type="image/png"/>
  </manifest>
  <spine>
    <itemref idref="p1"/>
    <itemref idref="p2"/>
  </spine>
</package>"#,
    )
    .unwrap();

    zip.start_file("OEBPS/z_cover.xhtml", deflated).unwrap();
    zip.write_all(br#"<html><body><img src="z_cover.png"/></body></html>"#)
        .unwrap();
    zip.start_file("OEBPS/a_page2.xhtml", deflated).unwrap();
    zip.write_all(br#"<html><body><img src="a_page2.png"/></body></html>"#)
        .unwrap();

    zip.start_file("OEBPS/z_cover.png", stored).unwrap();
    zip.write_all(&encode_solid_png(40, 60, [220, 80, 60, 255]))
        .unwrap();
    zip.start_file("OEBPS/a_page2.png", stored).unwrap();
    zip.write_all(&encode_solid_png(80, 40, [60, 120, 220, 255]))
        .unwrap();

    zip.finish().unwrap();
}

/// 埋め込み JPEG 画像 XObject を持つ最小限の PDF 1.4 を生成する
pub fn write_test_pdf(path: &Path, page_sizes: &[(u32, u32)]) {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let page_count = page_sizes.len();
    let total_objs = 2 + page_count * 2;
    let mut offsets = vec![0usize; total_objs + 1];

    // 1: Catalog
    offsets[1] = pdf.len();
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets[2] = pdf.len();
    let kids: String = (0..page_count)
        .map(|i| format!("{} 0 R", 3 + i * 2))
        .collect::<Vec<_>>()
        .join(" ");
    pdf.extend_from_slice(
        format!("2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {page_count} >>\nendobj\n")
            .as_bytes(),
    );

    for (i, &(w, h)) in page_sizes.iter().enumerate() {
        let page_id = 3 + i * 2;
        let img_id = 4 + i * 2;
        let jpeg = encode_solid_jpeg(
            w,
            h,
            [
                ((40 + i * 60) % 256) as u8,
                120,
                220usize.saturating_sub(i * 50) as u8,
            ],
        );

        offsets[page_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im0 {img_id} 0 R >> >> /MediaBox [0 0 {w} {h}] >>\nendobj\n"
            )
            .as_bytes(),
        );

        offsets[img_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpeg.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&jpeg);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", total_objs + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for &offset in offsets.iter().skip(1) {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            total_objs + 1
        )
        .as_bytes(),
    );

    fs::write(path, pdf).unwrap();
}

/// animation.json と複数 PNG フレームを含むうごイラ ZIP を生成する
pub fn write_test_ugoira(path: &Path, frame_count: usize) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    let frames_json: Vec<String> = (0..frame_count)
        .map(|i| format!(r#"{{"file":"{i:02}.png","delay":50}}"#))
        .collect();
    let anim_json = format!(r#"{{"frames":[{}]}}"#, frames_json.join(","));
    zip.start_file("animation.json", stored).unwrap();
    zip.write_all(anim_json.as_bytes()).unwrap();

    for i in 0..frame_count {
        let color = [((i * 80) % 255) as u8, 100, 200u8.saturating_sub((i * 50) as u8), 255];
        zip.start_file(format!("{i:02}.png"), stored).unwrap();
        zip.write_all(&encode_solid_png(40, 60, color)).unwrap();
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
