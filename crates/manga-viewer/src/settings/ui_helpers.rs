use gpui::*;

use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

pub(super) fn section_header(title: &str, subtitle: &str, theme: ThemeTokens) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .text_color(theme.text)
                .child(title.to_string()),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_xs()
                .text_color(theme.text_secondary)
                .child(subtitle.to_string()),
        )
        .into_any_element()
}

pub(super) fn settings_group_card(theme: ThemeTokens) -> Div {
    div()
        .w_full()
        .min_w_0()
        .p(px(16.))
        .rounded(px(10.))
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .gap(px(14.))
}

pub(super) fn group_divider(theme: ThemeTokens) -> AnyElement {
    div()
        .h(px(1.))
        .w_full()
        .bg(theme.border_subtle)
        .into_any_element()
}

pub(super) fn about_meta_item(label: &str, value: String, theme: ThemeTokens) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .p(px(10.))
        .rounded(px(8.))
        .bg(theme.bg_tertiary)
        .border_1()
        .border_color(theme.border_subtle)
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .text_xs()
                .text_color(theme.text_muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(value),
        )
        .into_any_element()
}

pub(super) fn license_spdx_badge(spdx: &str, theme: ThemeTokens) -> AnyElement {
    div()
        .flex_shrink_0()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(5.))
        .bg(theme.badge_bg)
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.badge_text)
        .child(spdx.to_string())
        .into_any_element()
}

pub(super) struct ControlBindingCellProps {
    pub(super) cap_id: (&'static str, usize),
    pub(super) clr_id: (&'static str, usize),
    pub(super) badge_icon: IconName,
    pub(super) label: String,
    pub(super) is_listening: bool,
    pub(super) has_val: bool,
    pub(super) width: Pixels,
    pub(super) theme: ThemeTokens,
}

pub(super) fn render_control_binding_cell(
    props: ControlBindingCellProps,
    on_capture: impl Fn(&mut Window, &mut App) + 'static,
    on_clear: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let ControlBindingCellProps {
        cap_id,
        clr_id,
        badge_icon,
        label,
        is_listening,
        has_val,
        width,
        theme,
    } = props;
    div()
        .w(width)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .child(
            div()
                .id(cap_id)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .min_w(px(76.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .bg(if is_listening {
                    theme.accent_subtle
                } else {
                    Hsla::from(theme.bg_tertiary)
                })
                .border_1()
                .border_b_2()
                .border_color(if is_listening {
                    theme.accent
                } else {
                    theme.border
                })
                .hover(|s| {
                    if is_listening {
                        s
                    } else {
                        s.bg(theme.surface_hover).border_color(theme.border_hover)
                    }
                })
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if is_listening {
                    theme.accent
                } else if has_val {
                    theme.text
                } else {
                    theme.text_muted
                })
                .on_click(move |_, w, cx| on_capture(w, cx))
                .child(icon(
                    badge_icon,
                    px(12.),
                    if is_listening {
                        theme.accent
                    } else {
                        theme.text_muted
                    },
                ))
                .child(label),
        )
        .child(if has_val && !is_listening {
            div()
                .id(clr_id)
                .w(px(18.))
                .h(px(18.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme.danger_subtle))
                .on_click(move |_, w, cx| on_clear(w, cx))
                .child(icon(IconName::X, px(10.), theme.text_muted))
                .into_any_element()
        } else {
            div().w(px(18.)).h(px(18.)).into_any_element()
        })
        .into_any_element()
}
