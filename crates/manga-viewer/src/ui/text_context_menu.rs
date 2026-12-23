use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::i18n;
use crate::ui::icon::{icon, IconName};
use crate::ui::text_input::TextInput;
use crate::ui::theme::ThemeTokens;

pub type ClearCallback = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// テキスト入力欄用の右クリックコンテキストメニュー状態（`TextInputContextMenu.svelte` 準拠）
#[derive(Clone)]
pub struct TextInputContextMenuState {
    pub input: Entity<TextInput>,
    pub position: Point<Pixels>,
    pub has_selection: bool,
    pub has_text: bool,
    pub on_clear: Option<ClearCallback>,
}

impl TextInputContextMenuState {
    pub fn for_input(
        input: Entity<TextInput>,
        position: Point<Pixels>,
        on_clear: Option<ClearCallback>,
        cx: &App,
    ) -> Self {
        let ti = input.read(cx);
        Self {
            has_selection: ti.has_selection(),
            has_text: !ti.text().is_empty(),
            input,
            position,
            on_clear,
        }
    }
}

pub fn render_text_input_context_menu(
    state: &TextInputContextMenuState,
    viewport: Size<Pixels>,
    theme: ThemeTokens,
    on_dismiss: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let menu_w = px(200.);
    let menu_h = px(188.);
    let x = state
        .position
        .x
        .min((viewport.width - menu_w - px(10.)).max(px(8.)))
        .max(px(8.));
    let y = state
        .position
        .y
        .min((viewport.height - menu_h - px(10.)).max(px(8.)))
        .max(px(8.));

    let bg_dismiss_l = on_dismiss.clone();
    let bg_dismiss_r = on_dismiss.clone();
    let bg_dismiss_m = on_dismiss.clone();
    let bg_dismiss_s = on_dismiss.clone();
    let d_cut = on_dismiss.clone();
    let d_copy = on_dismiss.clone();
    let d_paste = on_dismiss.clone();
    let d_all = on_dismiss.clone();
    let d_clear = on_dismiss;

    let inp_cut = state.input.clone();
    let inp_copy = state.input.clone();
    let inp_paste = state.input.clone();
    let inp_all = state.input.clone();
    let inp_clear = state.input.clone();
    let on_clear_cb = state.on_clear.clone();

    div()
        .id("text-ctx-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, w, cx| bg_dismiss_l(w, cx))
        .on_mouse_down(MouseButton::Right, move |_, w, cx| bg_dismiss_r(w, cx))
        .on_mouse_down(MouseButton::Middle, move |_, w, cx| bg_dismiss_m(w, cx))
        .on_scroll(move |_, w, cx| bg_dismiss_s(w, cx))
        .child(
            div()
                .absolute()
                .left(x)
                .top(y)
                .w(menu_w)
                .p(px(5.))
                .rounded(px(8.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(ctx_item(
                    "tctx-cut",
                    IconName::Scissors,
                    i18n::t().cut,
                    Some("Ctrl+X"),
                    !state.has_selection,
                    theme,
                    move |w, cx| {
                        inp_cut.update(cx, |ti, cx| ti.cut_selection(cx));
                        d_cut(w, cx);
                    },
                ))
                .child(ctx_item(
                    "tctx-copy",
                    IconName::Copy,
                    i18n::t().copy,
                    Some("Ctrl+C"),
                    !state.has_selection,
                    theme,
                    move |w, cx| {
                        inp_copy.update(cx, |ti, cx| ti.copy_selection(cx));
                        d_copy(w, cx);
                    },
                ))
                .child(ctx_item(
                    "tctx-paste",
                    IconName::File,
                    i18n::t().paste,
                    Some("Ctrl+V"),
                    false,
                    theme,
                    move |w, cx| {
                        inp_paste.update(cx, |ti, cx| ti.paste_clipboard(w, cx));
                        d_paste(w, cx);
                    },
                ))
                .child(div().h(px(1.)).my(px(2.)).bg(theme.border_subtle))
                .child(ctx_item(
                    "tctx-all",
                    IconName::Check,
                    i18n::t().select_all,
                    Some("Ctrl+A"),
                    !state.has_text,
                    theme,
                    move |w, cx| {
                        inp_all.update(cx, |ti, cx| ti.select_all(cx));
                        d_all(w, cx);
                    },
                ))
                .child(ctx_item(
                    "tctx-clear",
                    IconName::X,
                    i18n::t().clear,
                    None,
                    !state.has_text,
                    theme,
                    move |w, cx| {
                        if let Some(cb) = &on_clear_cb {
                            cb(w, cx);
                        } else {
                            inp_clear.update(cx, |ti, cx| ti.clear(cx));
                        }
                        d_clear(w, cx);
                    },
                )),
        )
        .into_any_element()
}

fn ctx_item(
    id: impl Into<ElementId>,
    ic: IconName,
    label: &'static str,
    shortcut: Option<&'static str>,
    disabled: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let fg = if disabled {
        theme.text_muted
    } else {
        theme.text
    };

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .px(px(8.))
        .py(px(6.))
        .rounded(px(5.))
        .when(disabled, |el| el.opacity(0.45))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.surface_hover))
                .on_click(move |_, w, cx| on_click(w, cx))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(ic, px(13.), fg))
                .child(div().text_xs().text_color(fg).child(label)),
        )
        .when_some(shortcut, |el, sc| {
            el.child(div().text_xs().text_color(theme.text_muted).child(sc))
        })
        .into_any_element()
}
