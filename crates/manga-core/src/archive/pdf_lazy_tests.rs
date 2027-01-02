use super::*;
use flate2::{write::ZlibEncoder, Compression};
use image::{ImageBuffer, Rgb};
use lopdf::dictionary;
use std::io::Write;

fn make_jpeg_bytes(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    ImageBuffer::from_pixel(w, h, Rgb(color))
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
        .unwrap();
    out
}

fn build_sample_pdf(use_object_streams: bool) -> Vec<u8> {
    let mut doc = lopdf::Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let jpg1 = make_jpeg_bytes(8, 12, [220, 40, 40]);
    let img1_id = doc.add_object(lopdf::Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 8,
            "Height" => 12,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpg1,
    ));

    // 2 ページ目は FlateDecode + RGB8 + 90 度回転
    let raw_rgb = [10u8, 200, 30].repeat(4 * 6);
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&raw_rgb).unwrap();
    let compressed_rgb = enc.finish().unwrap();
    let img2_id = doc.add_object(lopdf::Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 4,
            "Height" => 6,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "FlateDecode",
        },
        compressed_rgb,
    ));

    let page1_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! {
                "Im0" => img1_id,
            },
        },
    });
    let page2_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        "Rotate" => 90,
        "Resources" => dictionary! {
            "XObject" => dictionary! {
                "Im0" => img2_id,
            },
        },
    });

    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page1_id.into(), page2_id.into()],
            "Count" => 2,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let mut pdf_bytes = Vec::new();
    if use_object_streams {
        doc.save_modern(&mut pdf_bytes).unwrap();
    } else {
        doc.save_to(&mut pdf_bytes).unwrap();
    }
    pdf_bytes
}

#[test]
fn test_lazy_pdf_classic_xref_matches_lopdf() {
    let pdf_bytes = build_sample_pdf(false);
    let index = try_open_lazy_pdf(&pdf_bytes).expect("lazy pdf should parse classic xref");
    assert_eq!(index.entries.len(), 2);
    // open 直後は 0 ページ目のみ解決済みで、1 ページ目は未解決（オンデマンド）であること
    {
        let guard = index.pages.read().unwrap();
        assert!(matches!(guard[0], LazyPageSlot::Resolved(_)));
        assert!(matches!(guard[1], LazyPageSlot::Unresolved));
    }

    let p0 = index.resolve_page(&pdf_bytes, 0).unwrap();
    let img0 = decode_lazy_pdf_page(&pdf_bytes, &p0, "page_0001").unwrap();
    assert_eq!(img0.dimensions(), (8, 12));

    let p1 = index.resolve_page(&pdf_bytes, 1).unwrap();
    let img1 = decode_lazy_pdf_page(&pdf_bytes, &p1, "page_0002").unwrap();
    // 90 度回転後は (6, 4)
    assert_eq!(img1.dimensions(), (6, 4));
    let px = img1.to_rgb8().get_pixel(0, 0).0;
    assert_eq!(px, [10, 200, 30]);
}

#[test]
fn test_lazy_pdf_xref_stream_and_objstm() {
    let pdf_bytes = build_sample_pdf(true);
    let index = try_open_lazy_pdf(&pdf_bytes).expect("lazy pdf should parse XRef/ObjStm");
    assert_eq!(index.entries.len(), 2);

    let p0 = index.resolve_page(&pdf_bytes, 0).unwrap();
    let img0 = decode_lazy_pdf_page(&pdf_bytes, &p0, "page_0001").unwrap();
    assert_eq!(img0.dimensions(), (8, 12));
    let p1 = index.resolve_page(&pdf_bytes, 1).unwrap();
    let img1 = decode_lazy_pdf_page(&pdf_bytes, &p1, "page_0002").unwrap();
    assert_eq!(img1.dimensions(), (6, 4));
}

#[test]
fn test_lazy_pdf_falls_back_on_encrypted_and_corrupt() {
    // 破損 PDF
    assert!(try_open_lazy_pdf(b"%PDF-1.4\nbroken data").is_none());

    // /Encrypt を持つ PDF
    let mut doc = lopdf::Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![],
            "Count" => 0,
        }),
    );
    let cat_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    let enc_id = doc.add_object(dictionary! {
        "Filter" => "Standard",
    });
    doc.trailer.set("Root", cat_id);
    doc.trailer.set("Encrypt", enc_id);
    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();
    assert!(try_open_lazy_pdf(&pdf_bytes).is_none());
}

#[test]
fn test_lazy_pdf_decompress_flate_enforces_limit() {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&vec![0u8; 4096]).unwrap();
    let compressed = enc.finish().unwrap();
    let err = decompress_flate_checked(&compressed, None, "bomb", 1024).unwrap_err();
    assert!(matches!(err, CoreError::ZipBombDetected { max_size: 1024, .. }));
}

fn add_jpeg_image_obj(doc: &mut lopdf::Document, w: u32, h: u32, color: [u8; 3]) -> lopdf::ObjectId {
    let jpg = make_jpeg_bytes(w, h, color);
    doc.add_object(lopdf::Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => w as i64,
            "Height" => h as i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpg,
    ))
}

fn corrupt_object_header_in_pdf(pdf_bytes: &mut [u8], obj_num: u32) {
    let mut state = LazyPdfReaderState::default();
    let offset = {
        let reader = LazyPdfReader::from_bytes(pdf_bytes, &mut state).unwrap();
        match reader.state.xref.get(&obj_num).copied() {
            Some(XrefEntry::InUse(off)) => off,
            other => panic!("expected InUse xref entry for obj {obj_num}, got {other:?}"),
        }
    };
    let end = (offset + 12).min(pdf_bytes.len());
    pdf_bytes[offset..end].fill(b'X');
}

