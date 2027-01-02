use super::*;
use crate::archive::{ArchiveBackend, SupportedFormat};
use image::{ImageBuffer, Rgb};
use sevenz_rust2::encoder_options::AesEncoderOptions;
use sevenz_rust2::{
    ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod, SourceReader,
};
use tempfile::tempdir;

fn make_test_png(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_fn(width, height, |x, _y| {
        // 9x8 縮小後も十分な輝度ダイナミックレンジが残るよう水平グラデーションを付ける
        let ratio = (x * 200) / width.max(1);
        let luma = (20 + ratio).min(255) as u8;
        Rgb([
            luma.saturating_add(color[0] / 8),
            luma.saturating_add(color[1] / 8),
            luma.saturating_add(color[2] / 8),
        ])
    });
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

fn write_non_solid_7z(path: &Path, items: &[(&str, &[u8])]) {
    let mut writer = ArchiveWriter::create(path).unwrap();
    for (name, data) in items {
        let entry = ArchiveEntry::new_file(name);
        writer
            .push_archive_entry(entry, Some(Cursor::new(*data)))
            .unwrap();
    }
    writer.finish().unwrap();
}

fn write_solid_7z(path: &Path, items: &[(&str, &[u8])]) {
    let mut writer = ArchiveWriter::create(path).unwrap();
    let entries: Vec<ArchiveEntry> = items
        .iter()
        .map(|(name, _)| ArchiveEntry::new_file(name))
        .collect();
    let readers: Vec<SourceReader<Cursor<&[u8]>>> = items
        .iter()
        .map(|(_, data)| SourceReader::new(Cursor::new(*data)))
        .collect();
    writer.push_archive_entries(entries, readers).unwrap();
    writer.finish().unwrap();
}

fn write_encrypted_7z(path: &Path, items: &[(&str, &[u8])], encrypt_header: bool) {
    let mut writer = ArchiveWriter::create(path).unwrap();
    writer.set_encrypt_header(encrypt_header);
    writer.set_content_methods(vec![
        AesEncoderOptions::new(Password::from("secret123")).into(),
        EncoderConfiguration::new(EncoderMethod::LZMA2),
    ]);
    for (name, data) in items {
        let entry = ArchiveEntry::new_file(name);
        writer
            .push_archive_entry(entry, Some(Cursor::new(*data)))
            .unwrap();
    }
    writer.finish().unwrap();
}

#[test]
fn test_supported_format_sevenz_and_cb7() {
    assert_eq!(
        SupportedFormat::from_extension("7z"),
        Some(SupportedFormat::SevenZ)
    );
    assert_eq!(
        SupportedFormat::from_extension(".7Z"),
        Some(SupportedFormat::SevenZ)
    );
    assert_eq!(
        SupportedFormat::from_extension("cb7"),
        Some(SupportedFormat::Cb7)
    );
    assert_eq!(
        SupportedFormat::from_extension(".CB7"),
        Some(SupportedFormat::Cb7)
    );
    assert!(SupportedFormat::is_supported_path("C:/Manga/vol01.7z"));
    assert!(SupportedFormat::is_supported_path("C:/Manga/vol01.CB7"));
}

#[test]
fn test_non_solid_sevenz_and_cb7_open_extract_dimensions_and_thumbnail() {
    let dir = tempdir().unwrap();
    let img1 = make_test_png(120, 180, [40, 100, 180]);
    let img2 = make_test_png(200, 150, [180, 80, 60]);
    let img10 = make_test_png(160, 220, [60, 160, 90]);

    for ext in ["7z", "cb7"] {
        let archive_path = dir.path().join(format!("book.{ext}"));
        write_non_solid_7z(
            &archive_path,
            &[
                ("page10.png", &img10),
                ("page2.png", &img2),
                ("page1.png", &img1),
                ("readme.txt", b"ignored"),
            ],
        );

        let archive = MangaArchive::open(&archive_path).unwrap();
        assert_eq!(archive.page_count(), 3);
        assert_eq!(archive.entries()[0].name, "page1.png");
        assert_eq!(archive.entries()[1].name, "page2.png");
        assert_eq!(archive.entries()[2].name, "page10.png");

        if let ArchiveBackend::SevenZ(ref state) = archive.backend {
            assert!(!state.is_page_in_solid_block(0));
            assert!(!state.is_page_in_solid_block(1));
            assert!(!state.is_page_in_solid_block(2));
        } else {
            panic!("Expected ArchiveBackend::SevenZ");
        }

        assert_eq!(archive.extract_page_bytes(0).unwrap(), img1);
        assert_eq!(archive.extract_page_bytes(1).unwrap(), img2);
        assert_eq!(archive.extract_page_bytes(2).unwrap(), img10);

        let dims = archive.get_dimensions_batch(&[0, 1, 2]).unwrap();
        assert_eq!(dims.len(), 3);
        assert_eq!(dims[0], (0, ImageDimension::new(120, 180)));
        assert_eq!(dims[1], (1, ImageDimension::new(200, 150)));
        assert_eq!(dims[2], (2, ImageDimension::new(160, 220)));

        let first = MangaArchive::extract_first_image_fast(&archive_path).unwrap();
        assert_eq!(first, img1);

        let inspect =
            MangaArchive::inspect_and_generate_fast_thumbnail(&archive_path, 300, 300).unwrap();
        assert_eq!(inspect.page_count, 3);
        assert_eq!(inspect.media_type, MediaType::Image);
        assert!(inspect.thumbnail_bytes.is_some());
        assert!(inspect.cover_dhash.is_some());
    }
}

#[test]
fn test_solid_sevenz_in_memory_cache_and_dimensions() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("solid_book.7z");
    let img1 = make_test_png(100, 140, [30, 120, 200]);
    let img2 = make_test_png(240, 160, [200, 100, 50]);
    let img3 = make_test_png(110, 170, [70, 180, 110]);

    write_solid_7z(
        &archive_path,
        &[("03.png", &img3), ("01.png", &img1), ("02.png", &img2)],
    );

    let archive = MangaArchive::open(&archive_path).unwrap();
    assert_eq!(archive.page_count(), 3);

    // オープン直後は遅延展開のため未キャッシュ
    if let ArchiveBackend::SevenZ(ref state) = archive.backend {
        assert!(state.is_page_in_solid_block(0));
        assert!(!state.is_solid_block_cached(0));
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    // ページアクセスから全ページの取得と完了待機を確認
    assert_eq!(archive.extract_page_bytes(2).unwrap(), img3);
    assert_eq!(archive.extract_page_bytes(0).unwrap(), img1);
    assert_eq!(archive.extract_page_bytes(1).unwrap(), img2);

    if let ArchiveBackend::SevenZ(ref state) = archive.backend {
        assert!(state.wait_for_solid_block_completed(0, Duration::from_secs(2)));
        assert!(state.is_solid_block_cached(0));
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    let dims = archive.get_dimensions_batch(&[0, 1, 2]).unwrap();
    assert_eq!(dims[0], (0, ImageDimension::new(100, 140)));
    assert_eq!(dims[1], (1, ImageDimension::new(240, 160)));
    assert_eq!(dims[2], (2, ImageDimension::new(110, 170)));

    let inspect =
        MangaArchive::inspect_and_generate_fast_thumbnail(&archive_path, 300, 300).unwrap();
    assert_eq!(inspect.page_count, 3);
    assert_eq!(inspect.media_type, MediaType::Image);
    assert!(inspect.thumbnail_bytes.is_some());
}

#[test]
fn test_solid_sevenz_cover_returns_immediately_before_pause_window_expires() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("solid_fast_cover.7z");
    let img1 = make_test_png(120, 160, [40, 80, 160]);
    let img2 = make_test_png(120, 160, [80, 160, 40]);
    let img3 = make_test_png(120, 160, [160, 40, 80]);

    // 格納順で 01.png が先頭にある標準的なソリッド書庫
    write_solid_7z(
        &archive_path,
        &[("01.png", &img1), ("02.png", &img2), ("03.png", &img3)],
    );

    let mut archive = MangaArchive::open(&archive_path).unwrap();
    if let ArchiveBackend::SevenZ(ref mut state) = archive.backend {
        // 高負荷環境でのフレーキーを避けるため一時停止ウィンドウに余裕を持たせる
        state.set_pause_window(Duration::from_secs(2));
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    // 表紙（page 0）を要求すると、page 1, 2 の展開完了を待たずに即座に返却される
    let cover_bytes = archive.extract_page_bytes(0).unwrap();
    assert_eq!(cover_bytes, img1);

    if let ArchiveBackend::SevenZ(ref state) = archive.backend {
        // 一時停止ウィンドウ中は表紙1枚のみがキャッシュされており、全展開はまだ完了していない
        assert_eq!(state.cached_page_count_in_block(0), 1);
        assert!(!state.is_solid_block_cached(0));

        // その後、バックグラウンド展開が再開・完了すると全3ページがキャッシュされる
        assert!(state.wait_for_solid_block_completed(0, Duration::from_secs(5)));
        assert_eq!(state.cached_page_count_in_block(0), 3);
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    assert_eq!(archive.extract_page_bytes(1).unwrap(), img2);
    assert_eq!(archive.extract_page_bytes(2).unwrap(), img3);
}

#[test]
fn test_solid_sevenz_zapping_cancel_stops_during_pause_window() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("solid_zapping.7z");
    let img1 = make_test_png(120, 160, [40, 80, 160]);
    let img2 = make_test_png(120, 160, [80, 160, 40]);
    let img3 = make_test_png(120, 160, [160, 40, 80]);

    write_solid_7z(
        &archive_path,
        &[("01.png", &img1), ("02.png", &img2), ("03.png", &img3)],
    );

    let mut archive = MangaArchive::open(&archive_path).unwrap();
    if let ArchiveBackend::SevenZ(ref mut state) = archive.backend {
        state.set_pause_window(Duration::from_secs(2));
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    // 1. 表紙のみ先行取得（Fast-Cover）
    let dim = archive.prefetch_page_and_get_dimension(0).unwrap().unwrap();
    assert_eq!(dim, ImageDimension::new(120, 160));

    // 2. 一時停止ウィンドウ中にザッピングでキャンセルを発火＆ワーカー終了待機
    archive.cancel_and_wait_background_work(Duration::from_secs(1));

    // 3. 2ページ目以降は展開されないままワーカーが停止していること
    if let ArchiveBackend::SevenZ(ref state) = archive.backend {
        assert_eq!(state.cached_page_count_in_block(0), 1);
        assert!(!state.is_solid_block_cached(0));
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    // 4. キャンセル後の未キャッシュページ要求はキャンセルエラーとして即座に拒否されること
    let err = archive.extract_page_bytes(1).unwrap_err();
    assert!(MangaArchive::is_cancelled_error(&err), "got {err:?}");
}

#[test]
fn test_solid_sevenz_cancellable_reader_aborts_non_target_drain() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("solid_non_target.7z");
    let img1 = make_test_png(100, 100, [50, 100, 150]);
    let img2 = make_test_png(100, 100, [150, 100, 50]);
    // 非対象の大サイズダミーデータ（256KB）を間に挟む
    let dummy_blob = vec![b'X'; 256 * 1024];

    write_solid_7z(
        &archive_path,
        &[
            ("01.png", &img1),
            ("unwanted.bin", &dummy_blob),
            ("02.png", &img2),
        ],
    );

    let archive = MangaArchive::open(&archive_path).unwrap();
    archive.cancel_background_work();

    let err = archive.extract_page_bytes(1).unwrap_err();
    assert!(MangaArchive::is_cancelled_error(&err), "got {err:?}");
}

#[test]
fn test_solid_sevenz_cache_limit_enforced() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("solid_limit.7z");
    let img1 = make_test_png(120, 120, [50, 90, 150]);
    let img2 = make_test_png(120, 120, [150, 90, 50]);
    let img3 = make_test_png(120, 120, [50, 150, 90]);

    write_solid_7z(&archive_path, &[("01.png", &img1), ("02.png", &img2), ("03.png", &img3)]);

    let mut archive = MangaArchive::open(&archive_path).unwrap();
    if let ArchiveBackend::SevenZ(ref mut state) = archive.backend {
        state.set_max_solid_cache_bytes(64);
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    // MV-057: 上限超過時も ZipBombDetected で失敗せず、古いキャッシュを退避しつつページ内容を正確に展開できること
    let page0 = archive.extract_page_bytes(0).unwrap();
    assert_eq!(page0, img1);
    let page1 = archive.extract_page_bytes(1).unwrap();
    assert_eq!(page1, img2);
    let page2 = archive.extract_page_bytes(2).unwrap();
    assert_eq!(page2, img3);
    if let ArchiveBackend::SevenZ(ref state) = archive.backend {
        let total_bytes = state.cached_bytes_total.load(Ordering::Acquire);
        let uncached_all = page0.len() + page1.len() + page2.len();
        assert!(
            total_bytes < uncached_all,
            "中間ページのキャッシュが退避され、全ページ合算未満に抑えられているべき: total={total_bytes}, all={uncached_all}"
        );
        assert!(
            state.cached_page_count_in_block(0) < 3,
            "上限 64B に対して全3ページがキャッシュに残り続けてはならない"
        );
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }
}

#[test]
fn test_password_protected_sevenz_encrypted_header_rejected() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("encrypted_header.7z");
    let img = make_test_png(80, 80, [100, 100, 100]);

    write_encrypted_7z(&archive_path, &[("01.png", &img)], true);

    let open_err = MangaArchive::open(&archive_path).err().unwrap();
    assert!(
        matches!(open_err, CoreError::PasswordProtectedSevenZ(_)),
        "Expected PasswordProtectedSevenZ on open, got {open_err:?}"
    );

    let inspect_err =
        MangaArchive::inspect_and_generate_fast_thumbnail(&archive_path, 200, 200)
            .err()
            .unwrap();
    assert!(
        matches!(inspect_err, CoreError::PasswordProtectedSevenZ(_)),
        "Expected PasswordProtectedSevenZ on inspect, got {inspect_err:?}"
    );
}

#[test]
fn test_password_protected_sevenz_encrypted_data_only_rejected() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("encrypted_data.7z");
    let img = make_test_png(80, 80, [100, 100, 100]);

    write_encrypted_7z(&archive_path, &[("01.png", &img)], false);

    let open_err = MangaArchive::open(&archive_path).err().unwrap();
    assert!(
        matches!(open_err, CoreError::PasswordProtectedSevenZ(_)),
        "Expected PasswordProtectedSevenZ on open, got {open_err:?}"
    );

    let inspect_err =
        MangaArchive::inspect_and_generate_fast_thumbnail(&archive_path, 200, 200)
            .err()
            .unwrap();
    assert!(
        matches!(inspect_err, CoreError::PasswordProtectedSevenZ(_)),
        "Expected PasswordProtectedSevenZ on inspect, got {inspect_err:?}"
    );
}

#[test]
fn test_sevenz_without_images_returns_no_valid_images() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("text_only.7z");
    write_non_solid_7z(&archive_path, &[("notes.txt", b"hello world")]);

    let err = MangaArchive::open(&archive_path).err().unwrap();
    assert!(
        matches!(err, CoreError::NoValidImages(_)),
        "Expected NoValidImages, got {err:?}"
    );
}

