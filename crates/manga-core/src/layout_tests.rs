use super::*;

#[test]
fn test_single_page_mode() {
    let engine = LayoutEngine::default();
    let spreads = engine.calculate_spreads(5, &[], ViewMode::Single, true);

    assert_eq!(spreads.len(), 5);
    for (i, spread) in spreads.iter().enumerate() {
        assert_eq!(*spread, PageSpread::Single { page_index: i });
    }
}

#[test]
fn test_spread_mode_with_cover() {
    let engine = LayoutEngine::new();
    // 5ページの書籍、すべて縦長（横長ではない）
    let dims = vec![Some(ImageDimension::new(800, 1200)); 5];
    let spreads = engine.calculate_spreads(5, &dims, ViewMode::Spread, true);

    // 表紙(0) -> [1, 2] -> [3, 4] 計3スプレッド
    assert_eq!(spreads.len(), 3);
    assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
    assert_eq!(
        spreads[1],
        PageSpread::Spread {
            right_page: Some(1),
            left_page: Some(2)
        }
    );
    assert_eq!(
        spreads[2],
        PageSpread::Spread {
            right_page: Some(3),
            left_page: Some(4)
        }
    );
}

#[test]
fn test_spread_mode_landscape_detection() {
    let engine = LayoutEngine::new();
    // 0: 表紙(縦)
    // 1: 縦
    // 2: 見開きぶち抜き(横長: 1600x1200 => ratio 1.33 > 1.15)
    // 3: 縦
    // 4: 縦
    let dims = vec![
        Some(ImageDimension::new(800, 1200)),
        Some(ImageDimension::new(800, 1200)),
        Some(ImageDimension::new(1600, 1200)),
        Some(ImageDimension::new(800, 1200)),
        Some(ImageDimension::new(800, 1200)),
    ];

    let spreads = engine.calculate_spreads(5, &dims, ViewMode::Spread, true);

    // 0: 表紙単独 (0)
    // 1: 1ページ目は次が横長なので単独表示 (1)
    // 2: 2ページ目は横長なので単独全幅表示 (2)
    // 3: 3ページ目と4ページ目が見開き (right: 3, left: 4)
    assert_eq!(spreads.len(), 4);
    assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
    assert_eq!(spreads[1], PageSpread::Single { page_index: 1 });
    assert_eq!(spreads[2], PageSpread::Single { page_index: 2 });
    assert_eq!(
        spreads[3],
        PageSpread::Spread {
            right_page: Some(3),
            left_page: Some(4)
        }
    );
}

#[test]
fn test_find_spread_index() {
    let engine = LayoutEngine::new();
    let dims = vec![Some(ImageDimension::new(800, 1200)); 4];
    let spreads = engine.calculate_spreads(4, &dims, ViewMode::Spread, true);
    // spreads:
    // [0] -> Single(0) (表紙)
    // [1] -> Spread(right: 1, left: 2)
    // [2] -> Single(3) (裏表紙・余った最後の1ページ)

    assert_eq!(LayoutEngine::find_spread_index(&spreads, 0), Some(0));
    assert_eq!(LayoutEngine::find_spread_index(&spreads, 1), Some(1));
    assert_eq!(LayoutEngine::find_spread_index(&spreads, 2), Some(1));
    assert_eq!(LayoutEngine::find_spread_index(&spreads, 3), Some(2));
    assert_eq!(LayoutEngine::find_spread_index(&spreads, 99), None);
}

#[test]
fn test_spread_mode_odd_last_page_becomes_single() {
    let engine = LayoutEngine::new();
    // 4ページ: 0(表紙) -> [1, 2](見開き) -> 3(裏表紙/余り)
    let dims = vec![Some(ImageDimension::new(800, 1200)); 4];
    let spreads = engine.calculate_spreads(4, &dims, ViewMode::Spread, true);

    assert_eq!(spreads.len(), 3);
    assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
    assert_eq!(
        spreads[1],
        PageSpread::Spread {
            right_page: Some(1),
            left_page: Some(2)
        }
    );
    assert_eq!(spreads[2], PageSpread::Single { page_index: 3 });
}

