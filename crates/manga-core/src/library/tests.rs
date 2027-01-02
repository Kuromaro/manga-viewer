use super::*;
use image::{DynamicImage, ImageFormat};
use std::fs::File;
use std::io::{Cursor, Write};
use tempfile::tempdir;
use zip::write::{SimpleFileOptions, ZipWriter};

fn create_dummy_manga_zip(path: &Path, title: &str) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let img = DynamicImage::new_rgb8(20, 20);
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png).unwrap();

    zip.start_file(format!("{}_page1.png", title), options).unwrap();
    zip.write_all(&png_bytes).unwrap();
    zip.finish().unwrap();
}

#[test]
fn test_scan_folder_and_caching() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let work_dir = tempdir().unwrap();
    let manga_dir = work_dir.path().join("manga");
    let cache_dir = work_dir.path().join("cache");
    fs::create_dir_all(&manga_dir).unwrap();

    let zip1 = manga_dir.join("[作家A] 作品タイトル 第01巻.zip");
    let zip2 = manga_dir.join("[作家B] 別のタイトル 第02巻.zip");
    create_dummy_manga_zip(&zip1, "book1");
    create_dummy_manga_zip(&zip2, "book2");

    let parser = BookNameParser::default();

    // 1回目のスキャン（初回はZIPを開かないため超高速・サムネイルパスはNone、またこの時点ではredbファイルは未作成）
    let mut books = LibraryManager::scan_folder(&manga_dir, &cache_dir, &parser).unwrap();
    assert_eq!(books.len(), 2);
    let db_file = LibraryManager::get_folder_cache_file(&cache_dir, &manga_dir);
    assert!(!db_file.exists());

    LibraryManager::sort_books(&mut books, SortOrder::NameNatural);
    assert_eq!(books[0].metadata.title, "[作家A] 作品タイトル 第01巻");
    assert_eq!(books[1].metadata.title, "[作家B] 別のタイトル 第02巻");
    assert_eq!(books[0].thumbnail_path, None);
    assert_eq!(books[1].thumbnail_path, None);

    // 個別にサムネイルを生成（cache_dir 直下の {folder_hash}.redb に格納される）
    let thumb0 = LibraryManager::generate_thumbnail_cache(&books[0].path, &cache_dir).unwrap();
    assert!(LibraryManager::has_thumbnail(&cache_dir, &thumb0));

    // ディスク上の cache_dir 直下に {folder_hash}.redb ファイルが存在し、サブフォルダが作られていないこと
    assert!(db_file.exists());
    assert_eq!(db_file.parent(), Some(cache_dir.as_path()));

    // トークン経由でJPEGバイナリがロックフリーで読み出せること
    let thumb_bytes =
        LibraryManager::read_thumbnail_by_token(&cache_dir, &thumb0.to_string_lossy()).unwrap();
    assert!(thumb_bytes.len() > 3);
    assert_eq!(&thumb_bytes[0..3], &[0xFF, 0xD8, 0xFF]);

    // キャッシュ容量計算
    let cache_size = LibraryManager::calculate_cache_size(&cache_dir).unwrap();
    assert!(cache_size > 0);

    // 2回目のスキャン: オンメモリ索引によりディスクexists不要で即座にトークンパス・ページ数・メディア種別がセットされる
    let mut books2 = LibraryManager::scan_folder(&manga_dir, &cache_dir, &parser).unwrap();
    LibraryManager::sort_books(&mut books2, SortOrder::NameNatural);
    assert_eq!(books2.len(), 2);
    assert_eq!(books2[0].thumbnail_path, Some(thumb0));
    assert_eq!(books2[0].page_count, Some(1));
    assert_eq!(books2[0].media_type, 0);
    assert_eq!(books2[1].thumbnail_path, None);
    assert_eq!(books2[1].page_count, None);

    // キャッシュクリア
    LibraryManager::clear_cache(&cache_dir).unwrap();
    let empty_size = LibraryManager::calculate_cache_size(&cache_dir).unwrap();
    assert_eq!(empty_size, 0);
}

#[test]
fn test_rename_with_path_traversal_protection() {
    let work_dir = tempdir().unwrap();
    let zip_path = work_dir.path().join("sample.zip");
    create_dummy_manga_zip(&zip_path, "sample");

    let err = LibraryManager::rename_book(&zip_path, "../hack.zip", None);
    assert!(err.is_err());

    let new_path = LibraryManager::rename_book(&zip_path, "renamed.zip", None).unwrap();
    assert!(new_path.exists());
    assert!(!zip_path.exists());
}