fn build_two_objstm_pdf(corrupt_second_objstm: bool) -> Vec<u8> {
    // ObjStm 10: Catalog(1), Root Pages(2), Page0(3)
    // ObjStm 11: Page1(4), Indirect Resources1(5)
    // Image0(6): JPEG stream, Image1(7): JPEG stream
    let jpg0 = make_jpeg_bytes(8, 10, [200, 10, 10]);
    let jpg1 = make_jpeg_bytes(6, 14, [10, 10, 200]);

    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.5\n");

    let mut offsets: Vec<(u32, usize)> = Vec::new();

    // Object 6: image 0 stream
    offsets.push((6, out.len()));
    out.extend_from_slice(
        format!(
            "6 0 obj\n<< /Type /XObject /Subtype /Image /Width 8 /Height 10 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            jpg0.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&jpg0);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    // Object 7: image 1 stream
    offsets.push((7, out.len()));
    out.extend_from_slice(
        format!(
            "7 0 obj\n<< /Type /XObject /Subtype /Image /Width 6 /Height 14 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            jpg1.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&jpg1);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let make_objstm = |objs: &[(u32, &str)]| -> (Vec<u8>, usize, usize) {
        let mut header = String::new();
        let mut body = String::new();
        for (num, content) in objs {
            header.push_str(&format!("{num} {} ", body.len()));
            body.push_str(content);
            body.push('\n');
        }
        let first = header.len();
        let mut full = header.into_bytes();
        full.extend_from_slice(body.as_bytes());
        (full, objs.len(), first)
    };

    let (stm10, n10, first10) = make_objstm(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>"),
        (2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>"),
        (3, "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im0 6 0 R >> >> >>"),
    ]);
    offsets.push((10, out.len()));
    out.extend_from_slice(
        format!(
            "10 0 obj\n<< /Type /ObjStm /N {n10} /First {first10} /Length {} >>\nstream\n",
            stm10.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&stm10);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let (mut stm11, n11, first11) = make_objstm(&[
        (4, "<< /Type /Page /Parent 2 0 R /Resources 5 0 R >>"),
        (5, "<< /XObject << /Im0 7 0 R >> >>"),
    ]);
    if corrupt_second_objstm {
        stm11.fill(b'!');
    }
    offsets.push((11, out.len()));
    out.extend_from_slice(
        format!(
            "11 0 obj\n<< /Type /ObjStm /N {n11} /First {first11} /Length {} >>\nstream\n",
            stm11.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&stm11);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let xref_offset = out.len();
    // XRef stream (object 12), W = [1, 4, 1], entries 0..=12
    let mut xref_data = Vec::new();
    let push_entry = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
        buf.push(ty);
        buf.extend_from_slice(&f1.to_be_bytes());
        buf.push(f2);
    };
    let off_of = |id: u32| offsets.iter().find(|(k, _)| *k == id).unwrap().1 as u32;
    push_entry(&mut xref_data, 0, 0, 255); // 0
    push_entry(&mut xref_data, 2, 10, 0); // 1 -> objstm 10[0]
    push_entry(&mut xref_data, 2, 10, 1); // 2 -> objstm 10[1]
    push_entry(&mut xref_data, 2, 10, 2); // 3 -> objstm 10[2]
    push_entry(&mut xref_data, 2, 11, 0); // 4 -> objstm 11[0]
    push_entry(&mut xref_data, 2, 11, 1); // 5 -> objstm 11[1]
    push_entry(&mut xref_data, 1, off_of(6), 0); // 6
    push_entry(&mut xref_data, 1, off_of(7), 0); // 7
    push_entry(&mut xref_data, 0, 0, 0); // 8
    push_entry(&mut xref_data, 0, 0, 0); // 9
    push_entry(&mut xref_data, 1, off_of(10), 0); // 10
    push_entry(&mut xref_data, 1, off_of(11), 0); // 11
    push_entry(&mut xref_data, 1, xref_offset as u32, 0); // 12

    out.extend_from_slice(
        format!(
            "12 0 obj\n<< /Type /XRef /Size 13 /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n",
            xref_data.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&xref_data);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    out.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
    out
}

#[test]
fn test_lazy_pdf_does_not_read_later_pages_or_indirect_resources_on_open() {
    // 古典 xref: 1 ページ目以降の Page と間接 Resources、さらにルート /Pages の間接 /Resources を破壊
    let mut doc = lopdf::Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let img0 = add_jpeg_image_obj(&mut doc, 8, 12, [200, 0, 0]);
    let img1 = add_jpeg_image_obj(&mut doc, 6, 10, [0, 200, 0]);
    let root_res_id = doc.add_object(dictionary! {
        "XObject" => dictionary! { "ImRoot" => img1 },
    });
    let page1_res_id = doc.add_object(dictionary! {
        "XObject" => dictionary! { "Im1" => img1 },
    });
    let page0_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
    });
    let page1_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => page1_res_id,
    });
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page0_id.into(), page1_id.into()],
            "Count" => 2,
            "Resources" => root_res_id,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat_id);

    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();
    corrupt_object_header_in_pdf(&mut pdf_bytes, root_res_id.0);
    corrupt_object_header_in_pdf(&mut pdf_bytes, page1_id.0);
    corrupt_object_header_in_pdf(&mut pdf_bytes, page1_res_id.0);

    let index = try_open_lazy_pdf(&pdf_bytes)
        .expect("open must not touch root indirect /Resources or page 1");
    assert_eq!(index.entries.len(), 2);
    let p0 = index.resolve_page(&pdf_bytes, 0).unwrap();
    assert_eq!((p0.width, p0.height), (8, 12));
    // 破壊された 1 ページ目は None かつ Missing として負キャッシュされる
    assert!(index.resolve_page(&pdf_bytes, 1).is_none());
    assert!(matches!(
        index.pages.read().unwrap()[1],
        LazyPageSlot::Missing
    ));

    // XRef/ObjStm: 2 つ目の ObjStm（Page1 と間接 Resources1）を破壊しても open と page 0 が成功
    let modern_valid = build_two_objstm_pdf(false);
    let idx_valid = try_open_lazy_pdf(&modern_valid).unwrap();
    assert_eq!(idx_valid.entries.len(), 2);
    assert_eq!(idx_valid.resolve_page(&modern_valid, 1).unwrap().width, 6);

    let modern_corrupt = build_two_objstm_pdf(true);
    let idx_corrupt = try_open_lazy_pdf(&modern_corrupt)
        .expect("open must not touch second ObjStm");
    assert_eq!(idx_corrupt.entries.len(), 2);
    let mp0 = idx_corrupt.resolve_page(&modern_corrupt, 0).unwrap();
    assert_eq!((mp0.width, mp0.height), (8, 10));
    assert!(idx_corrupt.resolve_page(&modern_corrupt, 1).is_none());
}

#[test]
fn test_lazy_pdf_flat_tree_direct_jump_skips_corrupt_middle_page() {
    let mut doc = lopdf::Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut page_ids = Vec::new();
    for i in 0..5u32 {
        let img = add_jpeg_image_obj(&mut doc, 10 + i, 20 + i, [(i * 40) as u8, 100, 150]);
        let pid = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img } },
        });
        page_ids.push(pid);
    }
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids.iter().map(|&id| id.into()).collect::<Vec<_>>(),
            "Count" => 5,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat_id);

    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();
    corrupt_object_header_in_pdf(&mut pdf_bytes, page_ids[2].0);

    let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
    assert_eq!(index.entries.len(), 5);
    let p0 = index.resolve_page(&pdf_bytes, 0).unwrap();
    assert_eq!((p0.width, p0.height), (10, 20));
    let p4 = index.resolve_page(&pdf_bytes, 4).unwrap();
    assert_eq!((p4.width, p4.height), (14, 24));
    assert!(index.resolve_page(&pdf_bytes, 2).is_none());
    assert!(matches!(
        index.pages.read().unwrap()[2],
        LazyPageSlot::Missing
    ));
}

#[test]
fn test_lazy_pdf_nested_pages_tree_and_inheritance() {
    let mut doc = lopdf::Document::with_version("1.5");
    let root_id = doc.new_object_id();
    let mid_a_id = doc.new_object_id();
    let mid_b_id = doc.new_object_id();
    let leaf_group_id = doc.new_object_id();

    let img0 = add_jpeg_image_obj(&mut doc, 8, 8, [255, 0, 0]);
    let img1 = add_jpeg_image_obj(&mut doc, 10, 12, [0, 255, 0]);
    let img_inherited = add_jpeg_image_obj(&mut doc, 12, 16, [0, 0, 255]);

    // Page 0: 親 mid_a から Rotate=90 を継承
    let p0 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => mid_a_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
    });
    // Page 1: 親 mid_a の Rotate=90 を子 Rotate=0 で上書き
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => mid_a_id,
        "Rotate" => 0,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img1 } },
    });
    // Page 2: 祖父 mid_b に有効 /Resources、親 leaf_group に /Resources null、子に /Resources なし -> 祖父の /Resources を継承
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => leaf_group_id,
    });
    // Page 3: 子に空辞書 /Resources << >> -> 継承が停止し画像なし扱い
    let p3 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => leaf_group_id,
        "Resources" => dictionary! {},
    });

    doc.objects.insert(
        mid_a_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => root_id,
            "Rotate" => 90,
            "Kids" => vec![p0.into(), p1.into()],
            "Count" => 2,
        }),
    );
    doc.objects.insert(
        leaf_group_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => mid_b_id,
            "Resources" => lopdf::Object::Null,
            "Kids" => vec![p2.into(), p3.into()],
            "Count" => 2,
        }),
    );
    doc.objects.insert(
        mid_b_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => root_id,
            "Rotate" => 180,
            "Resources" => dictionary! { "XObject" => dictionary! { "ImInh" => img_inherited } },
            "Kids" => vec![leaf_group_id.into()],
            "Count" => 2,
        }),
    );
    doc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![mid_a_id.into(), mid_b_id.into()],
            "Count" => 4,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    doc.trailer.set("Root", cat_id);

    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();

    let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
    assert_eq!(index.entries.len(), 4);

    let r0 = index.resolve_page(&pdf_bytes, 0).unwrap();
    assert_eq!((r0.width, r0.height, r0.rotation), (8, 8, 90));

    let r1 = index.resolve_page(&pdf_bytes, 1).unwrap();
    assert_eq!((r1.width, r1.height, r1.rotation), (10, 12, 0));

    let r2 = index.resolve_page(&pdf_bytes, 2).unwrap();
    assert_eq!((r2.width, r2.height, r2.rotation), (12, 16, 180));

    assert!(index.resolve_page(&pdf_bytes, 3).is_none());
    assert!(index.resolve_page(&pdf_bytes, 3).is_none());
    assert!(matches!(
        index.pages.read().unwrap()[3],
        LazyPageSlot::Missing
    ));
}

