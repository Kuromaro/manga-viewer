use super::*;
use std::io::Write;
use tempfile::NamedTempFile;
use ::zip::write::{SimpleFileOptions, ZipWriter};
use ::zip::CompressionMethod;
use lopdf::dictionary;

fn create_test_zip() -> NamedTempFile {
    let temp_file = NamedTempFile::new().unwrap();
    let file = File::create(temp_file.path()).unwrap();
    let mut zip_writer = ZipWriter::new(file);

    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated);

    let img = DynamicImage::new_rgb8(10, 10);
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .unwrap();

    zip_writer.start_file("page01.png", options).unwrap();
    zip_writer.write_all(&png_bytes).unwrap();

    zip_writer.start_file("page02.png", options).unwrap();
    zip_writer.write_all(&png_bytes).unwrap();

    zip_writer.start_file("__MACOSX/._page01.png", options).unwrap();
    zip_writer.write_all(b"dummy").unwrap();

    zip_writer.start_file("readme.txt", options).unwrap();
    zip_writer.write_all(b"test").unwrap();

    zip_writer.finish().unwrap();
    temp_file
}

fn create_stored_zip_with_entries(entries: &[(&str, &[u8])]) -> NamedTempFile {
    let temp_file = NamedTempFile::new().unwrap();
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut zip = ZipWriter::new(File::create(temp_file.path()).unwrap());
    for &(name, data) in entries {
        zip.start_file(name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    temp_file
}

fn save_single_image_pdf(path: &Path, img_stream: lopdf::Stream) {
    let mut doc = lopdf::Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let img_id = doc.add_object(img_stream);
    let page_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => lopdf::dictionary! {
            "XObject" => lopdf::dictionary! { "Im0" => img_id },
        },
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });
    doc.set_object(
        pages_id,
        lopdf::dictionary! {
            "Type" => "Pages",
            "Count" => 1i64,
            "Kids" => vec![page_id.into()],
        },
    );
    let catalog_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(path).unwrap();
}

#[test]
fn test_open_manga_archive() {
    let temp_zip = create_test_zip().into_temp_path();
    let archive = MangaArchive::open(&temp_zip).unwrap();

    assert_eq!(archive.page_count(), 2);
    assert_eq!(archive.entries()[0].name, "page01.png");
    assert_eq!(archive.entries()[1].name, "page02.png");

    let page0 = archive.extract_page_bytes(0).unwrap();
    let decoded_page0 = image::load_from_memory(&page0).unwrap();
    assert_eq!(decoded_page0.width(), 10);
    assert_eq!(decoded_page0.height(), 10);

    let dim = archive.get_image_dimension(0).unwrap();
    assert_eq!(dim.width, 10);
    assert_eq!(dim.height, 10);
    assert!(!dim.is_landscape());

    let thumb = archive.generate_thumbnail(5, 5).unwrap();
    assert!(thumb.len() > 3);
    assert_eq!(&thumb[0..3], &[0xFF, 0xD8, 0xFF]);
    let decoded_thumb = image::load_from_memory(&thumb).unwrap();
    assert_eq!(decoded_thumb.width(), 5);
    assert_eq!(decoded_thumb.height(), 5);
}

#[test]
fn test_is_valid_image_entry() {
    assert!(is_valid_image_entry("001.jpg"));
    assert!(is_valid_image_entry("folder/002.PNG"));
    assert!(is_valid_image_entry("sub/image.webp"));
    assert!(is_valid_image_entry("animation.webm"));
    assert!(is_valid_image_entry("video.mp4"));
    assert!(is_valid_image_entry("clip.M4V"));
    assert!(is_video_entry("animation.webm"));
    assert!(is_video_entry("sub/video.mp4"));
    assert!(is_video_entry("clip.m4v"));
    assert!(!is_video_entry("001.jpg"));
    assert!(!is_video_entry("video.mkv"));
    assert!(!is_valid_static_image_entry("animation.webm"));
    assert!(!is_valid_static_image_entry("video.mp4"));
    assert!(!is_valid_static_image_entry("clip.m4v"));
    assert!(is_valid_static_image_entry("sub/image.webp"));
    assert!(!is_valid_image_entry("__MACOSX/001.jpg"));
    assert!(!is_valid_image_entry("._001.jpg"));
    assert!(!is_valid_image_entry("folder/._001.jpg"));
    assert!(!is_video_entry("__MACOSX/video.mp4"));
    assert!(!is_video_entry("._video.webm"));
    assert!(!is_valid_image_entry("info.txt"));
}

#[test]
fn test_extract_first_image_fast_and_generate_fast_thumbnail() {
    let temp_file = NamedTempFile::new().unwrap();
    let file = File::create(temp_file.path()).unwrap();
    let mut zip_writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    zip_writer.start_file("00_readme.txt", options).unwrap();
    zip_writer.write_all(b"Hello manga").unwrap();

    zip_writer.start_file("._dummy.jpg", options).unwrap();
    zip_writer.write_all(b"dummy").unwrap();

    let img = DynamicImage::new_rgb8(16, 16);
    let mut jpeg_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut jpeg_bytes), ImageFormat::Jpeg).unwrap();

    zip_writer.start_file("01_cover.jpg", options).unwrap();
    zip_writer.write_all(&jpeg_bytes).unwrap();

    zip_writer.start_file("02_page.jpg", options).unwrap();
    zip_writer.write_all(&jpeg_bytes).unwrap();

    zip_writer.finish().unwrap();

    let extracted = MangaArchive::extract_first_image_fast(temp_file.path()).unwrap();
    assert_eq!(extracted, jpeg_bytes);

    let thumb = MangaArchive::generate_fast_thumbnail(temp_file.path(), 240, 340).unwrap();
    assert_eq!(thumb, jpeg_bytes);

    let resized_thumb = MangaArchive::generate_fast_thumbnail(temp_file.path(), 8, 8).unwrap();
    assert_eq!(&resized_thumb[0..3], &[0xFF, 0xD8, 0xFF]);
    let decoded = image::load_from_memory(&resized_thumb).unwrap();
    assert_eq!(decoded.dimensions(), (8, 8));

    let rgba_img = DynamicImage::new_rgba8(32, 32);
    let mut rgba_png_bytes = Vec::new();
    rgba_img
        .write_to(&mut Cursor::new(&mut rgba_png_bytes), ImageFormat::Png)
        .unwrap();
    let rgba_thumb = MangaArchive::encode_raw_bytes_to_jpeg(rgba_png_bytes, 16, 16).unwrap();
    assert_eq!(&rgba_thumb[0..3], &[0xFF, 0xD8, 0xFF]);
    let rgba_decoded = image::load_from_memory(&rgba_thumb).unwrap();
    assert_eq!(rgba_decoded.dimensions(), (16, 16));
}

#[test]
fn test_thumbnail_resizes_by_height_preserving_aspect_ratio() {
    // 横長 PNG（1200x680）を 240x340 指定で生成すると、縦340基準で 600x340 になる
    let landscape_img = DynamicImage::new_rgb8(1200, 680);
    let mut landscape_png = Vec::new();
    landscape_img
        .write_to(&mut Cursor::new(&mut landscape_png), ImageFormat::Png)
        .unwrap();
    let landscape_thumb = MangaArchive::encode_raw_bytes_to_jpeg(landscape_png, 240, 340).unwrap();
    let landscape_decoded = image::load_from_memory(&landscape_thumb).unwrap();
    assert_eq!(landscape_decoded.dimensions(), (600, 340));

    // 縦長 PNG（680x1360）を 240x340 指定で生成すると、縦340基準で 170x340 になる
    let portrait_img = DynamicImage::new_rgb8(680, 1360);
    let mut portrait_png = Vec::new();
    portrait_img
        .write_to(&mut Cursor::new(&mut portrait_png), ImageFormat::Png)
        .unwrap();
    let portrait_thumb = MangaArchive::encode_raw_bytes_to_jpeg(portrait_png, 240, 340).unwrap();
    let portrait_decoded = image::load_from_memory(&portrait_thumb).unwrap();
    assert_eq!(portrait_decoded.dimensions(), (170, 340));

    // 縦が max_height 以下の横長 JPEG（300x200）は幅が 240 を超えても再エンコードせずパススルーする
    let small_landscape_img = DynamicImage::new_rgb8(300, 200);
    let mut small_landscape_jpeg = Vec::new();
    small_landscape_img
        .write_to(&mut Cursor::new(&mut small_landscape_jpeg), ImageFormat::Jpeg)
        .unwrap();
    let passthrough_thumb =
        MangaArchive::encode_raw_bytes_to_jpeg(small_landscape_jpeg.clone(), 240, 340).unwrap();
    assert_eq!(passthrough_thumb, small_landscape_jpeg);
}

#[test]
fn test_open_ugoira_archive() {
    let temp_file = NamedTempFile::new().unwrap();
    let file = File::create(temp_file.path()).unwrap();
    let mut zip_writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let img = DynamicImage::new_rgb8(10, 10);
    let mut jpg_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut jpg_bytes), ImageFormat::Jpeg).unwrap();

    zip_writer.start_file("000000.jpg", options).unwrap();
    zip_writer.write_all(&jpg_bytes).unwrap();

    zip_writer.start_file("000001.jpg", options).unwrap();
    zip_writer.write_all(&jpg_bytes).unwrap();

    let json_content = r#"{
        "frames": [
            { "file": "000000.jpg", "delay": 80 },
            { "file": "000001.jpg", "delay": 120 }
        ]
    }"#;
    zip_writer.start_file("animation.json", options).unwrap();
    zip_writer.write_all(json_content.as_bytes()).unwrap();

    zip_writer.finish().unwrap();
    let temp_path = temp_file.into_temp_path();

    let archive = MangaArchive::open(&temp_path).unwrap();
    assert_eq!(archive.page_count(), 2);

    let ugoira = archive.ugoira_metadata().expect("うごイラメタデータが存在すること");
    assert_eq!(ugoira.frames.len(), 2);
    assert_eq!(ugoira.frames[0].file, "000000.jpg");
    assert_eq!(ugoira.frames[0].delay, 80);
    assert_eq!(ugoira.frames[0].page_index, 0);

    assert_eq!(ugoira.frames[1].file, "000001.jpg");
    assert_eq!(ugoira.frames[1].delay, 120);
    assert_eq!(ugoira.frames[1].page_index, 1);

    let frames_bytes = archive.extract_ugoira_frames_bytes().unwrap();
    assert_eq!(frames_bytes.len(), 2);
    assert_eq!(frames_bytes[0], jpg_bytes);
    assert_eq!(frames_bytes[1], jpg_bytes);
}

#[test]
fn test_open_empty_zero_byte_zip_returns_no_valid_images() {
    let temp_path = NamedTempFile::new().unwrap().into_temp_path();
    let err = MangaArchive::open(&temp_path).err().unwrap();
    assert!(matches!(err, CoreError::NoValidImages(_)));
}

fn create_deflated_zero_zip(size_mb: usize) -> tempfile::TempPath {
    let temp_file = NamedTempFile::new().unwrap();
    let file = File::create(temp_file.path()).unwrap();
    let mut zip_writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    zip_writer.start_file("001.png", options).unwrap();
    let zeroes = vec![0u8; 1024 * 1024];
    for _ in 0..size_mb {
        zip_writer.write_all(&zeroes).unwrap();
    }
    zip_writer.finish().unwrap();
    temp_file.into_temp_path()
}

#[test]
fn test_zip_bomb_detection_blocks_oversized_entry() {
    // 本番上限 MAX_ENTRY_UNCOMPRESSED_SIZE (200MB) の直上 (201MB) を実 ZIP 経路で検証
    let temp_path = create_deflated_zero_zip(201);

    let archive = MangaArchive::open(&temp_path).unwrap();
    assert_eq!(archive.page_count(), 1);
    let err = archive.extract_page_bytes(0).err().unwrap();
    assert!(matches!(err, CoreError::ZipBombDetected { max_size, .. } if max_size == MAX_ENTRY_UNCOMPRESSED_SIZE));

    let fast_err = MangaArchive::extract_first_image_fast(&temp_path).err().unwrap();
    assert!(matches!(fast_err, CoreError::ZipBombDetected { max_size, .. } if max_size == MAX_ENTRY_UNCOMPRESSED_SIZE));

    let inspect_err = MangaArchive::inspect_and_generate_fast_thumbnail(&temp_path, 240, 340).err().unwrap();
    assert!(matches!(inspect_err, CoreError::ZipBombDetected { max_size, .. } if max_size == MAX_ENTRY_UNCOMPRESSED_SIZE));
}

#[test]
fn test_large_entry_100mb_within_limit_is_allowed() {
    // ピークメモリを抑えつつ、本番上限 (200MB) 未満の 100MB エントリ展開を実 ZIP 経路で検証
    const SIZE_BYTES: usize = 100 * 1024 * 1024;
    assert!(SIZE_BYTES as u64 <= MAX_ENTRY_UNCOMPRESSED_SIZE);

    let temp_path = create_deflated_zero_zip(100);
    let archive = MangaArchive::open(&temp_path).unwrap();
    assert_eq!(archive.page_count(), 1);

    let extracted = archive.extract_page_bytes(0).unwrap();
    assert_eq!(extracted.len(), SIZE_BYTES);
    drop(extracted);

    let first = MangaArchive::extract_first_image_fast(&temp_path).unwrap();
    assert_eq!(first.len(), SIZE_BYTES);
}