#[test]
fn test_solid_sevenz_ugoira_single_pass_caches_all_frames_on_open() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("solid_ugoira.7z");
    let frame0 = make_test_png(120, 120, [40, 90, 180]);
    let frame1 = make_test_png(120, 120, [90, 180, 40]);
    let frame2 = make_test_png(120, 120, [180, 40, 90]);
    let ugoira_json = br#"{"frames":[{"file":"000000.png","delay":60},{"file":"000001.png","delay":80},{"file":"000002.png","delay":100}]}"#;

    // 7-Zip 標準のソリッド圧縮と同じく、全画像フレームの後ろ（ブロック末尾）に animation.json を配置
    write_solid_7z(
        &archive_path,
        &[
            ("000000.png", &frame0),
            ("000001.png", &frame1),
            ("000002.png", &frame2),
            ("animation.json", ugoira_json),
        ],
    );

    let archive = MangaArchive::open(&archive_path).unwrap();
    assert!(archive.has_solid_blocks());
    assert!(archive.are_all_solid_blocks_cached());
    let meta = archive.ugoira_metadata().expect("ugoira metadata must exist");
    assert_eq!(meta.frames.len(), 3);
    assert_eq!(meta.frames[0].delay, 60);
    assert_eq!(meta.frames[1].delay, 80);
    assert_eq!(meta.frames[2].delay, 100);

    // open 完了時点で animation.json 抽出の1パスにより全3フレームが既にオンメモリキャッシュ済み（Completed）であること
    if let ArchiveBackend::SevenZ(ref state) = archive.backend {
        assert!(state.is_solid_block_cached(0));
        assert_eq!(state.cached_page_count_in_block(0), 3);
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    // 再展開なしで全フレームが即座に取得できること
    assert_eq!(archive.extract_page_bytes(0).unwrap(), frame0);
    assert_eq!(archive.extract_page_bytes(1).unwrap(), frame1);
    assert_eq!(archive.extract_page_bytes(2).unwrap(), frame2);

    let all_frames = archive.extract_ugoira_frames_bytes().unwrap();
    assert_eq!(all_frames, vec![frame0, frame1, frame2]);
}