#[test]
fn test_lazy_pdf_pathological_empty_and_mixed_trees() {
    // 1. Kids = [空の Pages (Count=0), 共有された空 Pages (Count=0), Pages (Count=2)]
    let mut doc = lopdf::Document::with_version("1.5");
    let root_id = doc.new_object_id();
    let empty_id = doc.add_object(dictionary! {
        "Type" => "Pages",
        "Parent" => root_id,
        "Kids" => vec![],
        "Count" => 0,
    });
    let sub_id = doc.new_object_id();
    let img0 = add_jpeg_image_obj(&mut doc, 7, 9, [255, 0, 0]);
    let img1 = add_jpeg_image_obj(&mut doc, 11, 13, [0, 255, 0]);
    let p0 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => sub_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
    });
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => sub_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img1 } },
    });
    doc.objects.insert(
        sub_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => root_id,
            "Kids" => vec![p0.into(), p1.into()],
            "Count" => 2,
        }),
    );
    doc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![empty_id.into(), empty_id.into(), sub_id.into()],
            "Count" => 2,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    doc.trailer.set("Root", cat_id);
    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();

    let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
    assert_eq!(index.entries.len(), 2);
    let r0 = index.resolve_page(&pdf_bytes, 0).unwrap();
    assert_eq!((r0.width, r0.height), (7, 9));
    let r1 = index.resolve_page(&pdf_bytes, 1).unwrap();
    assert_eq!((r1.width, r1.height), (11, 13));

    // 2. 混合病的ツリー: Root: /Count 4 /Kids [Page0, Pages(Count=2), Page3, Pages(Count=0)]
    let mut mdoc = lopdf::Document::with_version("1.5");
    let mroot = mdoc.new_object_id();
    let msub = mdoc.new_object_id();
    let mempty = mdoc.add_object(dictionary! {
        "Type" => "Pages",
        "Parent" => mroot,
        "Kids" => vec![],
        "Count" => 0,
    });
    let mi0 = add_jpeg_image_obj(&mut mdoc, 10, 10, [10, 10, 10]);
    let mi1 = add_jpeg_image_obj(&mut mdoc, 11, 11, [20, 20, 20]);
    let mi2 = add_jpeg_image_obj(&mut mdoc, 12, 12, [30, 30, 30]);
    let mi3 = add_jpeg_image_obj(&mut mdoc, 13, 13, [40, 40, 40]);
    let mp0 = mdoc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => mroot,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => mi0 } },
    });
    let mp1 = mdoc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => msub,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => mi1 } },
    });
    let mp2 = mdoc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => msub,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => mi2 } },
    });
    let mp3 = mdoc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => mroot,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => mi3 } },
    });
    mdoc.objects.insert(
        msub,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => mroot,
            "Kids" => vec![mp1.into(), mp2.into()],
            "Count" => 2,
        }),
    );
    mdoc.objects.insert(
        mroot,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![mp0.into(), msub.into(), mp3.into(), mempty.into()],
            "Count" => 4,
        }),
    );
    let mcat = mdoc.add_object(dictionary! { "Type" => "Catalog", "Pages" => mroot });
    mdoc.trailer.set("Root", mcat);
    let mut mixed_bytes = Vec::new();
    mdoc.save_to(&mut mixed_bytes).unwrap();

    // 案 A（楽観 O(1) ジャンプ）: 0 -> 2 の非連続アクセスでは kids[2] = mp3 (width=13) を返す既知挙動
    let idx_opt = try_open_lazy_pdf(&mixed_bytes).unwrap();
    assert_eq!(idx_opt.resolve_page(&mixed_bytes, 0).unwrap().width, 10);
    assert_eq!(idx_opt.resolve_page(&mixed_bytes, 2).unwrap().width, 13);
    // kids[1] = Pages(Count=2) を検出して is_flat = true -> false 降格すると、
    // 誤って self.pages[2] にキャッシュされた mp3 (width=13) が無効化され、正しい mp2 (width=12) を返す
    assert_eq!(idx_opt.resolve_page(&mixed_bytes, 1).unwrap().width, 11);
    assert!(matches!(
        idx_opt.pages.read().unwrap()[2],
        LazyPageSlot::Unresolved
    ));
    assert_eq!(idx_opt.resolve_page(&mixed_bytes, 2).unwrap().width, 12);
    assert_eq!(idx_opt.resolve_page(&mixed_bytes, 3).unwrap().width, 13);

    // kids[3] = Pages(Count=0) による降格でも誤キャッシュされた self.pages[2] が無効化されること
    let idx_opt2 = try_open_lazy_pdf(&mixed_bytes).unwrap();
    assert_eq!(idx_opt2.resolve_page(&mixed_bytes, 0).unwrap().width, 10);
    assert_eq!(idx_opt2.resolve_page(&mixed_bytes, 2).unwrap().width, 13);
    assert_eq!(idx_opt2.resolve_page(&mixed_bytes, 3).unwrap().width, 13);
    assert!(matches!(
        idx_opt2.pages.read().unwrap()[2],
        LazyPageSlot::Unresolved
    ));
    assert_eq!(idx_opt2.resolve_page(&mixed_bytes, 2).unwrap().width, 12);

    // 順次アクセスで kids[1] = Pages(Count=2) を踏んだ後は is_flat = false へ切り替わり正確に解決される
    let idx_seq = try_open_lazy_pdf(&mixed_bytes).unwrap();
    assert_eq!(idx_seq.resolve_page(&mixed_bytes, 0).unwrap().width, 10);
    assert_eq!(idx_seq.resolve_page(&mixed_bytes, 1).unwrap().width, 11);
    assert_eq!(idx_seq.resolve_page(&mixed_bytes, 2).unwrap().width, 12);
    assert_eq!(idx_seq.resolve_page(&mixed_bytes, 3).unwrap().width, 13);
}

