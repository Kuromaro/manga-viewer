use super::*;
use tempfile::tempdir;

#[test]
fn test_config_save_and_load() {
    let dir = tempdir().unwrap();
    let paths = StoragePaths::from_custom_base(dir.path(), true);

    let mut manager = ConfigManager::new(paths);
    assert_eq!(manager.config().theme, ThemeMode::System);
    assert!(manager.config().auto_left_second_page);

    // 設定を変更
    manager.config_mut().theme = ThemeMode::Dark;
    manager.config_mut().auto_left_second_page = false;
    manager.config_mut().last_opened_folder = Some(PathBuf::from("E:\\Manga"));
    manager.config_mut().window_state = Some(WindowState {
        x: 100,
        y: 50,
        width: 1280,
        height: 800,
        is_maximized: false,
    });
    manager
        .config_mut()
        .set_folder_view_mode(PathBuf::from("E:\\Manga"), ViewMode::Single);
    manager
        .config_mut()
        .set_folder_sort_order(PathBuf::from("E:\\Manga"), SortOrder::ModifiedDesc);
    manager.save().unwrap();

    // settings.toml が生成されていること
    assert!(dir.path().join("settings.toml").exists());

    // 別インスタンスで再読込
    let paths2 = StoragePaths::from_custom_base(dir.path(), true);
    let manager2 = ConfigManager::new(paths2);

    assert_eq!(manager2.config().theme, ThemeMode::Dark);
    assert!(!manager2.config().auto_left_second_page);
    assert_eq!(
        manager2.config().last_opened_folder,
        Some(PathBuf::from("E:\\Manga"))
    );
    assert_eq!(
        manager2.config().window_state,
        Some(WindowState {
            x: 100,
            y: 50,
            width: 1280,
            height: 800,
            is_maximized: false,
        })
    );
    assert_eq!(
        manager2
            .config()
            .find_folder_view_mode(Path::new("E:\\Manga")),
        Some(ViewMode::Single)
    );
    assert_eq!(
        manager2
            .config()
            .find_folder_sort_order(Path::new("E:\\Manga")),
        Some(SortOrder::ModifiedDesc)
    );
    assert_eq!(
        manager2
            .config()
            .get_folder_sort_order(Path::new("E:\\Unknown")),
        SortOrder::NameNatural
    );
}

#[test]
fn test_default_ng_keywords() {
    let config = AppConfig::default();
    assert_eq!(config.last_opened_folder, None);
    assert!(config.ng_keywords.contains(&"DL版".to_string()));
    assert!(config.ng_keywords.contains(&"電子書籍".to_string()));
}

#[test]
fn test_mouse_and_key_bindings_default() {
    let config = AppConfig::default();
    assert_eq!(config.mouse_bindings.wheel_down, MouseAction::NextPage);
    assert_eq!(config.mouse_bindings.wheel_up, MouseAction::PrevPage);
    assert_eq!(config.mouse_bindings.right_click, MouseAction::BackToShelf);
    assert_eq!(
        config.key_bindings.viewer_next_page,
        vec!["Left".to_string(), "Space".to_string()]
    );
    assert_eq!(
        config.key_bindings.shelf_focus_search,
        vec!["/".to_string(), "Ctrl+F".to_string()]
    );
}

#[test]
fn test_effective_cache_dir_fallback() {
    let dir = tempdir().unwrap();
    let paths = StoragePaths::from_custom_base(dir.path(), true);
    let expected_default = dir.path().join("cache");

    let mut manager = ConfigManager::new(paths);
    assert_eq!(manager.effective_cache_dir(), expected_default);

    // 書き込み可能なカスタム保存先を指定した場合（専用サブフォルダ MangaViewerCache 配下になること）
    let custom_dir = tempdir().unwrap();
    manager.config_mut().custom_cache_dir = Some(custom_dir.path().to_path_buf());
    manager.update_effective_cache_dir();
    assert_eq!(manager.effective_cache_dir(), custom_dir.path().join("MangaViewerCache"));

    // すでに MangaViewerCache で終わるパスを指定した場合は二重ネストしないこと
    let already_nested = custom_dir.path().join("MangaViewerCache");
    manager.config_mut().custom_cache_dir = Some(already_nested.clone());
    manager.update_effective_cache_dir();
    assert_eq!(manager.effective_cache_dir(), already_nested);

    // 書き込み不可なパス（既存ファイルを親ディレクトリとして指定）の場合はデフォルトへ安全にフォールバック
    let blocker_file = dir.path().join("not_a_dir");
    fs::write(&blocker_file, b"x").unwrap();
    manager.config_mut().custom_cache_dir = Some(blocker_file.join("cache"));
    manager.update_effective_cache_dir();
    assert_eq!(manager.effective_cache_dir(), expected_default);

    #[cfg(windows)]
    {
        manager.config_mut().custom_cache_dir = Some(PathBuf::from("Z:\\?:invalid_drive\\cache"));
        manager.update_effective_cache_dir();
        assert_eq!(manager.effective_cache_dir(), expected_default);
    }
}

