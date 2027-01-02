use super::*;
use flate2::{write::ZlibEncoder, Compression};
use lopdf::dictionary;
use std::io::Write;

#[test]
fn test_decompress_pdf_stream_with_limit_rejects_zip_bomb() {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&vec![b'A'; 4096]).unwrap();
    let compressed = encoder.finish().unwrap();
    let stream = lopdf::Stream::new(lopdf::dictionary! {}, compressed);
    let filters = vec!["FlateDecode".to_string()];

    let ok = decompress_pdf_stream_with_limit(&stream, &filters, "bomb_obj", 4096).unwrap();
    assert_eq!(ok.len(), 4096);

    let err =
        decompress_pdf_stream_with_limit(&stream, &filters, "bomb_obj", 1024).unwrap_err();
    assert!(matches!(err, CoreError::ZipBombDetected { max_size: 1024, .. }));
}

#[test]
fn test_decompress_pdf_stream_multifilter_and_unsupported_bounds() {
    // 多段 [/FlateDecode /FlateDecode] の各段で上限チェックが効くこと
    let mut inner = ZlibEncoder::new(Vec::new(), Compression::default());
    inner.write_all(&vec![b'B'; 4096]).unwrap();
    let inner_bytes = inner.finish().unwrap();
    let mut outer = ZlibEncoder::new(Vec::new(), Compression::default());
    outer.write_all(&inner_bytes).unwrap();
    let outer_bytes = outer.finish().unwrap();
    let double_stream = lopdf::Stream::new(lopdf::dictionary! {}, outer_bytes);
    let double_filters = vec!["FlateDecode".to_string(), "FlateDecode".to_string()];

    assert_eq!(
        decompress_pdf_stream_with_limit(&double_stream, &double_filters, "double", 4096)
            .unwrap()
            .len(),
        4096
    );
    let err = decompress_pdf_stream_with_limit(&double_stream, &double_filters, "double", 1024)
        .unwrap_err();
    assert!(matches!(err, CoreError::ZipBombDetected { max_size: 1024, .. }));

    // RunLengthDecode での上限超過を検出できること
    let mut rl_bytes = Vec::new();
    for _ in 0..20 {
        rl_bytes.push((257u16 - 100) as u8); // 100 bytes repeat
        rl_bytes.push(b'X');
    }
    rl_bytes.push(128);
    let rl_stream = lopdf::Stream::new(lopdf::dictionary! {}, rl_bytes);
    let rl_err = decompress_pdf_stream_with_limit(
        &rl_stream,
        &["RunLengthDecode".to_string()],
        "rl",
        1024,
    )
    .unwrap_err();
    assert!(matches!(rl_err, CoreError::ZipBombDetected { max_size: 1024, .. }));

    // ASCIIHexDecode / ASCII85Decode の基本デコード確認
    let hex_stream = lopdf::Stream::new(lopdf::dictionary! {}, b"48 65 6C 6C 6F>".to_vec());
    assert_eq!(
        decompress_pdf_stream_with_limit(
            &hex_stream,
            &["ASCIIHexDecode".to_string()],
            "hex",
            64
        )
        .unwrap(),
        b"Hello"
    );
    let a85_stream = lopdf::Stream::new(lopdf::dictionary! {}, b"87cURD]j7BEbo80~>".to_vec());
    assert_eq!(
        decompress_pdf_stream_with_limit(
            &a85_stream,
            &["ASCII85Decode".to_string()],
            "a85",
            64
        )
        .unwrap(),
        b"Hello world!"
    );

    // 上限付きデコーダ未対応フィルタ（LZWDecode 等）は安全に拒否されること
    let lzw_stream = lopdf::Stream::new(lopdf::dictionary! {}, vec![0x80, 0x0B, 0x60, 0x50]);
    let lzw_err = decompress_pdf_stream_with_limit(
        &lzw_stream,
        &["LZWDecode".to_string()],
        "lzw",
        1024,
    )
    .unwrap_err();
    assert!(matches!(lzw_err, CoreError::NoValidImages(_)));
}

#[test]
fn test_image_stream_filters_strip_and_keep_targets() {
    let make_image_obj = |data: &[u8]| {
        lopdf::Object::Stream(lopdf::Stream::new(
            lopdf::dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 10,
                "Height" => 10,
            },
            data.to_vec(),
        ))
    };

    let mut obj_stripped = make_image_obj(b"payload-1");
    assert!(strip_all_image_streams_filter((1, 0), &mut obj_stripped).is_some());
    let kept_stream = obj_stripped.as_stream().unwrap();
    assert!(kept_stream.content.is_empty());
    assert_eq!(kept_stream.dict.get(b"Width").unwrap().as_i64().unwrap(), 10);

    let mut keep_ids = HashSet::new();
    keep_ids.insert((2, 0));
    let _guard = KeepImageIdsGuard::set(keep_ids);

    let mut target_obj = make_image_obj(b"keep-me");
    assert!(keep_target_image_streams_filter((2, 0), &mut target_obj).is_some());
    assert_eq!(target_obj.as_stream().unwrap().content, b"keep-me");

    let mut other_obj = make_image_obj(b"drop-me");
    assert!(keep_target_image_streams_filter((3, 0), &mut other_obj).is_some());
    assert!(other_obj.as_stream().unwrap().content.is_empty());

    // lopdf が rayon 等の別スレッドから filter_func を呼ぶケースでも対象 ID が保持されること
    let handle = std::thread::spawn(move || {
        let mut cross_thread_keep = make_image_obj(b"keep-cross-thread");
        assert!(keep_target_image_streams_filter((2, 0), &mut cross_thread_keep).is_some());
        assert_eq!(
            cross_thread_keep.as_stream().unwrap().content,
            b"keep-cross-thread"
        );

        let mut cross_thread_drop = make_image_obj(b"drop-cross-thread");
        assert!(keep_target_image_streams_filter((4, 0), &mut cross_thread_drop).is_some());
        assert!(cross_thread_drop.as_stream().unwrap().content.is_empty());
    });
    handle.join().unwrap();
}

