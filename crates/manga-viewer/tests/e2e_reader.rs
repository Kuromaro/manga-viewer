mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, px, size, Context, IntoElement, ParentElement, Render, Styled, TestAppContext,
    VisualTestContext, Window,
};
use manga_core::ViewMode;
use manga_viewer::i18n::{Locale, LocaleGuard};
use manga_viewer::platform::hooks::PlatformHooks;
use manga_viewer::reader::hud::{render_top_bar, TopBarProps};
use manga_viewer::ui::theme::ThemeTokens;

use common::{click_selector, double_click_selector, hover_point, open_app_window, wait_until, TestLibraryEnv};

#[gpui::test]
async fn reader_open_navigate_switch_adjacent_and_return_to_shelf(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let book1 = env.write_zip_book("[作者A] 01.zip", 4, 0);
    let book2 = env.write_zip_book("[作者A] 02.zip", 3, 1);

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

    // Enter で選択中（01.zip）を開く
    vcx.simulate_keystrokes("enter");
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            a.is_reader_active()
                && a.current_book_path() == Some(&book1)
                && !a.reader_entity().read(cx).is_opening_book()
                && a.reader_entity().read(cx).total_pages() == 4
        })
    }));

    // 表示モード切替（Spread -> Single）
    let initial_mode = app.read_with(&vcx, |a, cx| a.reader_entity().read(cx).view_mode());
    vcx.simulate_keystrokes("v");
    vcx.run_until_parked();
    let toggled_mode = app.read_with(&vcx, |a, cx| a.reader_entity().read(cx).view_mode());
    assert_ne!(initial_mode, toggled_mode);
    assert_eq!(toggled_mode, ViewMode::Single);

    // ページ送り（Left -> 次ページ、Right -> 前ページ）
    vcx.simulate_keystrokes("left");
    vcx.run_until_parked();
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.reader_entity().read(cx).current_spread_idx()),
        1
    );
    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.reader_entity().read(cx).current_spread_idx()),
        0
    );

    // 先頭書籍で前の本を押しても落ちずトースト表示されること
    vcx.simulate_keystrokes("pageup");
    vcx.run_until_parked();
    assert_eq!(
        app.read_with(&vcx, |a, _| a.current_book_path().cloned()),
        Some(book1)
    );
    assert!(app.read_with(&vcx, |a, _| a.last_toast_message().is_some()));

    // 次の本（02.zip）へ切替
    vcx.simulate_keystrokes("pagedown");
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            a.current_book_path() == Some(&book2)
                && !a.reader_entity().read(cx).is_opening_book()
                && a.reader_entity().read(cx).total_pages() == 3
        })
    }));

    // Escape で本棚へ復帰
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!app.read_with(&vcx, |a, _| a.is_reader_active()));
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).selected_book_path()),
        Some(book2)
    );

    // ウィンドウ終了時に window_state が保存されること
    assert!(vcx.simulate_close());
    assert!(
        env.config_manager.lock().config().window_state.is_some(),
        "close 時に window_state が保存されるべき"
    );
}