#[test]
fn test_rename_with_thumbnail_tracking_and_external_rename() {
    let work_dir = tempdir().unwrap();
    let manga_dir = work_dir.path().join("manga");
    let cache_dir = work_dir.path().join("cache");
    fs::create_dir_all(&manga_dir).unwrap();

    let zip_path = manga_dir.join("book1.zip");
    create_dummy_manga_zip(&zip_path, "book1");

    let thumb_token = LibraryManager::generate_thumbnail_cache(&zip_path, &cache_dir).unwrap();
    assert!(LibraryManager::has_thumbnail(&cache_dir, &thumb_token));

    // 1. アプリ内リネーム実行（redb 内のキー付け替えにより再解凍ゼロで追従）
    let new_path =
        LibraryManager::rename_book(&zip_path, "book1_renamed.zip", Some(&cache_dir)).unwrap();
    assert!(new_path.exists());
    assert!(!zip_path.exists());
    assert!(!LibraryManager::has_thumbnail(&cache_dir, &thumb_token));

    let meta = fs::metadata(&new_path).unwrap();
    let mod_time = meta.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let expected_new_thumb = LibraryManager::compute_thumbnail_path(&cache_dir, &new_path, mod_time);
    assert!(LibraryManager::has_thumbnail(&cache_dir, &expected_new_thumb));

    // 2. 外部（エクスプローラー等）での直接 fs::rename でも (file_size, modified_time) により自動追従すること
    let ext_renamed_path = manga_dir.join("book1_explorer_renamed.zip");
    fs::rename(&new_path, &ext_renamed_path).unwrap();

    let parser = BookNameParser::default();
    let books = LibraryManager::scan_folder(&manga_dir, &cache_dir, &parser).unwrap();
    assert_eq!(books.len(), 1);
    assert!(books[0].thumbnail_path.is_some());
    let recovered_token = books[0].thumbnail_path.as_ref().unwrap();
    assert!(LibraryManager::has_thumbnail(&cache_dir, recovered_token));
}

#[test]
fn test_scan_folder_cleanup_orphaned_thumbnails() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let work_dir = tempdir().unwrap();
    let manga_dir = work_dir.path().join("manga");
    let cache_dir = work_dir.path().join("cache");
    fs::create_dir_all(&manga_dir).unwrap();

    let zip1 = manga_dir.join("book1.zip");
    let zip2 = manga_dir.join("book2.zip");
    create_dummy_manga_zip(&zip1, "book1");
    create_dummy_manga_zip(&zip2, "book2");

    let thumb1 = LibraryManager::generate_thumbnail_cache(&zip1, &cache_dir).unwrap();
    let thumb2 = LibraryManager::generate_thumbnail_cache(&zip2, &cache_dir).unwrap();
    assert!(LibraryManager::has_thumbnail(&cache_dir, &thumb1));
    assert!(LibraryManager::has_thumbnail(&cache_dir, &thumb2));

    // 外部操作: book2.zip を削除
    fs::remove_file(&zip2).unwrap();

    let parser = BookNameParser::default();
    let books = LibraryManager::scan_folder(&manga_dir, &cache_dir, &parser).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].file_name, "book1.zip");

    assert!(LibraryManager::has_thumbnail(&cache_dir, &thumb1));
    assert!(!LibraryManager::has_thumbnail(&cache_dir, &thumb2));
}