#[test]
fn test_calculate_spreads_with_anchor_step_one_page() {
    // 途中に横長画像があっても anchor_page を指定すれば確実にそのページを右ページとする見開きが構成されることを検証
    let engine = LayoutEngine::new();
    let portrait = Some(ImageDimension::new(800, 1200));
    let landscape = Some(ImageDimension::new(1600, 1200));

    // 0:縦, 1:横長, 2:縦, 3:縦, 4:縦, 5:縦
    let dims = vec![portrait, landscape, portrait, portrait, portrait, portrait];

    // 通常時 (anchor = None): [0], [1(横)], [2, 3], [4, 5]
    let normal = engine.calculate_spreads_with_anchor(6, &dims, ViewMode::Spread, true, None);
    assert_eq!(
        normal,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Single { page_index: 1 },
            PageSpread::Spread {
                right_page: Some(2),
                left_page: Some(3)
            },
            PageSpread::Spread {
                right_page: Some(4),
                left_page: Some(5)
            },
        ]
    );

    // [2, 3] 表示中に「1ページ進む」を実行 -> anchor = Some(3)
    // 期待結果: [0], [1(横)], [2(単独)], [3, 4], [5(単独)]
    let stepped =
        engine.calculate_spreads_with_anchor(6, &dims, ViewMode::Spread, true, Some(3));
    assert_eq!(
        stepped,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Single { page_index: 1 },
            PageSpread::Single { page_index: 2 },
            PageSpread::Spread {
                right_page: Some(3),
                left_page: Some(4)
            },
            PageSpread::Single { page_index: 5 },
        ]
    );
    assert_eq!(LayoutEngine::find_spread_index(&stepped, 3), Some(3));
}

fn portrait_dims(count: usize) -> Vec<Option<ImageDimension>> {
    vec![Some(ImageDimension::new(800, 1200)); count]
}

#[test]
fn test_auto_left_second_page_body_starts_left_solo() {
    let engine = LayoutEngine::with_options(true);
    let portrait = portrait_dims(6);
    let spreads = engine.calculate_spreads_full(
        6,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 1,
                pair_prev_with_body: false,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Spread {
                right_page: None,
                left_page: Some(1),
            },
            PageSpread::Spread {
                right_page: Some(2),
                left_page: Some(3),
            },
            PageSpread::Spread {
                right_page: Some(4),
                left_page: Some(5),
            },
        ]
    );
}

#[test]
fn test_auto_left_second_page_flap_pairs_with_body() {
    let engine = LayoutEngine::with_options(true);
    let portrait = portrait_dims(6);
    let spreads = engine.calculate_spreads_full(
        6,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 2,
                pair_prev_with_body: true,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Spread {
                right_page: Some(1),
                left_page: Some(2),
            },
            PageSpread::Spread {
                right_page: Some(3),
                left_page: Some(4),
            },
            PageSpread::Single { page_index: 5 },
        ]
    );
}