#[test]
fn test_lazy_pdf_limits_cycles_and_invalid_root_count() {
    let make_single_root = |count_obj: Option<lopdf::Object>| -> Vec<u8> {
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let img = add_jpeg_image_obj(&mut doc, 4, 4, [100, 100, 100]);
        let p0 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img } },
        });
        let mut d = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![p0.into()],
        };
        if let Some(c) = count_obj {
            d.set("Count", c);
        }
        doc.objects.insert(root_id, lopdf::Object::Dictionary(d));
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat_id);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    };

    // ルート /Count 欠落・0・負数・上限超過
    assert!(try_open_lazy_pdf(&make_single_root(None)).is_none());
    assert!(try_open_lazy_pdf(&make_single_root(Some(0.into()))).is_none());
    assert!(try_open_lazy_pdf(&make_single_root(Some((-1).into()))).is_none());
    assert!(try_open_lazy_pdf(&make_single_root(Some(
        ((MAX_LAZY_PDF_PAGES + 1) as i64).into()
    )))
    .is_none());

    // 循環 /Pages 参照（root -> child -> root）
    let mut cdoc = lopdf::Document::with_version("1.5");
    let root_id = cdoc.new_object_id();
    let child_id = cdoc.new_object_id();
    cdoc.objects.insert(
        child_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![root_id.into()],
            "Count" => 1,
        }),
    );
    cdoc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![child_id.into()],
            "Count" => 1,
        }),
    );
    let cat_id = cdoc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    cdoc.trailer.set("Root", cat_id);
    let mut cyclic_bytes = Vec::new();
    cdoc.save_to(&mut cyclic_bytes).unwrap();
    assert!(try_open_lazy_pdf(&cyclic_bytes).is_none());
}

#[test]
fn test_lazy_pdf_blank_first_page_falls_back_to_lopdf() {
    let mut doc = lopdf::Document::with_version("1.5");
    let root_id = doc.new_object_id();
    let img1 = add_jpeg_image_obj(&mut doc, 9, 15, [50, 150, 250]);
    let p0_blank = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
        "Resources" => dictionary! {},
    });
    let p1_img = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img1 } },
    });
    doc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![p0_blank.into(), p1_img.into()],
            "Count" => 2,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    doc.trailer.set("Root", cat_id);
    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();

    // 0 ページ目が画像なし -> lazy は None を返す
    assert!(try_open_lazy_pdf(&pdf_bytes).is_none());

    // MangaArchive::open 経由では lopdf フォールバックで有効な 1 ページとして開ける
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("blank_first.pdf");
    std::fs::write(&path, &pdf_bytes).unwrap();
    let archive = super::super::MangaArchive::open(&path).unwrap();
    assert_eq!(archive.entries().len(), 1);
}

#[test]
fn test_lazy_pdf_negative_cache_for_non_image_later_page() {
    let mut doc = lopdf::Document::with_version("1.5");
    let root_id = doc.new_object_id();
    let img0 = add_jpeg_image_obj(&mut doc, 8, 12, [10, 20, 30]);
    let p0 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
    });
    let p1_blank = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
        "Resources" => dictionary! {},
    });
    doc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![p0.into(), p1_blank.into()],
            "Count" => 2,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    doc.trailer.set("Root", cat_id);
    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();

    let (first, count) = try_open_lazy_pdf_first_page(&pdf_bytes).unwrap();
    assert_eq!((first.width, first.height, count), (8, 12, 2));

    let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
    assert_eq!(index.entries.len(), 2);
    assert!(index.resolve_page(&pdf_bytes, 1).is_none());
    assert!(matches!(
        index.pages.read().unwrap()[1],
        LazyPageSlot::Missing
    ));
    assert!(index.resolve_page(&pdf_bytes, 1).is_none());
    assert!(matches!(
        index.pages.read().unwrap()[1],
        LazyPageSlot::Missing
    ));
}

#[test]
fn test_lazy_pdf_concurrent_resolve_page() {
    let mut doc = lopdf::Document::with_version("1.5");
    let root_id = doc.new_object_id();
    let sub_id = doc.new_object_id();
    let img0 = add_jpeg_image_obj(&mut doc, 8, 8, [10, 10, 10]);
    let img1 = add_jpeg_image_obj(&mut doc, 9, 10, [20, 20, 20]);
    let img3 = add_jpeg_image_obj(&mut doc, 11, 12, [30, 30, 30]);
    let p0 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
    });
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => sub_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img1 } },
    });
    let p2_blank = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => sub_id,
        "Resources" => dictionary! {},
    });
    let p3_inherited = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => sub_id,
    });
    doc.objects.insert(
        sub_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => root_id,
            "Rotate" => 90,
            "Resources" => dictionary! { "XObject" => dictionary! { "ImSub" => img3 } },
            "Kids" => vec![p1.into(), p2_blank.into(), p3_inherited.into()],
            "Count" => 3,
        }),
    );
    doc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![p0.into(), sub_id.into()],
            "Count" => 4,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    doc.trailer.set("Root", cat_id);
    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).unwrap();

    let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
    let barrier = std::sync::Barrier::new(3);
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let idx_ref = &index;
                let bytes_ref = &pdf_bytes;
                let bar_ref = &barrier;
                s.spawn(move || {
                    bar_ref.wait();
                    let r1 = idx_ref.resolve_page(bytes_ref, 1).unwrap();
                    let r2 = idx_ref.resolve_page(bytes_ref, 2);
                    let r3 = idx_ref.resolve_page(bytes_ref, 3).unwrap();
                    assert_eq!((r1.width, r1.height, r1.rotation), (9, 10, 90));
                    assert!(r2.is_none());
                    assert_eq!((r3.width, r3.height, r3.rotation), (11, 12, 90));
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    });

    let guard = index.pages.read().unwrap();
    assert!(matches!(guard[0], LazyPageSlot::Resolved(_)));
    assert!(matches!(guard[1], LazyPageSlot::Resolved(_)));
    assert!(matches!(guard[2], LazyPageSlot::Missing));
    assert!(matches!(guard[3], LazyPageSlot::Resolved(_)));
}