#[test]
fn test_no_cache_file_created_when_no_valid_targets() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let work_dir = tempdir().unwrap();
    let empty_dir = work_dir.path().join("empty_folder");
    let non_image_dir = work_dir.path().join("non_image_folder");
    let cache_dir = work_dir.path().join("cache");
    fs::create_dir_all(&empty_dir).unwrap();
    fs::create_dir_all(&non_image_dir).unwrap();

    let parser = BookNameParser::default();

    // 1. サムネイル対象ファイルが無いフォルダをスキャンしても .redb ファイルが作られないこと
    let books_empty = LibraryManager::scan_folder(&empty_dir, &cache_dir, &parser).unwrap();
    assert!(books_empty.is_empty());
    let empty_db = LibraryManager::get_folder_cache_file(&cache_dir, &empty_dir);
    assert!(!empty_db.exists());

    // 2. 画像を含まないZIPのみのフォルダでサムネイル生成を試みても .redb ファイルが作られないこと
    let text_zip_path = non_image_dir.join("readme_only.zip");
    {
        let file = File::create(&text_zip_path).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        zip.start_file("readme.txt", options).unwrap();
        zip.write_all(b"no images here").unwrap();
        zip.finish().unwrap();
    }

    let books_non_img = LibraryManager::scan_folder(&non_image_dir, &cache_dir, &parser).unwrap();
    assert_eq!(books_non_img.len(), 1);
    let non_img_db = LibraryManager::get_folder_cache_file(&cache_dir, &non_image_dir);
    assert!(!non_img_db.exists());

    // 単発生成・バッチ生成ともにエラー/空結果となり、空の .redb ファイルは作成されないこと
    assert!(LibraryManager::generate_thumbnail_cache(&text_zip_path, &cache_dir).is_err());
    assert!(!non_img_db.exists());

    let (generated, video_fallbacks) =
        LibraryManager::generate_thumbnails_batch(std::slice::from_ref(&text_zip_path), &cache_dir);
    assert!(generated.is_empty());
    assert_eq!(video_fallbacks.len(), 1);
    assert!(!non_img_db.exists());

    // 3. 有効な書籍があるフォルダでキャッシュ生成後、全書籍が削除されたら空の .redb ファイル自体も削除されること
    let valid_dir = work_dir.path().join("valid_folder");
    fs::create_dir_all(&valid_dir).unwrap();
    let valid_zip = valid_dir.join("valid.zip");
    create_dummy_manga_zip(&valid_zip, "valid");

    let valid_db = LibraryManager::get_folder_cache_file(&cache_dir, &valid_dir);
    assert!(!valid_db.exists());

    let token = LibraryManager::generate_thumbnail_cache(&valid_zip, &cache_dir).unwrap();
    assert!(valid_db.exists());

    // 書籍削除によりキャッシュエントリが空になると .redb ファイルも削除される
    LibraryManager::delete_book_with_cache(&valid_zip, Some(&token), Some(&cache_dir)).unwrap();
    assert!(!valid_db.exists());
}

#[test]
fn test_import_books_to_folder_copy_move_and_overwrite() {
    let work_dir = tempdir().unwrap();
    let src_dir = work_dir.path().join("src");
    let target_dir = work_dir.path().join("target");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&target_dir).unwrap();

    let zip1 = src_dir.join("book1.zip");
    let zip2 = src_dir.join("book2.zip");
    create_dummy_manga_zip(&zip1, "book1_v1");
    create_dummy_manga_zip(&zip2, "book2_v1");

    // 1. コピー (move_files = false): 元ファイルが残ったまま target_dir に複製されること
    let imported = LibraryManager::import_books_to_folder(
        std::slice::from_ref(&zip1),
        &target_dir,
        false,
        false,
    )
    .unwrap();
    assert_eq!(imported.len(), 1);
    assert!(zip1.exists());
    assert!(target_dir.join("book1.zip").exists());

    // 2. 同名ファイルが存在し overwrite = false の場合はスキップされること
    fs::write(&zip1, b"updated_content").unwrap();
    let skipped = LibraryManager::import_books_to_folder(
        std::slice::from_ref(&zip1),
        &target_dir,
        false,
        false,
    )
    .unwrap();
    assert!(skipped.is_empty());
    assert_ne!(fs::read(target_dir.join("book1.zip")).unwrap(), b"updated_content");

    // 3. overwrite = true かつ move_files = true の場合は上書き移動され、元ファイルが消えること
    let target_book1 = target_dir.join("book1.zip");
    let cache_dir = work_dir.path().join("cache");
    let old_token =
        LibraryManager::generate_thumbnail_cache(&target_book1, &cache_dir).unwrap();
    assert!(LibraryManager::has_thumbnail(&cache_dir, &old_token));

    let moved = LibraryManager::import_books_to_folder(
        &[zip1.clone(), zip2.clone()],
        &target_dir,
        true,
        true,
    )
    .unwrap();
    assert_eq!(moved.len(), 2);
    assert!(!zip1.exists());
    assert!(!zip2.exists());
    assert_eq!(fs::read(&target_book1).unwrap(), b"updated_content");
    assert!(target_dir.join("book2.zip").exists());
    // 上書きされた book1.zip の旧サムネイルキャッシュは削除されていること
    assert!(!LibraryManager::has_thumbnail(&cache_dir, &old_token));
}

