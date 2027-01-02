use super::*;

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
fn test_get_dimensions_batch_with_cancel() {
    let temp_zip = create_test_zip().into_temp_path();
    let archive = MangaArchive::open(&temp_zip).unwrap();

    let token = AtomicBool::new(true);
    let res = archive.get_dimensions_batch_with_cancel(&[0, 1], Some(&token)).unwrap();
    assert!(res.is_empty());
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