#[test]
fn test_supported_format_detection() {
    assert_eq!(SupportedFormat::from_extension("zip"), Some(SupportedFormat::Zip));
    assert_eq!(SupportedFormat::from_extension(".ZIP"), Some(SupportedFormat::Zip));
    assert_eq!(SupportedFormat::from_extension("cbz"), Some(SupportedFormat::Cbz));
    assert_eq!(SupportedFormat::from_extension(".CBZ"), Some(SupportedFormat::Cbz));
    assert_eq!(SupportedFormat::from_extension("epub"), Some(SupportedFormat::Epub));
    assert_eq!(SupportedFormat::from_extension(".EPUB"), Some(SupportedFormat::Epub));
    assert_eq!(SupportedFormat::from_extension("pdf"), Some(SupportedFormat::Pdf));
    assert_eq!(SupportedFormat::from_extension(".PDF"), Some(SupportedFormat::Pdf));
    assert_eq!(SupportedFormat::from_extension("mp4"), Some(SupportedFormat::Mp4));
    assert_eq!(SupportedFormat::from_extension(".MP4"), Some(SupportedFormat::Mp4));
    assert_eq!(SupportedFormat::from_extension("m4v"), Some(SupportedFormat::M4v));
    assert_eq!(SupportedFormat::from_extension(".M4V"), Some(SupportedFormat::M4v));
    assert_eq!(SupportedFormat::from_extension("webm"), Some(SupportedFormat::Webm));
    assert_eq!(SupportedFormat::from_extension("txt"), None);

    assert!(SupportedFormat::is_supported_path("C:/Manga/book.zip"));
    assert!(SupportedFormat::is_supported_path("C:/Manga/book.CBZ"));
    assert!(SupportedFormat::is_supported_path("C:/Manga/book.epub"));
    assert!(SupportedFormat::is_supported_path("C:/Manga/book.pdf"));
    assert!(SupportedFormat::is_supported_path("C:/Manga/book.PDF"));
    assert!(SupportedFormat::is_supported_path("C:/Manga/video.mp4"));
    assert!(SupportedFormat::is_supported_path("C:/Manga/video.M4V"));
    assert!(SupportedFormat::is_supported_path("C:/Manga/video.webm"));
    assert!(!SupportedFormat::is_supported_path("C:/Manga/book.txt"));
}

#[test]
fn test_open_cbz_and_epub_spine_order() {
    let temp_dir = tempfile::tempdir().unwrap();

    let cbz_path = temp_dir.path().join("comic.cbz");
    {
        let file = File::create(&cbz_path).unwrap();
        let mut zip_writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let img = DynamicImage::new_rgb8(12, 16);
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png).unwrap();
        zip_writer.start_file("002.png", options).unwrap();
        zip_writer.write_all(&png_bytes).unwrap();
        zip_writer.start_file("001.png", options).unwrap();
        zip_writer.write_all(&png_bytes).unwrap();
        zip_writer.finish().unwrap();
    }
    let cbz_archive = MangaArchive::open(&cbz_path).unwrap();
    assert_eq!(cbz_archive.page_count(), 2);
    assert_eq!(cbz_archive.entries()[0].name, "001.png");
    assert_eq!(cbz_archive.entries()[1].name, "002.png");

    let epub_path = temp_dir.path().join("manga.epub");
    let mut cover_jpg = Vec::new();
    DynamicImage::new_rgb8(20, 30)
        .write_to(&mut Cursor::new(&mut cover_jpg), ImageFormat::Jpeg)
        .unwrap();
    let mut page1_jpg = Vec::new();
    DynamicImage::new_rgb8(16, 24)
        .write_to(&mut Cursor::new(&mut page1_jpg), ImageFormat::Jpeg)
        .unwrap();
    let mut page2_jpg = Vec::new();
    DynamicImage::new_rgb8(18, 24)
        .write_to(&mut Cursor::new(&mut page2_jpg), ImageFormat::Jpeg)
        .unwrap();

    {
        let file = File::create(&epub_path).unwrap();
        let mut zip_writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip_writer.start_file("META-INF/container.xml", options).unwrap();
        zip_writer.write_all(
            br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
<rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
        )
        .unwrap();

        zip_writer.start_file("OEBPS/package.opf", options).unwrap();
        zip_writer.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <manifest>
<item id="cover-xhtml" href="xhtml/cover.xhtml" media-type="application/xhtml+xml"/>
<item id="p1-xhtml" href="xhtml/p1.xhtml" media-type="application/xhtml+xml"/>
<item id="p2-xhtml" href="xhtml/p2.xhtml" media-type="application/xhtml+xml"/>
<item id="img-cover" href="images/z_cover.jpg" media-type="image/jpeg" properties="cover-image"/>
<item id="img-p1" href="images/b_page1.jpg" media-type="image/jpeg"/>
<item id="img-p2" href="images/a_page2.jpg" media-type="image/jpeg"/>
<item id="img-unused" href="images/000_unused_logo.jpg" media-type="image/jpeg"/>
  </manifest>
  <spine page-progression-direction="rtl">
<itemref idref="cover-xhtml"/>
<itemref idref="p1-xhtml"/>
<itemref idref="p2-xhtml"/>
  </spine>
</package>"#,
        )
        .unwrap();

        zip_writer.start_file("OEBPS/xhtml/cover.xhtml", options).unwrap();
        zip_writer.write_all(br#"<html><body><svg><image xlink:href="../images/z_cover.jpg"/></svg></body></html>"#)
            .unwrap();

        zip_writer.start_file("OEBPS/xhtml/p1.xhtml", options).unwrap();
        zip_writer.write_all(br#"<html><body><img src="../images/b_page1.jpg"/></body></html>"#)
            .unwrap();

        zip_writer.start_file("OEBPS/xhtml/p2.xhtml", options).unwrap();
        zip_writer.write_all(br#"<html><body><img src="../images/a_page2.jpg"/></body></html>"#)
            .unwrap();

        zip_writer.start_file("OEBPS/images/000_unused_logo.jpg", options).unwrap();
        zip_writer.write_all(b"unused").unwrap();
        zip_writer.start_file("OEBPS/images/z_cover.jpg", options).unwrap();
        zip_writer.write_all(&cover_jpg).unwrap();
        zip_writer.start_file("OEBPS/images/b_page1.jpg", options).unwrap();
        zip_writer.write_all(&page1_jpg).unwrap();
        zip_writer.start_file("OEBPS/images/a_page2.jpg", options).unwrap();
        zip_writer.write_all(&page2_jpg).unwrap();

        zip_writer.finish().unwrap();
    }

    let epub_archive = MangaArchive::open(&epub_path).unwrap();
    assert_eq!(epub_archive.page_count(), 3);
    assert_eq!(epub_archive.entries()[0].name, "OEBPS/images/z_cover.jpg");
    assert_eq!(epub_archive.entries()[1].name, "OEBPS/images/b_page1.jpg");
    assert_eq!(epub_archive.entries()[2].name, "OEBPS/images/a_page2.jpg");
}

#[test]
fn test_open_pdf_and_extract_images_method_a() {
    let temp_dir = tempfile::tempdir().unwrap();
    let pdf_path = temp_dir.path().join("sample_method_a.pdf");

    let mut doc = lopdf::Document::with_version("1.7");
    let pages_id = doc.new_object_id();

    let mut page_ids = Vec::new();
    for page_num in 1..=2 {
        let img = DynamicImage::new_rgb8(10 * page_num as u32, 20);
        let mut jpeg_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut jpeg_bytes), ImageFormat::Jpeg).unwrap();

        let img_dict = lopdf::dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => (10 * page_num) as i64,
            "Height" => 20i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8i64,
            "Filter" => "DCTDecode",
        };
        let stream = lopdf::Stream::new(img_dict, jpeg_bytes);
        let img_id = doc.add_object(stream);

        let res_dict = lopdf::dictionary! {
            "XObject" => lopdf::dictionary! {
                "Im0" => img_id,
            },
        };

        let page_dict = lopdf::dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => res_dict,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 200.into()],
        };
        let page_id = doc.add_object(page_dict);
        page_ids.push(page_id);
    }

    let pages_dict = lopdf::dictionary! {
        "Type" => "Pages",
        "Count" => 2i64,
        "Kids" => page_ids.iter().map(|id| (*id).into()).collect::<Vec<_>>(),
    };
    doc.set_object(pages_id, pages_dict);

    let catalog_dict = lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    };
    let catalog_id = doc.add_object(catalog_dict);
    doc.trailer.set("Root", catalog_id);

    doc.save(&pdf_path).unwrap();

    let archive = MangaArchive::open(&pdf_path).unwrap();
    assert_eq!(archive.page_count(), 2);
    assert_eq!(archive.entries()[0].name, "page_0001.jpg");
    assert_eq!(archive.entries()[1].name, "page_0002.jpg");

    let p1 = archive.extract_page_bytes(0).unwrap();
    assert!(p1.starts_with(&[0xFF, 0xD8, 0xFF]));

    let dims = archive.get_dimensions_batch(&[0, 1]).unwrap();
    assert_eq!(dims.len(), 2);
    assert_eq!(dims[0], (0, ImageDimension::new(10, 20)));
    assert_eq!(dims[1], (1, ImageDimension::new(20, 20)));
}

#[test]
fn test_epub_fast_inspect_early_exit() {
    let temp_dir = tempfile::tempdir().unwrap();
    let epub_path = temp_dir.path().join("early_exit.epub");

    let mut cover_jpg = Vec::new();
    DynamicImage::new_rgb8(15, 25)
        .write_to(&mut Cursor::new(&mut cover_jpg), ImageFormat::Jpeg)
        .unwrap();

    {
        let file = File::create(&epub_path).unwrap();
        let mut zip_writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip_writer.start_file("META-INF/container.xml", options).unwrap();
        zip_writer.write_all(
            br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
<rootfile full-path="OEBPS/content.opf"/>
  </rootfiles>
</container>"#,
        )
        .unwrap();

        zip_writer.start_file("OEBPS/content.opf", options).unwrap();
        zip_writer.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <manifest>
<item id="c" href="cover.xhtml" media-type="application/xhtml+xml"/>
<item id="i" href="cover.jpg" media-type="image/jpeg"/>
  </manifest>
  <spine>
<itemref idref="c"/>
  </spine>
</package>"#,
        )
        .unwrap();

        zip_writer.start_file("OEBPS/cover.xhtml", options).unwrap();
        zip_writer.write_all(br#"<html><body><img src="cover.jpg"/></body></html>"#)
            .unwrap();

        zip_writer.start_file("OEBPS/cover.jpg", options).unwrap();
        zip_writer.write_all(&cover_jpg).unwrap();

        zip_writer.finish().unwrap();
    }

    let first = MangaArchive::extract_first_image_fast(&epub_path).unwrap();
    assert_eq!(first, cover_jpg);

    let inspect = MangaArchive::inspect_and_generate_fast_thumbnail(&epub_path, 240, 340).unwrap();
    assert_eq!(inspect.page_count, 1);
    assert_eq!(inspect.media_type, MediaType::Image);
}

#[test]
fn test_xml_attr_extraction_and_entity_unescape() {
    assert_eq!(
        epub::unescape_xml_entities("Title &amp; Subtitle &lt;1&gt; &quot;Quote&quot; &#x30A2;&#12452;"),
        "Title & Subtitle <1> \"Quote\" アイ"
    );
    let tag = r#"<item id="cover-xhtml" href="xhtml/cover.xhtml?v=1#frag" media-type="application/xhtml+xml"/>"#;
    assert_eq!(epub::extract_xml_attr(tag, "id").as_deref(), Some("cover-xhtml"));
    assert_eq!(epub::extract_xml_attr(tag, "href").as_deref(), Some("xhtml/cover.xhtml?v=1#frag"));
}

#[test]
fn test_pdf_1bit_monochrome_and_decode_inversion() {
    let temp_dir = tempfile::tempdir().unwrap();
    let pdf_path = temp_dir.path().join("mono.pdf");

    let raw_bits = vec![0b10000000];
    let img_dict = lopdf::dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => 2i64,
        "Height" => 1i64,
        "BitsPerComponent" => 1i64,
        "ColorSpace" => "DeviceGray",
        "Decode" => vec![1.into(), 0.into()],
    };
    save_single_image_pdf(&pdf_path, lopdf::Stream::new(img_dict, raw_bits));

    let archive = MangaArchive::open(&pdf_path).unwrap();
    assert_eq!(archive.page_count(), 1);
    let bytes = archive.extract_page_bytes(0).unwrap();
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
    // raw_bits = 0b10000000 (1, 0) + Decode [1, 0] なので左画素が黒(0)、右画素が白(255)に反転されること
    let decoded = image::load_from_memory(&bytes).unwrap().into_rgb8();
    assert_eq!(decoded.dimensions(), (2, 1));
    assert_eq!(decoded.get_pixel(0, 0).0, [0, 0, 0]);
    assert_eq!(decoded.get_pixel(1, 0).0, [255, 255, 255]);
}

#[test]
fn test_pdf_device_cmyk_image_decode() {
    let temp_dir = tempfile::tempdir().unwrap();
    let pdf_path = temp_dir.path().join("complex.pdf");

    let cmyk_pixels = vec![255, 0, 0, 0];
    let img_dict = lopdf::dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => 1i64,
        "Height" => 1i64,
        "ColorSpace" => "DeviceCMYK",
        "BitsPerComponent" => 8i64,
    };
    save_single_image_pdf(&pdf_path, lopdf::Stream::new(img_dict, cmyk_pixels));

    let archive = MangaArchive::open(&pdf_path).unwrap();
    assert_eq!(archive.page_count(), 1);
    let bytes = archive.extract_page_bytes(0).unwrap();
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
    let decoded = image::load_from_memory(&bytes).unwrap().into_rgb8();
    assert_eq!(decoded.dimensions(), (1, 1));
    assert_eq!(decoded.get_pixel(0, 0).0, [0, 255, 255]);
}

#[test]
fn test_open_encrypted_pdf_rejected() {
    let temp_dir = tempfile::tempdir().unwrap();
    let pdf_path = temp_dir.path().join("encrypted.pdf");

    let mut doc = lopdf::Document::with_version("1.7");
    doc.trailer.set("Encrypt", lopdf::dictionary! {});
    doc.save(&pdf_path).unwrap();

    let err = MangaArchive::open(&pdf_path).err().unwrap();
    assert!(matches!(err, CoreError::EncryptedPdf(_)));
}