#[test]
fn test_sort_books_modified_tiebreaker_natural_order() {
    let parser = BookNameParser::default();
    let make_item = |name: &str, mtime: u64| MangaBookItem {
        path: PathBuf::from(name),
        file_name: name.to_string(),
        metadata: parser.parse(name),
        file_size: 100,
        modified_time: mtime,
        page_count: None,
        media_type: 0,
        thumbnail_path: None,
        cover_dhash: None,
    };

    let mut books = vec![
        make_item("vol10.zip", 1000),
        make_item("vol2.zip", 1000),
        make_item("vol1.zip", 2000),
    ];

    LibraryManager::sort_books(&mut books, SortOrder::ModifiedDesc);
    assert_eq!(books[0].file_name, "vol1.zip");
    assert_eq!(books[1].file_name, "vol2.zip");
    assert_eq!(books[2].file_name, "vol10.zip");

    LibraryManager::sort_books(&mut books, SortOrder::ModifiedAsc);
    assert_eq!(books[0].file_name, "vol2.zip");
    assert_eq!(books[1].file_name, "vol10.zip");
    assert_eq!(books[2].file_name, "vol1.zip");
}

#[test]
fn test_generate_thumbnails_batch_with_media_types() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let work_dir = tempdir().unwrap();
    let manga_dir = work_dir.path().join("manga");
    let cache_dir = work_dir.path().join("cache");
    fs::create_dir_all(&manga_dir).unwrap();

    // 1. 通常漫画ZIP（2ページ画像）
    let zip_manga = manga_dir.join("manga.zip");
    {
        let file = File::create(&zip_manga).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let img = DynamicImage::new_rgb8(10, 10);
        let mut bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).unwrap();
        zip.start_file("001.png", options).unwrap();
        zip.write_all(&bytes).unwrap();
        zip.start_file("002.png", options).unwrap();
        zip.write_all(&bytes).unwrap();
        zip.finish().unwrap();
    }

    // 2. うごイラZIP（animation.json + フレーム画像）
    let zip_ugoira = manga_dir.join("ugoira.zip");
    {
        let file = File::create(&zip_ugoira).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("animation.json", options).unwrap();
        zip.write_all(br#"{"frames":[{"file":"0.png","delay":100}]}"#).unwrap();
        let img = DynamicImage::new_rgb8(10, 10);
        let mut bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).unwrap();
        zip.start_file("0.png", options).unwrap();
        zip.write_all(&bytes).unwrap();
        zip.finish().unwrap();
    }

    // 3. WebMのみのZIP
    let zip_webm = manga_dir.join("movie.zip");
    {
        let file = File::create(&zip_webm).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("clip.webm", options).unwrap();
        zip.write_all(b"dummy_webm_data").unwrap();
        zip.finish().unwrap();
    }

    let paths = vec![zip_manga.clone(), zip_ugoira.clone(), zip_webm.clone()];
    let (results, video_fallbacks) = LibraryManager::generate_thumbnails_batch(&paths, &cache_dir);

    // manga.zip: page_count: Some(2), media_type: 0
    let manga_item = results.get(&zip_manga.to_string_lossy().to_string()).unwrap();
    assert_eq!(manga_item.page_count, Some(2));
    assert_eq!(manga_item.media_type, 0);

    // ugoira.zip: page_count: Some(1), media_type: 2
    let ugoira_item = results.get(&zip_ugoira.to_string_lossy().to_string()).unwrap();
    assert_eq!(ugoira_item.page_count, Some(1));
    assert_eq!(ugoira_item.media_type, 2);

    // movie.zip: 静止画がないため video_fallbacks に入ること
    assert_eq!(video_fallbacks, vec![zip_webm.to_string_lossy().to_string()]);
}

#[test]
fn test_rename_book_item_prevents_overwrite() {
    let dir = tempdir().unwrap();
    let book_a = dir.path().join("BookA.zip");
    let book_b = dir.path().join("BookB.zip");
    create_dummy_manga_zip(&book_a, "Book A");
    create_dummy_manga_zip(&book_b, "Book B");

    let parser = BookNameParser::default();
    // 既存の BookB.zip と同名にリネームしようとするとエラーになること
    let result = LibraryManager::rename_book_item(&book_a, "BookB.zip", None, &parser);
    assert!(result.is_err(), "同名ファイルへの上書きリネームはエラーになるべきです");

    // 大文字小文字のみの変更（Windowsでのケース変更）は成功すること
    let result_case = LibraryManager::rename_book_item(&book_a, "booka.zip", None, &parser);
    assert!(result_case.is_ok(), "同一ファイルの大文字小文字変更は許可されるべきです");
}

