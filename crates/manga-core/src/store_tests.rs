use super::*;
use tempfile::tempdir;

#[test]
fn test_unified_redb_keys_and_lifecycle() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("test_unified.redb");
    let store = FolderRedbStore::open(&db_path).unwrap();

    let old_key = "thumb_key_book1_hash_abc123";
    let new_key = "thumb_key_book1_renamed_xyz789";
    let thumb_data = b"dummy_jpeg_bytes_12345";

    let spec_body = FrontMatterSpec {
        body_start: 1,
        pair_prev_with_body: false,
    };

    // 1. 初期状態: 未設定（view_mode = None, front_matter = None）
    assert_eq!(store.get_book_settings(old_key), None);
    assert_eq!(store.get_book_view_mode(old_key), None);
    assert_eq!(store.get_book_front_matter(old_key), None);

    // 2. 冒頭判定結果のみをキャッシュ保存
    store.set_book_front_matter(old_key, spec_body).unwrap();

    // 表示モードは未設定（None: フォルダ設定に従う）が維持され、冒頭判定のみ取得できること
    assert_eq!(store.get_book_view_mode(old_key), None);
    assert_eq!(store.get_book_front_matter(old_key), Some(spec_body));

    // 3. 後からユーザーが個別表示モードを Single に固定
    store.set_book_view_mode(old_key, ViewMode::Single).unwrap();

    // 既存の冒頭判定キャッシュを保持したまま、表示モードが Single に更新されていること
    assert_eq!(store.get_book_view_mode(old_key), Some(ViewMode::Single));
    assert_eq!(store.get_book_front_matter(old_key), Some(spec_body));

    // 表示モードを None（未設定・フォルダ準拠）に戻せること
    store.set_book_view_mode(old_key, None).unwrap();
    assert_eq!(store.get_book_view_mode(old_key), None);
    assert_eq!(store.get_book_front_matter(old_key), Some(spec_body));

    // 再度 Single に設定してリネームテストへ
    store.set_book_view_mode(old_key, ViewMode::Single).unwrap();
    store.put(old_key, 1024, 1700000000, 100, 0, thumb_data).unwrap();

    // 4. alias_many を実行（リネーム連動）
    let moved = store.alias_many(&[(old_key.to_string(), new_key.to_string())]).unwrap();
    assert_eq!(moved, vec![new_key.to_string()]);

    // 旧キーは消去され、新キーへサムネイル・表示モード・冒頭判定のすべてがアトミックに引き継がれていること
    assert_eq!(store.get_book_settings(old_key), None);
    assert!(store.read_bytes(old_key).is_err());
    assert_eq!(store.get_book_view_mode(new_key), Some(ViewMode::Single));
    assert_eq!(store.get_book_front_matter(new_key), Some(spec_body));
    assert_eq!(store.read_bytes(new_key).unwrap(), thumb_data);

    // 設定を持たない本の alias_many も問題なく動作すること
    let book2_old = "thumb_key_book2_old";
    let book2_new = "thumb_key_book2_new";
    store.put(book2_old, 2048, 1700000100, 50, 0, b"thumb2").unwrap();
    store.alias_many(&[(book2_old.to_string(), book2_new.to_string())]).unwrap();
    assert_eq!(store.get_book_settings(book2_new), None);
    assert_eq!(store.read_bytes(book2_new).unwrap(), b"thumb2");

    // 5. remove_many を実行（削除連動）
    let removed = store.remove_many(&[new_key.to_string(), book2_new.to_string()]).unwrap();
    assert_eq!(removed, 2);

    // BookSettings を含む全データが完全消去されていること
    assert_eq!(store.get_book_settings(new_key), None);
    assert!(store.read_bytes(new_key).is_err());
    assert!(store.is_empty());
}

#[test]
fn test_book_settings_persists_before_meta_table_creation() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("settings_first.redb");
    let thumb_key = "book_before_thumb_key_001";

    let spec_flap = FrontMatterSpec {
        body_start: 2,
        pair_prev_with_body: true,
    };
    {
        let store = FolderRedbStore::open(&db_path).unwrap();
        assert!(store.is_empty());
        // サムネイル(META_TABLE)未作成の状態で、冒頭判定と表示モードのみ先に保存
        store.set_book_front_matter(thumb_key, spec_flap).unwrap();
        store.set_book_view_mode(thumb_key, ViewMode::Single).unwrap();
        // META_TABLE は空だが BOOK_SETTINGS_TABLE にエントリがあるため空ではない
        assert!(!store.is_empty());
        assert_eq!(store.book_settings_keys(), vec![thumb_key.to_string()]);
    }

    // DB を再オープンしても TableDoesNotExist でリセットされず、設定が保持されていること
    let reopened = FolderRedbStore::open(&db_path).unwrap();
    assert!(!reopened.is_empty());
    assert_eq!(reopened.get_book_front_matter(thumb_key), Some(spec_flap));
    assert_eq!(reopened.get_book_view_mode(thumb_key), Some(ViewMode::Single));
}