#[test]
fn test_lazy_pdf_broken_ancestor_resources_and_override_edge_cases() {
    // 1. 親の間接 /Resources が破損していても自前 /Resources の page 0 は成功し、継承する page 1/2 は Missing
    let mut doc = lopdf::Document::with_version("1.5");
    let root_id = doc.new_object_id();
    let img0 = add_jpeg_image_obj(&mut doc, 8, 9, [10, 20, 30]);
    let img1 = add_jpeg_image_obj(&mut doc, 10, 11, [40, 50, 60]);
    let broken_res_id = doc.add_object(dictionary! {
        "XObject" => dictionary! { "Im0" => img1 },
    });
    let p0 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
    });
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
    });
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
    });
    doc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Resources" => broken_res_id,
            "Kids" => vec![p0.into(), p1.into(), p2.into()],
            "Count" => 3,
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    doc.trailer.set("Root", cat_id);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    corrupt_object_header_in_pdf(&mut bytes, broken_res_id.0);

    let idx = try_open_lazy_pdf(&bytes).unwrap();
    assert_eq!(idx.resolve_page(&bytes, 0).unwrap().width, 8);
    assert!(idx.resolve_page(&bytes, 1).is_none());
    assert!(idx.resolve_page(&bytes, 2).is_none());
    let guard = idx.pages.read().unwrap();
    assert!(matches!(guard[1], LazyPageSlot::Missing));
    assert!(matches!(guard[2], LazyPageSlot::Missing));

    // 2. 間接 /Count・間接 /Rotate・負の /Rotate(-90 -> 270)・360 上書き(0)・非整数 /Rotate フォールバック、
    //    親の間接 null /Resources（祖父へ継続）、親の空辞書 /Resources（継承停止）
    let mut doc2 = lopdf::Document::with_version("1.5");
    let r2 = doc2.new_object_id();
    let mid_null = doc2.new_object_id();
    let mid_empty = doc2.new_object_id();
    let count_ref = doc2.add_object(lopdf::Object::Integer(4));
    let rot90_ref = doc2.add_object(lopdf::Object::Integer(90));
    let rot_neg90_ref = doc2.add_object(lopdf::Object::Integer(-90));
    let null_res_ref = doc2.add_object(lopdf::Object::Null);
    let empty_res_ref = doc2.add_object(dictionary! {});
    let im_grand = add_jpeg_image_obj(&mut doc2, 12, 14, [1, 2, 3]);

    // p0: 親 mid_null の /Resources が間接 null -> 祖父 r2 の /Resources 継承、子 Rotate=-90(間接) -> 270
    let q0 = doc2.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => mid_null,
        "Rotate" => rot_neg90_ref,
    });
    // p1: 子 Rotate=360 -> 0（祖父 Rotate=90 を上書き）
    let q1 = doc2.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => mid_null,
        "Rotate" => 360,
    });
    // p2: 子 Rotate が非整数 -> 祖父 Rotate=90（間接）へフォールバック
    let q2 = doc2.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => mid_null,
        "Rotate" => lopdf::Object::Name(b"invalid".to_vec()),
    });
    // p3: 親 mid_empty の /Resources が間接空辞書 -> 祖父 /Resources への継承が停止し Missing
    let q3 = doc2.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => mid_empty,
    });
    doc2.objects.insert(
        mid_null,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => r2,
            "Resources" => null_res_ref,
            "Kids" => vec![q0.into(), q1.into(), q2.into()],
            "Count" => 3,
        }),
    );
    doc2.objects.insert(
        mid_empty,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => r2,
            "Resources" => empty_res_ref,
            "Kids" => vec![q3.into()],
            "Count" => 1,
        }),
    );
    doc2.objects.insert(
        r2,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Rotate" => rot90_ref,
            "Resources" => dictionary! { "XObject" => dictionary! { "ImG" => im_grand } },
            "Kids" => vec![mid_null.into(), mid_empty.into()],
            "Count" => count_ref,
        }),
    );
    let cat2 = doc2.add_object(dictionary! { "Type" => "Catalog", "Pages" => r2 });
    doc2.trailer.set("Root", cat2);
    let mut bytes2 = Vec::new();
    doc2.save_to(&mut bytes2).unwrap();

    let idx2 = try_open_lazy_pdf(&bytes2).unwrap();
    assert_eq!(idx2.entries.len(), 4);
    let res0 = idx2.resolve_page(&bytes2, 0).unwrap();
    assert_eq!((res0.width, res0.height, res0.rotation), (12, 14, 270));
    let res1 = idx2.resolve_page(&bytes2, 1).unwrap();
    assert_eq!((res1.width, res1.height, res1.rotation), (12, 14, 0));
    let res2 = idx2.resolve_page(&bytes2, 2).unwrap();
    assert_eq!((res2.width, res2.height, res2.rotation), (12, 14, 90));
    assert!(idx2.resolve_page(&bytes2, 3).is_none());
    assert!(matches!(
        idx2.pages.read().unwrap()[3],
        LazyPageSlot::Missing
    ));
}

#[test]
fn test_lazy_pdf_is_flat_fallback_and_non_root_invalid_nodes() {
    // 1. Root: /Count 3 /Kids [Page0, Pages(Count=2), Pages(Count=0)] -> 0 -> 2 ジャンプで空 Pages に当たり is_flat=false へ切替
    let mut doc = lopdf::Document::with_version("1.5");
    let root_id = doc.new_object_id();
    let sub_id = doc.new_object_id();
    // /Kids キー自体がない非ルート /Count 0 ノード
    let empty_no_kids = doc.add_object(dictionary! {
        "Type" => "Pages",
        "Parent" => root_id,
        "Count" => 0,
    });
    let i0 = add_jpeg_image_obj(&mut doc, 10, 10, [10, 0, 0]);
    let i1 = add_jpeg_image_obj(&mut doc, 11, 11, [20, 0, 0]);
    let i2 = add_jpeg_image_obj(&mut doc, 12, 12, [30, 0, 0]);
    let p0 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => i0 } },
    });
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => sub_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => i1 } },
    });
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => sub_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => i2 } },
    });
    doc.objects.insert(
        sub_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => root_id,
            "Kids" => vec![p1.into(), p2.into()],
            "Count" => 2,
        }),
    );
    doc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![p0.into(), sub_id.into(), empty_no_kids.into()],
            "Count" => 3,
        }),
    );
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    doc.trailer.set("Root", cat);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    let idx = try_open_lazy_pdf(&bytes).unwrap();
    assert_eq!(idx.resolve_page(&bytes, 0).unwrap().width, 10);
    assert_eq!(idx.resolve_page(&bytes, 2).unwrap().width, 12);
    assert_eq!(idx.resolve_page(&bytes, 1).unwrap().width, 11);

    // 2. 自己循環: [Root, Page0] -> open 失敗、[Page0, Root] -> page 1 が Missing
    let make_self_cycle = |root_first: bool| -> Vec<u8> {
        let mut d = lopdf::Document::with_version("1.5");
        let r = d.new_object_id();
        let im = add_jpeg_image_obj(&mut d, 6, 6, [1, 2, 3]);
        let pg = d.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => r,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        });
        let kids = if root_first {
            vec![r.into(), pg.into()]
        } else {
            vec![pg.into(), r.into()]
        };
        d.objects.insert(
            r,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => 2,
            }),
        );
        let c = d.add_object(dictionary! { "Type" => "Catalog", "Pages" => r });
        d.trailer.set("Root", c);
        let mut out = Vec::new();
        d.save_to(&mut out).unwrap();
        out
    };
    assert!(try_open_lazy_pdf(&make_self_cycle(true)).is_none());
    let sc2 = make_self_cycle(false);
    let idx_sc2 = try_open_lazy_pdf(&sc2).unwrap();
    assert!(idx_sc2.resolve_page(&sc2, 1).is_none());
    assert!(matches!(
        idx_sc2.pages.read().unwrap()[1],
        LazyPageSlot::Missing
    ));

    // 3. 混合ノードで is_flat 切替後のフォールスルーが壊れた中間子を踏み Missing になること
    let mut bdoc = lopdf::Document::with_version("1.5");
    let broot = bdoc.new_object_id();
    let bsub = bdoc.new_object_id();
    let bi0 = add_jpeg_image_obj(&mut bdoc, 5, 5, [5, 5, 5]);
    let bi2 = add_jpeg_image_obj(&mut bdoc, 7, 7, [7, 7, 7]);
    let bp0 = bdoc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => broot,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => bi0 } },
    });
    let bbroken = bdoc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => broot,
        "Resources" => dictionary! {},
    });
    let bp2 = bdoc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => bsub,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => bi2 } },
    });
    bdoc.objects.insert(
        bsub,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => broot,
            "Kids" => vec![bp2.into()],
            "Count" => 1,
        }),
    );
    bdoc.objects.insert(
        broot,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![bp0.into(), bbroken.into(), bsub.into()],
            "Count" => 3,
        }),
    );
    let bcat = bdoc.add_object(dictionary! { "Type" => "Catalog", "Pages" => broot });
    bdoc.trailer.set("Root", bcat);
    let mut bbytes = Vec::new();
    bdoc.save_to(&mut bbytes).unwrap();
    corrupt_object_header_in_pdf(&mut bbytes, bbroken.0);
    let idx_b = try_open_lazy_pdf(&bbytes).unwrap();
    assert_eq!(idx_b.resolve_page(&bbytes, 0).unwrap().width, 5);
    assert!(idx_b.resolve_page(&bbytes, 2).is_none());
    assert!(matches!(
        idx_b.pages.read().unwrap()[2],
        LazyPageSlot::Missing
    ));

    // 4. 非ルート /Pages の不正 /Count（欠落・負数・上限超過・count > 0 かつ空 kids）と /Kids なし空 /Pages
    let make_bad_child = |child_dict: lopdf::Dictionary| -> Vec<u8> {
        let mut d = lopdf::Document::with_version("1.5");
        let r = d.new_object_id();
        let im = add_jpeg_image_obj(&mut d, 6, 6, [1, 2, 3]);
        let p0 = d.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => r,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        });
        let mut cd = child_dict;
        cd.set("Parent", r);
        let bad = d.add_object(lopdf::Object::Dictionary(cd));
        d.objects.insert(
            r,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![p0.into(), bad.into()],
                "Count" => 2,
            }),
        );
        let c = d.add_object(dictionary! { "Type" => "Catalog", "Pages" => r });
        d.trailer.set("Root", c);
        let mut out = Vec::new();
        d.save_to(&mut out).unwrap();
        out
    };
    for bad_dict in [
        dictionary! { "Type" => "Pages", "Kids" => vec![] },
        dictionary! { "Type" => "Pages", "Kids" => vec![], "Count" => -1 },
        dictionary! { "Type" => "Pages", "Kids" => vec![], "Count" => (MAX_LAZY_PDF_PAGES + 1) as i64 },
        dictionary! { "Type" => "Pages", "Kids" => vec![], "Count" => 1 },
    ] {
        let bad_bytes = make_bad_child(bad_dict);
        let idx_bad = try_open_lazy_pdf(&bad_bytes).unwrap();
        assert!(idx_bad.resolve_page(&bad_bytes, 1).is_none());
        assert!(matches!(
            idx_bad.pages.read().unwrap()[1],
            LazyPageSlot::Missing
        ));
    }

    // 5. ルートのみ /Kids なし・/Count 0 は拒否
    let mut empty_root = lopdf::Document::with_version("1.5");
    let er = empty_root.add_object(dictionary! {
        "Type" => "Pages",
        "Count" => 0,
    });
    let ec = empty_root.add_object(dictionary! { "Type" => "Catalog", "Pages" => er });
    empty_root.trailer.set("Root", ec);
    let mut er_bytes = Vec::new();
    empty_root.save_to(&mut er_bytes).unwrap();
    assert!(try_open_lazy_pdf(&er_bytes).is_none());
}

