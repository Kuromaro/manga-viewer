use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::ui::components::{ui_button, ButtonVariant};
use crate::ui::icon::{icon, spinning_icon, IconName};
use crate::ui::theme::ThemeTokens;

pub type WindowActionCallback = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// 確認ダイアログの定義
#[derive(Clone)]
pub struct ConfirmModalState {
    pub title: SharedString,
    pub message: SharedString,
    pub confirm_label: SharedString,
    pub cancel_label: SharedString,
    pub is_danger: bool,
    pub on_confirm: WindowActionCallback,
}

/// 共通モーダルオーバーレイ（背景ディム＋中央カード）を描画する
pub fn modal_backdrop(
    id: impl Into<ElementId>,
    theme: ThemeTokens,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    card: AnyElement,
) -> AnyElement {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .occlude()
        .bg(theme.overlay_dim)
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_dismiss(window, cx);
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(card),
        )
        .into_any_element()
}

/// [`modal_shell`] に渡す表示プロパティ
pub struct ModalShellProps {
    pub id: ElementId,
    pub width: Pixels,
    pub title: SharedString,
    pub title_icon: IconName,
    pub spin_icon: bool,
    pub icon_color: Hsla,
    pub close_enabled: bool,
    pub theme: ThemeTokens,
}

/// `BaseModal.svelte` 準拠の統一モーダルシェル（タイトルアイコン＋閉じるボタン＋区切り線＋フッター）
pub fn modal_shell(
    props: ModalShellProps,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
    body: AnyElement,
    footer: Option<AnyElement>,
) -> AnyElement {
    let ModalShellProps {
        id,
        width,
        title,
        title_icon,
        spin_icon,
        icon_color,
        close_enabled,
        theme,
    } = props;
    let close_for_btn = on_close.clone();
    let close_for_bg = on_close;

    let title_icon_el = if spin_icon {
        spinning_icon(title_icon, px(18.), icon_color).into_any_element()
    } else {
        icon(title_icon, px(18.), icon_color).into_any_element()
    };

    let card = div()
        .w(width)
        .max_w(px(680.))
        .rounded(px(12.))
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .flex()
        .flex_col()
        // ヘッダー
        .child(
            div()
                .rounded_t(px(11.))
                .px(px(20.))
                .py(px(14.))
                .border_b_1()
                .border_color(theme.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(title_icon_el)
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text)
                                .child(title),
                        ),
                )
                .when(close_enabled, |el| {
                    el.child(
                        div()
                            .id("modal-close-x")
                            .w(px(28.))
                            .h(px(28.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .on_click(move |_, w, cx| close_for_btn(w, cx))
                            .child(icon(IconName::X, px(16.), theme.text_secondary)),
                    )
                }),
        )
        // ボディ
        .child(
            div()
                .px(px(20.))
                .py(px(16.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(body),
        )
        // フッター
        .when_some(footer, |el, f| {
            el.child(
                div()
                    .rounded_b(px(11.))
                    .px(px(20.))
                    .py(px(12.))
                    .bg(theme.bg_tertiary)
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(f),
            )
        })
        .into_any_element();

    modal_backdrop(
        id,
        theme,
        move |w, cx| {
            if close_enabled {
                close_for_bg(w, cx);
            }
        },
        card,
    )
}

/// 確認モーダルを描画する
pub fn render_confirm_dialog(
    state: &ConfirmModalState,
    theme: ThemeTokens,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let cancel_cb = Arc::new(on_cancel);
    let cancel_cb_btn = Arc::clone(&cancel_cb);
    let cancel_cb_close = Arc::clone(&cancel_cb);
    let confirm_cb = Arc::clone(&state.on_confirm);

    let (header_icon, icon_color) = if state.is_danger {
        (IconName::AlertTriangle, Hsla::from(theme.danger))
    } else {
        (IconName::Info, Hsla::from(theme.accent))
    };

    let body = div()
        .text_sm()
        .line_height(px(20.))
        .text_color(theme.text_secondary)
        .child(state.message.clone())
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(ui_button(
            "confirm-cancel-btn",
            state.cancel_label.clone(),
            None,
            ButtonVariant::Secondary,
            false,
            theme,
            move |_, window, cx| (cancel_cb_btn)(window, cx),
        ))
        .child(ui_button(
            "confirm-ok-btn",
            state.confirm_label.clone(),
            Some(if state.is_danger {
                IconName::Trash
            } else {
                IconName::Check
            }),
            if state.is_danger {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Primary
            },
            false,
            theme,
            move |_, window, cx| {
                (confirm_cb)(window, cx);
            },
        ))
        .into_any_element();

    modal_shell(
        ModalShellProps {
            id: "confirm-modal".into(),
            width: px(440.),
            title: state.title.clone(),
            title_icon: header_icon,
            spin_icon: false,
            icon_color,
            close_enabled: true,
            theme,
        },
        move |w, cx| (cancel_cb_close)(w, cx),
        body,
        Some(footer),
    )
}