#[test]
fn test_auto_left_second_page_skips_obi_then_pairs_flap() {
    let engine = LayoutEngine::with_options(true);
    let portrait = portrait_dims(6);
    let spreads = engine.calculate_spreads_full(
        6,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 3,
                pair_prev_with_body: true,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
    assert_eq!(spreads[1], PageSpread::Single { page_index: 1 });
    assert_eq!(
        spreads[2],
        PageSpread::Spread {
            right_page: Some(2),
            left_page: Some(3),
        }
    );
}

#[test]
fn test_auto_left_second_page_disabled_respects_explicit_spec() {
    // auto_left_second_page = false 時: front_matter が None なら通常見開き、明示 Some(spec) は適用される（MV-072）
    let engine_disabled = LayoutEngine::with_options(false);
    let portrait = portrait_dims(6);
    let spreads_auto = engine_disabled.calculate_spreads_full(
        6,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions::default(),
    );
    assert_eq!(
        spreads_auto[1],
        PageSpread::Spread {
            right_page: Some(1),
            left_page: Some(2),
        }
    );

    let spreads_explicit = engine_disabled.calculate_spreads_full(
        6,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 1,
                pair_prev_with_body: false,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads_explicit[1],
        PageSpread::Spread {
            right_page: None,
            left_page: Some(1),
        }
    );
}

#[test]
fn test_auto_left_second_page_landscape_second_is_solo() {
    let engine = LayoutEngine::with_options(true);
    let mut dims = portrait_dims(6);
    dims[1] = Some(ImageDimension::new(1600, 1200));
    let spreads = engine.calculate_spreads_full(
        6,
        &dims,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 1,
                pair_prev_with_body: false,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
    assert_eq!(spreads[1], PageSpread::Single { page_index: 1 });
    assert_eq!(
        spreads[2],
        PageSpread::Spread {
            right_page: Some(2),
            left_page: Some(3),
        }
    );
}

#[test]
fn test_auto_left_second_page_video_pages_are_solo() {
    let engine = LayoutEngine::with_options(true);
    let portrait = portrait_dims(6);
    let spreads = engine.calculate_spreads_full(
        6,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 1,
                pair_prev_with_body: false,
            }),
            video_pages: &[1, 3],
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Single { page_index: 1 },
            PageSpread::Single { page_index: 2 },
            PageSpread::Single { page_index: 3 },
            PageSpread::Spread {
                right_page: Some(4),
                left_page: Some(5),
            },
        ]
    );
}

#[test]
fn test_auto_left_second_page_manual_anchor_takes_precedence() {
    let engine = LayoutEngine::with_options(true);
    let portrait = portrait_dims(6);
    let spreads = engine.calculate_spreads_full(
        6,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            anchor_page: Some(2),
            front_matter: Some(FrontMatterSpec {
                body_start: 1,
                pair_prev_with_body: false,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads,
        vec![
            PageSpread::Spread {
                right_page: Some(0),
                left_page: Some(1),
            },
            PageSpread::Spread {
                right_page: Some(2),
                left_page: Some(3),
            },
            PageSpread::Spread {
                right_page: Some(4),
                left_page: Some(5),
            },
        ]
    );
}

#[test]
fn test_auto_left_second_page_two_page_book() {
    let engine = LayoutEngine::with_options(true);
    let portrait = portrait_dims(2);
    let spreads = engine.calculate_spreads_full(
        2,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 1,
                pair_prev_with_body: false,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Single { page_index: 1 },
        ]
    );
}

#[test]
fn test_last_page_after_front_matter_becomes_single() {
    let engine = LayoutEngine::with_options(true);
    let portrait = portrait_dims(5);

    // ケース B: 動画ページ連続後に最終ページが body_start になる場合
    let spreads_video = engine.calculate_spreads_full(
        5,
        &portrait,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 4,
                pair_prev_with_body: false,
            }),
            video_pages: &[1, 2, 3],
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads_video,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Single { page_index: 1 },
            PageSpread::Single { page_index: 2 },
            PageSpread::Single { page_index: 3 },
            PageSpread::Single { page_index: 4 },
        ]
    );

    // ケース C: pair_prev_with_body = true でも直前ページが横長または動画の場合
    let mut dims_3p = portrait_dims(3);
    dims_3p[1] = Some(ImageDimension::new(1600, 1200));
    let spreads_landscape_prev = engine.calculate_spreads_full(
        3,
        &dims_3p,
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 2,
                pair_prev_with_body: true,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads_landscape_prev,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Single { page_index: 1 },
            PageSpread::Single { page_index: 2 },
        ]
    );

    // ケース D: body_start が最終ページ番号以上にクランプされる場合
    let spreads_clamped = engine.calculate_spreads_full(
        4,
        &portrait_dims(4),
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 5,
                pair_prev_with_body: false,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads_clamped,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Single { page_index: 1 },
            PageSpread::Single { page_index: 2 },
            PageSpread::Single { page_index: 3 },
        ]
    );

    // 中間ページの左単独開始は従来どおり維持されること
    let spreads_mid = engine.calculate_spreads_full(
        3,
        &portrait_dims(3),
        ViewMode::Spread,
        true,
        SpreadLayoutOptions {
            front_matter: Some(FrontMatterSpec {
                body_start: 1,
                pair_prev_with_body: false,
            }),
            ..SpreadLayoutOptions::default()
        },
    );
    assert_eq!(
        spreads_mid,
        vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Spread {
                right_page: None,
                left_page: Some(1),
            },
            PageSpread::Single { page_index: 2 },
        ]
    );
}