#[test]
fn test_lazy_pdf_pages_tree_depth_boundary() {
    let build_deep = |max_depth: usize| -> Vec<u8> {
        let mut doc = lopdf::Document::with_version("1.5");
        let img = add_jpeg_image_obj(&mut doc, 4, 4, [100, 100, 100]);
        let mut child_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img } },
        });
        // depth 0..=max_depth の合計 (max_depth + 1) 段の /Pages ノードを作成
        for _ in 0..=max_depth {
            let parent_id = doc.new_object_id();
            if let Ok(d) = doc.get_object_mut(child_id).and_then(|o| o.as_dict_mut()) {
                d.set("Parent", parent_id);
            }
            doc.objects.insert(
                parent_id,
                lopdf::Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![child_id.into()],
                    "Count" => 1,
                }),
            );
            child_id = parent_id;
        }
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => child_id });
        doc.trailer.set("Root", cat);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    };

    let ok_bytes = build_deep(MAX_PAGES_TREE_DEPTH);
    let ok_idx = try_open_lazy_pdf(&ok_bytes).unwrap();
    assert_eq!(ok_idx.resolve_page(&ok_bytes, 0).unwrap().width, 4);

    let too_deep_bytes = build_deep(MAX_PAGES_TREE_DEPTH + 1);
    assert!(try_open_lazy_pdf(&too_deep_bytes).is_none());
}

