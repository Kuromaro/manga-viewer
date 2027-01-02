mod common;

use std::fs;
use std::time::Duration;

use gpui::{px, size, TestAppContext};
use manga_core::{RecentFolderEntry, SortOrder, ViewMode};
use manga_viewer::i18n::{Locale, LocaleGuard};
use manga_viewer::platform::hooks::PlatformHooks;

use common::{click_selector, open_app_window, wait_until, TestLibraryEnv};

#[gpui::test]
async fn shelf_loads_books_and_updates_columns_on_resize(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    env.write_zip_book("[作者A] 作品1.zip", 2, 0);
    env.write_zip_book("[作者B] 作品2.zip", 2, 1);
    env.write_zip_book("[作者A] 作品3.zip", 2, 2);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );

    let loaded = wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.total_book_count() == 3
        })
    });
    assert!(loaded, "テストフォルダの3冊が本棚に読み込まれるべき");

    // 最小幅 1024px -> 5列
    vcx.simulate_resize(size(px(1024.), px(684.)));
    vcx.run_until_parked();
    let cols_min = app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).grid_columns());
    assert_eq!(cols_min, 5);

    // フルHD 1920px -> 10列
    vcx.simulate_resize(size(px(1920.), px(1080.)));
    vcx.run_until_parked();
    let cols_fhd = app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).grid_columns());
    assert_eq!(cols_fhd, 10);

    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn shelf_search_sort_duplicate_and_settings_via_ui_clicks(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let book_a1 = env.write_zip_book("[作者A] 銀河物語 第01巻.zip", 2, 0);
    env.write_zip_book("[作者A] 銀河物語 第1巻 [DL版].cbz", 2, 0);
    env.write_zip_book("[作者B] 料理の本.zip", 3, 2);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );

    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.total_book_count() == 3
        })
    }));

    // 検索ボックス実クリック -> 実入力で AND / NOT 絞り込み
    click_selector(&mut vcx, "search-box-shell");
    vcx.simulate_input("作者A -DL版");
    vcx.run_until_parked();
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).filtered_book_count()),
        1
    );
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).selected_book_path()),
        Some(book_a1.clone())
    );

    // クリアボタン実クリックで3冊に戻る
    click_selector(&mut vcx, "btn-clear-search");
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).filtered_book_count()),
        3
    );

    // ソートボタンが重複チェックボタンより左側にあること
    let sort_bounds = vcx
        .debug_bounds("btn-sort-dropdown")
        .expect("btn-sort-dropdown bounds");
    let dup_bounds = vcx
        .debug_bounds("btn-dup-check")
        .expect("btn-dup-check bounds");
    assert!(
        sort_bounds.origin.x < dup_bounds.origin.x,
        "ソートボタンは重複チェックボタンの左側に配置されるべき"
    );

    // ソートボタン実クリック -> ドロップダウン項目クリックで切替（件数維持＋ソート順変更を確認）
    click_selector(&mut vcx, "btn-sort-dropdown");
    click_selector(&mut vcx, "sort-opt-1");
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).filtered_book_count()),
        3
    );
    assert_eq!(
        env.config_manager
            .lock()
            .config()
            .get_folder_sort_order(&env.manga_dir),
        manga_core::SortOrder::ModifiedDesc
    );

    // 重複チェックボタン実クリックで ON / OFF（重複2冊のみ抽出されること）
    click_selector(&mut vcx, "btn-dup-check");
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_duplicate_mode()));
    let dup_paths = app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).book_paths_in_display_order());
    assert_eq!(dup_paths.len(), 2, "重複グループ2冊のみ表示されるべき: {dup_paths:?}");
    assert!(dup_paths.contains(&book_a1));
    assert!(!dup_paths.iter().any(|p| p.to_string_lossy().contains("料理の本")));
    click_selector(&mut vcx, "btn-dup-check");
    assert!(!app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_duplicate_mode()));

    // 設定ボタン実クリックで開閉
    click_selector(&mut vcx, "btn-settings");
    assert!(app.read_with(&vcx, |a, _| a.is_settings_open()));
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!app.read_with(&vcx, |a, _| a.is_settings_open()));

    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn shelf_f2_rename_validation_error_and_fs_update(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let book1 = env.write_zip_book("[作者A] 変更前.zip", 2, 0);
    let _book2 = env.write_zip_book("[作者B] 既存本.zip", 2, 1);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.total_book_count() == 2
        })
    }));

    // F2 キーでリネームモーダルを開く
    vcx.simulate_keystrokes("f2");
    vcx.run_until_parked();
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_rename_modal_open()));

    let rename_input = app
        .read_with(&vcx, |a, cx| {
            a.shelf_entity().read(cx).rename_modal_input_entity().cloned()
        })
        .expect("リネーム入力欄が存在すること");

    // 1. 不正文字を含むファイル名 -> 確定不可かつエラー表示
    rename_input.update(&mut vcx, |i, cx| i.set_text("bad:name", cx));
    vcx.run_until_parked();
    let (_, can_submit_bad, err_bad) = app
        .read_with(&vcx, |a, cx| a.shelf_entity().read(cx).rename_modal_eval(cx))
        .unwrap();
    assert!(!can_submit_bad);
    assert!(err_bad.is_some());

    // 2. 既存ファイルと同名 -> 確定不可かつエラー表示
    rename_input.update(&mut vcx, |i, cx| i.set_text("[作者B] 既存本", cx));
    vcx.run_until_parked();
    let (_, can_submit_dup, err_dup) = app
        .read_with(&vcx, |a, cx| a.shelf_entity().read(cx).rename_modal_eval(cx))
        .unwrap();
    assert!(!can_submit_dup);
    assert!(err_dup.is_some());

    // 3. 有効名へ変更 -> 確定ボタンクリックで FS・一覧・選択追従が更新されること
    rename_input.update(&mut vcx, |i, cx| i.set_text("[作者A] 変更後", cx));
    vcx.run_until_parked();
    let (_, can_submit_ok, err_ok) = app
        .read_with(&vcx, |a, cx| a.shelf_entity().read(cx).rename_modal_eval(cx))
        .unwrap();
    assert!(can_submit_ok);
    assert!(err_ok.is_none());

    click_selector(&mut vcx, "rename-ok-btn");
    let renamed_path = env.manga_dir.join("[作者A] 変更後.zip");
    let updated = wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_rename_modal_open()
                && s.total_book_count() == 2
                && s.selected_book_path() == Some(renamed_path.clone())
        })
    });
    assert!(updated, "リネーム確定後に一覧・選択が追従するべき");
    assert!(!book1.exists());
    assert!(renamed_path.exists());
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn shelf_external_drop_import_copy_flow(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let src_env = TestLibraryEnv::new();
    env.write_zip_book("[既存] 1冊目.zip", 1, 0);
    let dropped_zip = src_env.write_zip_book("[取込] 2冊目.zip", 1, 1);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.total_book_count() == 1
        })
    }));

    // 外部ドロップイベントで取込確認モーダルが開くこと
    app.update_in(&mut vcx, |a, window, cx| {
        a.trigger_external_drop(vec![dropped_zip.clone()], window, cx);
    });
    vcx.run_until_parked();
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_drop_modal_open()));
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).drop_modal_file_count()),
        1
    );

    // コピー取込ボタン実クリック
    click_selector(&mut vcx, "drop-copy-btn");
    let imported_path = env.manga_dir.join("[取込] 2冊目.zip");
    let imported = wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_drop_modal_open() && !s.is_scanning() && s.total_book_count() == 2
        })
    });
    assert!(imported, "コピー取込後に本棚が2冊になるべき");
    assert!(dropped_zip.exists(), "コピーなので元ファイルは残るべき");
    assert!(imported_path.exists());
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn shelf_folder_picker_uses_simulated_path_prompt(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let other_env = TestLibraryEnv::new();
    other_env.write_zip_book("[別作者] 別フォルダ本.zip", 1, 2);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| !a.shelf_entity().read(cx).is_scanning())
    }));

    let target_dir = other_env.manga_dir.clone();
    let shelf = app.read_with(&vcx, |a, _| a.shelf_entity().clone());
    shelf.update_in(&mut vcx, |s, window, cx| {
        s.trigger_prompt_folder(window, cx);
    });
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(move |_| Some(vec![target_dir]));

    let switched = wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning()
                && s.current_folder() == Some(&other_env.manga_dir)
                && s.total_book_count() == 1
        })
    });
    assert!(switched, "simulate_path_prompt_response で別フォルダに切り替わるべき");
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn startup_missing_recent_folder_cleanup_async(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let valid_folder = env._temp_dir.path().join("ValidRecent");
    let deleted_folder = env._temp_dir.path().join("DeletedRecent");
    fs::create_dir_all(&valid_folder).unwrap();
    fs::create_dir_all(&deleted_folder).unwrap();

    // 履歴に削除予定フォルダと実在フォルダを登録してから削除
    let deleted_db = manga_core::LibraryManager::get_folder_cache_file(&env.cache_dir, &deleted_folder);
    fs::create_dir_all(deleted_db.parent().unwrap()).unwrap();
    fs::write(&deleted_db, b"dummy").unwrap();
    {
        let mut mgr = env.config_manager.lock();
        let cfg = mgr.config_mut();
        cfg.recent_folders = vec![
            RecentFolderEntry::new(deleted_folder.clone(), ViewMode::Spread),
            RecentFolderEntry::new(valid_folder.clone(), ViewMode::Single),
        ];
        cfg.last_opened_folder = Some(deleted_folder.clone());
        mgr.save().unwrap();
    }
    fs::remove_dir_all(&deleted_folder).unwrap();

    let mut hooks = PlatformHooks::headless_test();
    hooks.enable_startup_recent_cleanup = true;
    let (app, mut vcx) = open_app_window(cx, &env, hooks, Some(valid_folder.clone()));

    let cleaned = wait_until(&mut vcx, Duration::from_secs(5), |_| {
        let mgr = env.config_manager.lock();
        let recents = &mgr.config().recent_folders;
        !recents.iter().any(|e| e.path == deleted_folder)
            && recents.iter().any(|e| e.path == valid_folder)
            && !deleted_db.exists()
    });
    assert!(cleaned, "起動時の非同期履歴掃除で欠落フォルダとDBが削除されるべき");
    assert_eq!(
        env.config_manager.lock().config().last_opened_folder,
        Some(valid_folder.clone())
    );
    assert!(!app.read_with(&vcx, |a, _| a.is_reader_active()));
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn shelf_hides_sort_button_without_folder_and_persists_per_folder_sort(
    cx: &mut TestAppContext,
) {
    use std::time::{Duration as StdDuration, UNIX_EPOCH};

    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();

    // フォルダ未選択時はソートボタン・表示モード切替ボタンが非表示であること
    let (_app_empty, mut vcx_empty) =
        open_app_window(cx, &env, PlatformHooks::headless_test(), None);
    vcx_empty.run_until_parked();
    assert!(
        vcx_empty.debug_bounds("btn-sort-dropdown").is_none(),
        "フォルダ未選択時はソートボタンを非表示にすべき"
    );
    assert!(
        vcx_empty.debug_bounds("btn-folder-view-mode").is_none(),
        "フォルダ未選択時は表示モード切替ボタンを非表示にすべき"
    );
    assert!(vcx_empty.simulate_close());

    // 空フォルダ選択時でもソートボタン・表示モード切替ボタンは表示されること
    let folder_empty = env._temp_dir.path().join("FolderEmpty");
    fs::create_dir_all(&folder_empty).unwrap();
    let (app_zero, mut vcx_zero) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(folder_empty.clone()),
    );
    assert!(wait_until(&mut vcx_zero, Duration::from_secs(5), |cx| {
        app_zero.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.current_folder() == Some(&folder_empty)
        })
    }));
    assert!(
        vcx_zero.debug_bounds("btn-sort-dropdown").is_some(),
        "空フォルダでもソートボタンを表示すべき"
    );
    assert!(
        vcx_zero.debug_bounds("btn-folder-view-mode").is_some(),
        "空フォルダでも表示モード切替ボタンを表示すべき"
    );
    assert!(vcx_zero.simulate_close());

    // フォルダA / B に「名前順」と「更新日時順」が逆転する2冊ずつを作成
    let folder_a = env._temp_dir.path().join("FolderA");
    let folder_b = env._temp_dir.path().join("FolderB");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_b).unwrap();

    let a_old = folder_a.join("01_alpha.zip");
    let a_new = folder_a.join("02_beta.zip");
    common::write_test_zip(&a_old, 2, 0);
    common::write_test_zip(&a_new, 2, 1);
    fs::File::options()
        .write(true)
        .open(&a_old)
        .unwrap()
        .set_modified(UNIX_EPOCH + StdDuration::from_secs(1_700_000_100))
        .unwrap();
    fs::File::options()
        .write(true)
        .open(&a_new)
        .unwrap()
        .set_modified(UNIX_EPOCH + StdDuration::from_secs(1_700_000_200))
        .unwrap();

    let b_old = folder_b.join("01_gamma.zip");
    let b_new = folder_b.join("02_delta.zip");
    common::write_test_zip(&b_old, 2, 0);
    common::write_test_zip(&b_new, 2, 1);
    fs::File::options()
        .write(true)
        .open(&b_old)
        .unwrap()
        .set_modified(UNIX_EPOCH + StdDuration::from_secs(1_700_000_100))
        .unwrap();
    fs::File::options()
        .write(true)
        .open(&b_new)
        .unwrap()
        .set_modified(UNIX_EPOCH + StdDuration::from_secs(1_700_000_200))
        .unwrap();

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(folder_a.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.total_book_count() == 2
        })
    }));

    // 初期状態は NameNatural
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).book_paths_in_order()),
        vec![a_old.clone(), a_new.clone()]
    );
    assert!(vcx.debug_bounds("btn-sort-dropdown").is_some());

    // フォルダA を「更新日時 (新しい順)」(sort-opt-1) に変更
    click_selector(&mut vcx, "btn-sort-dropdown");
    click_selector(&mut vcx, "sort-opt-1");
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).book_paths_in_order()),
        vec![a_new.clone(), a_old.clone()]
    );

    // フォルダB へ切替 -> 未設定なので NameNatural にフォールバック
    app.update(&mut vcx, |a, cx| {
        a.shelf_entity().update(cx, |s, cx| s.load_folder(folder_b.clone(), cx));
    });
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning()
                && s.current_folder() == Some(&folder_b)
                && s.total_book_count() == 2
        })
    }));
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).book_paths_in_order()),
        vec![b_old.clone(), b_new.clone()]
    );

    // フォルダB を「更新日時 (古い順)」(sort-opt-2) に変更
    click_selector(&mut vcx, "btn-sort-dropdown");
    click_selector(&mut vcx, "sort-opt-2");
    assert_eq!(
        env.config_manager.lock().config().get_folder_sort_order(&folder_a),
        SortOrder::ModifiedDesc
    );
    assert_eq!(
        env.config_manager.lock().config().get_folder_sort_order(&folder_b),
        SortOrder::ModifiedAsc
    );

    // フォルダA へ戻る -> ModifiedDesc が復元される
    app.update(&mut vcx, |a, cx| {
        a.shelf_entity().update(cx, |s, cx| s.load_folder(folder_a.clone(), cx));
    });
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning()
                && s.current_folder() == Some(&folder_a)
                && s.total_book_count() == 2
        })
    }));
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).book_paths_in_order()),
        vec![a_new, a_old]
    );

    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn shelf_external_drop_move_and_conflict_flows(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let src_env = TestLibraryEnv::new();

    let existing = env.write_zip_book("[既存] 重複本.zip", 1, 0);
    let existing_bytes = fs::read(&existing).unwrap();
    let move_src = src_env.write_zip_book("[移動] 新規本.zip", 1, 1);
    let conflict_src = src_env.write_zip_book("[既存] 重複本.zip", 2, 2);
    let conflict_src_bytes = fs::read(&conflict_src).unwrap();
    assert_ne!(existing_bytes, conflict_src_bytes);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.total_book_count() == 1
        })
    }));

    // 1. 移動取込フロー: 元ファイルが削除され、本棚側へ追加されること
    app.update_in(&mut vcx, |a, window, cx| {
        a.trigger_external_drop(vec![move_src.clone()], window, cx);
    });
    vcx.run_until_parked();
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_drop_modal_open()));
    click_selector(&mut vcx, "drop-move-btn");
    let moved_dest = env.manga_dir.join("[移動] 新規本.zip");
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_drop_modal_open() && !s.is_scanning() && s.total_book_count() == 2
        })
    }));
    assert!(!move_src.exists(), "移動取込後は元ファイルが削除されるべき");
    assert!(moved_dest.exists());

    // 2. 同名競合 + スキップ(既定): キャンセルして既存内容が維持されること
    app.update_in(&mut vcx, |a, window, cx| {
        a.trigger_external_drop(vec![conflict_src.clone()], window, cx);
    });
    vcx.run_until_parked();
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_drop_modal_open()));
    assert!(vcx.debug_bounds("drop-opt-overwrite").is_some());
    assert!(vcx.debug_bounds("drop-opt-skip").is_some());
    // 全件スキップ時は確定クリックしてもモーダルが閉じず上書きされないこと
    click_selector(&mut vcx, "drop-copy-btn");
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_drop_modal_open()));
    assert_eq!(fs::read(&existing).unwrap(), existing_bytes);
    click_selector(&mut vcx, "drop-cancel-btn");
    assert!(!app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_drop_modal_open()));

    // 3. 同名競合 + 上書き: ラジオ切替 -> コピー確定で既存ファイルが上書きされること
    app.update_in(&mut vcx, |a, window, cx| {
        a.trigger_external_drop(vec![conflict_src.clone()], window, cx);
    });
    vcx.run_until_parked();
    click_selector(&mut vcx, "drop-opt-overwrite");
    click_selector(&mut vcx, "drop-copy-btn");
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_drop_modal_open() && !s.is_scanning() && s.total_book_count() == 2
        })
    }));
    assert_eq!(
        fs::read(&existing).unwrap(),
        conflict_src_bytes,
        "上書きコピー後は既存ファイルの内容が更新されるべき"
    );
    assert!(conflict_src.exists(), "コピー取込なので元ファイルは残るべき");
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn shelf_batch_rename_modal_modes_and_fs_update(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let book1 = env.write_zip_book("[作者A] 作品1.zip", 1, 0);
    let book2 = env.write_zip_book("[作者A] 作品2.zip", 1, 1);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.total_book_count() == 2
        })
    }));

    // Ctrl+A -> F2 で一括リネームモーダルを開く
    vcx.simulate_keystrokes("ctrl-a");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("f2");
    vcx.run_until_parked();
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_batch_rename_modal_open()));

    // Affix（先頭・末尾追加）タブへ切替 -> プレフィックスを付けて確定
    click_selector(&mut vcx, "batch-rename-tab-1");
    let prefix_input = app
        .read_with(&vcx, |a, cx| {
            a.shelf_entity().read(cx).batch_rename_prefix_input_entity().cloned()
        })
        .expect("prefix input exists");
    prefix_input.update(&mut vcx, |i, cx| i.set_text("【済】", cx));
    vcx.run_until_parked();
    click_selector(&mut vcx, "batch-rename-ok-btn");

    let renamed1 = env.manga_dir.join("【済】[作者A] 作品1.zip");
    let renamed2 = env.manga_dir.join("【済】[作者A] 作品2.zip");
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_batch_rename_modal_open()
                && s.total_book_count() == 2
                && s.book_paths_in_order() == vec![renamed1.clone(), renamed2.clone()]
        })
    }));
    assert!(!book1.exists() && !book2.exists());
    assert!(renamed1.exists() && renamed2.exists());

    // もう一度 Ctrl+A -> F2 -> Replace タブでプレフィックスを除去して確定
    vcx.simulate_keystrokes("ctrl-a");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("f2");
    vcx.run_until_parked();
    click_selector(&mut vcx, "batch-rename-tab-0");
    let find_input = app
        .read_with(&vcx, |a, cx| {
            a.shelf_entity().read(cx).batch_rename_find_input_entity().cloned()
        })
        .expect("find input exists");
    find_input.update(&mut vcx, |i, cx| i.set_text("【済】", cx));
    vcx.run_until_parked();
    click_selector(&mut vcx, "batch-rename-ok-btn");

    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_batch_rename_modal_open()
                && s.total_book_count() == 2
                && s.book_paths_in_order() == vec![book1.clone(), book2.clone()]
        })
    }));
    assert!(book1.exists() && book2.exists());
    assert!(!renamed1.exists() && !renamed2.exists());
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn shelf_delete_confirm_single_and_batch_via_ui_clicks(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let book1 = env.write_zip_book("[作者A] 削除1.zip", 1, 0);
    let book2 = env.write_zip_book("[作者B] 削除2.zip", 1, 1);
    let book3 = env.write_zip_book("[作者C] 削除3.zip", 1, 2);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.total_book_count() == 3
        })
    }));

    // 1. 単体削除: Delete -> キャンセルで保持 -> Delete -> 確定で削除
    vcx.simulate_keystrokes("delete");
    vcx.run_until_parked();
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_delete_modal_open()));
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).delete_modal_book_count()),
        1
    );
    click_selector(&mut vcx, "confirm-cancel-btn");
    assert!(!app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_delete_modal_open()));
    assert!(book1.exists());

    vcx.simulate_keystrokes("delete");
    vcx.run_until_parked();
    click_selector(&mut vcx, "confirm-ok-btn");
    assert!(!app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_delete_modal_open()));
    assert!(!book1.exists(), "単体削除確定後はファイルが削除されるべき");
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).total_book_count()),
        2
    );

    // 2. 一括削除: Ctrl+A -> Delete -> 確定で残り 2 冊すべて削除
    vcx.simulate_keystrokes("ctrl-a");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("delete");
    vcx.run_until_parked();
    assert!(app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_delete_modal_open()));
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).delete_modal_book_count()),
        2
    );
    click_selector(&mut vcx, "confirm-ok-btn");
    assert!(!app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).is_delete_modal_open()));
    assert!(!book2.exists() && !book3.exists());
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).total_book_count()),
        0
    );
    assert!(vcx.simulate_close());
}