use crate::store::PENDING_META_TEST_LOCK;

#[test]
fn test_clear_cache_only_removes_redb_files() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempdir().unwrap();
    let redb_file = dir.path().join("test.redb");
    let redb_tmp = dir.path().join("test.redb.tmp.123");
    let normal_file = dir.path().join("important_doc.txt");
    let sub_dir = dir.path().join("sub_folder");

    File::create(&redb_file).unwrap();
    File::create(&redb_tmp).unwrap();
    File::create(&normal_file).unwrap();
    fs::create_dir(&sub_dir).unwrap();
    File::create(sub_dir.join("inner.txt")).unwrap();

    LibraryManager::clear_cache(dir.path()).unwrap();

    assert!(!redb_file.exists(), ".redb は削除されるべきです");
    assert!(!redb_tmp.exists(), ".redb.tmp は削除されるべきです");
    assert!(normal_file.exists(), "無関係なファイルは削除されてはなりません");
    assert!(sub_dir.exists(), "無関係なディレクトリは削除されてはなりません");
}

#[test]
fn test_parse_thumbnail_token_validation() {
    // 正常系: 16桁hex + 有効キー
    let valid_token = Path::new("0123456789abcdef/sample_key.jpg");
    let parsed = LibraryManager::parse_thumbnail_token(valid_token);
    assert_eq!(
        parsed,
        Some(("0123456789abcdef".to_string(), "sample_key".to_string()))
    );

    // 異常系: 16桁でない
    assert!(LibraryManager::parse_thumbnail_token(Path::new("short/key.jpg")).is_none());

    // 異常系: 16桁だが16進数以外の文字（ドライブレターなど）を含む
    assert!(LibraryManager::parse_thumbnail_token(Path::new("C:123456789abcde/key.jpg")).is_none());

    // 異常系: thumb_key にパストラバーサルを含む
    assert!(LibraryManager::parse_thumbnail_token(Path::new("0123456789abcdef/../evil.jpg")).is_none());
    assert!(LibraryManager::parse_thumbnail_token(Path::new("0123456789abcdef/sub/evil.jpg")).is_none());
}

