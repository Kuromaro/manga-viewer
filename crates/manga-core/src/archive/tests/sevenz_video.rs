use super::*;

#[test]
fn test_open_unsupported_format_rejected() {
    let temp_dir = tempfile::tempdir().unwrap();
    let txt_path = temp_dir.path().join("readme.txt");
    std::fs::write(&txt_path, b"test").unwrap();
    let err = MangaArchive::open(&txt_path).err().unwrap();
    assert!(matches!(err, CoreError::UnsupportedFormat(_)));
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
fn test_supported_format_rejects_standalone_gif_and_webp() {
    assert_eq!(SupportedFormat::from_extension("gif"), None);
    assert_eq!(SupportedFormat::from_extension("webp"), None);
    assert!(!SupportedFormat::is_supported_path("sample.gif"));
    assert!(!SupportedFormat::is_supported_path("sample.webp"));
}