#[test]
fn test_pending_book_meta_lifecycle() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let key = "test_pending_meta_key_123";
    assert_eq!(get_pending_book_meta(key), None);

    insert_pending_book_meta(key.to_string(), 42, 0);
    assert_eq!(get_pending_book_meta(key), Some((42, 0)));

    remove_pending_book_meta(&[key]);
    assert_eq!(get_pending_book_meta(key), None);
}

#[test]
fn test_pending_thumbnail_bytes_lifecycle() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let token = "test_pending_thumb_token_456";
    assert_eq!(get_pending_thumbnail_bytes(token), None);

    insert_pending_thumbnail_bytes(token.to_string(), vec![1, 2, 3, 4]);
    assert_eq!(get_pending_thumbnail_bytes(token), Some(vec![1, 2, 3, 4]));

    remove_pending_thumbnail_bytes(&[token.to_string()]);
    assert_eq!(get_pending_thumbnail_bytes(token), None);
}

#[test]
fn test_alias_many_with_settings_only() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("alias_settings_only.redb");
    let store = FolderRedbStore::open(&db_path).unwrap();

    let old_key = "settings_only_old";
    let new_key = "settings_only_new";
    store.set_book_view_mode(old_key, ViewMode::Spread).unwrap();

    let moved = store
        .alias_many(&[(old_key.to_string(), new_key.to_string())])
        .unwrap();
    assert_eq!(moved, vec![new_key.to_string()]);
    assert_eq!(store.get_book_view_mode(old_key), None);
    assert_eq!(store.get_book_view_mode(new_key), Some(ViewMode::Spread));
}

#[test]
fn test_fifo_cache_evicts_oldest() {
    let mut cache = FifoCache::new(2);
    cache.insert("k1".to_string(), 1);
    cache.insert("k2".to_string(), 2);
    cache.insert("k3".to_string(), 3);

    assert_eq!(cache.get("k1"), None);
    assert_eq!(cache.get("k2"), Some(&2));
    assert_eq!(cache.get("k3"), Some(&3));
}

#[test]
fn test_dhash_computation_and_store_persistence() {
    use image::{ImageFormat, Rgb, RgbImage};
    use std::io::Cursor;

    // 1. 単色画像（黒ベタ）は誤検知防止のため None となること
    let solid_img = RgbImage::from_pixel(32, 32, Rgb([10, 10, 10]));
    assert_eq!(
        crate::archive::MangaArchive::compute_dhash_from_rgb8(solid_img.as_raw(), 32, 32),
        None
    );

    // 2. グラデーション・パターン画像は有効な 64-bit dHash が算出され、redb に永続化・復元されること
    let mut pattern_img = RgbImage::new(36, 32);
    for y in 0..32 {
        for x in 0..36 {
            let val = if (x / 4 + y / 4) % 2 == 0 { 240 } else { 20 };
            pattern_img.put_pixel(x, y, Rgb([val, val, val]));
        }
    }
    let mut png_bytes = Vec::new();
    image::DynamicImage::ImageRgb8(pattern_img)
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .unwrap();

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("dhash_test.redb");
    let expected_hash =
        crate::archive::MangaArchive::compute_dhash_from_image_bytes(&png_bytes).unwrap();

    {
        let store = FolderRedbStore::open(&db_path).unwrap();
        store.put("book_pattern", 5000, 1700000000, 24, 0, &png_bytes).unwrap();
        let meta = store.get_meta("book_pattern").unwrap();
        assert_eq!(meta.cover_dhash, Some(expected_hash));
    }

    // DB 再オープン時も DHASH_TABLE からオンメモリ索引へ正しく復元されること
    let reopened = FolderRedbStore::open(&db_path).unwrap();
    let meta_reopened = reopened.get_meta("book_pattern").unwrap();
    assert_eq!(meta_reopened.cover_dhash, Some(expected_hash));
}

#[test]
fn test_store_registry_evicts_oldest_and_keeps_weak_ref() {
    let dir = tempdir().unwrap();
    let mut reg = StoreRegistry::new(2);
    let p1 = dir.path().join("s1.redb");
    let p2 = dir.path().join("s2.redb");
    let p3 = dir.path().join("s3.redb");

    let s1 = Arc::new(FolderRedbStore::open(&p1).unwrap());
    let s2 = Arc::new(FolderRedbStore::open(&p2).unwrap());
    let s3 = Arc::new(FolderRedbStore::open(&p3).unwrap());

    reg.insert(p1.clone(), Arc::clone(&s1));
    reg.insert(p2.clone(), Arc::clone(&s2));
    // s1 を最新化すると、次挿入時に退避されるのは s2 になること
    reg.touch(&p1);
    reg.insert(p3.clone(), Arc::clone(&s3));
    assert!(reg.get(&p1).is_some());
    assert!(reg.get(&p2).is_none());
    assert!(reg.get(&p3).is_some());

    // グローバルレジストリでも上限超過時に退避されつつ、弱参照から同一インスタンスを再取得できること
    let total = MAX_OPEN_REDB_STORES + 2;
    let first_path = dir.path().join("g0.redb");
    let first_store = get_or_create_redb_store(&first_path).unwrap();
    for i in 1..total {
        let p = dir.path().join(format!("g{i}.redb"));
        let _ = get_or_create_redb_store(&p).unwrap();
    }
    let registry = REDB_STORES.get().unwrap().read().unwrap();
    assert!(registry.map.len() <= MAX_OPEN_REDB_STORES);
    drop(registry);

    let reacquired = get_existing_redb_store(&first_path).unwrap();
    assert!(Arc::ptr_eq(&first_store, &reacquired));
    clear_cache_stores(dir.path()).unwrap();
}

