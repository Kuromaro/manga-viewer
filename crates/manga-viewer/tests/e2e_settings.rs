mod common;

use std::time::Duration;

use gpui::TestAppContext;
use manga_viewer::i18n::{self, Locale, LocaleGuard};
use manga_viewer::platform::hooks::PlatformHooks;

use common::{click_selector, open_app_window, wait_until, write_test_zip, TestLibraryEnv};

#[gpui::test]
async fn settings_tabs_theme_language_and_ng_keywords_via_ui_clicks(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    env.write_zip_book("[作者A] 通常本.zip", 1, 0);
    env.write_zip_book("[作者B] 除外ワード本.zip", 1, 1);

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

    // 設定ボタン実クリックで開く
    click_selector(&mut vcx, "btn-settings");
    let modal = app
        .read_with(&vcx, |a, _| a.settings_modal_entity().cloned())
        .expect("SettingsModal が開いていること");

    // 全 5 タブ切替を実クリックで確認
    for tab_idx in 0..5 {
        let sel: &'static str = match tab_idx {
            0 => "settings-tab-0",
            1 => "settings-tab-1",
            2 => "settings-tab-2",
            3 => "settings-tab-3",
            _ => "settings-tab-4",
        };
        click_selector(&mut vcx, sel);
        assert_eq!(modal.read_with(&vcx, |m, _| m.active_tab_index()), tab_idx);
    }

    // 外観タブへ戻ってテーマカード（Light=2 / Dark=1）と言語カード（En=2 / Ja=1）を実クリック
    click_selector(&mut vcx, "settings-tab-0");
    assert!(
        vcx.debug_bounds("toggle-spread-mode").is_none(),
        "グローバル表示モードトグルは削除されていること"
    );
    assert!(
        vcx.debug_bounds("toggle-auto-left").is_some(),
        "見開き開始位置の自動調整トグルは残っていること"
    );
    click_selector(&mut vcx, "theme-card-2");
    assert!(!app.read_with(&vcx, |a, _| a.theme_is_dark()));
    assert!(
        vcx.debug_bounds("theme-card-2-check-badge").is_some(),
        "選択カード（theme-card-2）上にチェックバッジが描画されていること"
    );
    assert!(
        vcx.debug_bounds("theme-card-1-check-badge").is_none(),
        "非選択カード（theme-card-1）上にはチェックバッジが描画されないこと"
    );
    click_selector(&mut vcx, "theme-card-1");
    assert!(app.read_with(&vcx, |a, _| a.theme_is_dark()));

    click_selector(&mut vcx, "language-card-2");
    assert_eq!(i18n::current_locale(), Locale::En);
    click_selector(&mut vcx, "language-card-1");
    assert_eq!(i18n::current_locale(), Locale::Ja);

    // NG キーワードタブへ切替 -> 追加ボタン実クリックでバリデーション＆登録を検証
    click_selector(&mut vcx, "settings-tab-3");
    let ng_input = modal.read_with(&vcx, |m, _| m.ng_input_entity().clone());
    ng_input.update(&mut vcx, |i, cx| i.set_text("/[unclosed/", cx));
    vcx.run_until_parked();
    click_selector(&mut vcx, "btn-submit-ng");
    assert!(
        !modal.read_with(&vcx, |m, _| m.ng_keywords().iter().any(|k| k == "/[unclosed/"))
    );

    ng_input.update(&mut vcx, |i, cx| i.set_text("除外ワード本", cx));
    vcx.run_until_parked();
    click_selector(&mut vcx, "btn-submit-ng");
    assert!(
        modal.read_with(&vcx, |m, _| m.ng_keywords().iter().any(|k| k == "除外ワード本"))
    );
    // NG キーワードは設定へ永続化され、書籍自体は非表示にならずキーワード抽出対象から除外されること
    let persisted_ng = env.config_manager.lock().config().ng_keywords.clone();
    assert!(
        persisted_ng.iter().any(|k| k == "除外ワード本"),
        "NG キーワードが config_manager に反映されるべき: {persisted_ng:?}"
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !s.is_scanning() && s.filtered_book_count() == 2
        })
    }));
    let extracted = manga_core::search::extract_categorized_keywords(
        "[作者B] 除外ワード本.zip",
        &persisted_ng,
    );
    assert!(
        !extracted.iter().any(|k| k.text == "除外ワード本"),
        "登録済み NG キーワードはキーワード抽出から除外されるべき: {extracted:?}"
    );

    // 閉じるボタン実クリックでモーダルが閉じること
    click_selector(&mut vcx, "settings-close-x");
    assert!(!app.read_with(&vcx, |a, _| a.is_settings_open()));
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn settings_clear_cache_confirm_dialog_via_ui_clicks(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    // 表示中フォルダ（env.manga_dir）と別フォルダのキャッシュを用意する。
    // クリア後の reload_current_folder() による自動再生成レースを避け、削除結果そのものを決定論的に検証する。
    let other_dir = env._temp_dir.path().join("other_manga");
    std::fs::create_dir_all(&other_dir).unwrap();
    let book = other_dir.join("[作者A] キャッシュ本.zip");
    write_test_zip(&book, 1, 0);
    manga_core::LibraryManager::generate_thumbnail_cache(&book, &env.cache_dir).unwrap();
    assert!(manga_core::LibraryManager::calculate_cache_size(&env.cache_dir).unwrap() > 0);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| !a.shelf_entity().read(cx).is_scanning())
    }));

    click_selector(&mut vcx, "btn-settings");
    let modal = app
        .read_with(&vcx, |a, _| a.settings_modal_entity().cloned())
        .unwrap();

    // ストレージタブへ移動
    click_selector(&mut vcx, "settings-tab-2");

    // 1. キャッシュクリア -> 確認ダイアログのキャンセルボタン実クリックで保持
    click_selector(&mut vcx, "btn-cache-clear");
    assert!(modal.read_with(&vcx, |m, _| m.is_confirm_dialog_open()));
    click_selector(&mut vcx, "confirm-cancel-btn");
    assert!(!modal.read_with(&vcx, |m, _| m.is_confirm_dialog_open()));
    assert!(manga_core::LibraryManager::calculate_cache_size(&env.cache_dir).unwrap() > 0);

    // 2. キャッシュクリア -> 確認ダイアログの確定ボタン実クリックで 0 になり完了トーストが出ること
    click_selector(&mut vcx, "btn-cache-clear");
    assert!(modal.read_with(&vcx, |m, _| m.is_confirm_dialog_open()));
    click_selector(&mut vcx, "confirm-ok-btn");
    let cleared = wait_until(&mut vcx, Duration::from_secs(5), |_| {
        manga_core::LibraryManager::calculate_cache_size(&env.cache_dir).unwrap_or(1) == 0
    });
    assert!(cleared, "キャッシュクリア確定後はキャッシュサイズが 0 になるべき");
    assert_eq!(
        app.read_with(&vcx, |a, _| a.last_toast_message().map(|s| s.to_string())),
        Some(i18n::t().settings_cache_cleared.to_string())
    );
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn settings_persists_changes_to_disk_and_applies_translations(cx: &mut TestAppContext) {
    use manga_core::{ConfigManager, Language, StoragePaths, ThemeMode};

    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(env.manga_dir.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| !a.shelf_entity().read(cx).is_scanning())
    }));

    click_selector(&mut vcx, "btn-settings");
    let modal = app
        .read_with(&vcx, |a, _| a.settings_modal_entity().cloned())
        .unwrap();

    // 日本語時のラベルを確認後、ライトテーマ＋英語へ切替
    assert_eq!(i18n::t().settings_title, "環境設定");
    assert_eq!(i18n::t().settings_tab_appearance, "外観・表示");
    click_selector(&mut vcx, "theme-card-2");
    click_selector(&mut vcx, "language-card-2");
    assert_eq!(i18n::current_locale(), Locale::En);
    assert_eq!(i18n::t().settings_title, "Settings");
    assert_eq!(i18n::t().settings_tab_appearance, "Appearance");

    // NG キーワードを登録
    click_selector(&mut vcx, "settings-tab-3");
    let ng_input = modal.read_with(&vcx, |m, _| m.ng_input_entity().clone());
    ng_input.update(&mut vcx, |i, cx| i.set_text("persist_ng", cx));
    vcx.run_until_parked();
    click_selector(&mut vcx, "btn-submit-ng");
    assert!(modal.read_with(&vcx, |m, _| m.ng_keywords().iter().any(|k| k == "persist_ng")));

    // settings.toml を別 ConfigManager で再読込してディスク永続化を検証
    let reloaded = ConfigManager::new(StoragePaths::from_custom_base(&env.config_base, true));
    assert_eq!(reloaded.config().theme, ThemeMode::Light);
    assert_eq!(reloaded.config().language, Language::En);
    assert!(
        reloaded.config().ng_keywords.iter().any(|k| k == "persist_ng"),
        "再読込後の設定に NG キーワードが永続化されているべき: {:?}",
        reloaded.config().ng_keywords
    );

    assert!(vcx.simulate_close());
}