#[test]
fn test_solid_sevenz_reextraction_keeps_cached_bytes_total_exact() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("solid_reextract_bytes.7z");
    let img0 = make_test_png(120, 120, [10, 80, 160]);
    let img1 = make_test_png(120, 120, [80, 160, 10]);
    let img2 = make_test_png(120, 120, [160, 10, 80]);

    write_solid_7z(
        &archive_path,
        &[("01.png", &img0), ("02.png", &img1), ("03.png", &img2)],
    );

    let mut archive = MangaArchive::open(&archive_path).unwrap();
    // 2 ページ分は入るが 3 ページすべては入らない上限を設定し、退避→再展開（既存ページ上書き）を誘発する
    let limit = img1.len() + img2.len() + 16;
    if let ArchiveBackend::SevenZ(ref mut state) = archive.backend {
        state.set_max_solid_cache_bytes(limit);
    } else {
        panic!("Expected ArchiveBackend::SevenZ");
    }

    // 末尾ページを要求して先頭ページを退避させた後、Completed 完了まで待機してから再展開する
    assert_eq!(archive.extract_page_bytes(2).unwrap(), img2);
    if let ArchiveBackend::SevenZ(ref state) = archive.backend {
        assert!(
            state.wait_for_solid_block_completed(0, Duration::from_secs(2)),
            "ソリッドブロックが Completed に到達するべき"
        );
        let slot = &state.solid_block_slots[0];
        let guard = slot.state.lock().unwrap();
        let actual_sum: usize = guard.pages.values().map(|b| b.len()).sum();
        assert_eq!(state.cached_bytes_total.load(Ordering::Acquire), actual_sum);
        assert!(!guard.pages.contains_key(&0), "01.png は退避済みであるべき");
    }
    assert!(
        !archive.are_all_solid_blocks_cached(),
        "一部ページが退避されたソリッド 7z は false を返すべき"
    );

    // 退避済みページを再要求し、残存ページを上書きしながら再展開させる
    assert_eq!(archive.extract_page_bytes(0).unwrap(), img0);
    if let ArchiveBackend::SevenZ(ref state) = archive.backend {
        assert!(
            state.wait_for_solid_block_completed(0, Duration::from_secs(2)),
            "再展開後にソリッドブロックが Completed に到達するべき"
        );
        let slot = &state.solid_block_slots[0];
        let guard = slot.state.lock().unwrap();
        let actual_sum: usize = guard.pages.values().map(|b| b.len()).sum();
        assert_eq!(
            state.cached_bytes_total.load(Ordering::Acquire),
            actual_sum,
            "再展開時の上書き挿入で cached_bytes_total が実容量と乖離してはならない"
        );
    }
}