#[test]
fn test_lazy_pdf_objstm_nested_tree_non_image_and_cycle() {
    let jpg0 = make_jpeg_bytes(8, 10, [200, 10, 10]);
    let jpg2 = make_jpeg_bytes(6, 12, [10, 200, 10]);

    let build_objstm_pdf = |objstm_objs: &[(u32, &str)], images: &[(u32, &[u8])]| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n");
        let mut offsets: Vec<(u32, usize)> = Vec::new();

        for &(img_id, jpg) in images {
            offsets.push((img_id, out.len()));
            let (w, h) = if img_id == 6 { (8, 10) } else { (6, 12) };
            out.extend_from_slice(
                format!(
                    "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                    jpg.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(jpg);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        }

        let mut header = String::new();
        let mut body = String::new();
        for (num, content) in objstm_objs {
            header.push_str(&format!("{num} {} ", body.len()));
            body.push_str(content);
            body.push('\n');
        }
        let first = header.len();
        let mut stm = header.into_bytes();
        stm.extend_from_slice(body.as_bytes());
        offsets.push((20, out.len()));
        out.extend_from_slice(
            format!(
                "20 0 obj\n<< /Type /ObjStm /N {} /First {first} /Length {} >>\nstream\n",
                objstm_objs.len(),
                stm.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&stm);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        let xref_offset = out.len();
        let mut xref_data = Vec::new();
        let push = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
            buf.push(ty);
            buf.extend_from_slice(&f1.to_be_bytes());
            buf.push(f2);
        };
        push(&mut xref_data, 0, 0, 255); // 0
        for id in 1..=21u32 {
            if let Some(pos) = objstm_objs.iter().position(|(k, _)| *k == id) {
                push(&mut xref_data, 2, 20, pos as u8);
            } else if id == 21 {
                push(&mut xref_data, 1, xref_offset as u32, 0);
            } else if let Some(&(_, off)) = offsets.iter().find(|(k, _)| *k == id) {
                push(&mut xref_data, 1, off as u32, 0);
            } else {
                push(&mut xref_data, 0, 0, 0);
            }
        }
        out.extend_from_slice(
            format!(
                "21 0 obj\n<< /Type /XRef /Size 22 /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n",
                xref_data.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&xref_data);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        out.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
        out
    };

    // ネスト /Pages + /Rotate・/Resources 継承 + 非画像ページの負キャッシュ
    let nested_bytes = build_objstm_pdf(
        &[
            (1, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 3 >>"),
            (3, "<< /Type /Pages /Parent 2 0 R /Rotate 90 /Kids [5 0 R 8 0 R] /Count 2 >>"),
            (4, "<< /Type /Pages /Parent 2 0 R /Resources << /XObject << /Im2 7 0 R >> >> /Kids [9 0 R] /Count 1 >>"),
            (5, "<< /Type /Page /Parent 3 0 R /Resources << /XObject << /Im0 6 0 R >> >> >>"),
            (8, "<< /Type /Page /Parent 3 0 R /Resources << >> >>"),
            (9, "<< /Type /Page /Parent 4 0 R >>"),
        ],
        &[(6, &jpg0), (7, &jpg2)],
    );
    let idx = try_open_lazy_pdf(&nested_bytes).unwrap();
    assert_eq!(idx.entries.len(), 3);
    let r0 = idx.resolve_page(&nested_bytes, 0).unwrap();
    assert_eq!((r0.width, r0.height, r0.rotation), (8, 10, 90));
    assert!(idx.resolve_page(&nested_bytes, 1).is_none());
    assert!(matches!(idx.pages.read().unwrap()[1], LazyPageSlot::Missing));
    let r2 = idx.resolve_page(&nested_bytes, 2).unwrap();
    assert_eq!((r2.width, r2.height, r2.rotation), (6, 12, 0));

    // 循環 /Pages（ObjStm）
    let cycle_bytes = build_objstm_pdf(
        &[
            (1, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (3, "<< /Type /Pages /Parent 2 0 R /Kids [2 0 R] /Count 1 >>"),
        ],
        &[],
    );
    assert!(try_open_lazy_pdf(&cycle_bytes).is_none());
}

#[test]
fn test_lazy_pdf_objstm_indirect_length_cycle_and_huge_n_rejected() {
    // 1. ObjStm 自身の内部オブジェクトを参照する /Length 循環でスタックオーバーフローせず None を返す
    let build_objstm_with_header = |n: &str, first: &str, length: &str, body: &[u8]| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n");
        let objstm_off = out.len();
        out.extend_from_slice(
            format!(
                "10 0 obj\n<< /Type /ObjStm /N {n} /First {first} /Length {length} >>\nstream\n"
            )
            .as_bytes(),
        );
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        let xref_off = out.len();
        let mut xref_data = Vec::new();
        let push = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
            buf.push(ty);
            buf.extend_from_slice(&f1.to_be_bytes());
            buf.push(f2);
        };
        push(&mut xref_data, 0, 0, 255); // 0
        push(&mut xref_data, 2, 10, 0); // 1 -> objstm 10
        for _ in 2..10 {
            push(&mut xref_data, 0, 0, 0);
        }
        push(&mut xref_data, 1, objstm_off as u32, 0); // 10
        push(&mut xref_data, 1, xref_off as u32, 0); // 11
        out.extend_from_slice(
            format!(
                "11 0 obj\n<< /Type /XRef /Size 12 /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n",
                xref_data.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&xref_data);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        out.extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());
        out
    };

    let cyclic_body = b"1 0 << /Type /Catalog >>";
    let cyclic_pdf =
        build_objstm_with_header("1", "4", "1 0 R", cyclic_body);
    assert!(try_open_lazy_pdf(&cyclic_pdf).is_none());

    // 2. /N が巨大値（capacity overflow / OOM DoS）または first/3 超過でもパニックせず None
    let huge_n = (MAX_OBJSTM_ENTRIES + 1).to_string();
    let huge_pdf = build_objstm_with_header(&huge_n, "10", "5", b"1 0  ");
    assert!(try_open_lazy_pdf(&huge_pdf).is_none());

    let too_many_for_first = build_objstm_with_header("10", "12", "12", b"1 0 2 0 3 0 ");
    assert!(try_open_lazy_pdf(&too_many_for_first).is_none());

    // 3. 空 ObjStm (/N 0 /First 0) はクラッシュせず正常に load_objstm を抜ける（Catalog 欠落のため open は None）
    let empty_objstm_pdf = build_objstm_with_header("0", "0", "0", b"");
    let mut state = LazyPdfReaderState::default();
    let mut reader = LazyPdfReader::from_bytes(&empty_objstm_pdf, &mut state).unwrap();
    assert_eq!(reader.load_objstm(10, 0), Some(()));
}

#[test]
fn test_lazy_pdf_xref_prev_errors_xrefstm_and_free_override() {
    let jpg = make_jpeg_bytes(4, 4, [10, 20, 30]);
    let make_classic_with_trailer = |extra_trailer: &str| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n");
        let o1 = out.len();
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let o2 = out.len();
        out.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        let o3 = out.len();
        out.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im0 4 0 R >> >> >>\nendobj\n",
        );
        let o4 = out.len();
        out.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpg.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&jpg);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        let xref_off = out.len();
        out.extend_from_slice(
            format!(
                "xref\n0 5\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n{o3:010} 00000 n \n{o4:010} 00000 n \ntrailer\n<< /Size 5 /Root 1 0 R {extra_trailer} >>\nstartxref\n{xref_off}\n%%EOF\n"
            )
            .as_bytes(),
        );
        out
    };

    // /Prev が範囲外・非整数・/XRefStm 存在時はすべて None でフォールバック
    assert!(try_open_lazy_pdf(&make_classic_with_trailer("/Prev 9999999")).is_none());
    assert!(try_open_lazy_pdf(&make_classic_with_trailer("/Prev null")).is_none());
    assert!(try_open_lazy_pdf(&make_classic_with_trailer("/XRefStm 10")).is_none());

    // /Prev チェーンが MAX_XREF_PREV_DEPTH を超える場合も None
    let mut chain = make_classic_with_trailer("");
    let mut prev_off = {
        let s = String::from_utf8_lossy(&chain);
        s.rfind("startxref").and_then(|i| {
            s[i + 9..].split_whitespace().next()?.parse::<usize>().ok()
        }).unwrap()
    };
    for _ in 0..MAX_XREF_PREV_DEPTH {
        let new_xref_off = chain.len();
        chain.extend_from_slice(
            format!(
                "xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 5 /Root 1 0 R /Prev {prev_off} >>\nstartxref\n{new_xref_off}\n%%EOF\n"
            )
            .as_bytes(),
        );
        prev_off = new_xref_off;
    }
    assert!(try_open_lazy_pdf(&chain).is_none());

    // 増分更新の古典 xref `f` が旧版 `n` を復活させないこと
    let mut inc_classic = make_classic_with_trailer("");
    let base_xref_off = {
        let s = String::from_utf8_lossy(&inc_classic);
        s.rfind("startxref").and_then(|i| {
            s[i + 9..].split_whitespace().next()?.parse::<usize>().ok()
        }).unwrap()
    };
    let new_xref_off = inc_classic.len();
    inc_classic.extend_from_slice(
        format!(
            "xref\n4 1\n0000000000 00001 f \ntrailer\n<< /Size 5 /Root 1 0 R /Prev {base_xref_off} >>\nstartxref\n{new_xref_off}\n%%EOF\n"
        )
        .as_bytes(),
    );
    let mut state_c = LazyPdfReaderState::default();
    let mut reader_c = LazyPdfReader::from_bytes(&inc_classic, &mut state_c).unwrap();
    assert!(reader_c.get_object(4).is_none());
    assert!(matches!(reader_c.state.xref.get(&4), Some(XrefEntry::Free)));

    // XRef ストリーム: /XRefStm 拒否、type 0 による旧版 type 1 の無効化
    let build_xref_stm_pdf = |extra_dict: &str, type4: u8, prev_opt: Option<usize>| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n");
        let o1 = out.len();
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let o2 = out.len();
        out.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        let o3 = out.len();
        out.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im0 4 0 R >> >> >>\nendobj\n",
        );
        let o4 = out.len();
        out.extend_from_slice(b"4 0 obj\n<< /Length 0 >>\nstream\n\nendstream\nendobj\n");
        let xref1 = out.len();
        let mut data1 = Vec::new();
        let push = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
            buf.push(ty);
            buf.extend_from_slice(&f1.to_be_bytes());
            buf.push(f2);
        };
        push(&mut data1, 0, 0, 255);
        push(&mut data1, 1, o1 as u32, 0);
        push(&mut data1, 1, o2 as u32, 0);
        push(&mut data1, 1, o3 as u32, 0);
        push(&mut data1, 1, o4 as u32, 0);
        push(&mut data1, 1, xref1 as u32, 0);
        out.extend_from_slice(
            format!(
                "5 0 obj\n<< /Type /XRef /Size 6 /W [1 4 1] /Root 1 0 R {extra_dict} /Length {} >>\nstream\n",
                data1.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&data1);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        let final_xref = if let Some(_p) = prev_opt {
            let xref2 = out.len();
            let mut data2 = Vec::new();
            push(&mut data2, type4, 0, 1);
            out.extend_from_slice(
                format!(
                    "6 0 obj\n<< /Type /XRef /Size 7 /Index [4 1] /W [1 4 1] /Root 1 0 R /Prev {xref1} /Length {} >>\nstream\n",
                    data2.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&data2);
            out.extend_from_slice(b"\nendstream\nendobj\n");
            xref2
        } else {
            xref1
        };
        out.extend_from_slice(format!("startxref\n{final_xref}\n%%EOF\n").as_bytes());
        out
    };

    let xrefstm_reject = build_xref_stm_pdf("/XRefStm 10", 0, None);
    assert!(try_open_lazy_pdf(&xrefstm_reject).is_none());

    let inc_xrefstm = build_xref_stm_pdf("", 0, Some(1));
    let mut state_x = LazyPdfReaderState::default();
    let mut reader_x = LazyPdfReader::from_bytes(&inc_xrefstm, &mut state_x).unwrap();
    assert!(reader_x.get_object(4).is_none());
    assert!(matches!(reader_x.state.xref.get(&4), Some(XrefEntry::Free)));
}