#[test]
fn test_multi_format_scan_thumbnails_import_and_rename() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use lopdf::{dictionary, Document, Object, Stream};

    let work_dir = tempdir().unwrap();
    let src_dir = work_dir.path().join("src_books");
    let shelf_dir = work_dir.path().join("shelf");
    let cache_dir = work_dir.path().join("cache");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&shelf_dir).unwrap();

    // 1. CBZ ファイルを作成
    let cbz_src = src_dir.join("[AuthorA] ComicVol1.cbz");
    create_dummy_manga_zip(&cbz_src, "cbz_book");

    // 2. EPUB ファイルを作成
    let epub_src = src_dir.join("[AuthorB] NovelVol1.epub");
    {
        let file = File::create(&epub_src).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut jpg = Vec::new();
        DynamicImage::new_rgb8(20, 30)
            .write_to(&mut Cursor::new(&mut jpg), ImageFormat::Jpeg)
            .unwrap();
        zip.start_file("OEBPS/content.opf", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
  <manifest>
<item id="img1" href="images/001.jpg" media-type="image/jpeg"/>
<item id="img2" href="images/002.jpg" media-type="image/jpeg"/>
  </manifest>
  <spine>
<itemref idref="img1"/>
<itemref idref="img2"/>
  </spine>
</package>"#,
        )
        .unwrap();
        zip.start_file("OEBPS/images/001.jpg", options).unwrap();
        zip.write_all(&jpg).unwrap();
        zip.start_file("OEBPS/images/002.jpg", options).unwrap();
        zip.write_all(&jpg).unwrap();
        zip.finish().unwrap();
    }

    // 3. PDF ファイルを作成
    let pdf_src = src_dir.join("[AuthorC] ScanVol1.pdf");
    {
        let mut jpg = Vec::new();
        DynamicImage::new_rgb8(24, 32)
            .write_to(&mut Cursor::new(&mut jpg), ImageFormat::Jpeg)
            .unwrap();
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let img_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 24,
                "Height" => 32,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpg,
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Im0" => img_id },
            },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let cat_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", cat_id);
        doc.save(&pdf_src).unwrap();
    }

    // 4. 非対応ファイル（.txt）も混ぜて import_books_to_folder を実行
    let txt_src = src_dir.join("readme.txt");
    fs::write(&txt_src, b"not a book").unwrap();

    let imported = LibraryManager::import_books_to_folder(
        &[cbz_src, epub_src, pdf_src, txt_src],
        &shelf_dir,
        false,
        false,
    )
    .unwrap();
    assert_eq!(imported.len(), 3, "CBZ / EPUB / PDF の3冊のみがインポートされるべき");

    // 5. scan_folder で3形式すべてが検出され、拡張子を除いたメタデータタイトルが抽出されること
    let parser = BookNameParser::default();
    let mut books = LibraryManager::scan_folder(&shelf_dir, &cache_dir, &parser).unwrap();
    assert_eq!(books.len(), 3);
    LibraryManager::sort_books(&mut books, SortOrder::NameNatural);
    assert_eq!(books[0].file_name, "[AuthorA] ComicVol1.cbz");
    assert_eq!(books[0].metadata.title, "[AuthorA] ComicVol1");
    assert_eq!(books[1].file_name, "[AuthorB] NovelVol1.epub");
    assert_eq!(books[1].metadata.title, "[AuthorB] NovelVol1");
    assert_eq!(books[2].file_name, "[AuthorC] ScanVol1.pdf");
    assert_eq!(books[2].metadata.title, "[AuthorC] ScanVol1");

    // 6. generate_thumbnails_batch で3形式すべてのサムネイルとページ数が redb に生成されること
    let book_paths: Vec<PathBuf> = books.iter().map(|b| b.path.clone()).collect();
    let (batch_res, fallbacks) = LibraryManager::generate_thumbnails_batch(&book_paths, &cache_dir);
    assert!(fallbacks.is_empty());
    assert_eq!(batch_res.len(), 3);
    assert_eq!(batch_res.get(&books[0].path.to_string_lossy().to_string()).unwrap().page_count, Some(1));
    assert_eq!(batch_res.get(&books[1].path.to_string_lossy().to_string()).unwrap().page_count, Some(2));
    assert_eq!(batch_res.get(&books[2].path.to_string_lossy().to_string()).unwrap().page_count, Some(1));

    // 7. PDF ファイルのリネームでも redb サムネイルキャッシュがエイリアス追従して引き継がれること
    let renamed_pdf = LibraryManager::rename_book_item(
        &books[2].path,
        "[AuthorC] ScanVol1_Renamed.pdf",
        Some(&cache_dir),
        &parser,
    )
    .unwrap();
    assert_eq!(renamed_pdf.file_name, "[AuthorC] ScanVol1_Renamed.pdf");
    assert_eq!(renamed_pdf.metadata.title, "[AuthorC] ScanVol1_Renamed");
    assert_eq!(renamed_pdf.page_count, Some(1));
    assert!(renamed_pdf.thumbnail_path.is_some());
    assert!(LibraryManager::has_thumbnail(&cache_dir, renamed_pdf.thumbnail_path.as_ref().unwrap()));
}