#[test]
fn test_two_pass_thumbnail_load_returns_first_page_and_count() {
    let mut doc = lopdf::Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let make_img_id = |doc: &mut lopdf::Document, payload: &[u8]| {
        doc.add_object(lopdf::Stream::new(
            lopdf::dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 1,
                "Height" => 1,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            payload.to_vec(),
        ))
    };
    let img1_id = make_img_id(&mut doc, &[0xFF, 0xD8, 0xFF, 0xD9]);
    let img2_id = make_img_id(&mut doc, &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]);

    let make_page_id = |doc: &mut lopdf::Document, img_id: lopdf::ObjectId| {
        let content_id = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, vec![]));
        doc.add_object(lopdf::dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Contents" => content_id,
            "Resources" => lopdf::dictionary! {
                "XObject" => lopdf::dictionary! {
                    "Im0" => img_id,
                },
            },
        })
    };
    let page1_id = make_page_id(&mut doc, img1_id);
    let page2_id = make_page_id(&mut doc, img2_id);

    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(lopdf::dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page1_id.into(), page2_id.into()],
            "Count" => 2,
        }),
    );
    let catalog_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();

    let (loaded_doc, first, total) =
        load_first_page_doc_for_thumbnail(&pdf_bytes, Path::new("sample.pdf"), true).unwrap();
    assert_eq!(total, 2);
    assert_eq!(first.object_id, img1_id);
    assert_eq!(
        loaded_doc.get_object(img1_id).unwrap().as_stream().unwrap().content,
        &[0xFF, 0xD8, 0xFF, 0xD9]
    );
    assert!(loaded_doc
        .get_object(img2_id)
        .unwrap()
        .as_stream()
        .unwrap()
        .content
        .is_empty());
}

#[test]
fn test_decode_png_predictor_rejects_overflow() {
    assert!(decode_png_predictor(&[0], usize::MAX, 2, 1, u64::MAX).is_none());
    assert!(decode_png_predictor(&[0], 3, 8, usize::MAX / 8, u64::MAX).is_none());
}

#[test]
fn test_extract_pdf_first_image_falls_back_when_lazy_decode_fails() {
    // Rotate=90 の DCTDecode に不正な JPEG バイト列を入れると、
    // pdf_lazy::try_open_lazy_pdf_first_page はヘッダ上 Some を返す一方、
    // extract_lazy_pdf_image_* はデコード失敗 (Err) となり lopdf フォールバック分岐へ到達する。
    let mut doc = lopdf::Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let img_id = doc.add_object(lopdf::Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 2,
            "Height" => 2,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        b"not-a-valid-jpeg".to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Rotate" => 90,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img_id } },
    });
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat_id);

    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();

    let (first, count) =
        super::super::pdf_lazy::try_open_lazy_pdf_first_page(&pdf_bytes).unwrap();
    assert_eq!(count, 1);
    assert_eq!(first.rotation, 90);
    let lazy_bytes_err =
        super::super::pdf_lazy::extract_lazy_pdf_image_bytes(&pdf_bytes, &first, "page_0001")
            .unwrap_err();
    assert!(!matches!(
        lazy_bytes_err,
        CoreError::ZipBombDetected { .. } | CoreError::ImageDimensionTooLarge { .. }
    ));
    let Err(lazy_thumb_err) = super::super::pdf_lazy::extract_lazy_pdf_image_for_thumbnail(
        &pdf_bytes,
        &first,
        "page_0001",
    ) else {
        panic!("expected lazy thumbnail decode error");
    };
    assert!(!matches!(
        lazy_thumb_err,
        CoreError::ZipBombDetected { .. } | CoreError::ImageDimensionTooLarge { .. }
    ));

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("bad_rotated_jpeg.pdf");
    std::fs::write(&path, &pdf_bytes).unwrap();

    // pdf_lazy 失敗後に lopdf フォールバック経路を通ってもパニックせず安全に返る
    let res_bytes = extract_pdf_first_image_and_count(&path);
    assert!(res_bytes.is_err());
    let res_thumb = extract_pdf_first_image_and_count_for_thumbnail(&path);
    assert!(res_thumb.is_err());
}

#[test]
fn test_resolve_indexed_indices_8bit_allows_trailing_padding() {
    let data = vec![1u8, 2, 3, 4, 0, 0];
    let mut unpacked = None;
    let indices = resolve_indexed_indices(&data, &mut unpacked, 2, 2, 8, 4).unwrap();
    assert_eq!(indices, &[1, 2, 3, 4]);
}