#[test]
fn test_invalid_toml_and_recent_folder_operations() {
    let dir = tempdir().unwrap();
    let paths = StoragePaths::from_custom_base(dir.path(), true);
    assert!(toml::from_str::<AppConfig>("language = [invalid").is_err());

    let mut manager = ConfigManager::new(paths);
    let folder_a = dir.path().join("folder_a");
    let folder_b = dir.path().join("folder_b");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_b).unwrap();

    manager.config_mut().touch_recent_folder(folder_a.clone());
    manager.config_mut().touch_recent_folder(folder_b.clone());
    assert_eq!(manager.config().recent_folders.len(), 2);
    assert_eq!(manager.config().recent_folders[0].path, folder_b);

    manager.config_mut().touch_recent_folder(folder_a.clone());
    assert_eq!(manager.config().recent_folders.len(), 2);
    assert_eq!(manager.config().recent_folders[0].path, folder_a);

    manager.config_mut().remove_recent_folder(&folder_b);
    assert_eq!(manager.config().recent_folders.len(), 1);
    assert_eq!(manager.config().recent_folders[0].path, folder_a);
}

#[test]
fn test_search_history_and_bookmarks() {
    // 旧設定TOML（search_history / search_bookmarks 未記載）からのデシリアライズ互換
    let cfg_legacy: AppConfig = toml::from_str("").unwrap();
    assert!(cfg_legacy.search_history.is_empty());
    assert!(cfg_legacy.search_bookmarks.is_empty());

    let mut cfg = AppConfig::default();
    cfg.add_search_history("   ");
    assert!(cfg.search_history.is_empty());

    for i in 1..=25 {
        cfg.add_search_history(&format!("query-{}", i));
    }
    assert_eq!(cfg.search_history.len(), 20);
    assert_eq!(cfg.search_history[0], "query-25");

    // 重複追加は先頭に移動し総数は増えない
    cfg.add_search_history(" query-10 ");
    assert_eq!(cfg.search_history.len(), 20);
    assert_eq!(cfg.search_history[0], "query-10");

    cfg.remove_search_history("query-10");
    assert!(!cfg.search_history.contains(&"query-10".to_string()));

    assert!(!cfg.is_search_bookmarked("favorite"));
    assert!(cfg.toggle_search_bookmark(" favorite "));
    assert!(cfg.is_search_bookmarked("favorite"));
    // お気に入り登録済み語句は検索履歴へ重複追加されない
    cfg.add_search_history("favorite");
    assert!(!cfg.search_history.contains(&"favorite".to_string()));
    // お気に入り解除時は履歴先頭へ復帰する
    assert!(!cfg.toggle_search_bookmark("favorite"));
    assert!(!cfg.is_search_bookmarked("favorite"));
    assert_eq!(cfg.search_history.first().map(String::as_str), Some("favorite"));
}

#[test]
fn test_window_material_default_and_legacy_toml() {
    let default_cfg = AppConfig::default();
    assert_eq!(default_cfg.window_material, WindowMaterial::Mica);

    // 旧設定TOML（window_material 未記載）からのデシリアライズ互換
    let legacy: AppConfig = toml::from_str("").unwrap();
    assert_eq!(legacy.window_material, WindowMaterial::Mica);

    for (raw, expected) in [
        ("window_material = \"Mica\"", WindowMaterial::Mica),
        ("window_material = \"MicaAlt\"", WindowMaterial::MicaAlt),
        ("window_material = \"Solid\"", WindowMaterial::Solid),
    ] {
        let parsed: AppConfig = toml::from_str(raw).unwrap();
        assert_eq!(parsed.window_material, expected);
        let serialized = toml::to_string(&parsed).unwrap();
        let roundtrip: AppConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(roundtrip.window_material, expected);
    }
}