#[test]
fn test_non_solid_sevenz_reports_no_solid_blocks() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("non_solid_ugoira.7z");
    let frame0 = make_test_png(32, 32, [10, 20, 30]);
    let frame1 = make_test_png(32, 32, [40, 50, 60]);
    let ugoira_json = br#"{"frames":[{"file":"000000.png","delay":50},{"file":"000001.png","delay":50}]}"#;

    write_non_solid_7z(
        &archive_path,
        &[
            ("000000.png", &frame0),
            ("000001.png", &frame1),
            ("animation.json", ugoira_json),
        ],
    );

    let archive = MangaArchive::open(&archive_path).unwrap();
    assert!(!archive.has_solid_blocks());
    assert!(archive.ugoira_metadata().is_some());
}

#[test]
fn test_extract_single_entry_from_block_enforces_skip_limit() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("solid_skip_limit.7z");
    let big_junk = vec![0xABu8; 128 * 1024];
    let target_img = make_test_png(32, 32, [10, 200, 30]);

    write_solid_7z(
        &archive_path,
        &[("00_junk.bin", &big_junk), ("01_target.png", &target_img)],
    );

    let file = File::open(&archive_path).unwrap();
    let mut reader = BufReader::new(file);
    let archive = Archive::read_with_memory_limit(
        &mut reader,
        &Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .unwrap();
    let target_idx = archive
        .files
        .iter()
        .position(|f| f.name() == "01_target.png")
        .unwrap();
    let block_idx = archive.stream_map.file_block_index[target_idx].unwrap();

    // スキップ上限が先頭の非対象エントリより小さければ即座に ZipBombDetected で拒否される
    let err = extract_single_entry_from_block_with_skip_limit(
        &archive,
        &mut reader,
        block_idx,
        target_idx,
        MAX_ENTRY_UNCOMPRESSED_SIZE,
        16 * 1024,
        &archive_path,
    )
    .unwrap_err();
    assert!(
        matches!(err, CoreError::ZipBombDetected { .. }),
        "expected ZipBombDetected, got {err:?}"
    );

    // 十分な上限があれば正常抽出できる
    let extracted = extract_single_entry_from_block_with_skip_limit(
        &archive,
        &mut reader,
        block_idx,
        target_idx,
        MAX_ENTRY_UNCOMPRESSED_SIZE,
        256 * 1024,
        &archive_path,
    )
    .unwrap();
    assert_eq!(extracted, target_img);
}