#[test]
fn test_video_fallback_metadata_preservation() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let shelf_dir = dir.path().join("shelf");
    fs::create_dir_all(&cache_dir).unwrap();
    fs::create_dir_all(&shelf_dir).unwrap();

    // 1. WebM が 2 つ含まれ、静止画が 0 件の ZIP を作成
    let multi_webm_zip = shelf_dir.join("MultiWebM.zip");
    {
        let file = File::create(&multi_webm_zip).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("video1.webm", options).unwrap();
        zip.write_all(b"fake_webm_content_1").unwrap();
        zip.start_file("video2.webm", options).unwrap();
        zip.write_all(b"fake_webm_content_2").unwrap();
        zip.finish().unwrap();
    }

    // 2. WebM が 1 つのみの ZIP を作成
    let single_webm_zip = shelf_dir.join("SingleWebM.zip");
    {
        let file = File::create(&single_webm_zip).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("single.webm", options).unwrap();
        zip.write_all(b"fake_single_webm").unwrap();
        zip.finish().unwrap();
    }

    // 3. バッチ走査を実行し、静止画なしでも on_item_ready に確定メタデータが先行通知されること
    let mut ready_items = HashMap::new();
    let (batch_res, fallbacks) = LibraryManager::generate_thumbnails_batch_progressive(
        &[multi_webm_zip.clone(), single_webm_zip.clone()],
        &cache_dir,
        |path, item| {
            ready_items.insert(path.to_string(), item.clone());
        },
    );

    // 静止画がないため batch_res (即時生成完了) は空、fallbacks に2冊とも入る
    assert!(batch_res.is_empty());
    assert_eq!(fallbacks.len(), 2);

    // 先行通知検証: 複数WebMは MediaType::Image (0), page_count = 2
    let multi_str = multi_webm_zip.to_string_lossy().to_string();
    let multi_item = ready_items.get(&multi_str).expect("複数WebMの先行通知が存在すること");
    assert_eq!(multi_item.page_count, Some(2));
    assert_eq!(multi_item.media_type, 0); // MediaType::Image
    assert!(multi_item.thumbnail_path.is_empty());

    // 先行通知検証: 単一動画は MediaType::Video (1), page_count = 1
    let single_str = single_webm_zip.to_string_lossy().to_string();
    let single_item = ready_items.get(&single_str).expect("単一WebMの先行通知が存在すること");
    assert_eq!(single_item.page_count, Some(1));
    assert_eq!(single_item.media_type, 1); // MediaType::Video
    assert!(single_item.thumbnail_path.is_empty());

    // 4. 動画キャプチャ後のサムネイル保存（引数引き回しゼロで保存）
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        4,
        4,
        image::Rgb([120, 180, 220]),
    ));
    let mut dummy_thumb_buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut dummy_thumb_buf, image::ImageFormat::Jpeg).unwrap();
    let dummy_thumb_bytes = dummy_thumb_buf.into_inner();
    // save_thumbnail_bytes_with_options を引数 None で呼び出し（pending_book_meta から自動解決）
    let saved_multi_token = LibraryManager::save_thumbnail_bytes_with_options(
        &multi_webm_zip,
        &cache_dir,
        &dummy_thumb_bytes,
        None,
        None,
    )
    .unwrap();

    let saved_single_token = LibraryManager::save_thumbnail_bytes_with_options(
        &single_webm_zip,
        &cache_dir,
        &dummy_thumb_bytes,
        None,
        None,
    )
    .unwrap();

    // 5. redb キャッシュDB から読み出し、正しい page_count と media_type が永続化されていることを検証
    let folder_hash = LibraryManager::get_folder_hash(&shelf_dir);
    let db_path = LibraryManager::get_cache_file_by_hash(&cache_dir, &folder_hash);
    let store = crate::store::get_existing_redb_store(&db_path).expect("redb ストアが存在すること");

    let (_, multi_key) = LibraryManager::parse_thumbnail_token(&saved_multi_token).unwrap();
    let multi_meta = store.get_meta(&multi_key).expect("複数WebMのメタデータが存在すること");
    assert_eq!(multi_meta.page_count, 2);
    assert_eq!(multi_meta.media_type, 0, "複数WebMの media_type は MediaType::Image (0) であること");

    let (_, single_key) = LibraryManager::parse_thumbnail_token(&saved_single_token).unwrap();
    let single_meta = store.get_meta(&single_key).expect("単一WebMのメタデータが存在すること");
    assert_eq!(single_meta.page_count, 1);
    assert_eq!(single_meta.media_type, 1, "単一動画の media_type は MediaType::Video (1) であること");
}

