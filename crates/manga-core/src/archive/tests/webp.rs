use super::*;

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

pub(super) fn build_webp_riff(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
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

pub(super) fn build_vp8x_payload(flags: u8, width: u32, height: u32) -> [u8; 10] {
    let mut p = [0u8; 10];
    p[0] = flags;
    let w = (width - 1).to_le_bytes();
    let h = (height - 1).to_le_bytes();
    p[4..7].copy_from_slice(&w[..3]);
    p[7..10].copy_from_slice(&h[..3]);
    p
}

pub(super) fn extract_vp8l_payload(webp: &[u8]) -> &[u8] {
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

pub(super) fn encode_test_webp_rgba(img: &image::RgbaImage) -> Vec<u8> {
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

