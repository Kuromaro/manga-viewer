mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use gpui::{
    div, px, size, AppContext, Context, Entity, Focusable, IntoElement, ParentElement, Render,
    Styled, TestAppContext, VisualTestContext, Window,
};
use manga_viewer::ui::modal::{render_confirm_dialog, ConfirmButton, ConfirmKeyResult, ConfirmModalState};
use manga_viewer::ui::text_input::TextInput;
use manga_viewer::ui::theme::ThemeTokens;

use common::click_selector;

struct TextInputHost {
    input: Entity<TextInput>,
}

impl Render for TextInputHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.input.clone())
    }
}

#[gpui::test]
async fn text_input_supports_typing_clipboard_and_undo_redo(cx: &mut TestAppContext) {
    let window = cx.open_window(size(px(640.), px(200.)), |window, cx| {
        let input = cx.new(|cx| TextInput::new(cx, "placeholder"));
        let fh = input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        TextInputHost { input }
    });
    let host = window.root(cx).unwrap();
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    let input = host.read_with(&vcx, |h, _| h.input.clone());

    vcx.simulate_input("hello");
    vcx.run_until_parked();
    assert_eq!(input.read_with(&vcx, |i, _| i.text().to_string()), "hello");

    input.update(&mut vcx, |i, cx| {
        i.select_all(cx);
        assert!(i.has_selection());
        i.copy_selection(cx);
        i.cut_selection(cx);
    });
    vcx.run_until_parked();
    assert_eq!(input.read_with(&vcx, |i, _| i.text().to_string()), "");

    input.update_in(&mut vcx, |i, window, cx| {
        i.paste_clipboard(window, cx);
    });
    vcx.run_until_parked();
    assert_eq!(input.read_with(&vcx, |i, _| i.text().to_string()), "hello");

    input.update(&mut vcx, |i, cx| {
        assert!(i.undo(cx));
    });
    assert_eq!(input.read_with(&vcx, |i, _| i.text().to_string()), "");
    input.update(&mut vcx, |i, cx| {
        assert!(i.redo(cx));
    });
    assert_eq!(input.read_with(&vcx, |i, _| i.text().to_string()), "hello");
}

#[gpui::test]
fn confirm_modal_keyboard_navigation_and_actions(_cx: &mut TestAppContext) {
    let confirmed = Arc::new(AtomicBool::new(false));
    let confirmed_cb = Arc::clone(&confirmed);
    let mut state = ConfirmModalState {
        title: "Confirm".into(),
        message: "Proceed?".into(),
        confirm_label: "OK".into(),
        cancel_label: "Cancel".into(),
        is_danger: true,
        focused_button: ConfirmModalState::default_focus(true),
        on_confirm: Arc::new(move |_, _| {
            confirmed_cb.store(true, Ordering::SeqCst);
        }),
    };

    assert_eq!(state.focused_button, ConfirmButton::Cancel);
    assert_eq!(state.handle_key("tab", false), ConfirmKeyResult::FocusChanged);
    assert_eq!(state.focused_button, ConfirmButton::Confirm);
    assert_eq!(state.handle_key("enter", false), ConfirmKeyResult::Confirm);
    assert!(!confirmed.load(Ordering::SeqCst), "handle_key 自体は on_confirm を呼ばないこと");
    assert_eq!(state.handle_key("escape", false), ConfirmKeyResult::Cancel);
    assert_eq!(state.handle_key("tab", true), ConfirmKeyResult::Ignored);
}

#[gpui::test]
async fn confirm_modal_rendered_click_cancel_and_confirm(cx: &mut TestAppContext) {
    let confirm_count = Arc::new(AtomicUsize::new(0));
    let cancel_count = Arc::new(AtomicUsize::new(0));
    let c_ok = Arc::clone(&confirm_count);
    let c_cancel = Arc::clone(&cancel_count);

    struct ModalHost {
        state: ConfirmModalState,
        cancel_count: Arc<AtomicUsize>,
    }

    impl Render for ModalHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let theme = ThemeTokens::resolve_with_material_support(
                manga_core::ThemeMode::Dark,
                manga_core::WindowMaterial::Solid,
                false,
            );
            let cancel_counter = Arc::clone(&self.cancel_count);
            div().size_full().child(render_confirm_dialog(
                &self.state,
                theme,
                move |_, _| {
                    cancel_counter.fetch_add(1, Ordering::SeqCst);
                },
            ))
        }
    }

    let state = ConfirmModalState {
        title: "Delete?".into(),
        message: "Proceed with action?".into(),
        confirm_label: "OK".into(),
        cancel_label: "Cancel".into(),
        is_danger: true,
        focused_button: ConfirmModalState::default_focus(true),
        on_confirm: Arc::new(move |_, _| {
            c_ok.fetch_add(1, Ordering::SeqCst);
        }),
    };

    let window = cx.open_window(size(px(800.), px(600.)), move |_, _| ModalHost {
        state,
        cancel_count: c_cancel,
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    click_selector(&mut vcx, "confirm-cancel-btn");
    assert_eq!(cancel_count.load(Ordering::SeqCst), 1);
    assert_eq!(confirm_count.load(Ordering::SeqCst), 0);

    click_selector(&mut vcx, "confirm-ok-btn");
    assert_eq!(cancel_count.load(Ordering::SeqCst), 1);
    assert_eq!(confirm_count.load(Ordering::SeqCst), 1);
}