#[test]
fn test_open_unsupported_format_rejected() {
    let temp_dir = tempfile::tempdir().unwrap();
    let txt_path = temp_dir.path().join("readme.txt");
    std::fs::write(&txt_path, b"test").unwrap();
    let err = MangaArchive::open(&txt_path).err().unwrap();
    assert!(matches!(err, CoreError::UnsupportedFormat(_)));
}

#[test]
fn test_pdf_rotate_dimensions_and_image_orientation() {
    let temp_dir = tempfile::tempdir().unwrap();
    let pdf_path = temp_dir.path().join("rotated.pdf");

    let mut doc = lopdf::Document::with_version("1.7");
    let pages_id = doc.new_object_id();

    let img = DynamicImage::new_rgb8(10, 20);
    let mut jpeg_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut jpeg_bytes), ImageFormat::Jpeg)
        .unwrap();

    let img_id_1 = doc.add_object(lopdf::Stream::new(
        lopdf::dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 10i64,
            "Height" => 20i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8i64,
            "Filter" => "DCTDecode",
        },
        jpeg_bytes.clone(),
    ));
    let page1_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Rotate" => 90i64,
        "Resources" => lopdf::dictionary! {
            "XObject" => lopdf::dictionary! { "Im0" => img_id_1 },
        },
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 200.into()],
    });

    let img_id_2 = doc.add_object(lopdf::Stream::new(
        lopdf::dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 10i64,
            "Height" => 20i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8i64,
            "Filter" => "DCTDecode",
        },
        jpeg_bytes,
    ));
    let page2_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => lopdf::dictionary! {
            "XObject" => lopdf::dictionary! { "Im0" => img_id_2 },
        },
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 200.into()],
    });

    // 親ノードに Rotate 270 を設定し、page2 が継承することを検証
    doc.set_object(
        pages_id,
        lopdf::dictionary! {
            "Type" => "Pages",
            "Count" => 2i64,
            "Rotate" => 270i64,
            "Kids" => vec![page1_id.into(), page2_id.into()],
        },
    );
    let catalog_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(&pdf_path).unwrap();

    let archive = MangaArchive::open(&pdf_path).unwrap();
    let dims = archive.get_dimensions_batch(&[0, 1]).unwrap();
    assert_eq!(dims[0], (0, ImageDimension::new(20, 10)));
    assert_eq!(dims[1], (1, ImageDimension::new(20, 10)));

    let p1_bytes = archive.extract_page_bytes(0).unwrap();
    let p1_img = image::load_from_memory(&p1_bytes).unwrap();
    assert_eq!(p1_img.dimensions(), (20, 10));

    let p2_bytes = archive.extract_page_bytes(1).unwrap();
    let p2_img = image::load_from_memory(&p2_bytes).unwrap();
    assert_eq!(p2_img.dimensions(), (20, 10));
}

#[test]
fn test_pdf_indexed_color_and_4bit_grayscale() {
    let temp_dir = tempfile::tempdir().unwrap();
    let pdf_path = temp_dir.path().join("indexed_and_4bit.pdf");

    let mut doc = lopdf::Document::with_version("1.7");
    let pages_id = doc.new_object_id();

    // ページ1: Indexed 4bit (2x1, pixel0=idx 0 (赤), pixel1=idx 1 (青))
    let palette_bytes = vec![255u8, 0, 0, 0, 0, 255];
    let indexed_cs = lopdf::Object::Array(vec![
        "Indexed".into(),
        "DeviceRGB".into(),
        1i64.into(),
        lopdf::Object::String(palette_bytes, lopdf::StringFormat::Literal),
    ]);
    let img1_id = doc.add_object(lopdf::Stream::new(
        lopdf::dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 2i64,
            "Height" => 1i64,
            "ColorSpace" => indexed_cs,
            "BitsPerComponent" => 4i64,
        },
        vec![0x01u8],
    ));
    let page1_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => lopdf::dictionary! {
            "XObject" => lopdf::dictionary! { "Im0" => img1_id },
        },
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });

    // ページ2: 4bit Grayscale (2x1, pixel0=0, pixel1=15 -> 255)
    let img2_id = doc.add_object(lopdf::Stream::new(
        lopdf::dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 2i64,
            "Height" => 1i64,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 4i64,
        },
        vec![0x0Fu8],
    ));
    let page2_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => lopdf::dictionary! {
            "XObject" => lopdf::dictionary! { "Im0" => img2_id },
        },
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });

    doc.set_object(
        pages_id,
        lopdf::dictionary! {
            "Type" => "Pages",
            "Count" => 2i64,
            "Kids" => vec![page1_id.into(), page2_id.into()],
        },
    );
    let catalog_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(&pdf_path).unwrap();

    let archive = MangaArchive::open(&pdf_path).unwrap();
    assert_eq!(archive.page_count(), 2);

    let p1_img = image::load_from_memory(&archive.extract_page_bytes(0).unwrap())
        .unwrap()
        .into_rgb8();
    assert_eq!(p1_img.get_pixel(0, 0).0, [255, 0, 0]);
    assert_eq!(p1_img.get_pixel(1, 0).0, [0, 0, 255]);

    let p2_img = image::load_from_memory(&archive.extract_page_bytes(1).unwrap())
        .unwrap()
        .into_luma8();
    assert_eq!(p2_img.get_pixel(0, 0).0, [0]);
    assert_eq!(p2_img.get_pixel(1, 0).0, [255]);
}

#[test]
fn test_pdf_smask_alpha_composition() {
    let temp_dir = tempfile::tempdir().unwrap();
    let pdf_path = temp_dir.path().join("smask.pdf");

    let mut doc = lopdf::Document::with_version("1.7");
    let pages_id = doc.new_object_id();

    let smask_id = doc.add_object(lopdf::Stream::new(
        lopdf::dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 2i64,
            "Height" => 1i64,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8i64,
        },
        vec![0u8, 128u8],
    ));

    let img_id = doc.add_object(lopdf::Stream::new(
        lopdf::dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 2i64,
            "Height" => 1i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8i64,
            "SMask" => smask_id,
        },
        vec![255u8, 10, 20, 30, 40, 255],
    ));

    let page_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => lopdf::dictionary! {
            "XObject" => lopdf::dictionary! { "Im0" => img_id },
        },
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });
    doc.set_object(
        pages_id,
        lopdf::dictionary! {
            "Type" => "Pages",
            "Count" => 1i64,
            "Kids" => vec![page_id.into()],
        },
    );
    let catalog_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(&pdf_path).unwrap();

    let archive = MangaArchive::open(&pdf_path).unwrap();
    let rgba = image::load_from_memory(&archive.extract_page_bytes(0).unwrap())
        .unwrap()
        .into_rgba8();
    assert_eq!(rgba.get_pixel(0, 0).0, [255, 10, 20, 0]);
    assert_eq!(rgba.get_pixel(1, 0).0, [30, 40, 255, 128]);
}

#[test]
fn test_pdf_owner_restricted_and_user_password_encryption() {
    use lopdf::encryption::{EncryptionState, EncryptionVersion, Permissions};

    let temp_dir = tempfile::tempdir().unwrap();
    let make_sample_doc = || {
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let img = DynamicImage::new_rgb8(8, 12);
        let mut jpeg_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut jpeg_bytes), ImageFormat::Jpeg)
            .unwrap();
        let img_id = doc.add_object(lopdf::Stream::new(
            lopdf::dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 8i64,
                "Height" => 12i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8i64,
                "Filter" => "DCTDecode",
            },
            jpeg_bytes,
        ));
        let page_id = doc.add_object(lopdf::dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => lopdf::dictionary! {
                "XObject" => lopdf::dictionary! { "Im0" => img_id },
            },
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        });
        doc.set_object(
            pages_id,
            lopdf::dictionary! {
                "Type" => "Pages",
                "Count" => 1i64,
                "Kids" => vec![page_id.into()],
            },
        );
        let catalog_id = doc.add_object(lopdf::dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        doc.trailer.set(
            "ID",
            vec![
                lopdf::Object::String(b"0123456789abcdef".to_vec(), lopdf::StringFormat::Literal),
                lopdf::Object::String(b"0123456789abcdef".to_vec(), lopdf::StringFormat::Literal),
            ],
        );
        doc
    };

    // 1. オーナーパスワードのみ（空ユーザーパスワード）で保護されたPDFは自動復号して開けること
    let owner_only_path = temp_dir.path().join("owner_only.pdf");
    let mut owner_doc = make_sample_doc();
    let owner_state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &owner_doc,
        owner_password: "owner_secret",
        user_password: "",
        key_length: 128,
        permissions: Permissions::PRINTABLE,
    })
    .unwrap();
    owner_doc.encrypt(&owner_state).unwrap();
    owner_doc.save(&owner_only_path).unwrap();

    let archive = MangaArchive::open(&owner_only_path).unwrap();
    assert_eq!(archive.page_count(), 1);
    let bytes = archive.extract_page_bytes(0).unwrap();
    assert!(bytes.starts_with(&[0xFF, 0xD8, 0xFF]));

    // 2. ユーザーパスワード付きPDFは CoreError::EncryptedPdf として拒否されること
    let user_locked_path = temp_dir.path().join("user_locked.pdf");
    let mut locked_doc = make_sample_doc();
    let locked_state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &locked_doc,
        owner_password: "owner_secret",
        user_password: "user_secret",
        key_length: 128,
        permissions: Permissions::PRINTABLE,
    })
    .unwrap();
    locked_doc.encrypt(&locked_state).unwrap();
    locked_doc.save(&user_locked_path).unwrap();

    let err = MangaArchive::open(&user_locked_path).err().unwrap();
    assert!(matches!(err, CoreError::EncryptedPdf(_)));
}

#[test]
fn test_get_dimensions_batch_with_cancel() {
    let temp_zip = create_test_zip().into_temp_path();
    let archive = MangaArchive::open(&temp_zip).unwrap();

    let token = AtomicBool::new(true);
    let res = archive.get_dimensions_batch_with_cancel(&[0, 1], Some(&token)).unwrap();
    assert!(res.is_empty());
}