#[test]
fn test_lazy_pdf_first_page_helper_and_xref_overflow_guard() {
    let pdf_bytes = build_sample_pdf(false);
    let (first, count) = try_open_lazy_pdf_first_page(&pdf_bytes).unwrap();
    assert_eq!((first.width, first.height, count), (8, 12, 2));

    // start_num + i が u32::MAX を超える場合はパニックせず None
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.5\n");
    let xref_off = out.len();
    out.extend_from_slice(
        format!(
            "xref\n4294967295 2\n0000000000 65535 f \n0000000000 65535 f \ntrailer\n<< /Size 1 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n"
        )
        .as_bytes(),
    );
    assert!(try_open_lazy_pdf(&out).is_none());
}

#[test]
fn test_lazy_pdf_cross_objstm_length_depth_limit() {
    // 異なる ObjStm を MAX_REF_DEPTH 超跨ぐ間接 /Length 連鎖でも無限再帰せず None を返す
    let chain_len = MAX_REF_DEPTH + 3;
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.5\n");

    let mut objstm_offsets = Vec::with_capacity(chain_len);
    for i in 0..chain_len {
        let objstm_num = 100 + i as u32;
        let contained_num = 1 + i as u32;
        let body = if i + 1 < chain_len {
            let next_ref = contained_num + 1;
            format!("{contained_num} 0 << /Type /Catalog /Ref {next_ref} 0 R >>")
        } else {
            format!("{contained_num} 0 16")
        };
        let first = format!("{contained_num} 0 ").len();
        let length_str = if i + 1 < chain_len {
            format!("{} 0 R", contained_num + 1)
        } else {
            body.len().to_string()
        };
        objstm_offsets.push((objstm_num, out.len()));
        out.extend_from_slice(
            format!(
                "{objstm_num} 0 obj\n<< /Type /ObjStm /N 1 /First {first} /Length {length_str} >>\nstream\n{body}\nendstream\nendobj\n"
            )
            .as_bytes(),
        );
    }

    let xref_num = 100 + chain_len as u32;
    let size = xref_num + 1;
    let xref_off = out.len();
    let mut xref_data = Vec::new();
    let push = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
        buf.push(ty);
        buf.extend_from_slice(&f1.to_be_bytes());
        buf.push(f2);
    };
    for obj in 0..size {
        if obj >= 1 && obj <= chain_len as u32 {
            let target_objstm = 100 + (obj - 1);
            push(&mut xref_data, 2, target_objstm, 0);
        } else if let Some(&(_, off)) = objstm_offsets.iter().find(|&&(n, _)| n == obj) {
            push(&mut xref_data, 1, off as u32, 0);
        } else if obj == xref_num {
            push(&mut xref_data, 1, xref_off as u32, 0);
        } else {
            push(&mut xref_data, 0, 0, 0);
        }
    }
    out.extend_from_slice(
        format!(
            "{xref_num} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n",
            xref_data.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&xref_data);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    out.extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());

    let mut state = LazyPdfReaderState::default();
    let mut reader = LazyPdfReader::from_bytes(&out, &mut state).unwrap();
    assert!(reader.get_object(1).is_none());
    assert!(state.loading_objstms.is_empty());
}

#[test]
fn test_lazy_pdf_non_root_subtree_is_flat_demotion() {
    // Root(Count=6) -> [p0(w=20), sub(Count=4), p5(w=25)]
    // sub(Count=4)  -> [sa(w=21), inner(Count=2: sb=22, sc=23), sd(w=24), empty(Count=0)]
    let mut doc = lopdf::Document::with_version("1.5");
    let root_id = doc.new_object_id();
    let sub_id = doc.new_object_id();
    let inner_id = doc.new_object_id();
    let empty_id = doc.add_object(dictionary! {
        "Type" => "Pages",
        "Parent" => sub_id,
        "Kids" => Vec::<lopdf::Object>::new(),
        "Count" => 0,
    });
    let mk_page = |doc: &mut lopdf::Document, parent: ObjId, w: i64| -> ObjId {
        let img = add_jpeg_image_obj(doc, w as u32, 4, [w as u8, 50, 50]);
        doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => parent,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img } },
        })
    };
    let p0 = mk_page(&mut doc, root_id, 20);
    let sa = mk_page(&mut doc, sub_id, 21);
    let sb = mk_page(&mut doc, inner_id, 22);
    let sc = mk_page(&mut doc, inner_id, 23);
    let sd = mk_page(&mut doc, sub_id, 24);
    let p5 = mk_page(&mut doc, root_id, 25);
    doc.objects.insert(
        inner_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => sub_id,
            "Kids" => vec![sb.into(), sc.into()],
            "Count" => 2,
        }),
    );
    doc.objects.insert(
        sub_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Parent" => root_id,
            "Kids" => vec![sa.into(), inner_id.into(), sd.into(), empty_id.into()],
            "Count" => 4,
        }),
    );
    doc.objects.insert(
        root_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![p0.into(), sub_id.into(), p5.into()],
            "Count" => 6,
        }),
    );
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
    doc.trailer.set("Root", cat);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    let idx = try_open_lazy_pdf(&bytes).unwrap();
    assert_eq!(idx.resolve_page(&bytes, 0).unwrap().width, 20);
    assert_eq!(idx.resolve_page(&bytes, 1).unwrap().width, 21); // sub.kid_counts[0] = Some(1)
    assert_eq!(idx.resolve_page(&bytes, 5).unwrap().width, 25); // ルート外（p5）
    // sub がまだ is_flat=true の間に index 3 (sub 内 target=2) へ飛ぶと sd(24) が仮キャッシュされる
    assert_eq!(idx.resolve_page(&bytes, 3).unwrap().width, 24);
    // index 2 (sub 内 target=1 = inner) により sub のみ降格し、[2, 5) が無効化される
    assert_eq!(idx.resolve_page(&bytes, 2).unwrap().width, 22);
    {
        let guard = idx.pages.read().unwrap();
        assert!(matches!(guard[0], LazyPageSlot::Resolved(ref p) if p.width == 20));
        assert!(matches!(guard[1], LazyPageSlot::Resolved(ref p) if p.width == 21));
        assert!(matches!(guard[3], LazyPageSlot::Unresolved));
        assert!(matches!(guard[4], LazyPageSlot::Unresolved));
        assert!(matches!(guard[5], LazyPageSlot::Resolved(ref p) if p.width == 25));
    }
    assert_eq!(idx.resolve_page(&bytes, 3).unwrap().width, 23);
    assert_eq!(idx.resolve_page(&bytes, 4).unwrap().width, 24);
}
