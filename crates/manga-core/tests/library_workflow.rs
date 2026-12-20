//! `manga-core` 公開 API を経由したエンドツーエンドのライブラリ連携結合テスト。

use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::Path;

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use manga_core::library::BatchCancelState;
use manga_core::{
    detect_duplicate_books, matches_search_tokens, parse_search_tokens, BookNameParser,
    DuplicateMatchReason, LibraryManager, SortOrder,
};
use tempfile::tempdir;
use zip::write::{SimpleFileOptions, ZipWriter};

fn write_test_zip(path: &Path, page_count: usize, pattern_id: u8) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    for i in 0..page_count {
        let mut img = RgbImage::new(32, 32);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let v = match pattern_id {
                0 => ((x * 7) % 256) as u8,                  // 水平グラデーション
                1 => ((y * 7) % 256) as u8,                  // 垂直グラデーション
                _ => (((x / 4 + y / 4) % 2) * 240) as u8,    // 市松模様
            };
            *px = Rgb([v, v.saturating_add(pattern_id * 20), 255 - v]);
        }
        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();
        zip.start_file(format!("{:03}.png", i + 1), options).unwrap();
        zip.write_all(&png_bytes).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn test_scan_thumbnail_search_duplicate_rename_delete_workflow() {
    let work_dir = tempdir().unwrap();
    let manga_dir = work_dir.path().join("library");
    let cache_dir = work_dir.path().join("cache");
    let import_src = work_dir.path().join("import_src");
    fs::create_dir_all(&manga_dir).unwrap();
    fs::create_dir_all(&import_src).unwrap();

    let book_a1 = manga_dir.join("[作者A] 銀河物語 第01巻.zip");
    let book_a1_dup = manga_dir.join("[作者A] 銀河物語 第1巻 [DL版].cbz");
    let book_a2 = manga_dir.join("[作者A] 銀河物語 第02巻.zip");
    let book_b = manga_dir.join("[作者B] 料理レシピ集.zip");

    write_test_zip(&book_a1, 2, 0);
    write_test_zip(&book_a1_dup, 2, 0);
    write_test_zip(&book_a2, 3, 1);
    write_test_zip(&book_b, 1, 2);

    let parser = BookNameParser::default();

    // 1. 初回スキャン（キャッシュ DB 未作成）
    let mut books = LibraryManager::scan_folder(&manga_dir, &cache_dir, &parser).unwrap();
    LibraryManager::sort_books(&mut books, SortOrder::NameNatural);
    assert_eq!(books.len(), 4);
    let db_file = LibraryManager::get_folder_cache_file(&cache_dir, &manga_dir);
    assert!(!db_file.exists());

    // 2. プログレッシブ一括サムネイル生成（キャンセルなし）
    let target_paths: Vec<_> = books.iter().map(|b| b.path.clone()).collect();
    let mut completed = Vec::new();
    let (generated, video_fallbacks) =
        LibraryManager::generate_thumbnails_batch_progressive_cancellable(
            &target_paths,
            &cache_dir,
            |path, _item| completed.push(path.to_string()),
            || BatchCancelState::Continue,
        );
    assert_eq!(generated.len(), 4);
    assert_eq!(completed.len(), 4);
    assert!(video_fallbacks.is_empty());
    assert!(db_file.exists());

    // 3. 再スキャンでサムネイルトークン・ページ数・dHash が復元されること
    let mut rescanned = LibraryManager::scan_folder(&manga_dir, &cache_dir, &parser).unwrap();
    LibraryManager::sort_books(&mut rescanned, SortOrder::NameNatural);
    assert!(rescanned.iter().all(|b| b.thumbnail_path.is_some()));
    assert!(rescanned.iter().all(|b| b.page_count.is_some()));
    assert!(rescanned.iter().all(|b| b.cover_dhash.is_some()));

    // 4. AND / NOT 検索トークンで絞り込み
    let tokens = parse_search_tokens("作者A -DL版").unwrap();
    let matched: Vec<_> = rescanned
        .iter()
        .filter(|b| matches_search_tokens(b, &tokens))
        .collect();
    assert_eq!(matched.len(), 2);
    assert!(matched.iter().all(|b| b.file_name.contains("作者A")));
    assert!(matched.iter().all(|b| !b.file_name.contains("DL版")));

    // 5. 重複検出（第01巻 と 第1巻 [DL版] のみ重複し、第02巻 は巻数ガードで非重複）
    let dup = detect_duplicate_books(&rescanned, 5);
    assert_eq!(dup.group_count, 1);
    assert_eq!(dup.duplicate_indices.len(), 2);
    assert!(dup.badge_by_path.contains_key(&book_a1));
    assert!(dup.badge_by_path.contains_key(&book_a1_dup));
    assert!(!dup.badge_by_path.contains_key(&book_a2));
    assert!(!dup.badge_by_path.contains_key(&book_b));
    let badge = &dup.badge_by_path[&book_a1];
    assert!(
        matches!(
            badge.reason,
            DuplicateMatchReason::Size
                | DuplicateMatchReason::Title
                | DuplicateMatchReason::Visual
        ),
        "重複理由が想定外: {:?}",
        badge.reason
    );

    // 6. リネーム後もサムネイルキャッシュが追従すること
    let old_token = rescanned
        .iter()
        .find(|b| b.path == book_b)
        .and_then(|b| b.thumbnail_path.clone())
        .unwrap();
    let renamed_b =
        LibraryManager::rename_book(&book_b, "[作者B] 新・料理レシピ集.zip", Some(&cache_dir))
            .unwrap();
    assert!(renamed_b.exists());
    assert!(!book_b.exists());
    assert!(!LibraryManager::has_thumbnail(&cache_dir, &old_token));

    let after_rename = LibraryManager::scan_folder(&manga_dir, &cache_dir, &parser).unwrap();
    let renamed_entry = after_rename.iter().find(|b| b.path == renamed_b).unwrap();
    assert!(renamed_entry.thumbnail_path.is_some());
    assert_eq!(renamed_entry.page_count, Some(1));

    // 7. 書籍削除後の再スキャンで孤立サムネイルが掃除されること
    let deleted_token = after_rename
        .iter()
        .find(|b| b.path == book_a2)
        .and_then(|b| b.thumbnail_path.clone())
        .unwrap();
    fs::remove_file(&book_a2).unwrap();
    let after_delete = LibraryManager::scan_folder(&manga_dir, &cache_dir, &parser).unwrap();
    assert_eq!(after_delete.len(), 3);
    assert!(!LibraryManager::has_thumbnail(&cache_dir, &deleted_token));

    // 8. 外部フォルダからのインポート（コピー）→ キャッシュクリア
    let import_file = import_src.join("[作者C] 短編集.zip");
    write_test_zip(&import_file, 1, 2);
    let imported = LibraryManager::import_books_to_folder(
        std::slice::from_ref(&import_file),
        &manga_dir,
        false,
        false,
    )
    .unwrap();
    assert_eq!(imported.len(), 1);
    assert!(import_file.exists());
    assert!(manga_dir.join("[作者C] 短編集.zip").exists());

    LibraryManager::clear_cache(&cache_dir).unwrap();
    assert_eq!(LibraryManager::calculate_cache_size(&cache_dir).unwrap(), 0);
}