#[test]
fn test_media_type_detection() {
    let mut dummy_jpg = Vec::new();
    DynamicImage::new_rgb8(10, 10)
        .write_to(&mut Cursor::new(&mut dummy_jpg), ImageFormat::Jpeg)
        .unwrap();

    // 1. うごイラ => Ugoira (2)
    {
        let temp_file = create_stored_zip_with_entries(&[
            ("animation.json", br#"{"frames":[{"file":"00.jpg","delay":100}]}"#),
            ("00.jpg", &dummy_jpg),
        ]);
        let res = MangaArchive::inspect_and_generate_fast_thumbnail(temp_file.path(), 240, 340).unwrap();
        assert_eq!(res.media_type, MediaType::Ugoira);
        assert_eq!(res.page_count, 1);
    }

    // 2. 単一動画 (WebM / MP4 / M4V) => Video (1)
    for (file_name, payload) in [
        ("movie.webm", b"fake webm".as_slice()),
        ("clip.mp4", b"fake mp4".as_slice()),
        ("clip.m4v", b"fake m4v".as_slice()),
    ] {
        let temp_file = create_stored_zip_with_entries(&[(file_name, payload)]);
        let res = MangaArchive::inspect_and_generate_fast_thumbnail(temp_file.path(), 240, 340).unwrap();
        assert_eq!(res.media_type, MediaType::Video);
        assert_eq!(res.page_count, 1);
        let first_video = MangaArchive::extract_first_video_fast(temp_file.path()).unwrap();
        assert_eq!(first_video.as_deref(), Some(payload));
    }

    // 3. 複数 WebM/MP4 => Image (0), page_count = 2
    {
        let temp_file = create_stored_zip_with_entries(&[
            ("movie1.webm", b"fake webm 1"),
            ("movie2.mp4", b"fake mp4 2"),
        ]);
        let res = MangaArchive::inspect_and_generate_fast_thumbnail(temp_file.path(), 240, 340).unwrap();
        assert_eq!(res.media_type, MediaType::Image);
        assert_eq!(res.page_count, 2);
    }

    // 4. MP4 と静止画の混在 => Image (0), page_count = 2
    {
        let temp_file = create_stored_zip_with_entries(&[
            ("01_cover.jpg", &dummy_jpg),
            ("02_video.mp4", b"fake mp4"),
        ]);
        let res = MangaArchive::inspect_and_generate_fast_thumbnail(temp_file.path(), 240, 340).unwrap();
        assert_eq!(res.media_type, MediaType::Image);
        assert_eq!(res.page_count, 2);
        assert!(res.thumbnail_bytes.is_some());
    }

    // 5. 通常静止画複数 => Image (0), page_count = 2
    {
        let temp_file = create_stored_zip_with_entries(&[
            ("01.jpg", &dummy_jpg),
            ("02.jpg", &dummy_jpg),
        ]);
        let res = MangaArchive::inspect_and_generate_fast_thumbnail(temp_file.path(), 240, 340).unwrap();
        assert_eq!(res.media_type, MediaType::Image);
        assert_eq!(res.page_count, 2);
    }
}

#[test]
fn test_single_webm_archive_open() {
    let temp_dir = tempfile::tempdir().unwrap();
    for (ext, payload, expect_webm) in [
        (
            "webm",
            [0x1A, 0x45, 0xDF, 0xA3, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            true,
        ),
        (
            "mp4",
            [0x00, 0x00, 0x00, 0x20, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm'],
            false,
        ),
        (
            "m4v",
            [0x00, 0x00, 0x00, 0x20, b'f', b't', b'y', b'p', b'M', b'4', b'V', b' '],
            false,
        ),
    ] {
        let file_name = format!("test_sample.{}", ext);
        let video_path = temp_dir.path().join(&file_name);
        std::fs::write(&video_path, payload).unwrap();

        let archive = MangaArchive::open(&video_path).unwrap();
        assert_eq!(archive.page_count(), 1);
        assert_eq!(archive.entries()[0].name, file_name);

        let bytes = archive.extract_page_bytes(0).unwrap();
        assert_eq!(bytes, payload);

        let range_preview = MangaArchive::extract_first_video_range(
            &video_path,
            Some(ByteRangeSpec::FromTo {
                start: 4,
                end: Some(7),
            }),
        )
        .unwrap()
        .unwrap();
        assert_eq!(range_preview.is_webm, expect_webm);
        assert_eq!(range_preview.range_result.data, &payload[4..=7]);

        let inspect =
            MangaArchive::inspect_and_generate_fast_thumbnail(&video_path, 240, 340).unwrap();
        assert_eq!(inspect.page_count, 1);
        assert_eq!(inspect.media_type, MediaType::Video);
    }
}

#[test]
fn test_read_entry_limited_bounds_initial_allocation_and_enforces_max_size() {
    let real_data = b"small_payload_data_12345";
    let mut cursor = std::io::Cursor::new(real_data);
    let result = read_entry_limited(
        &mut cursor,
        "spoofed.jpg",
        190 * 1024 * 1024,
        MAX_ENTRY_UNCOMPRESSED_SIZE,
    )
    .unwrap();
    assert_eq!(result, real_data);

    // 申告サイズが小さくても実データが max_size を超える場合は ZipBombDetected で拒否されること
    let mut over_cursor = std::io::Cursor::new(real_data);
    let err = read_entry_limited(&mut over_cursor, "over.jpg", 4, 10).unwrap_err();
    assert!(matches!(err, CoreError::ZipBombDetected { max_size: 10, .. }));
}

#[test]
fn test_xml_attr_multibyte_does_not_panic() {
    let tag = r#"item title="日本語タイトルあいうえお" id="cover-image" href="cover.jpg""#;
    assert_eq!(
        epub::extract_xml_attr(tag, "id"),
        Some("cover-image".to_string())
    );
    // クォート外のマルチバイト文字があってもパニックしないこと
    let malformed = "item 日本語あいうえお id=\"ok\"";
    assert_eq!(epub::extract_xml_attr(malformed, "id"), Some("ok".to_string()));
    assert_eq!(epub::extract_xml_attr("日本語テスト", "href"), None);
}

#[test]
fn test_is_macos_system_entry_backslash() {
    assert!(is_macos_system_entry("__MACOSX/._01.jpg"));
    assert!(is_macos_system_entry("__MACOSX\\._01.jpg"));
    assert!(is_macos_system_entry("dir\\._01.jpg"));
    assert!(is_macos_system_entry("._01.jpg"));
    assert!(!is_macos_system_entry("dir/01.jpg"));
}

#[test]
fn test_prefetch_page_and_cover_served_signal() {
    let temp_zip = create_test_zip().into_temp_path();
    let archive = MangaArchive::open(&temp_zip).unwrap();

    // 表紙プリフェッチと寸法同時取得
    let dim = archive
        .prefetch_page_and_get_dimension(0)
        .unwrap()
        .expect("表紙寸法が取得できること");
    assert_eq!(dim.width, 10);
    assert_eq!(dim.height, 10);

    // プリフェッチ済みバイト列が extract_page_bytes / extract_page_range の双方で一致すること
    let full_bytes = archive.extract_page_bytes(0).unwrap();
    let range_res = archive
        .extract_page_range(0, Some(ByteRangeSpec::FromTo { start: 0, end: Some(7) }))
        .unwrap();
    assert_eq!(range_res.data, &full_bytes[..8]);
    assert_eq!(range_res.total_len, full_bytes.len() as u64);

    // cover_served シグナル通知後は wait_until_cover_served がタイムアウト(5s)を待たずに返ること
    archive.notify_cover_served();
    let t0 = std::time::Instant::now();
    archive.wait_until_cover_served(std::time::Duration::from_secs(5));
    assert!(t0.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn test_crc32_matches_reference_and_standard_vector() {
    fn ref_crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    assert_eq!(zip::compute_crc32(b""), 0x0000_0000);
    assert_eq!(zip::compute_crc32(b"123456789"), 0xCBF4_3926);
    assert!(zip::verify_crc32(b"123456789", 0xCBF4_3926));
    assert!(!zip::verify_crc32(b"123456780", 0xCBF4_3926));

    // 8 バイト境界を含む全長さで従来ビット演算実装と完全一致すること
    for len in 0..=40usize {
        let sample: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_mul(37).wrapping_add(11)).collect();
        let expected = ref_crc32(&sample);
        assert_eq!(zip::compute_crc32(&sample), expected, "len={len}");
        assert!(zip::verify_crc32(&sample, expected), "len={len}");
    }
}

#[test]
fn test_deflated_zip_cached_span_lock_free_and_crc_validation() {
    use image::{ImageBuffer, ImageFormat, Luma, Rgb};
    use std::io::Cursor;

    let mut rgb_png = Vec::new();
    let img_rgb = ImageBuffer::from_pixel(12, 16, Rgb([10u8, 20, 30]));
    img_rgb
        .write_to(&mut Cursor::new(&mut rgb_png), ImageFormat::Png)
        .unwrap();

    let mut gray_jpg = Vec::new();
    let img_gray = ImageBuffer::from_pixel(16, 10, Luma([120u8]));
    img_gray
        .write_to(&mut Cursor::new(&mut gray_jpg), ImageFormat::Jpeg)
        .unwrap();

    let mut rgb_jpg = Vec::new();
    let img_rjpg = ImageBuffer::from_pixel(14, 18, Rgb([200u8, 50, 80]));
    img_rjpg
        .write_to(&mut Cursor::new(&mut rgb_jpg), ImageFormat::Jpeg)
        .unwrap();

    let mut temp_file = tempfile::Builder::new().suffix(".zip").tempfile().unwrap();
    {
        let mut zw = ::zip::ZipWriter::new(temp_file.as_file_mut());
        let opts = ::zip::write::SimpleFileOptions::default()
            .compression_method(::zip::CompressionMethod::Deflated);
        zw.start_file("001.png", opts).unwrap();
        zw.write_all(&rgb_png).unwrap();
        zw.start_file("002.jpg", opts).unwrap();
        zw.write_all(&gray_jpg).unwrap();
        zw.start_file("003.jpg", opts).unwrap();
        zw.write_all(&rgb_jpg).unwrap();
        zw.finish().unwrap();
    }

    let temp_path = temp_file.into_temp_path();
    let archive = MangaArchive::open(&temp_path).unwrap();
    // 1 回目（キャッシュ構築）と 2 回目（ロックフリー Deflated スパン参照）の両方で一致すること
    for _ in 0..2 {
        let dims = archive.get_dimensions_batch(&[0, 1, 2]).unwrap();
        assert_eq!(dims.len(), 3);
        assert_eq!(dims[0], (0, ImageDimension::new(12, 16)));
        assert_eq!(dims[1], (1, ImageDimension::new(16, 10)));
        assert_eq!(dims[2], (2, ImageDimension::new(14, 18)));

        let p0 = archive.decode_page(0).unwrap();
        assert_eq!(p0.dimensions(), (12, 16));
        let p1 = archive.decode_page(1).unwrap();
        assert_eq!(p1.dimensions(), (16, 10));
        let p2 = archive.decode_page(2).unwrap();
        assert_eq!(p2.dimensions(), (14, 18));

        let range = archive
            .extract_page_range(0, Some(ByteRangeSpec::FromTo { start: 0, end: Some(7) }))
            .unwrap();
        assert_eq!(range.data, &rgb_png[..8]);
        assert_eq!(range.total_len, rgb_png.len() as u64);
    }

    // 7z 相当の 1 パス decode_image_bytes_checked 検証（JPEG RGB / JPEG Luma / PNG）
    assert_eq!(
        MangaArchive::decode_image_bytes_checked(&rgb_png)
            .unwrap()
            .dimensions(),
        (12, 16)
    );
    assert_eq!(
        MangaArchive::decode_image_bytes_checked(&gray_jpg)
            .unwrap()
            .dimensions(),
        (16, 10)
    );
    assert_eq!(
        MangaArchive::decode_image_bytes_checked(&rgb_jpg)
            .unwrap()
            .dimensions(),
        (14, 18)
    );

    // Deflated CRC32 不一致時の異常系エラー検証
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(&rgb_png).unwrap();
    let deflated = enc.finish().unwrap();
    let good_crc = zip::compute_crc32(&rgb_png);
    let ok = decompress_deflated_checked(&deflated, "001.png", rgb_png.len() as u64, good_crc)
        .unwrap();
    assert_eq!(ok, rgb_png);
    let err = decompress_deflated_checked(
        &deflated,
        "001.png",
        rgb_png.len() as u64,
        good_crc ^ 0x0000_0001,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("CRC32 mismatch"),
        "unexpected error: {err}"
    );
}

#[test]
fn test_pdf_decode_page_direct_matches_expected_dimensions_and_alpha() {
    use flate2::{write::ZlibEncoder, Compression};
    use image::{ImageBuffer, ImageFormat, Rgb};
    use lopdf::{dictionary, Document, Object, Stream};
    use std::io::Cursor;

    let mut jpeg_bytes = Vec::new();
    ImageBuffer::from_pixel(10, 14, Rgb([20u8, 40, 60]))
        .write_to(&mut Cursor::new(&mut jpeg_bytes), ImageFormat::Jpeg)
        .unwrap();

    // 1) 直接 JPEG ページ（回転なし・SMask なし）
    // 2) FlateDecode 生ピクセルページ（SMask あり）
    // 3) 90度回転 JPEG ページ
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let jpg_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 10,
            "Height" => 14,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpeg_bytes.clone(),
    ));
    let page1_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 10.into(), 14.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => jpg_id } },
    });

    let mut enc_rgb = ZlibEncoder::new(Vec::new(), Compression::default());
    enc_rgb.write_all(&[255u8, 0, 0].repeat(4 * 6)).unwrap();
    let raw_rgb_z = enc_rgb.finish().unwrap();

    let mut enc_mask = ZlibEncoder::new(Vec::new(), Compression::default());
    enc_mask.write_all(&[128u8; 4 * 6]).unwrap();
    let mask_z = enc_mask.finish().unwrap();
    let smask_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 4,
            "Height" => 6,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
            "Filter" => "FlateDecode",
        },
        mask_z,
    ));
    let raw_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 4,
            "Height" => 6,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "FlateDecode",
            "SMask" => smask_id,
        },
        raw_rgb_z,
    ));
    let page2_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 4.into(), 6.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => raw_id } },
    });

    let rot_jpg_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 10,
            "Height" => 14,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpeg_bytes,
    ));
    let page3_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Rotate" => 90,
        "MediaBox" => vec![0.into(), 0.into(), 14.into(), 10.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => rot_jpg_id } },
    });

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page1_id.into(), page2_id.into(), page3_id.into()],
            "Count" => 3,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let temp_pdf = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
    let temp_pdf_path = temp_pdf.into_temp_path();
    doc.save(&temp_pdf_path).unwrap();

    let archive = MangaArchive::open(&temp_pdf_path).unwrap();
    assert_eq!(archive.page_count(), 3);

    let img0 = archive.decode_page(0).unwrap();
    assert_eq!(img0.dimensions(), (10, 14));

    let img1 = archive.decode_page(1).unwrap();
    assert_eq!(img1.dimensions(), (4, 6));
    assert_eq!(img1.to_rgba8().get_pixel(0, 0).0, [255, 0, 0, 128]);

    let img2 = archive.decode_page(2).unwrap();
    assert_eq!(img2.dimensions(), (14, 10));
}

#[test]
fn test_decode_page_sevenz_zero_copy_matches_dimensions() {
    use image::{ImageBuffer, ImageFormat, Rgb};
    use std::io::Cursor;

    let mut png_bytes = Vec::new();
    ImageBuffer::from_pixel(8, 12, Rgb([50u8, 100, 150]))
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .unwrap();

    let archive_path = tempfile::Builder::new().suffix(".7z").tempfile().unwrap();
    let archive_temp_path = archive_path.into_temp_path();
    let mut writer = sevenz_rust2::ArchiveWriter::create(&archive_temp_path).unwrap();
    let entry = sevenz_rust2::ArchiveEntry::new_file("001.png");
    writer
        .push_archive_entry(entry, Some(Cursor::new(png_bytes.as_slice())))
        .unwrap();
    writer.finish().unwrap();

    let archive = MangaArchive::open(&archive_temp_path).unwrap();
    let img = archive.decode_page(0).unwrap();
    assert_eq!(img.dimensions(), (8, 12));
}

#[test]
fn test_detect_image_format_label_webp_subformats() {
    let make_webp = |chunks: &[(&[u8; 4], &[u8])]| -> Vec<u8> {
        let mut buf = Vec::from(&b"RIFF\x00\x00\x00\x00WEBP"[..]);
        for (fourcc, payload) in chunks {
            buf.extend_from_slice(*fourcc);
            buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            buf.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                buf.push(0);
            }
        }
        let riff_len = (buf.len() - 8) as u32;
        buf[4..8].copy_from_slice(&riff_len.to_le_bytes());
        buf
    };

    assert_eq!(
        super::detect_image_format_label(&make_webp(&[(b"VP8 ", &[0u8; 4])])),
        "webp_vp8"
    );
    assert_eq!(
        super::detect_image_format_label(&make_webp(&[(b"VP8L", &[0u8; 4])])),
        "webp_vp8l"
    );
    assert_eq!(
        super::detect_image_format_label(&make_webp(&[
            (b"VP8X", &[0u8; 10]),
            (b"ICCP", &[1u8; 3]), // 奇数長パディングを正しくスキップできること
            (b"VP8 ", &[0u8; 4]),
        ])),
        "webp_vp8"
    );
    assert_eq!(
        super::detect_image_format_label(&make_webp(&[
            (b"VP8X", &[0u8; 10]),
            (b"ALPH", &[2u8; 5]),
            (b"VP8L", &[0u8; 4]),
        ])),
        "webp_vp8l"
    );
    assert_eq!(
        super::detect_image_format_label(&make_webp(&[
            (b"VP8X", &[0u8; 10]),
            (b"ANMF", &[0u8; 16]),
        ])),
        "webp_anim"
    );
    // 未知/切り詰めヘッダでもパニックせず "webp" を返すこと
    assert_eq!(super::detect_image_format_label(b"RIFF\x04\x00\x00\x00WEBP"), "webp");
    assert_eq!(super::detect_image_format_label(&[0xFF, 0xD8, 0xFF, 0xE0]), "jpg");
    assert_eq!(
        super::detect_image_format_label(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
        "png"
    );
}