#[test]
fn remove_and_clear_preserve_weak_ref_while_store_is_still_held() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("held.redb");
    let held = get_or_create_redb_store(&db_path).unwrap();

    // 別スレッド等が Arc を保持している間は remove_redb_file / clear_cache_stores でも弱参照が維持される
    remove_redb_file(&db_path);
    assert!(db_path.exists());
    let via_get = get_or_create_redb_store(&db_path).unwrap();
    assert!(Arc::ptr_eq(&held, &via_get));
    drop(via_get);

    clear_cache_stores(dir.path()).unwrap();
    let via_existing = get_existing_redb_store(&db_path).unwrap();
    assert!(Arc::ptr_eq(&held, &via_existing));
    drop(via_existing);

    // 別保持者がいる間の remove_redb_store_if_empty は削除を見送る
    let held_clone = Arc::clone(&held);
    assert!(!remove_redb_store_if_empty(&db_path, held));
    assert!(db_path.exists());

    // 最後の保持者が呼べば原子的に削除される
    assert!(remove_redb_store_if_empty(&db_path, held_clone));
    assert!(!db_path.exists());
}

#[test]
fn alias_many_handles_swap_and_chain_without_data_loss() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("alias_swap.redb");
    let store = FolderRedbStore::open(&db_path).unwrap();

    let bytes_a = vec![10u8, 20, 30];
    let bytes_b = vec![40u8, 50, 60];
    let bytes_c = vec![70u8, 80, 90];
    store
        .put_many_with_dhashes(&[
            ThumbnailBatchEntry {
                key: "a".into(),
                file_size: 100,
                modified_time: 1,
                page_count: 11,
                media_type: 0,
                data: bytes_a.clone(),
                dhash: Some(0x1111),
            },
            ThumbnailBatchEntry {
                key: "b".into(),
                file_size: 200,
                modified_time: 2,
                page_count: 22,
                media_type: 0,
                data: bytes_b.clone(),
                dhash: Some(0x2222),
            },
            ThumbnailBatchEntry {
                key: "c".into(),
                file_size: 300,
                modified_time: 3,
                page_count: 33,
                media_type: 0,
                data: bytes_c.clone(),
                dhash: Some(0x3333),
            },
        ])
        .unwrap();
    store
        .set_book_settings(
            "a",
            &crate::store::BookSettings {
                file_size: Some(100),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .set_book_settings(
            "b",
            &crate::store::BookSettings {
                file_size: Some(200),
                ..Default::default()
            },
        )
        .unwrap();

    // スワップ: a <-> b
    let moved = store
        .alias_many(&[("a".into(), "b".into()), ("b".into(), "a".into())])
        .unwrap();
    assert_eq!(moved.len(), 2);
    assert_eq!(store.read_bytes("a").unwrap(), bytes_b);
    assert_eq!(store.read_bytes("b").unwrap(), bytes_a);
    assert_eq!(store.get_meta("a").unwrap().page_count, 22);
    assert_eq!(store.get_meta("b").unwrap().page_count, 11);
    assert_eq!(store.get_meta("a").unwrap().cover_dhash, Some(0x2222));
    assert_eq!(store.get_meta("b").unwrap().cover_dhash, Some(0x1111));
    assert_eq!(store.get_book_settings("a").unwrap().file_size, Some(200));
    assert_eq!(store.get_book_settings("b").unwrap().file_size, Some(100));

    // チェーン: a -> b, b -> c, c -> d
    let moved_chain = store
        .alias_many(&[
            ("a".into(), "b".into()),
            ("b".into(), "c".into()),
            ("c".into(), "d".into()),
        ])
        .unwrap();
    assert_eq!(moved_chain.len(), 3);
    assert!(store.get_meta("a").is_none());
    assert_eq!(store.read_bytes("b").unwrap(), bytes_b);
    assert_eq!(store.read_bytes("c").unwrap(), bytes_a);
    assert_eq!(store.read_bytes("d").unwrap(), bytes_c);
    assert_eq!(store.get_meta("b").unwrap().page_count, 22);
    assert_eq!(store.get_meta("c").unwrap().page_count, 11);
    assert_eq!(store.get_meta("d").unwrap().page_count, 33);
}
