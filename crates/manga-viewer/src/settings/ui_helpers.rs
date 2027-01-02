use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::ui::components::toggle_switch;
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

pub(super) fn selected_check_badge(
    offset_px: f32,
    debug_selector: String,
    theme: ThemeTokens,
) -> AnyElement {
    div()
        .debug_selector(move || debug_selector.clone())
        .absolute()
        .top(px(offset_px))
        .right(px(offset_px))
        .w(px(18.))
        .h(px(18.))
        .rounded_full()
        .bg(theme.accent)
        .flex()
        .items_center()
        .justify_center()
        .child(icon(IconName::Check, px(11.), theme.accent_text))
        .into_any_element()
}

pub(super) struct OptionCardProps {
    pub(super) id: (&'static str, usize),
    pub(super) debug_name: Option<String>,
    pub(super) selected: bool,
    pub(super) pad_px: f32,
    pub(super) badge_offset_px: f32,
    pub(super) theme: ThemeTokens,
}

pub(super) fn selectable_option_card(
    props: OptionCardProps,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    build_content: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> AnyElement {
    let OptionCardProps {
        id,
        debug_name,
        selected,
        pad_px,
        badge_offset_px,
        theme,
    } = props;
    let badge_selector = debug_name
        .as_deref()
        .map(|name| format!("{name}-check-badge"))
        .unwrap_or_else(|| "option-card-check-badge".to_string());
    let card = div()
        .id(id)
        .when_some(debug_name, |el, name| el.debug_selector(move || name.clone()))
        .relative()
        .flex_1()
        .min_w_0()
        .p(px(pad_px))
        .rounded(px(10.))
        .bg(theme.surface)
        .border_2()
        .border_color(if selected {
            theme.accent
        } else {
            theme.border
        })
        .cursor_pointer()
        .hover(move |st| {
            st.bg(theme.surface_hover).border_color(if selected {
                theme.accent_hover
            } else {
                theme.border_hover
            })
        })
        .on_click(move |_, w, cx| on_click(w, cx));
    // チェックバッジをコンテンツより後に追加し、絶対配置で最前面に描画する
    build_content(card)
        .when(selected, |el| {
            el.child(selected_check_badge(
                badge_offset_px,
                badge_selector,
                theme,
            ))
        })
        .into_any_element()
}

pub(super) fn settings_toggle_row(
    toggle_id: &'static str,
    title: &str,
    desc: &str,
    checked: bool,
    theme: ThemeTokens,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child(desc.to_string()),
                ),
        )
        .child(toggle_switch(toggle_id, checked, theme, on_toggle))
        .into_any_element()
}

pub(super) struct LicenseCardProps<'a> {
    pub(super) name: &'a str,
    pub(super) version: Option<&'a str>,
    pub(super) badge_label: &'a str,
    pub(super) description: &'a str,
    pub(super) copyright: Option<&'a str>,
    pub(super) spdx: &'a str,
}

pub(super) fn license_entry_card(props: LicenseCardProps<'_>, theme: ThemeTokens) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .px(px(12.))
        .py(px(9.))
        .rounded(px(8.))
        .bg(theme.bg_tertiary)
        .border_1()
        .border_color(theme.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .child(props.name.to_string()),
                        )
                        .when_some(props.version, |el, ver| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(format!("v{ver}")),
                            )
                        })
                        .child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(theme.accent_subtle)
                                .text_xs()
                                .text_color(theme.accent)
                                .child(props.badge_label.to_string()),
                        ),
                )
                .child(if props.copyright.is_some() {
                    div()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child(props.description.to_string())
                } else {
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child(props.description.to_string())
                })
                .when_some(props.copyright, |el, copy| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(copy.to_string()),
                    )
                }),
        )
        .child(license_spdx_badge(props.spdx, theme))
        .into_any_element()
}