fn build_webp_riff(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut buf = Vec::from(&b"RIFF\x00\x00\x00\x00WEBP"[..]);
    for (fourcc, payload) in chunks {
        buf.extend_from_slice(*fourcc);
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            buf.push(0);
        }
    }
    let riff_len = (buf.len() - 8) as u32;
    buf[4..8].copy_from_slice(&riff_len.to_le_bytes());
    buf
}

fn build_vp8x_payload(flags: u8, width: u32, height: u32) -> [u8; 10] {
    let mut p = [0u8; 10];
    p[0] = flags;
    let w = (width - 1).to_le_bytes();
    let h = (height - 1).to_le_bytes();
    p[4..7].copy_from_slice(&w[..3]);
    p[7..10].copy_from_slice(&h[..3]);
    p
}

fn extract_vp8l_payload(webp: &[u8]) -> &[u8] {
    let mut offset = 12usize;
    while offset + 8 <= webp.len() {
        let fourcc = &webp[offset..offset + 4];
        let len = u32::from_le_bytes([
            webp[offset + 4],
            webp[offset + 5],
            webp[offset + 6],
            webp[offset + 7],
        ]) as usize;
        if fourcc == b"VP8L" {
            return &webp[offset + 8..offset + 8 + len];
        }
        offset += 8 + len + (len & 1);
    }
    panic!("VP8L chunk not found");
}

fn encode_test_webp_rgba(img: &image::RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut Cursor::new(&mut out), ImageFormat::WebP)
        .unwrap();
    out
}

fn encode_test_webp_rgb(img: &image::RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut Cursor::new(&mut out), ImageFormat::WebP)
        .unwrap();
    out
}

#[test]
fn test_decode_image_bytes_checked_webp_vp8l_opaque_and_alpha() {
    let mut rgb = image::RgbImage::new(24, 16);
    for (x, y, px) in rgb.enumerate_pixels_mut() {
        *px = image::Rgb([
            (x * 10) as u8,
            (y * 15) as u8,
            ((x + y) * 7) as u8,
        ]);
    }
    let rgb_webp = encode_test_webp_rgb(&rgb);
    let expected_rgb = image::load_from_memory(&rgb_webp).unwrap().to_rgba8();
    let decoded_rgb = MangaArchive::decode_image_bytes_checked(&rgb_webp)
        .unwrap()
        .to_rgba8();
    assert_eq!(decoded_rgb.dimensions(), (24, 16));
    assert_eq!(decoded_rgb, expected_rgb);

    // 完全透明・半透明・不透明を含む RGBA VP8L
    let mut rgba = image::RgbaImage::new(24, 16);
    for (x, y, px) in rgba.enumerate_pixels_mut() {
        let a = match x % 3 {
            0 => 0,
            1 => 128,
            _ => 255,
        };
        *px = image::Rgba([200, (y * 16) as u8, 40, a]);
    }
    let rgba_webp = encode_test_webp_rgba(&rgba);
    let expected_rgba = image::load_from_memory(&rgba_webp).unwrap().to_rgba8();
    let decoded_rgba = MangaArchive::decode_image_bytes_checked(&rgba_webp)
        .unwrap()
        .to_rgba8();
    assert_eq!(decoded_rgba.dimensions(), (24, 16));
    assert_eq!(decoded_rgba, expected_rgba);
    assert_eq!(decoded_rgba.get_pixel(0, 0)[3], 0);
    assert_eq!(decoded_rgba.get_pixel(1, 0)[3], 128);
    assert_eq!(decoded_rgba.get_pixel(2, 0)[3], 255);
}

#[test]
fn test_decode_image_bytes_checked_webp_vp8x_omitted_alpha_preserves_vp8l_alpha() {
    let mut rgba = image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]));
    rgba.put_pixel(0, 0, image::Rgba([10, 20, 30, 0]));
    rgba.put_pixel(1, 0, image::Rgba([40, 50, 60, 128]));
    let base = encode_test_webp_rgba(&rgba);
    let vp8l = extract_vp8l_payload(&base);

    // VP8X フラグを 0x00（alpha ビット未設定）にして VP8L の透過情報が維持されることを検証
    let vp8x = build_vp8x_payload(0x00, 8, 8);
    let webp = build_webp_riff(&[(b"VP8X", &vp8x), (b"VP8L", vp8l)]);

    let decoded = MangaArchive::decode_webp_with_wpd(&webp)
        .unwrap()
        .expect("wpd should decode VP8X+VP8L");
    let out = decoded.to_rgba8();
    assert_eq!(out.dimensions(), (8, 8));
    assert_eq!(out.get_pixel(0, 0)[3], 0);
    assert_eq!(out.get_pixel(1, 0)[3], 128);
    assert_eq!(out.get_pixel(2, 0), &image::Rgba([255, 0, 0, 255]));
}

#[test]
fn test_decode_image_bytes_checked_webp_animated_first_frame_composited() {
    let frame0_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([220, 30, 40, 255]));
    let frame1_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([30, 40, 220, 255]));
    let f0_webp = encode_test_webp_rgba(&frame0_img);
    let f1_webp = encode_test_webp_rgba(&frame1_img);
    let f0_vp8l = extract_vp8l_payload(&f0_webp);
    let f1_vp8l = extract_vp8l_payload(&f1_webp);

    let make_anmf = |x_half: u32, y_half: u32, w: u32, h: u32, vp8l: &[u8]| -> Vec<u8> {
        let mut p = vec![0u8; 16];
        p[0..3].copy_from_slice(&x_half.to_le_bytes()[..3]);
        p[3..6].copy_from_slice(&y_half.to_le_bytes()[..3]);
        p[6..9].copy_from_slice(&(w - 1).to_le_bytes()[..3]);
        p[9..12].copy_from_slice(&(h - 1).to_le_bytes()[..3]);
        p[12..15].copy_from_slice(&100u32.to_le_bytes()[..3]);
        p[15] = 0; // alpha blend, dispose none
        p.extend_from_slice(b"VP8L");
        p.extend_from_slice(&(vp8l.len() as u32).to_le_bytes());
        p.extend_from_slice(vp8l);
        if vp8l.len() % 2 == 1 {
            p.push(0);
        }
        p
    };

    // 20x16 キャンバス。frame0 を (4, 4) に配置（x_half=2, y_half=2）
    let vp8x = build_vp8x_payload(0x02 | 0x10, 20, 16);
    let anim = [0u8; 6]; // background ARGB=0 (透明), loop=0
    let anmf0 = make_anmf(2, 2, 8, 8, f0_vp8l);
    let anmf1 = make_anmf(4, 3, 8, 8, f1_vp8l);
    let anim_webp = build_webp_riff(&[
        (b"VP8X", &vp8x),
        (b"ANIM", &anim),
        (b"ANMF", &anmf0),
        (b"ANMF", &anmf1),
    ]);

    let decoded = MangaArchive::decode_image_bytes_checked(&anim_webp)
        .unwrap()
        .to_rgba8();
    assert_eq!(decoded.dimensions(), (20, 16));
    assert_eq!(decoded.get_pixel(0, 0)[3], 0);
    assert_eq!(decoded.get_pixel(4, 4), &image::Rgba([220, 30, 40, 255]));
    assert_eq!(decoded.get_pixel(11, 11), &image::Rgba([220, 30, 40, 255]));
    assert_eq!(decoded.get_pixel(12, 12)[3], 0);
}

#[test]
fn test_decode_image_bytes_checked_webp_rejects_oversized_dimensions_and_pixels() {
    // 辺長超過 (16385 x 10 / 10 x 16385 > MAX_IMAGE_DIMENSION)
    let vp8x_w = build_vp8x_payload(0x00, MAX_IMAGE_DIMENSION + 1, 10);
    let over_w = build_webp_riff(&[(b"VP8X", &vp8x_w), (b"VP8L", &[0x2f, 0, 0, 0, 0])]);
    assert!(matches!(
        MangaArchive::decode_image_bytes_checked(&over_w),
        Err(CoreError::ImageDimensionTooLarge {
            actual_width: 16_385,
            actual_height: 10,
            max_dimension: MAX_IMAGE_DIMENSION,
        })
    ));

    let vp8x_h = build_vp8x_payload(0x00, 10, MAX_IMAGE_DIMENSION + 1);
    let over_h = build_webp_riff(&[(b"VP8X", &vp8x_h), (b"VP8L", &[0x2f, 0, 0, 0, 0])]);
    assert!(matches!(
        MangaArchive::decode_image_bytes_checked(&over_h),
        Err(CoreError::ImageDimensionTooLarge {
            actual_width: 10,
            actual_height: 16_385,
            max_dimension: MAX_IMAGE_DIMENSION,
        })
    ));

    // 総画素数超過 (10001 x 10001 / 16384 x 6104 > MAX_IMAGE_PIXELS)
    let vp8x_px = build_vp8x_payload(0x00, 10_001, 10_001);
    let over_px = build_webp_riff(&[(b"VP8X", &vp8x_px), (b"VP8L", &[0x2f, 0, 0, 0, 0])]);
    assert!(matches!(
        MangaArchive::decode_image_bytes_checked(&over_px),
        Err(CoreError::ImagePixelsTooLarge {
            width: 10_001,
            height: 10_001
        })
    ));

    let vp8x_px2 = build_vp8x_payload(0x00, MAX_IMAGE_DIMENSION, 6_104);
    let over_px2 = build_webp_riff(&[(b"VP8X", &vp8x_px2), (b"VP8L", &[0x2f, 0, 0, 0, 0])]);
    assert!(matches!(
        MangaArchive::decode_image_bytes_checked(&over_px2),
        Err(CoreError::ImagePixelsTooLarge {
            width: 16_384,
            height: 6_104
        })
    ));
}

#[test]
fn test_decode_image_bytes_checked_webp_truncated_and_corrupt() {
    assert!(MangaArchive::decode_image_bytes_checked(b"RIFF\x04\x00\x00\x00WEBP").is_err());
    let corrupt_vp8l = build_webp_riff(&[(b"VP8L", &[0x2f, 0x00, 0x00, 0x00, 0x00, 0xff])]);
    assert!(MangaArchive::decode_image_bytes_checked(&corrupt_vp8l).is_err());

    // 非 WebP は decode_webp_with_wpd が安全に None を返す
    assert!(MangaArchive::decode_webp_with_wpd(b"not webp")
        .unwrap()
        .is_none());
}

#[test]
fn test_decode_image_bytes_checked_webp_missing_final_padding_and_zip_roundtrip() {
    // 実 VP8L 奇数長チャンク (11x7, payload=17 bytes) の末尾 RIFF パディング欠落時に
    // wpd が厳格パースで Ok(None) を返し、image クレートへのフォールバックで正確にデコードされること
    const ODD_LOSSLESS_11X7: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x1e, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x11, 0x00, 0x00, 0x00, 0x2f, 0x0a, 0x80, 0x01, 0x10, 0x07, 0x50, 0x8a, 0x2a, 0xd4,
        0xa3, 0xc8, 0x81, 0x88, 0xe8, 0x7f, 0x00, 0x00,
    ];
    let expected = MangaArchive::decode_webp_with_wpd(ODD_LOSSLESS_11X7)
        .unwrap()
        .expect("padded odd-length VP8L should decode with wpd")
        .to_rgba8();
    assert_eq!(expected.dimensions(), (11, 7));

    let stripped = &ODD_LOSSLESS_11X7[..ODD_LOSSLESS_11X7.len() - 1];
    assert!(MangaArchive::decode_webp_with_wpd(stripped)
        .unwrap()
        .is_none());
    let fallback_decoded = MangaArchive::decode_image_bytes_checked(stripped)
        .unwrap()
        .to_rgba8();
    assert_eq!(fallback_decoded, expected);

    // Stored ZIP 経由の decode_page ラウンドトリップ
    let mut img = image::RgbaImage::new(16, 12);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([x as u8 * 12, y as u8 * 18, 120, if x < 8 { 128 } else { 255 }]);
    }
    let webp = encode_test_webp_rgba(&img);
    let temp_zip = create_stored_zip_with_entries(&[("001.webp", &webp)]).into_temp_path();
    let archive = MangaArchive::open(&temp_zip).unwrap();
    let decoded = archive.decode_page(0).unwrap().to_rgba8();
    assert_eq!(decoded.dimensions(), (16, 12));
    assert_eq!(decoded, image::load_from_memory(&webp).unwrap().to_rgba8());

    // decode_page_timed で webp_decoder ラベル ("wpd" / "fallback" / 非WebP None) を記録すること
    let (_, wpd_timing) = archive.decode_page_timed(0).unwrap();
    assert_eq!(wpd_timing.img_fmt, "webp_vp8l");
    assert_eq!(wpd_timing.webp_decoder, Some("wpd"));

    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let mixed_zip = create_stored_zip_with_entries(&[
        ("001.webp", stripped),
        ("002.png", &png),
    ])
    .into_temp_path();
    let mixed_archive = MangaArchive::open(&mixed_zip).unwrap();
    let (fb_img, fb_timing) = mixed_archive.decode_page_timed(0).unwrap();
    assert_eq!(fb_img.to_rgba8(), expected);
    assert_eq!(fb_timing.img_fmt, "webp_vp8l");
    assert_eq!(fb_timing.webp_decoder, Some("fallback"));

    let (_, png_timing) = mixed_archive.decode_page_timed(1).unwrap();
    assert_eq!(png_timing.img_fmt, "png");
    assert_eq!(png_timing.webp_decoder, None);
}