#[test]
fn test_view_mode_serde() {
    let mode_spread: ViewMode = serde_json::from_str(r#""Spread""#).unwrap();
    assert_eq!(mode_spread, ViewMode::Spread);

    let mode_single: ViewMode = serde_json::from_str(r#""Single""#).unwrap();
    assert_eq!(mode_single, ViewMode::Single);

    assert!(serde_json::from_str::<ViewMode>(r#""Auto""#).is_err());
}

/// テスト用の非圧縮 24-bit BMP 画像バイナリ（Top-Down）を生成するヘルパー
fn create_test_bmp(
    width: u32,
    height: u32,
    mut pixel_fn: impl FnMut(u32, u32) -> [u8; 3],
) -> Vec<u8> {
    let row_bytes = (width * 3) as usize;
    let row_padded = (row_bytes + 3) & !3;
    let image_size = (row_padded * height as usize) as u32;
    let file_size = 54 + image_size;

    let mut buf = Vec::with_capacity(file_size as usize);
    // BITMAPFILEHEADER (14 bytes)
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes)
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(width as i32).to_le_bytes());
    buf.extend_from_slice(&(-(height as i32)).to_le_bytes()); // Top-Down
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&24u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&image_size.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());

    for y in 0..height {
        for x in 0..width {
            let [r, g, b] = pixel_fn(x, y);
            buf.push(b);
            buf.push(g);
            buf.push(r);
        }
        buf.resize(buf.len() + (row_padded - row_bytes), 0);
    }
    buf
}

#[test]
fn test_classify_vertical_page_landscape_is_landscape() {
    let landscape_white = create_test_bmp(200, 100, |_, _| [255, 255, 255]);
    assert_eq!(
        classify_vertical_page_fast(&landscape_white).0,
        FastPageClass::Landscape
    );

    let landscape_flap_like = create_test_bmp(200, 100, |x, y| {
        if x < 50 {
            [255, 255, 255]
        } else {
            [((x + y) % 200) as u8, 100, 50]
        }
    });
    assert_eq!(
        classify_vertical_page_fast(&landscape_flap_like).0,
        FastPageClass::Landscape
    );
}

#[test]
fn test_classify_vertical_page_endpaper_all_solid_colors() {
    let white_endpaper = create_test_bmp(120, 180, |_, _| [250, 250, 250]);
    assert_eq!(
        classify_vertical_page_fast(&white_endpaper).0,
        FastPageClass::Endpaper
    );

    let black_endpaper = create_test_bmp(120, 180, |_, _| [10, 10, 10]);
    assert_eq!(
        classify_vertical_page_fast(&black_endpaper).0,
        FastPageClass::Endpaper
    );

    let yellow_endpaper = create_test_bmp(120, 180, |x, y| {
        let noise = ((x + y) % 5) as u8;
        [240 + noise, 210 + noise, 30 + noise]
    });
    assert_eq!(
        classify_vertical_page_fast(&yellow_endpaper).0,
        FastPageClass::Endpaper
    );

    let bordered_color_endpaper = create_test_bmp(200, 300, |x, y| {
        if !(4..196).contains(&x) || !(6..294).contains(&y) {
            [255, 255, 255]
        } else {
            [180, 50, 60]
        }
    });
    assert_eq!(
        classify_vertical_page_fast(&bordered_color_endpaper).0,
        FastPageClass::Endpaper
    );
}

#[test]
fn test_classify_vertical_page_flap_and_body() {
    let left_flap = create_test_bmp(200, 300, |x, y| {
        if x < 50 {
            [255, 255, 255]
        } else if (x + y) % 7 == 0 {
            [20, 20, 20]
        } else {
            [200, 120, 80]
        }
    });
    assert_eq!(
        classify_vertical_page_fast(&left_flap).0,
        FastPageClass::Flap
    );

    let right_flap = create_test_bmp(200, 300, |x, y| {
        if x >= 150 {
            [0, 0, 0]
        } else if (x + y) % 7 == 0 {
            [20, 20, 20]
        } else {
            [80, 140, 210]
        }
    });
    assert_eq!(
        classify_vertical_page_fast(&right_flap).0,
        FastPageClass::Flap
    );

    let body_title_page = create_test_bmp(200, 300, |x, y| {
        let is_center_text = (60..140).contains(&x) && (120..160).contains(&y);
        let is_frame_line = (y == 30 || y == 270) && (10..190).contains(&x);
        if is_center_text || is_frame_line {
            [15, 15, 15]
        } else {
            [250, 250, 250]
        }
    });
    assert_eq!(
        classify_vertical_page_fast(&body_title_page).0,
        FastPageClass::Body
    );
}

#[test]
fn test_classify_front_matter_skips_landscape_obi() {
    let cover = create_test_bmp(200, 300, |_, _| [100, 120, 200]);
    let landscape_obi = create_test_bmp(300, 100, |_, _| [220, 60, 60]);
    let left_flap = create_test_bmp(200, 300, |x, y| {
        if x < 50 {
            [255, 255, 255]
        } else if (x + y) % 7 == 0 {
            [20, 20, 20]
        } else {
            [200, 120, 80]
        }
    });
    let body = create_test_bmp(200, 300, |x, y| {
        if (60..140).contains(&x) && (120..160).contains(&y) {
            [15, 15, 15]
        } else {
            [250, 250, 250]
        }
    });
    let pages = [cover, landscape_obi, left_flap, body];
    let res = classify_front_matter(pages.len(), |idx| pages.get(idx).cloned()).unwrap();
    assert_eq!(
        res.spec,
        FrontMatterSpec {
            body_start: 3,
            pair_prev_with_body: true,
        }
    );
}

#[test]
fn test_scrubber_and_narrow_right_ratio() {
    let spreads = vec![
        PageSpread::Single { page_index: 0 },
        PageSpread::Spread {
            right_page: Some(1),
            left_page: Some(2),
        },
    ];
    assert_eq!(get_scrubber_page_index(&spreads[0]), 0);
    assert_eq!(get_scrubber_page_index(&spreads[1]), 2);
    assert_eq!(resolve_target_spread_from_scrubber(2, &spreads), 1);

    let left = ImageDimension::new(1000, 1400);
    let narrow_right = ImageDimension::new(500, 1400);
    let boundary_right = ImageDimension::new(850, 1400);
    let normal_right = ImageDimension::new(851, 1400);
    let expected_aspect = 1000.0f32 / 1400.0f32;
    let r_narrow = compute_narrow_right_page_ratio(narrow_right, left).unwrap();
    assert!((r_narrow - expected_aspect).abs() < 1e-6);
    assert!(compute_narrow_right_page_ratio(boundary_right, left).is_some());
    assert!(compute_narrow_right_page_ratio(normal_right, left).is_none());
}