#[test]
fn test_installed_marker_disables_portable_mode() {
    let dir = tempdir().unwrap();
    assert!(StoragePaths::should_use_portable_dir(dir.path()));

    fs::write(dir.path().join(StoragePaths::INSTALLED_MARKER_FILE), "").unwrap();
    assert!(!StoragePaths::should_use_portable_dir(dir.path()));
}

#[test]
fn test_folder_sort_order_legacy_toml_and_unlimited_history() {
    // 旧設定TOML（廃止されたグローバル sort_order あり、recent_folders 側に sort_order なし）からの互換読込
    let legacy_toml = r#"
sort_order = "ModifiedDesc"

[[recent_folders]]
path = 'E:\LegacyManga'
view_mode = "Single"
"#;
    let legacy_cfg: AppConfig = toml::from_str(legacy_toml).unwrap();
    assert_eq!(
        legacy_cfg.find_folder_view_mode(Path::new(r"E:\LegacyManga")),
        Some(ViewMode::Single)
    );
    assert_eq!(
        legacy_cfg.find_folder_sort_order(Path::new(r"E:\LegacyManga")),
        Some(SortOrder::NameNatural)
    );
    assert_eq!(
        legacy_cfg.get_folder_sort_order(Path::new(r"e:/legacymanga/")),
        SortOrder::NameNatural
    );
    assert_eq!(
        legacy_cfg.get_folder_sort_order(Path::new(r"E:\Unregistered")),
        SortOrder::NameNatural
    );

    // 10件を超えるフォルダを登録しても切り捨てられず、最古エントリの設定も保持される
    let mut cfg = AppConfig::default();
    for i in 0..15 {
        let p = PathBuf::from(format!(r"E:\Shelf\{i}"));
        let vm = if i % 2 == 0 {
            ViewMode::Spread
        } else {
            ViewMode::Single
        };
        let sort = match i % 3 {
            0 => SortOrder::NameNatural,
            1 => SortOrder::ModifiedDesc,
            _ => SortOrder::ModifiedAsc,
        };
        cfg.set_folder_view_mode(p.clone(), vm);
        cfg.set_folder_sort_order(p, sort);
    }
    assert_eq!(cfg.recent_folders.len(), 15);
    assert_eq!(
        cfg.get_folder_view_mode(Path::new(r"E:\Shelf\0")),
        ViewMode::Spread
    );
    assert_eq!(
        cfg.get_folder_sort_order(Path::new(r"E:\Shelf\0")),
        SortOrder::NameNatural
    );
    assert_eq!(
        cfg.get_folder_view_mode(Path::new(r"E:\Shelf\1")),
        ViewMode::Single
    );
    assert_eq!(
        cfg.get_folder_sort_order(Path::new(r"E:\Shelf\1")),
        SortOrder::ModifiedDesc
    );

    // touch_recent_folder / set_folder_view_mode / set_folder_sort_order を組み合わせても相互に設定が失われない
    let target = PathBuf::from(r"E:\Shelf\2");
    cfg.touch_recent_folder(PathBuf::from(r"e:/shelf/2/"));
    assert_eq!(cfg.recent_folders.len(), 15);
    assert_eq!(
        cfg.get_folder_view_mode(&target),
        ViewMode::Spread
    );
    assert_eq!(
        cfg.get_folder_sort_order(&target),
        SortOrder::ModifiedAsc
    );
    cfg.set_folder_view_mode(target.clone(), ViewMode::Single);
    assert_eq!(
        cfg.get_folder_sort_order(&target),
        SortOrder::ModifiedAsc
    );
    cfg.set_folder_sort_order(target.clone(), SortOrder::ModifiedDesc);
    assert_eq!(cfg.get_folder_view_mode(&target), ViewMode::Single);
    assert_eq!(
        cfg.get_folder_sort_order(&target),
        SortOrder::ModifiedDesc
    );
}