fn extract_webp_chunk<'a>(webp: &'a [u8], target: &[u8; 4]) -> &'a [u8] {
    let mut offset = 12usize;
    while offset + 8 <= webp.len() {
        let fourcc = &webp[offset..offset + 4];
        let len = u32::from_le_bytes([
            webp[offset + 4],
            webp[offset + 5],
            webp[offset + 6],
            webp[offset + 7],
        ]) as usize;
        if fourcc == target {
            return &webp[offset + 8..offset + 8 + len];
        }
        offset += 8 + len + (len & 1);
    }
    panic!("chunk {:?} not found", target);
}

#[test]
fn test_decode_image_bytes_checked_webp_lossy_vp8_alph_and_metadata() {
    // 奇数寸法 lossy VP8 (37x23)
    const LOSSY_RGB_37X23: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x2a, 0x01, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x20, 0x1e, 0x01, 0x00, 0x00, 0x70, 0x09, 0x00, 0x9d, 0x01, 0x2a, 0x25, 0x00, 0x17, 0x00,
        0x3e, 0x91, 0x3c, 0x98, 0x49, 0xa5, 0xa3, 0x22, 0x21, 0x2a, 0xb8, 0x0a, 0x00, 0xb0, 0x12,
        0x09, 0x6c, 0x00, 0x9d, 0x32, 0x84, 0x77, 0x37, 0xa4, 0xfe, 0x33, 0x7b, 0x02, 0x52, 0x7f,
        0xac, 0xeb, 0x08, 0x94, 0xd7, 0x57, 0xef, 0x2b, 0xbb, 0x20, 0xde, 0x1e, 0xfd, 0xc8, 0x05,
        0x81, 0xdb, 0xb2, 0xd4, 0x40, 0x96, 0x93, 0xca, 0x1d, 0xa1, 0xa6, 0x59, 0xbd, 0xef, 0x8d,
        0xb7, 0x03, 0xcc, 0x31, 0xa5, 0x03, 0x7e, 0xe7, 0x59, 0xff, 0x5d, 0xc9, 0xa5, 0x70, 0x00,
        0xfe, 0xfe, 0x5a, 0x5a, 0xd3, 0x59, 0xb6, 0x97, 0x70, 0x04, 0x0d, 0xd9, 0x5e, 0x51, 0x5d,
        0x43, 0xe4, 0xf4, 0x69, 0x42, 0x2e, 0x35, 0xa2, 0x26, 0x18, 0xb3, 0x95, 0x9a, 0x18, 0x64,
        0xe3, 0x63, 0xb9, 0x5f, 0xab, 0xd8, 0xf6, 0x3d, 0x0b, 0x2c, 0x26, 0xf6, 0xe3, 0xa4, 0x00,
        0xb4, 0x1e, 0xe6, 0x38, 0x34, 0xb9, 0x72, 0x1c, 0x4f, 0xb4, 0x73, 0xff, 0x53, 0xff, 0x45,
        0xc1, 0xf4, 0x8c, 0xfa, 0x9f, 0xfa, 0x30, 0x71, 0xb6, 0x2d, 0x2d, 0x36, 0xf2, 0x20, 0x91,
        0xb3, 0xc0, 0x43, 0xca, 0xc9, 0x00, 0xe9, 0x72, 0x0b, 0x0e, 0xa7, 0x11, 0x61, 0x69, 0xeb,
        0x8d, 0x65, 0x42, 0xd7, 0xb8, 0xae, 0xb2, 0xb7, 0x7e, 0x32, 0xd7, 0x57, 0x57, 0x71, 0x1c,
        0x82, 0x3c, 0xe1, 0x8b, 0x1a, 0x74, 0xa4, 0x1c, 0x2e, 0xeb, 0x78, 0x10, 0xfe, 0xa8, 0x0c,
        0x9a, 0x9d, 0xe3, 0x0f, 0xf3, 0xff, 0xe0, 0xdf, 0xb4, 0xb1, 0x85, 0x5d, 0xeb, 0x99, 0xf2,
        0x9a, 0x8b, 0xb6, 0xf3, 0xcf, 0xa1, 0x3e, 0x5d, 0x09, 0x28, 0x9e, 0x9f, 0xf1, 0x4e, 0xe4,
        0xbe, 0xbf, 0x43, 0x41, 0x2d, 0xff, 0xc5, 0xf5, 0x15, 0x54, 0x78, 0x8a, 0xd3, 0xb4, 0xbf,
        0xf7, 0x53, 0xf9, 0xff, 0xc8, 0xcf, 0x32, 0x56, 0x59, 0xa2, 0xff, 0xe2, 0x63, 0xfc, 0x9c,
        0x99, 0x66, 0xf0, 0xbf, 0xfe, 0x04, 0x55, 0xf5, 0xdf, 0xe6, 0x83, 0xae, 0xbf, 0xa4, 0x9b,
        0xa5, 0xb2, 0xb6, 0x00, 0x00, 0x00,
    ];
    // VP8X + ALPH (VP8L 圧縮) + VP8 (32x16)
    const LOSSY_RGBA_32X16: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0xb2, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x58, 0x0a, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x0f, 0x00, 0x00,
        0x41, 0x4c, 0x50, 0x48, 0x1b, 0x00, 0x00, 0x00, 0x01, 0x17, 0x20, 0x10, 0x48, 0x52, 0x9f,
        0x7c, 0x8d, 0x88, 0x08, 0x07, 0x32, 0x69, 0x9b, 0x9a, 0x8c, 0xc9, 0x79, 0xdd, 0x1f, 0xd1,
        0xff, 0xa8, 0x0d, 0x7e, 0x01, 0x00, 0x56, 0x50, 0x38, 0x20, 0x70, 0x00, 0x00, 0x00, 0x50,
        0x04, 0x00, 0x9d, 0x01, 0x2a, 0x20, 0x00, 0x10, 0x00, 0x3e, 0x6d, 0x2a, 0x91, 0x45, 0xa4,
        0x22, 0xa1, 0x98, 0x04, 0x00, 0x40, 0x06, 0xc4, 0xb6, 0x00, 0x4e, 0x99, 0x42, 0x38, 0x1b,
        0xc8, 0x00, 0x96, 0x62, 0x8a, 0x62, 0x95, 0x4c, 0x9a, 0xe6, 0x2c, 0xe0, 0x00, 0xfe, 0xff,
        0xc2, 0x2e, 0xf8, 0xf9, 0x69, 0x4b, 0x54, 0x3c, 0xb8, 0x71, 0x7d, 0xfa, 0xec, 0xbd, 0xd1,
        0xb8, 0x9e, 0xfb, 0xbe, 0xb5, 0xfb, 0xff, 0xbf, 0x69, 0x34, 0x7f, 0x69, 0x9a, 0x6c, 0x06,
        0xc3, 0xf9, 0x92, 0x4e, 0x13, 0xdf, 0xc5, 0x6f, 0xfb, 0xb5, 0x88, 0xc3, 0x0e, 0xbb, 0xff,
        0x4e, 0x2f, 0xf9, 0x1c, 0x9c, 0x82, 0x12, 0x84, 0x9d, 0x75, 0xf3, 0x74, 0x6a, 0xe4, 0x20,
        0xdf, 0xfe, 0x30, 0x04, 0x00, 0x00,
    ];

    let expected_rgb = image::load_from_memory(LOSSY_RGB_37X23).unwrap().to_rgba8();
    let decoded_rgb = MangaArchive::decode_webp_with_wpd(LOSSY_RGB_37X23)
        .unwrap()
        .expect("wpd should decode lossy VP8")
        .to_rgba8();
    assert_eq!(decoded_rgb.dimensions(), (37, 23));
    assert_eq!(decoded_rgb, expected_rgb);

    // ICCP / EXIF / XMP メタデータチャンク付きの VP8 も一致すること
    let vp8_37x23 = extract_webp_chunk(LOSSY_RGB_37X23, b"VP8 ");
    let vp8x_meta = build_vp8x_payload(0x20 | 0x08 | 0x04, 37, 23);
    let with_meta = build_webp_riff(&[
        (b"VP8X", &vp8x_meta),
        (b"ICCP", &[0u8; 32]),
        (b"VP8 ", vp8_37x23),
        (b"EXIF", b"Exif\0\0MM"),
        (b"XMP ", b"<x:xmpmeta/>"),
    ]);
    let decoded_meta = MangaArchive::decode_webp_with_wpd(&with_meta)
        .unwrap()
        .expect("wpd should decode lossy VP8 with metadata")
        .to_rgba8();
    assert_eq!(decoded_meta, expected_rgb);

    // VP8X + ALPH (VP8L 圧縮) + VP8
    let expected_rgba = image::load_from_memory(LOSSY_RGBA_32X16)
        .unwrap()
        .to_rgba8();
    let decoded_rgba = MangaArchive::decode_webp_with_wpd(LOSSY_RGBA_32X16)
        .unwrap()
        .expect("wpd should decode VP8X+ALPH+VP8")
        .to_rgba8();
    assert_eq!(decoded_rgba.dimensions(), (32, 16));
    assert_eq!(decoded_rgba, expected_rgba);
    assert_eq!(decoded_rgba.get_pixel(0, 0)[3], 0);
    assert_eq!(decoded_rgba.get_pixel(10, 0)[3], 128);
    assert_eq!(decoded_rgba.get_pixel(20, 0)[3], 255);

    // VP8X の alpha フラグ未設定時は ALPH チャンクを無視する（libwebp / image 準拠）
    let alph_chunk = extract_webp_chunk(LOSSY_RGBA_32X16, b"ALPH");
    let vp8_32x16 = extract_webp_chunk(LOSSY_RGBA_32X16, b"VP8 ");
    let vp8x_no_alpha = build_vp8x_payload(0x00, 32, 16);
    let no_alpha = build_webp_riff(&[
        (b"VP8X", &vp8x_no_alpha),
        (b"ALPH", alph_chunk),
        (b"VP8 ", vp8_32x16),
    ]);
    let decoded_no_alpha = MangaArchive::decode_webp_with_wpd(&no_alpha)
        .unwrap()
        .expect("wpd should decode VP8X(no alpha)+ALPH+VP8")
        .to_rgba8();
    assert_eq!(
        decoded_no_alpha,
        image::load_from_memory(&no_alpha).unwrap().to_rgba8()
    );
    assert!(decoded_no_alpha.pixels().all(|p| p[3] == 255));

    // 非圧縮 ALPH の全フィルタモード (0: None, 1: Horizontal, 2: Vertical, 3: Gradient)
    let vp8x_alpha = build_vp8x_payload(0x10, 32, 16);
    let alpha_plane = |x: usize, y: usize| ((x * 7 + y * 13) % 256) as i32;
    for mode in 0..4u8 {
        let mut alph = Vec::with_capacity(1 + 32 * 16);
        alph.push(mode << 2);
        for y in 0..16usize {
            for x in 0..32usize {
                let pred = if x == 0 && y == 0 {
                    0
                } else if y == 0 {
                    alpha_plane(x - 1, 0)
                } else if x == 0 {
                    alpha_plane(0, y - 1)
                } else {
                    match mode {
                        1 => alpha_plane(x - 1, y),
                        2 => alpha_plane(x, y - 1),
                        3 => (alpha_plane(x - 1, y) + alpha_plane(x, y - 1)
                            - alpha_plane(x - 1, y - 1))
                        .clamp(0, 255),
                        _ => 0,
                    }
                };
                alph.push((alpha_plane(x, y) - pred) as u8);
            }
        }
        let webp = build_webp_riff(&[
            (b"VP8X", &vp8x_alpha),
            (b"ALPH", &alph),
            (b"VP8 ", vp8_32x16),
        ]);
        let decoded = MangaArchive::decode_webp_with_wpd(&webp)
            .unwrap()
            .expect("wpd should decode raw ALPH")
            .to_rgba8();
        assert_eq!(
            decoded,
            image::load_from_memory(&webp).unwrap().to_rgba8(),
            "raw ALPH filter mode {mode} mismatch"
        );
    }
}

