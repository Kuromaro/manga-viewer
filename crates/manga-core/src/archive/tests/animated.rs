use super::*;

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

pub(super) fn build_test_animated_webp() -> Vec<u8> {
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