#[test]
fn test_global_spread_mode_removed_and_legacy_toml_fallback() {
    // 旧設定TOML（廃止されたグローバル spread_mode あり、recent_folders 側に view_mode なし）からの互換読込
    let legacy_toml = r#"
spread_mode = "Single"

[[recent_folders]]
path = 'E:\LegacyViewMode'
"#;
    let mut legacy_cfg: AppConfig = toml::from_str(legacy_toml).unwrap();
    assert_eq!(
        legacy_cfg.find_folder_view_mode(Path::new(r"E:\LegacyViewMode")),
        Some(ViewMode::Spread)
    );
    assert_eq!(
        legacy_cfg.get_folder_view_mode(Path::new(r"E:\Unregistered")),
        ViewMode::Spread
    );

    // 未登録フォルダにソート順だけ設定した場合、初期 view_mode は既定の Spread になる
    let new_folder = PathBuf::from(r"E:\NewSortOnly");
    legacy_cfg.set_folder_sort_order(new_folder.clone(), SortOrder::ModifiedDesc);
    assert_eq!(
        legacy_cfg.find_folder_view_mode(&new_folder),
        Some(ViewMode::Spread)
    );
    assert_eq!(
        legacy_cfg.find_folder_sort_order(&new_folder),
        Some(SortOrder::ModifiedDesc)
    );
}

#[test]
fn test_reader_background_hex_and_config_defaults() {
    assert_eq!(parse_hex_color("#1a2b3c"), Some(0x1a2b3c));
    assert_eq!(parse_hex_color("1A2B3C"), Some(0x1a2b3c));
    assert_eq!(parse_hex_color(" #f0a "), Some(0xff00aa));
    assert_eq!(parse_hex_color("fff"), Some(0xffffff));
    assert_eq!(parse_hex_color(""), None);
    assert_eq!(parse_hex_color("#12345"), None);
    assert_eq!(parse_hex_color("#1234567"), None);
    assert_eq!(parse_hex_color("#gggggg"), None);
    assert_eq!(format_hex_color(0x1a2b3c), "#1A2B3C");
    assert_eq!(format_hex_color(0xff00000f), "#00000F");

    assert_eq!(ReaderBackground::Black.resolve_rgb("#123456"), 0x000000);
    assert_eq!(ReaderBackground::DarkGray.resolve_rgb("#123456"), 0x18181b);
    assert_eq!(ReaderBackground::Gray.resolve_rgb("#123456"), 0x404040);
    assert_eq!(ReaderBackground::White.resolve_rgb("#123456"), 0xffffff);
    assert_eq!(ReaderBackground::Custom.resolve_rgb("#223344"), 0x223344);
    assert_eq!(ReaderBackground::Custom.resolve_rgb("invalid"), 0x000000);

    let default_cfg: AppConfig = toml::from_str("").unwrap();
    assert_eq!(default_cfg.reader_background, ReaderBackground::Black);
    assert_eq!(default_cfg.reader_background_custom, "#000000");

    let dir = tempdir().unwrap();
    let paths = StoragePaths::from_custom_base(dir.path(), true);
    let mut mgr = ConfigManager::new(paths);
    mgr.config_mut().reader_background = ReaderBackground::Custom;
    mgr.config_mut().reader_background_custom = "#2A2E35".to_string();
    mgr.save().unwrap();

    let reloaded = ConfigManager::new(StoragePaths::from_custom_base(dir.path(), true));
    assert_eq!(reloaded.config().reader_background, ReaderBackground::Custom);
    assert_eq!(reloaded.config().reader_background_custom, "#2A2E35");
}

#[test]
fn test_config_io_error_preserves_target_and_blocks_overwrite() {
    let dir = tempdir().unwrap();
    let paths = StoragePaths::from_custom_base(dir.path(), true);
    // settings.toml をディレクトリにして NotFound 以外の I/O エラーを確実に発生させる
    fs::create_dir_all(&paths.settings_file).unwrap();

    let settings_file = paths.settings_file.clone();
    let mut mgr = ConfigManager::new(paths);
    assert!(settings_file.is_dir(), "既存パスがバックアップ退避されないこと");
    assert!(mgr.save().is_err(), "I/O エラーフォールバック後は上書き保存を拒否すること");
}