#[test]
fn test_decode_webp_with_wpd_uses_rgb_for_opaque_lossy_and_rgba_otherwise() {
    // 1. 不透明 VP8L (ColorType::Rgb8) -> 4 B/px 直接デコード優先のため ImageRgba8 を維持
    let rgb_img = image::RgbImage::from_fn(17, 13, |x, y| {
        image::Rgb([x as u8 * 14, y as u8 * 18, 200])
    });
    let mut opaque_vp8l = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut opaque_vp8l)
        .encode(
            rgb_img.as_raw(),
            rgb_img.width(),
            rgb_img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    let decoded_vp8l = MangaArchive::decode_webp_with_wpd(&opaque_vp8l)
        .unwrap()
        .expect("wpd should decode opaque VP8L via zero-copy RGBA");
    assert!(
        matches!(decoded_vp8l, DynamicImage::ImageRgba8(_)),
        "expected ImageRgba8 for opaque VP8L to avoid 10 B/px copy peak"
    );
    assert_eq!(
        decoded_vp8l.to_rgba8(),
        image::load_from_memory(&opaque_vp8l).unwrap().to_rgba8()
    );

    // 2. 不透明 VP8 (lossy) -> ImageRgb8（奇数寸法 37x23 で行コピー・ストライドを検証）
    const LOSSY_RGB_37X23: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x2a, 0x01, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x20, 0x1e, 0x01, 0x00, 0x00, 0x70, 0x09, 0x00, 0x9d, 0x01, 0x2a, 0x25, 0x00, 0x17, 0x00,
        0x3e, 0x91, 0x3c, 0x98, 0x49, 0xa5, 0xa3, 0x22, 0x21, 0x2a, 0xb8, 0x0a, 0x00, 0xb0, 0x12,
        0x09, 0x6c, 0x00, 0x9d, 0x32, 0x84, 0x77, 0x37, 0xa4, 0xfe, 0x33, 0x7b, 0x02, 0x52, 0x7f,
        0xac, 0xeb, 0x08, 0x94, 0xd7, 0x57, 0xef, 0x2b, 0xbb, 0x20, 0xde, 0x1e, 0xfd, 0xc8, 0x05,
        0x81, 0xdb, 0xb2, 0xd4, 0x40, 0x96, 0x93, 0xca, 0x1d, 0xa1, 0xa6, 0x59, 0xbd, 0xef, 0x8d,
        0xb7, 0x03, 0xcc, 0x31, 0xa5, 0x03, 0x7e, 0xe7, 0x59, 0xff, 0x5d, 0xc9, 0xa5, 0x70, 0x00,
        0xfe, 0xfe, 0x5a, 0x5a, 0xd3, 0x59, 0xb6, 0x97, 0x70, 0x04, 0x0d, 0xd9, 0x5e, 0x51, 0x5d,
        0x43, 0xe4, 0xf4, 0x69, 0x42, 0x2e, 0x35, 0xa2, 0x26, 0x18, 0xb3, 0x95, 0x9a, 0x18, 0x64,
        0xe3, 0x63, 0xb9, 0x5f, 0xab, 0xd8, 0xf6, 0x3d, 0x0b, 0x2c, 0x26, 0xf6, 0xe3, 0xa4, 0x00,
        0xb4, 0x1e, 0xe6, 0x38, 0x34, 0xb9, 0x72, 0x1c, 0x4f, 0xb4, 0x73, 0xff, 0x53, 0xff, 0x45,
        0xc1, 0xf4, 0x8c, 0xfa, 0x9f, 0xfa, 0x30, 0x71, 0xb6, 0x2d, 0x2d, 0x36, 0xf2, 0x20, 0x91,
        0xb3, 0xc0, 0x43, 0xca, 0xc9, 0x00, 0xe9, 0x72, 0x0b, 0x0e, 0xa7, 0x11, 0x61, 0x69, 0xeb,
        0x8d, 0x65, 0x42, 0xd7, 0xb8, 0xae, 0xb2, 0xb7, 0x7e, 0x32, 0xd7, 0x57, 0x57, 0x71, 0x1c,
        0x82, 0x3c, 0xe1, 0x8b, 0x1a, 0x74, 0xa4, 0x1c, 0x2e, 0xeb, 0x78, 0x10, 0xfe, 0xa8, 0x0c,
        0x9a, 0x9d, 0xe3, 0x0f, 0xf3, 0xff, 0xe0, 0xdf, 0xb4, 0xb1, 0x85, 0x5d, 0xeb, 0x99, 0xf2,
        0x9a, 0x8b, 0xb6, 0xf3, 0xcf, 0xa1, 0x3e, 0x5d, 0x09, 0x28, 0x9e, 0x9f, 0xf1, 0x4e, 0xe4,
        0xbe, 0xbf, 0x43, 0x41, 0x2d, 0xff, 0xc5, 0xf5, 0x15, 0x54, 0x78, 0x8a, 0xd3, 0xb4, 0xbf,
        0xf7, 0x53, 0xf9, 0xff, 0xc8, 0xcf, 0x32, 0x56, 0x59, 0xa2, 0xff, 0xe2, 0x63, 0xfc, 0x9c,
        0x99, 0x66, 0xf0, 0xbf, 0xfe, 0x04, 0x55, 0xf5, 0xdf, 0xe6, 0x83, 0xae, 0xbf, 0xa4, 0x9b,
        0xa5, 0xb2, 0xb6, 0x00, 0x00, 0x00,
    ];
    let decoded_vp8_rgb = MangaArchive::decode_webp_with_wpd(LOSSY_RGB_37X23)
        .unwrap()
        .expect("wpd should decode opaque VP8 as RGB");
    assert!(
        matches!(decoded_vp8_rgb, DynamicImage::ImageRgb8(_)),
        "expected ImageRgb8 for opaque lossy VP8"
    );
    assert_eq!(
        decoded_vp8_rgb.to_rgba8(),
        image::load_from_memory(LOSSY_RGB_37X23).unwrap().to_rgba8()
    );

    // 2b. VP8X（alpha フラグあり）+ VP8（ALPH チャンクなし）-> 安全側で ImageRgba8
    let vp8_37x23 = extract_webp_chunk(LOSSY_RGB_37X23, b"VP8 ");
    let vp8x_alpha_flag = build_vp8x_payload(0x10, 37, 23);
    let vp8x_flagged = build_webp_riff(&[(b"VP8X", &vp8x_alpha_flag), (b"VP8 ", vp8_37x23)]);
    let decoded_flagged = MangaArchive::decode_webp_with_wpd(&vp8x_flagged)
        .unwrap()
        .expect("wpd should decode VP8X(alpha)+VP8 as RGBA");
    assert!(
        matches!(decoded_flagged, DynamicImage::ImageRgba8(_)),
        "expected ImageRgba8 when VP8X sets alpha flag"
    );

    // 2c. VP8X（メタデータのみ、alpha フラグなし）+ VP8 -> ImageRgb8
    let vp8x_meta_only = build_vp8x_payload(0x08 | 0x04, 37, 23);
    let vp8x_meta = build_webp_riff(&[
        (b"VP8X", &vp8x_meta_only),
        (b"VP8 ", vp8_37x23),
        (b"EXIF", b"Exif\0\0MM"),
    ]);
    let decoded_meta_rgb = MangaArchive::decode_webp_with_wpd(&vp8x_meta)
        .unwrap()
        .expect("wpd should decode opaque VP8X+VP8 with metadata as RGB");
    assert!(
        matches!(decoded_meta_rgb, DynamicImage::ImageRgb8(_)),
        "expected ImageRgb8 for opaque lossy VP8 with metadata"
    );

    // 3. 透過 VP8L（および VP8X が alpha フラグを欠落させた透過 VP8L）-> ImageRgba8
    let rgba_img = image::RgbaImage::from_fn(12, 10, |x, y| {
        image::Rgba([x as u8 * 20, y as u8 * 22, 90, if x < 4 { 0 } else if x < 8 { 128 } else { 255 }])
    });
    let alpha_vp8l = encode_test_webp_rgba(&rgba_img);
    let decoded_alpha = MangaArchive::decode_webp_with_wpd(&alpha_vp8l)
        .unwrap()
        .expect("wpd should decode alpha VP8L as RGBA");
    assert!(
        matches!(decoded_alpha, DynamicImage::ImageRgba8(_)),
        "expected ImageRgba8 for transparent VP8L"
    );
    assert_eq!(decoded_alpha.to_rgba8(), rgba_img);

    let vp8l_payload = extract_vp8l_payload(&alpha_vp8l);
    let vp8x_no_alpha_flag = build_vp8x_payload(0x00, 12, 10);
    let vp8x_omitted = build_webp_riff(&[
        (b"VP8X", &vp8x_no_alpha_flag),
        (b"VP8L", vp8l_payload),
    ]);
    let decoded_omitted = MangaArchive::decode_webp_with_wpd(&vp8x_omitted)
        .unwrap()
        .expect("wpd should preserve alpha when VP8X omits alpha flag on VP8L");
    assert!(
        matches!(decoded_omitted, DynamicImage::ImageRgba8(_)),
        "expected ImageRgba8 when VP8L bitstream carries alpha bit"
    );
    assert_eq!(decoded_omitted.to_rgba8().get_pixel(0, 0)[3], 0);
    assert_eq!(decoded_omitted.to_rgba8().get_pixel(5, 0)[3], 128);
    assert_eq!(decoded_omitted.to_rgba8().get_pixel(10, 0)[3], 255);

    // 4. アニメーション WebP -> 安全側で ImageRgba8
    let anim_webp = build_test_animated_webp();
    let decoded_anim = MangaArchive::decode_webp_with_wpd(&anim_webp)
        .unwrap()
        .expect("wpd should decode animated WebP first frame as RGBA");
    assert!(
        matches!(decoded_anim, DynamicImage::ImageRgba8(_)),
        "expected ImageRgba8 for animated WebP"
    );
}

fn encode_test_animated_gif(frames: &[([u8; 4], u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        for &(rgba, delay_ms) in frames {
            let img = image::RgbaImage::from_pixel(8, 8, image::Rgba(rgba));
            let frame = image::Frame::from_parts(
                img,
                0,
                0,
                image::Delay::from_numer_denom_ms(delay_ms, 1),
            );
            encoder.encode_frame(frame).unwrap();
        }
    }
    out
}

fn build_test_animated_webp() -> Vec<u8> {
    let frame0_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([220, 30, 40, 255]));
    let frame1_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([30, 40, 220, 255]));
    let f0_webp = encode_test_webp_rgba(&frame0_img);
    let f1_webp = encode_test_webp_rgba(&frame1_img);
    let f0_vp8l = extract_vp8l_payload(&f0_webp);
    let f1_vp8l = extract_vp8l_payload(&f1_webp);

    let make_anmf =
        |x_half: u32, y_half: u32, w: u32, h: u32, duration_ms: u32, vp8l: &[u8]| -> Vec<u8> {
            let mut p = vec![0u8; 16];
            p[0..3].copy_from_slice(&x_half.to_le_bytes()[..3]);
            p[3..6].copy_from_slice(&y_half.to_le_bytes()[..3]);
            p[6..9].copy_from_slice(&(w - 1).to_le_bytes()[..3]);
            p[9..12].copy_from_slice(&(h - 1).to_le_bytes()[..3]);
            p[12..15].copy_from_slice(&duration_ms.to_le_bytes()[..3]);
            p[15] = 0; // alpha blend, dispose none
            p.extend_from_slice(b"VP8L");
            p.extend_from_slice(&(vp8l.len() as u32).to_le_bytes());
            p.extend_from_slice(vp8l);
            if vp8l.len() % 2 == 1 {
                p.push(0);
            }
            p
        };

    // 20x16 キャンバス。frame0 を (4, 4)、frame1 を (8, 6) に配置
    let vp8x = build_vp8x_payload(0x02 | 0x10, 20, 16);
    let anim = [0u8; 6];
    let anmf0 = make_anmf(2, 2, 8, 8, 100, f0_vp8l);
    let anmf1 = make_anmf(4, 3, 8, 8, 150, f1_vp8l);
    build_webp_riff(&[
        (b"VP8X", &vp8x),
        (b"ANIM", &anim),
        (b"ANMF", &anmf0),
        (b"ANMF", &anmf1),
    ])
}

#[test]
fn test_supported_format_rejects_standalone_gif_and_webp() {
    assert_eq!(SupportedFormat::from_extension("gif"), None);
    assert_eq!(SupportedFormat::from_extension("webp"), None);
    assert!(!SupportedFormat::is_supported_path("sample.gif"));
    assert!(!SupportedFormat::is_supported_path("sample.webp"));
}

#[test]
fn test_animated_webp_detect_and_stream_decode_composited() {
    let anim_webp = build_test_animated_webp();
    assert_eq!(
        detect_animated_image_format(&anim_webp),
        Some(AnimatedImageFormat::WebP)
    );
    assert_eq!(probe_animated_image_from_prefix(&anim_webp), Some(true));

    let mut frames = Vec::new();
    let completed = decode_animated_frames_streaming(&anim_webp, 10, |w, h, rgba, delay_ms| {
        frames.push((w, h, rgba.to_vec(), delay_ms));
        true
    })
    .unwrap();
    assert!(completed);
    assert_eq!(frames.len(), 2);

    let (w0, h0, ref rgba0, d0) = frames[0];
    assert_eq!((w0, h0, d0), (20, 16, 100));
    let img0 = image::RgbaImage::from_raw(w0, h0, rgba0.clone()).unwrap();
    assert_eq!(img0.get_pixel(0, 0)[3], 0);
    assert_eq!(img0.get_pixel(4, 4), &image::Rgba([220, 30, 40, 255]));

    let (w1, h1, ref rgba1, d1) = frames[1];
    assert_eq!((w1, h1, d1), (20, 16, 150));
    let img1 = image::RgbaImage::from_raw(w1, h1, rgba1.clone()).unwrap();
    // dispose: none のため frame0 の赤領域が残ったまま frame1 の青領域が合成される
    assert_eq!(img1.get_pixel(4, 4), &image::Rgba([220, 30, 40, 255]));
    assert_eq!(img1.get_pixel(12, 10), &image::Rgba([30, 40, 220, 255]));

    // コールバックが false を返したら即停止
    let mut cancelled_count = 0;
    let completed_cancel = decode_animated_frames_streaming(&anim_webp, 10, |_, _, _, _| {
        cancelled_count += 1;
        false
    })
    .unwrap();
    assert!(!completed_cancel);
    assert_eq!(cancelled_count, 1);

    // max_frames 制限
    let mut capped_count = 0;
    let completed_cap = decode_animated_frames_streaming(&anim_webp, 1, |_, _, _, _| {
        capped_count += 1;
        true
    })
    .unwrap();
    assert!(completed_cap);
    assert_eq!(capped_count, 1);
}