#[test]
fn test_scan_single_webm() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let temp_dir = tempfile::tempdir().unwrap();
    let shelf_dir = temp_dir.path().join("shelf");
    let cache_dir = temp_dir.path().join("cache");
    std::fs::create_dir_all(&shelf_dir).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();

    let webm_path = shelf_dir.join("[Author] Title.webm");
    std::fs::write(&webm_path, b"\x1a\x45\xdf\xa3fake_webm_stream").unwrap();

    let parser = BookNameParser::new(Vec::new());
    // 1. scan_folder で単体WebMが検出されること
    let books = LibraryManager::scan_folder(&shelf_dir, &cache_dir, &parser).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].file_name, "[Author] Title.webm");
    assert_eq!(books[0].media_type, 1); // MediaType::Video
    assert_eq!(books[0].page_count, Some(1));

    // 2. generate_thumbnails_batch で不正 WebM はデコード失敗し video_fallbacks に振り分けられること
    let (ready, fallbacks) =
        LibraryManager::generate_thumbnails_batch(std::slice::from_ref(&webm_path), &cache_dir);
    assert!(ready.is_empty(), "不正 WebM が ready に混入してはならない");
    assert_eq!(fallbacks, vec![webm_path.to_string_lossy().to_string()]);

    // 3. サムネイル未生成の単体動画をリネームしても動画メタデータが維持されること
    let renamed =
        LibraryManager::rename_book_item(&webm_path, "RenamedVideo.webm", Some(&cache_dir), &parser)
            .unwrap();
    assert_eq!(renamed.media_type, 1); // MediaType::Video
    assert_eq!(renamed.page_count, Some(1));
}

#[test]
fn test_progressive_batch_cancel_and_missing_folder_scan() {
    let _pending_guard = PENDING_META_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let work_dir = tempdir().unwrap();
    let manga_dir = work_dir.path().join("manga");
    let cache_dir = work_dir.path().join("cache");
    fs::create_dir_all(&manga_dir).unwrap();

    let zip1 = manga_dir.join("book1.zip");
    let zip2 = manga_dir.join("book2.zip");
    create_dummy_manga_zip(&zip1, "b1");
    create_dummy_manga_zip(&zip2, "b2");

    // キャンセル指定時（フォルダ変更・同一フォルダ）は即座に中断されること
    for cancel_state in [
        BatchCancelState::CancelledSameFolder,
        BatchCancelState::CancelledFolderChanged,
    ] {
        let mut completed = 0usize;
        let (generated, _fallbacks) = LibraryManager::generate_thumbnails_batch_progressive_cancellable(
            &[zip1.clone(), zip2.clone()],
            &cache_dir,
            |_, _| completed += 1,
            || cancel_state,
        );
        assert!(generated.is_empty());
        assert_eq!(completed, 0);
    }

    // 存在しないフォルダのスキャンはエラーを返すこと
    let missing = work_dir.path().join("missing_folder");
    let parser = BookNameParser::default();
    assert!(LibraryManager::scan_folder(&missing, &cache_dir, &parser).is_err());
}

#[test]
fn test_commit_pending_thumbnail_chunk_isolates_failures_for_single_retry() {
    let dir = tempdir().unwrap();
    let ok_db = dir.path().join("ok.redb");
    let bad_db = dir.path().join("bad.redb");
    // bad.redb をディレクトリにすることで get_or_create_redb_store を確実に失敗させる
    fs::create_dir_all(&bad_db).unwrap();

    let mut chunk_map: HashMap<PathBuf, Vec<PendingDbEntry>> = HashMap::new();
    chunk_map.insert(
        ok_db.clone(),
        vec![(
            "ok.zip".to_string(),
            "tok_ok".to_string(),
            "key_ok".to_string(),
            123,
            456,
            10,
            0,
            vec![1, 2, 3],
            Some(0x1234),
        )],
    );
    chunk_map.insert(
        bad_db.clone(),
        vec![(
            "bad.zip".to_string(),
            "tok_bad".to_string(),
            "key_bad".to_string(),
            789,
            101,
            20,
            0,
            vec![4, 5, 6],
            None,
        )],
    );

    let mut results = HashMap::new();
    let mut failed_pending_by_db = HashMap::new();
    let committed =
        commit_pending_thumbnail_chunk(chunk_map, &mut results, &mut failed_pending_by_db);

    assert_eq!(committed, vec!["tok_ok".to_string()]);
    assert!(results.contains_key("ok.zip"));
    assert!(!results.contains_key("bad.zip"));
    assert!(!failed_pending_by_db.contains_key(&ok_db));
    let failed_items = failed_pending_by_db
        .get(&bad_db)
        .expect("失敗DBのエントリは failed_pending_by_db へ退避されること");
    assert_eq!(failed_items.len(), 1);
    assert_eq!(failed_items[0].0, "bad.zip");
    assert_eq!(failed_items[0].1, "tok_bad");
    assert_eq!(failed_items[0].7, vec![4, 5, 6]);
    crate::store::clear_cache_stores(dir.path()).unwrap();
}
