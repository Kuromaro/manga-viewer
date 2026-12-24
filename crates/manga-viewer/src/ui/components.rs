use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

/// 共通ボタンの視覚バリエーション
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Danger,
    Ghost,
    Icon,
    ToggleActive,
}

/// 共通 UI ボタンを構築する
pub fn ui_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    leading_icon: Option<IconName>,
    variant: ButtonVariant,
    disabled: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let has_label = !label.is_empty();

    let (bg, bg_hover, border_col, border_hover_col, fg) = match variant {
        ButtonVariant::Primary => (
            Hsla::from(theme.accent),
            Hsla::from(theme.accent_hover),
            Hsla::from(theme.accent),
            Hsla::from(theme.accent_hover),
            Hsla::from(theme.accent_text),
        ),
        ButtonVariant::Secondary => (
            Hsla::from(theme.bg_tertiary),
            Hsla::from(theme.surface_hover),
            Hsla::from(theme.border),
            Hsla::from(theme.border_hover),
            Hsla::from(theme.text),
        ),
        ButtonVariant::Danger => (
            Hsla::from(theme.danger),
            Hsla::from(theme.danger_hover),
            Hsla::from(theme.danger),
            Hsla::from(theme.danger_hover),
            Hsla::from(theme.accent_text),
        ),
        ButtonVariant::Ghost => (
            hsla(0., 0., 0., 0.),
            Hsla::from(theme.surface_hover),
            hsla(0., 0., 0., 0.),
            Hsla::from(theme.border),
            Hsla::from(theme.text_secondary),
        ),
        ButtonVariant::Icon => (
            Hsla::from(theme.bg_tertiary),
            Hsla::from(theme.surface_hover),
            Hsla::from(theme.border),
            Hsla::from(theme.border_hover),
            Hsla::from(theme.text),
        ),
        ButtonVariant::ToggleActive => (
            theme.accent_subtle,
            theme.accent_subtle,
            Hsla::from(theme.accent),
            Hsla::from(theme.accent_hover),
            Hsla::from(theme.accent),
        ),
    };

    let (pad_x, pad_y) = match variant {
        ButtonVariant::Icon => (px(9.), px(7.)),
        _ => (px(12.), px(6.)),
    };

    let id: ElementId = id.into();
    let selector_id = id.clone();

    div()
        .id(id)
        .debug_selector(move || match &selector_id {
            ElementId::Name(name) => name.to_string(),
            other => format!("{other:?}"),
        })
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .px(pad_x)
        .py(pad_y)
        .rounded(px(6.))
        .bg(bg)
        .border_1()
        .border_color(border_col)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |el| el.opacity(0.45))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(bg_hover).border_color(border_hover_col))
                .on_click(move |ev, window, cx| on_click(ev, window, cx))
        })
        .when_some(leading_icon, |el, ic| el.child(icon(ic, px(14.), fg)))
        .when(has_label, |el| el.child(label))
        .into_any_element()
}

/// キー入力設定・一覧向けの立体キートップ風バッジ（`app.css` `.kbd-badge` 準拠）
#[allow(dead_code)]
pub fn kbd_badge(label: impl Into<SharedString>, listening: bool, theme: ThemeTokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(6.))
        .bg(if listening {
            theme.accent_subtle
        } else {
            Hsla::from(theme.bg_tertiary)
        })
        .border_1()
        .border_b_2()
        .border_color(if listening {
            Hsla::from(theme.accent)
        } else {
            Hsla::from(theme.border)
        })
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if listening {
            theme.accent
        } else {
            theme.text
        })
        .child(label.into())
        .into_any_element()
}

/// 検索欄・コンテキストメニュー内の小型ショートカット表記
pub fn kbd_hint(label: impl Into<SharedString>, theme: ThemeTokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(theme.surface_hover)
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.text_muted)
        .child(label.into())
        .into_any_element()
}

/// ホバー時に表示するシンプルなテキストツールチップビュー
struct SimpleTooltip {
    text: SharedString,
    max_width: Option<Pixels>,
    theme: ThemeTokens,
}

impl Render for SimpleTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(self.theme.surface_elevated)
            .border_1()
            .border_color(self.theme.border)
            .shadow_md()
            .text_xs()
            .text_color(self.theme.text)
            .when_some(self.max_width, |el, max_w| {
                el.max_w(max_w).whitespace_normal().line_height(px(17.))
            })
            .child(self.text.clone())
    }
}

/// GPUI `.tooltip(...)` に渡す共通ツールチップビューを生成する
pub fn tooltip_view(
    text: impl Into<SharedString>,
    theme: ThemeTokens,
    cx: &mut App,
) -> AnyView {
    let text = text.into();
    cx.new(|_| SimpleTooltip {
        text,
        max_width: None,
        theme,
    })
    .into()
}

/// 長文を最大幅で折り返して表示するツールチップビューを生成する
pub fn wrapped_tooltip_view(
    text: impl Into<SharedString>,
    max_width_px: f32,
    theme: ThemeTokens,
    cx: &mut App,
) -> AnyView {
    let text = text.into();
    cx.new(|_| SimpleTooltip {
        text,
        max_width: Some(px(max_width_px)),
        theme,
    })
    .into()
}

/// ピル型トグルスイッチ（`38x22px`、`app.css` `.switch-slider` 準拠）
#[allow(dead_code)]
pub fn toggle_switch(
    id: impl Into<ElementId>,
    checked: bool,
    theme: ThemeTokens,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let selector_id = id.clone();

    div()
        .id(id)
        .debug_selector(move || match &selector_id {
            ElementId::Name(name) => name.to_string(),
            other => format!("{other:?}"),
        })
        .w(px(38.))
        .h(px(22.))
        .flex_shrink_0()
        .p(px(2.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_between()
        .bg(if checked {
            theme.accent
        } else {
            theme.bg_tertiary
        })
        .border_1()
        .border_color(if checked {
            theme.accent
        } else {
            theme.border
        })
        .cursor_pointer()
        .on_click(move |_, w, cx| on_toggle(w, cx))
        .when(checked, |el| el.child(div().flex_1()))
        .child(
            div()
                .w(px(16.))
                .h(px(16.))
                .rounded_full()
                .shadow_sm()
                .bg(if checked {
                    theme.accent_text
                } else {
                    theme.text_secondary
                }),
        )
        .when(!checked, |el| el.child(div().flex_1()))
        .into_any_element()
}

/// ヘッダー等の冊数ピル型バッジ
pub fn count_pill_badge(
    label: impl Into<SharedString>,
    theme: ThemeTokens,
) -> AnyElement {
    div()
        .px(px(10.))
        .py(px(4.))
        .rounded_full()
        .bg(theme.badge_bg)
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.badge_text)
        .child(label.into())
        .into_any_element()
}

/// 整数に3桁カンマ区切りを付与する
pub fn format_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    let len = s.len();
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::format_thousands;

    #[test]
    fn formats_thousands_with_commas() {
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1000), "1,000");
        assert_eq!(format_thousands(24501), "24,501");
    }
}