#[test]
fn test_animated_gif_detect_and_stream_decode() {
    let gif_bytes = encode_test_animated_gif(&[
        ([255, 0, 0, 255], 40),
        ([0, 255, 0, 255], 80),
        ([0, 0, 255, 255], 120),
    ]);
    assert_eq!(probe_animated_image_from_prefix(&gif_bytes), Some(true));
    assert_eq!(
        detect_animated_image_format(&gif_bytes),
        Some(AnimatedImageFormat::Gif)
    );

    let mut frames = Vec::new();
    let completed = decode_animated_frames_streaming(&gif_bytes, 10, |w, h, rgba, delay_ms| {
        frames.push((w, h, rgba.to_vec(), delay_ms));
        true
    })
    .unwrap();
    assert!(completed);
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0].3, 40);
    assert_eq!(frames[1].3, 80);
    assert_eq!(frames[2].3, 120);
    assert_eq!(&frames[0].2[0..4], &[255, 0, 0, 255]);
    assert_eq!(&frames[1].2[0..4], &[0, 255, 0, 255]);
    assert_eq!(&frames[2].2[0..4], &[0, 0, 255, 255]);

    // キャンセル停止
    let mut count = 0;
    let res = decode_animated_frames_streaming(&gif_bytes, 10, |_, _, _, _| {
        count += 1;
        false
    })
    .unwrap();
    assert!(!res);
    assert_eq!(count, 1);
}

#[test]
fn test_zip_probe_and_decode_animation_flag_keep_image_media_type() {
    let temp = tempfile::tempdir().unwrap();
    let zip_path = temp.path().join("mixed_anim.zip");

    let mut static_png = Vec::new();
    image::RgbaImage::from_pixel(10, 12, image::Rgba([100, 100, 100, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut static_png),
            image::ImageFormat::Png,
        )
        .unwrap();
    let static_gif = encode_test_animated_gif(&[([10, 20, 30, 255], 100)]);
    let anim_gif = encode_test_animated_gif(&[([255, 0, 0, 255], 50), ([0, 0, 255, 255], 50)]);
    let anim_webp = build_test_animated_webp();

    {
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zw = ::zip::ZipWriter::new(file);
        let opts = ::zip::write::SimpleFileOptions::default()
            .compression_method(::zip::CompressionMethod::Stored);
        zw.start_file("001.png", opts).unwrap();
        zw.write_all(&static_png).unwrap();
        zw.start_file("002.gif", opts).unwrap();
        zw.write_all(&static_gif).unwrap();
        zw.start_file("003.gif", opts).unwrap();
        zw.write_all(&anim_gif).unwrap();
        zw.start_file("004.webp", opts).unwrap();
        zw.write_all(&anim_webp).unwrap();
        zw.start_file("005.jpg", opts).unwrap();
        zw.write_all(&anim_gif).unwrap(); // 拡張子偽装のアニメーション GIF
        zw.finish().unwrap();
    }

    // 要件3: MediaType は静止画のまま
    let inspect = MangaArchive::inspect_and_generate_fast_thumbnail(&zip_path, 240, 340).unwrap();
    assert_eq!(inspect.media_type, MediaType::Image);
    assert_eq!(inspect.page_count, 5);
    assert!(inspect.thumbnail_bytes.is_some());

    let archive = MangaArchive::open(&zip_path).unwrap();
    let probed = archive
        .probe_pages_batch_with_cancel(&[0, 1, 2, 3, 4], None)
        .unwrap();
    assert_eq!(probed.len(), 5);
    assert!(!probed[0].is_animated);
    assert_eq!(probed[0].dimension, Some(ImageDimension::new(10, 12)));
    assert!(!probed[1].is_animated);
    assert!(probed[2].is_animated);
    assert!(probed[3].is_animated);
    assert_eq!(probed[3].dimension, Some(ImageDimension::new(20, 16)));
    assert!(probed[4].is_animated);

    for (idx, expected) in [(0, false), (1, false), (2, true), (3, true), (4, true)] {
        let (_img, is_anim) = archive.decode_page_with_animation_flag(idx).unwrap();
        assert_eq!(is_anim, expected, "page {idx} animation flag mismatch");
    }
}

#[test]
fn test_sevenz_probe_and_media_type_for_animated_images() {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader};

    let temp = tempfile::tempdir().unwrap();
    let mut static_png = Vec::new();
    image::RgbaImage::from_pixel(10, 12, image::Rgba([80, 90, 100, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut static_png),
            image::ImageFormat::Png,
        )
        .unwrap();
    let anim_gif = encode_test_animated_gif(&[([255, 0, 0, 255], 50), ([0, 255, 0, 255], 50)]);
    let anim_webp = build_test_animated_webp();
    let items: [(&str, &[u8]); 3] = [
        ("001.png", &static_png),
        ("002.gif", &anim_gif),
        ("003.webp", &anim_webp),
    ];

    // 非ソリッド 7z とソリッド 7z の両方で検証
    for solid in [false, true] {
        let sz_path = temp
            .path()
            .join(if solid { "solid_anim.7z" } else { "non_solid_anim.7z" });
        let mut writer = ArchiveWriter::create(&sz_path).unwrap();
        if solid {
            let entries: Vec<ArchiveEntry> = items
                .iter()
                .map(|(name, _)| ArchiveEntry::new_file(name))
                .collect();
            let readers: Vec<SourceReader<std::io::Cursor<&[u8]>>> = items
                .iter()
                .map(|(_, data)| SourceReader::new(std::io::Cursor::new(*data)))
                .collect();
            writer.push_archive_entries(entries, readers).unwrap();
        } else {
            for (name, data) in items {
                writer
                    .push_archive_entry(
                        ArchiveEntry::new_file(name),
                        Some(std::io::Cursor::new(data)),
                    )
                    .unwrap();
            }
        }
        writer.finish().unwrap();

        let inspect =
            MangaArchive::inspect_and_generate_fast_thumbnail(&sz_path, 240, 340).unwrap();
        assert_eq!(inspect.media_type, MediaType::Image);
        assert_eq!(inspect.page_count, 3);

        let archive = MangaArchive::open(&sz_path).unwrap();
        let probed = archive
            .probe_pages_batch_with_cancel(&[0, 1, 2], None)
            .unwrap();
        assert_eq!(probed.len(), 3, "solid={solid}");
        assert!(!probed[0].is_animated, "solid={solid}");
        assert!(probed[1].is_animated, "solid={solid}");
        assert!(probed[2].is_animated, "solid={solid}");
    }
}

#[test]
fn test_animated_webp_dispose_background_clears_previous_frame() {
    let frame0_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([220, 30, 40, 255]));
    let frame1_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([30, 40, 220, 255]));
    let f0_webp = encode_test_webp_rgba(&frame0_img);
    let f1_webp = encode_test_webp_rgba(&frame1_img);
    let f0_vp8l = extract_vp8l_payload(&f0_webp);
    let f1_vp8l = extract_vp8l_payload(&f1_webp);

    let make_anmf = |x_half: u32,
                     y_half: u32,
                     w: u32,
                     h: u32,
                     duration_ms: u32,
                     flags: u8,
                     vp8l: &[u8]|
     -> Vec<u8> {
        let mut p = vec![0u8; 16];
        p[0..3].copy_from_slice(&x_half.to_le_bytes()[..3]);
        p[3..6].copy_from_slice(&y_half.to_le_bytes()[..3]);
        p[6..9].copy_from_slice(&(w - 1).to_le_bytes()[..3]);
        p[9..12].copy_from_slice(&(h - 1).to_le_bytes()[..3]);
        p[12..15].copy_from_slice(&duration_ms.to_le_bytes()[..3]);
        p[15] = flags;
        p.extend_from_slice(b"VP8L");
        p.extend_from_slice(&(vp8l.len() as u32).to_le_bytes());
        p.extend_from_slice(vp8l);
        if vp8l.len() % 2 == 1 {
            p.push(0);
        }
        p
    };

    let vp8x = build_vp8x_payload(0x02 | 0x10, 20, 16);
    // ANIM 背景色: 完全透明 (BGRA = 0,0,0,0)
    let anim = [0u8; 6];
    // frame0 は dispose_to_background (bit 0 = 1)
    let anmf0 = make_anmf(2, 2, 8, 8, 80, 0x01, f0_vp8l);
    let anmf1 = make_anmf(4, 3, 8, 8, 120, 0x00, f1_vp8l);
    let webp = build_webp_riff(&[
        (b"VP8X", &vp8x),
        (b"ANIM", &anim),
        (b"ANMF", &anmf0),
        (b"ANMF", &anmf1),
    ]);

    let mut frames = Vec::new();
    let completed = decode_animated_frames_streaming(&webp, 10, |w, h, rgba, delay_ms| {
        frames.push((w, h, rgba.to_vec(), delay_ms));
        true
    })
    .unwrap();
    assert!(completed);
    assert_eq!(frames.len(), 2);

    let img0 = image::RgbaImage::from_raw(frames[0].0, frames[0].1, frames[0].2.clone()).unwrap();
    assert_eq!(img0.get_pixel(4, 4), &image::Rgba([220, 30, 40, 255]));

    let img1 = image::RgbaImage::from_raw(frames[1].0, frames[1].1, frames[1].2.clone()).unwrap();
    // dispose: background のため frame0 のみの領域 (4, 4) は透明へクリアされる
    assert_eq!(img1.get_pixel(4, 4)[3], 0);
    assert_eq!(img1.get_pixel(12, 10), &image::Rgba([30, 40, 220, 255]));
}

#[test]
fn test_stored_zip_static_gif_larger_than_2kb_probed_as_static() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let zip_path = temp.path().join("static_large_gif.zip");

    // 2KB 超の単一フレーム静止 GIF を生成（ノイズ模様で LZW データを大きくする）
    let mut static_gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut static_gif);
        let mut img = image::RgbaImage::new(128, 128);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let v = ((x * 37 + y * 73) ^ (x * y)) as u8;
            *px = image::Rgba([v, v.wrapping_mul(3), v.wrapping_add(17), 255]);
        }
        let frame = image::Frame::from_parts(
            img,
            0,
            0,
            image::Delay::from_numer_denom_ms(100, 1),
        );
        encoder.encode_frame(frame).unwrap();
    }
    assert!(
        static_gif.len() > 2048,
        "テスト用静止 GIF は 2KB 超であるべき: len={}",
        static_gif.len()
    );

    {
        let f = std::fs::File::create(&zip_path).unwrap();
        let mut zw = ::zip::ZipWriter::new(f);
        let opts = ::zip::write::SimpleFileOptions::default()
            .compression_method(::zip::CompressionMethod::Stored);
        zw.start_file("001.gif", opts).unwrap();
        zw.write_all(&static_gif).unwrap();
        zw.finish().unwrap();
    }

    let archive = MangaArchive::open(&zip_path).unwrap();
    let probed = archive.probe_pages_batch_with_cancel(&[0], None).unwrap();
    assert_eq!(probed.len(), 1);
    assert!(!probed[0].is_animated);
    assert_eq!(probed[0].dimension, Some(ImageDimension::new(128, 128)));
}

#[test]
fn test_epub_probe_and_decode_animated_gif_and_webp() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let epub_path = temp.path().join("anim_book.epub");

    let mut static_png = Vec::new();
    image::RgbaImage::from_pixel(10, 12, image::Rgba([90, 90, 90, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut static_png),
            image::ImageFormat::Png,
        )
        .unwrap();
    let anim_gif = encode_test_animated_gif(&[([255, 0, 0, 255], 40), ([0, 255, 0, 255], 40)]);
    let anim_webp = build_test_animated_webp();

    let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let content_opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Anim EPUB</dc:title>
  </metadata>
  <manifest>
    <item id="p1" href="images/001.png" media-type="image/png"/>
    <item id="p2" href="images/002.gif" media-type="image/gif"/>
    <item id="p3" href="images/003.webp" media-type="image/webp"/>
  </manifest>
  <spine/>
</package>"#;

    {
        let f = std::fs::File::create(&epub_path).unwrap();
        let mut zw = ::zip::ZipWriter::new(f);
        let stored = ::zip::write::SimpleFileOptions::default()
            .compression_method(::zip::CompressionMethod::Stored);
        zw.start_file("mimetype", stored).unwrap();
        zw.write_all(b"application/epub+zip").unwrap();
        zw.start_file("META-INF/container.xml", stored).unwrap();
        zw.write_all(container_xml.as_bytes()).unwrap();
        zw.start_file("OEBPS/content.opf", stored).unwrap();
        zw.write_all(content_opf.as_bytes()).unwrap();
        zw.start_file("OEBPS/images/001.png", stored).unwrap();
        zw.write_all(&static_png).unwrap();
        zw.start_file("OEBPS/images/002.gif", stored).unwrap();
        zw.write_all(&anim_gif).unwrap();
        zw.start_file("OEBPS/images/003.webp", stored).unwrap();
        zw.write_all(&anim_webp).unwrap();
        zw.finish().unwrap();
    }

    let inspect = MangaArchive::inspect_and_generate_fast_thumbnail(&epub_path, 240, 340).unwrap();
    assert_eq!(inspect.media_type, MediaType::Image);
    assert_eq!(inspect.page_count, 3);

    let archive = MangaArchive::open(&epub_path).unwrap();
    let probed = archive
        .probe_pages_batch_with_cancel(&[0, 1, 2], None)
        .unwrap();
    assert_eq!(probed.len(), 3);
    assert!(!probed[0].is_animated);
    assert!(probed[1].is_animated);
    assert!(probed[2].is_animated);

    for (idx, expected) in [(0, false), (1, true), (2, true)] {
        let (_img, is_anim) = archive.decode_page_with_animation_flag(idx).unwrap();
        assert_eq!(is_anim, expected, "epub page {idx} animation flag mismatch");
    }

    let webp_bytes = archive.extract_page_bytes(2).unwrap();
    let mut frame_count = 0usize;
    let completed = decode_animated_frames_streaming(&webp_bytes, 10, |_, _, _, _| {
        frame_count += 1;
        true
    })
    .unwrap();
    assert!(completed);
    assert_eq!(frame_count, 2);
}
