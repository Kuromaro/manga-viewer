use super::*;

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

