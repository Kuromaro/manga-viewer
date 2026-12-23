use gpui::*;
use manga_core::{KeyBindings, MouseBindings};

use super::super::helpers::{
    clear_key_binding_slot, find_mouse_input_for_action, set_mouse_input_for_action,
    KeyActionField,
};
use super::super::ui_helpers::{
    render_control_binding_cell, section_header, ControlBindingCellProps,
};
use super::super::SettingsModal;
use crate::i18n;
use crate::input_bindings::format_key_display;
use crate::ui::components::{ui_button, ButtonVariant};
use crate::ui::icon::IconName;
use crate::ui::theme::ThemeTokens;

impl SettingsModal {
    pub(in crate::settings) fn render_controls(&self, theme: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_reset = ent.clone();

        let render_binding_rows = |fields: &[KeyActionField], show_mouse: bool, id_base: usize| {
            let rows = fields.iter().enumerate().map(|(row_i, &field)| {
                let keys = field.get(&self.draft.key_bindings);
                let key_slots = [0usize, 1usize].into_iter().map(|slot| {
                    let is_listening = self.capturing_key == Some((field, slot));
                    let value_opt = keys.get(slot);
                    let s = i18n::t();
                    let label = if is_listening {
                        s.controls_waiting_input.to_string()
                    } else {
                        value_opt
                            .map(|k| format_key_display(k))
                            .unwrap_or_else(|| s.controls_unassigned.to_string())
                    };
                    let has_val = value_opt.is_some();
                    let e_cap = ent.clone();
                    let e_clr = ent.clone();
                    let uid = id_base + row_i * 8 + slot * 2;

                    render_control_binding_cell(
                        ControlBindingCellProps {
                            cap_id: ("key-cap", uid),
                            clr_id: ("key-clr", uid),
                            badge_icon: IconName::Keyboard,
                            label,
                            is_listening,
                            has_val,
                            width: px(114.),
                            theme,
                        },
                        move |w, cx| {
                            e_cap.update(cx, |this, cx| {
                                this.capturing_mouse = None;
                                this.capturing_key = Some((field, slot));
                                w.focus(&this.focus_handle, cx);
                                cx.notify();
                            });
                        },
                        move |_, cx| {
                            e_clr.update(cx, |this, cx| {
                                clear_key_binding_slot(&mut this.draft.key_bindings, field, slot);
                                this.commit_draft(cx);
                                if this.capturing_key == Some((field, slot)) {
                                    this.capturing_key = None;
                                }
                                cx.notify();
                            });
                        },
                    )
                });

                let mouse_cell = if show_mouse {
                    if let Some(m_act) = field.mouse_action() {
                        let is_listening = self.capturing_mouse == Some(m_act);
                        let assigned = find_mouse_input_for_action(&self.draft.mouse_bindings, m_act);
                        let s = i18n::t();
                        let label = if is_listening {
                            s.controls_waiting_input.to_string()
                        } else {
                            assigned
                                .map(|k| k.label())
                                .unwrap_or(s.controls_unassigned)
                                .to_string()
                        };
                        let has_val = assigned.is_some();
                        let e_mcap = ent.clone();
                        let e_mclr = ent.clone();
                        let uid = id_base + row_i * 8 + 6;

                        render_control_binding_cell(
                            ControlBindingCellProps {
                                cap_id: ("mouse-cap", uid),
                                clr_id: ("mouse-clr", uid),
                                badge_icon: IconName::Mouse,
                                label,
                                is_listening,
                                has_val,
                                width: px(128.),
                                theme,
                            },
                            move |w, cx| {
                                e_mcap.update(cx, |this, cx| {
                                    this.capturing_key = None;
                                    this.capturing_mouse = Some(m_act);
                                    w.focus(&this.focus_handle, cx);
                                    cx.notify();
                                });
                            },
                            move |_, cx| {
                                e_mclr.update(cx, |this, cx| {
                                    set_mouse_input_for_action(
                                        &mut this.draft.mouse_bindings,
                                        m_act,
                                        None,
                                    );
                                    this.commit_draft(cx);
                                    if this.capturing_mouse == Some(m_act) {
                                        this.capturing_mouse = None;
                                    }
                                    cx.notify();
                                });
                            },
                        )
                    } else {
                        div().w(px(128.)).flex_shrink_0().into_any_element()
                    }
                } else {
                    div().w(px(128.)).flex_shrink_0().into_any_element()
                };

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .hover(|s| s.bg(theme.surface_hover))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pr(px(10.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(field.label()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(field.description()),
                            ),
                    )
                    .children(key_slots)
                    .child(mouse_cell)
            });

            div()
                .w_full()
                .min_w_0()
                .rounded(px(10.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .px(px(14.))
                        .py(px(9.))
                        .bg(theme.bg_tertiary)
                        .border_b_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_secondary)
                        .child(div().flex_1().min_w_0().child(i18n::t().controls_col_action))
                        .child(
                            div()
                                .w(px(114.))
                                .flex_shrink_0()
                                .text_center()
                                .child(i18n::t().controls_col_key1),
                        )
                        .child(
                            div()
                                .w(px(114.))
                                .flex_shrink_0()
                                .text_center()
                                .child(i18n::t().controls_col_key2),
                        )
                        .child(
                            div()
                                .w(px(128.))
                                .flex_shrink_0()
                                .text_center()
                                .child(if show_mouse {
                                    i18n::t().controls_col_mouse
                                } else {
                                    ""
                                }),
                        ),
                )
                .children(rows)
        };

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(section_header(
                                i18n::t().controls_title,
                                i18n::t().controls_desc,
                                theme,
                            )),
                    )
                    .child(ui_button(
                        "btn-reset-controls",
                        i18n::t().controls_reset_default,
                        Some(IconName::RefreshCw),
                        ButtonVariant::Ghost,
                        false,
                        theme,
                        move |_, _, cx| {
                            ent_reset.update(cx, |this, cx| {
                                this.draft.key_bindings = KeyBindings::default();
                                this.draft.mouse_bindings = MouseBindings::default();
                                this.commit_draft(cx);
                                this.capturing_key = None;
                                this.capturing_mouse = None;
                                cx.notify();
                            });
                        },
                    )),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(i18n::t().controls_section_reader),
                    )
                    .child(render_binding_rows(KeyActionField::READER, true, 0)),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(i18n::t().controls_section_shelf),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(i18n::t().controls_section_shelf_desc),
                            ),
                    )
                    .child(render_binding_rows(KeyActionField::SHELF, false, 1000)),
            )
            .into_any_element()
    }
}