#[gpui::test]
async fn reader_opens_via_card_double_click_and_returns_via_hud_back_button(
    cx: &mut TestAppContext,
) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let book1 = env.write_zip_book("[作者A] カード遷移1.zip", 3, 0);
    let _book2 = env.write_zip_book("[作者B] カード遷移2.zip", 2, 1);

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

    // 実カードダブルクリックでリーダーへ遷移
    double_click_selector(&mut vcx, "book-card-0");
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            a.is_reader_active()
                && a.current_book_path() == Some(&book1)
                && !a.reader_entity().read(cx).is_opening_book()
        })
    }));

    // 画面上端ホバーで上部 HUD を表示させ、戻るボタンを実クリック
    hover_point(&mut vcx, 640.0, 8.0);
    assert!(app.read_with(&vcx, |a, cx| a.reader_entity().read(cx).is_top_hud_visible()));
    click_selector(&mut vcx, "hud-back-btn");

    assert!(!app.read_with(&vcx, |a, _| a.is_reader_active()));
    assert_eq!(
        app.read_with(&vcx, |a, cx| a.shelf_entity().read(cx).selected_book_path()),
        Some(book1)
    );
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn reader_external_drop_switches_book_and_folder(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let other_env = TestLibraryEnv::new();
    let book1 = env.write_zip_book("[作者A] 1冊目.zip", 2, 0);
    let dropped_book = other_env.write_zip_book("[外部] ドロップ本.zip", 3, 1);

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(book1.clone()),
    );
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            a.is_reader_active()
                && a.current_book_path() == Some(&book1)
                && !a.reader_entity().read(cx).is_opening_book()
        })
    }));

    // 1. リーダー中に別書籍をドロップ -> そのまま対象書籍に切り替わること
    app.update_in(&mut vcx, |a, window, cx| {
        a.trigger_external_drop(vec![dropped_book.clone()], window, cx);
    });
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            a.is_reader_active()
                && a.current_book_path() == Some(&dropped_book)
                && !a.reader_entity().read(cx).is_opening_book()
                && a.reader_entity().read(cx).total_pages() == 3
        })
    }));

    // 2. リーダー中にフォルダをドロップ -> 本棚へ復帰してそのフォルダが読まれること
    app.update_in(&mut vcx, |a, window, cx| {
        a.trigger_external_drop(vec![other_env.manga_dir.clone()], window, cx);
    });
    assert!(wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, cx| {
            let s = a.shelf_entity().read(cx);
            !a.is_reader_active()
                && !s.is_scanning()
                && s.current_folder() == Some(&other_env.manga_dir)
                && s.total_book_count() == 1
        })
    }));
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn reader_corrupt_archive_returns_to_shelf_with_error_toast(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let env = TestLibraryEnv::new();
    let corrupt = env.write_corrupt_zip("[壊れた本] broken.zip");

    let (app, mut vcx) = open_app_window(
        cx,
        &env,
        PlatformHooks::headless_test(),
        Some(corrupt),
    );

    let recovered = wait_until(&mut vcx, Duration::from_secs(5), |cx| {
        app.read_with(cx, |a, _| !a.is_reader_active() && a.last_toast_message().is_some())
    });
    assert!(recovered, "破損アーカイブ時はエラートーストを出して本棚へ安全復帰するべき");
    assert!(vcx.simulate_close());
}

#[gpui::test]
async fn fullscreen_close_button_invokes_close_hook(cx: &mut TestAppContext) {
    let _locale = LocaleGuard::set(Locale::Ja);
    let close_calls = Arc::new(AtomicUsize::new(0));
    let close_calls_cb = Arc::clone(&close_calls);

    struct TopBarHost {
        close_cb: Arc<dyn Fn() + Send + Sync>,
    }
    impl Render for TopBarHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let theme = ThemeTokens::resolve_with_material_support(
                manga_core::ThemeMode::Dark,
                manga_core::WindowMaterial::Solid,
                false,
            );
            div().size_full().child(render_top_bar(
                TopBarProps {
                    book_title: "Test Book".into(),
                    back_key_hint: Some("Esc".to_string()),
                    fullscreen_key: Some("F11".to_string()),
                    is_fullscreen: true,
                    is_maximized: false,
                    close_own_window: Arc::clone(&self.close_cb),
                },
                theme,
                |_, _| {},
                |_, _| {},
            ))
        }
    }

    let window = cx.open_window(size(px(1024.), px(200.)), move |_, _| TopBarHost {
        close_cb: Arc::new(move || {
            close_calls_cb.fetch_add(1, Ordering::SeqCst);
        }),
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    click_selector(&mut vcx, "win-ctrl-close-fullscreen");
    assert_eq!(close_calls.load(Ordering::SeqCst), 1);
}
