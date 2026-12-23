use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::ui::components::{ui_button, ButtonVariant};
use crate::ui::icon::{icon, spinning_icon, IconName};
use crate::ui::theme::ThemeTokens;

pub type WindowActionCallback = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// 確認ダイアログのフォーカス対象ボタン
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmButton {
    Cancel,
    Confirm,
}

/// 確認ダイアログのキー入力結果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmKeyResult {
    Cancel,
    Confirm,
    FocusChanged,
    Ignored,
}

/// 確認ダイアログの定義
#[derive(Clone)]
pub struct ConfirmModalState {
    pub title: SharedString,
    pub message: SharedString,
    pub confirm_label: SharedString,
    pub cancel_label: SharedString,
    pub is_danger: bool,
    pub focused_button: ConfirmButton,
    pub on_confirm: WindowActionCallback,
}

impl ConfirmModalState {
    /// `is_danger` に応じた初期フォーカスボタンを返す
    /// - 危険操作（削除など）: 安全のため `Cancel`
    /// - 非危険操作: `Confirm`
    pub fn default_focus(is_danger: bool) -> ConfirmButton {
        if is_danger {
            ConfirmButton::Cancel
        } else {
            ConfirmButton::Confirm
        }
    }

    pub fn toggle_focus(&mut self) {
        self.focused_button = match self.focused_button {
            ConfirmButton::Cancel => ConfirmButton::Confirm,
            ConfirmButton::Confirm => ConfirmButton::Cancel,
        };
    }

    pub fn handle_key(&mut self, key: &str, has_cmd_mod: bool) -> ConfirmKeyResult {
        if has_cmd_mod {
            return ConfirmKeyResult::Ignored;
        }
        match key {
            "escape" => ConfirmKeyResult::Cancel,
            "left" | "right" | "tab" => {
                self.toggle_focus();
                ConfirmKeyResult::FocusChanged
            }
            "enter" | "space" => match self.focused_button {
                ConfirmButton::Cancel => ConfirmKeyResult::Cancel,
                ConfirmButton::Confirm => ConfirmKeyResult::Confirm,
            },
            _ => ConfirmKeyResult::Ignored,
        }
    }
}

/// キーボードフォーカス時のリングをボタン等の外枠に表示する（非フォーカス時もサイズを固定）
pub fn focus_ring_wrap(focused: bool, theme: ThemeTokens, child: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_shrink_0()
        .rounded(px(8.))
        .p(px(2.))
        .border_2()
        .border_color(if focused {
            Hsla::from(theme.accent)
        } else {
            hsla(0., 0., 0., 0.)
        })
        .child(child)
        .into_any_element()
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
        .on_mouse_down(MouseButton::Middle, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Navigate(gpui::NavigationDirection::Back), |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Navigate(gpui::NavigationDirection::Forward), |_, _, cx| {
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
    modal_shell_with_card_mouse_down(props, on_close, |_, _| {}, body, footer)
}

/// モーダルカード内の余白など（子要素で `stop_propagation()` されない領域）が
/// クリックされたときにコールバックを受け取れる [`modal_shell`] 拡張版。
pub fn modal_shell_with_card_mouse_down(
    props: ModalShellProps,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
    on_card_mouse_down: impl Fn(&mut Window, &mut App) + Clone + 'static,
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
    let card_md_left = on_card_mouse_down.clone();
    let card_md_right = on_card_mouse_down;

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
        .on_mouse_down(MouseButton::Left, move |_, w, cx| card_md_left(w, cx))
        .on_mouse_down(MouseButton::Right, move |_, w, cx| card_md_right(w, cx))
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
        .gap(px(6.))
        .child(focus_ring_wrap(
            state.focused_button == ConfirmButton::Cancel,
            theme,
            ui_button(
                "confirm-cancel-btn",
                state.cancel_label.clone(),
                None,
                ButtonVariant::Secondary,
                false,
                theme,
                move |_, window, cx| (cancel_cb_btn)(window, cx),
            ),
        ))
        .child(focus_ring_wrap(
            state.focused_button == ConfirmButton::Confirm,
            theme,
            ui_button(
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
            ),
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{ConfirmButton, ConfirmKeyResult, ConfirmModalState};

    fn make_state(is_danger: bool) -> ConfirmModalState {
        ConfirmModalState {
            title: "t".into(),
            message: "m".into(),
            confirm_label: "OK".into(),
            cancel_label: "Cancel".into(),
            is_danger,
            focused_button: ConfirmModalState::default_focus(is_danger),
            on_confirm: Arc::new(|_, _| {}),
        }
    }

    #[test]
    fn default_focus_depends_on_is_danger() {
        assert_eq!(
            ConfirmModalState::default_focus(true),
            ConfirmButton::Cancel
        );
        assert_eq!(
            ConfirmModalState::default_focus(false),
            ConfirmButton::Confirm
        );
    }

    #[test]
    fn confirm_handle_key_toggles_and_executes() {
        let mut s = make_state(true);
        assert_eq!(s.focused_button, ConfirmButton::Cancel);
        assert_eq!(s.handle_key("enter", false), ConfirmKeyResult::Cancel);
        assert_eq!(s.handle_key("space", false), ConfirmKeyResult::Cancel);
        assert_eq!(s.handle_key("up", false), ConfirmKeyResult::Ignored);
        assert_eq!(s.handle_key("enter", true), ConfirmKeyResult::Ignored);
        assert_eq!(s.handle_key("right", true), ConfirmKeyResult::Ignored);

        assert_eq!(s.handle_key("right", false), ConfirmKeyResult::FocusChanged);
        assert_eq!(s.focused_button, ConfirmButton::Confirm);
        assert_eq!(s.handle_key("enter", false), ConfirmKeyResult::Confirm);
        assert_eq!(s.handle_key("space", false), ConfirmKeyResult::Confirm);

        assert_eq!(s.handle_key("left", false), ConfirmKeyResult::FocusChanged);
        assert_eq!(s.focused_button, ConfirmButton::Cancel);

        assert_eq!(s.handle_key("tab", false), ConfirmKeyResult::FocusChanged);
        assert_eq!(s.focused_button, ConfirmButton::Confirm);
        assert_eq!(s.handle_key("escape", false), ConfirmKeyResult::Cancel);
    }

    #[test]
    fn non_danger_confirm_starts_on_confirm_button() {
        let mut s = make_state(false);
        assert_eq!(s.focused_button, ConfirmButton::Confirm);
        assert_eq!(s.handle_key("enter", false), ConfirmKeyResult::Confirm);
        assert_eq!(s.handle_key("tab", false), ConfirmKeyResult::FocusChanged);
        assert_eq!(s.focused_button, ConfirmButton::Cancel);
    }
}
