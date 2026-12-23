use gpui::prelude::FluentBuilder;
use gpui::*;

use super::super::helpers::{is_regex_keyword, validate_ng_keyword_input};
use super::super::ui_helpers::{section_header, settings_group_card};
use super::super::SettingsModal;
use crate::i18n;
use crate::ui::components::{ui_button, ButtonVariant};
use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

impl SettingsModal {
    pub(in crate::settings) fn render_ng_keywords(&self, theme: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_submit = ent.clone();
        let ent_cancel_edit = ent.clone();

        let raw_text = self.ng_input.read(cx).text().to_string();
        let validation_err =
            validate_ng_keyword_input(&raw_text, &self.draft.ng_keywords, self.editing_ng_index);
        let is_editing = self.editing_ng_index.is_some();
        let submit_disabled = raw_text.trim().is_empty() || validation_err.is_some();

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(section_header(
                i18n::t().ng_title,
                i18n::t().ng_desc,
                theme,
            ))
            .child(
                settings_group_card(theme)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .px(px(10.))
                                    .rounded(px(6.))
                                    .bg(theme.bg_tertiary)
                                    .border_1()
                                    .border_color(if validation_err.is_some() {
                                        theme.danger
                                    } else {
                                        theme.border
                                    })
                                    .child(icon(IconName::Tag, px(15.), theme.text_muted))
                                    .child(div().flex_1().min_w_0().child(self.ng_input.clone())),
                            )
                            .child(ui_button(
                                "btn-submit-ng",
                                if is_editing {
                                    i18n::t().update
                                } else {
                                    i18n::t().add
                                },
                                None,
                                if is_editing {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Secondary
                                },
                                submit_disabled,
                                theme,
                                move |_, _, cx| {
                                    ent_submit.update(cx, |this, cx| this.submit_ng_keyword(cx));
                                },
                            ))
                            .when(is_editing, |el| {
                                el.child(ui_button(
                                    "btn-cancel-ng-edit",
                                    i18n::t().cancel,
                                    None,
                                    ButtonVariant::Ghost,
                                    false,
                                    theme,
                                    move |_, _, cx| {
                                        ent_cancel_edit
                                            .update(cx, |this, cx| this.cancel_ng_edit(cx));
                                    },
                                ))
                            }),
                    )
                    .when_some(validation_err, |el, err| {
                        el.child(div().text_xs().text_color(theme.danger).child(err))
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pt(px(4.))
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .when(self.draft.ng_keywords.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.text_muted)
                                        .child(i18n::t().ng_empty),
                                )
                            })
                            .children(self.draft.ng_keywords.iter().enumerate().map(
                                |(idx, kw)| {
                                    let is_regex = is_regex_keyword(kw);
                                    let chip_editing = self.editing_ng_index == Some(idx);
                                    let e_edit = ent.clone();
                                    let e_del = ent.clone();

                                    div()
                                        .id(("ng-chip", idx))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .px(px(10.))
                                        .py(px(4.))
                                        .rounded_full()
                                        .bg(if chip_editing {
                                            theme.accent_subtle
                                        } else {
                                            Hsla::from(theme.bg_tertiary)
                                        })
                                        .border_1()
                                        .border_color(if chip_editing {
                                            theme.accent
                                        } else {
                                            theme.border
                                        })
                                        .child(
                                            div()
                                                .id(("ng-edit", idx))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.))
                                                .cursor_pointer()
                                                .on_click(move |_, w, cx| {
                                                    e_edit.update(cx, |this, cx| {
                                                        this.start_edit_ng_keyword(idx, w, cx);
                                                    });
                                                })
                                                .child(if is_regex {
                                                    div()
                                                        .px(px(5.))
                                                        .py(px(1.))
                                                        .rounded(px(4.))
                                                        .bg(theme.accent_subtle)
                                                        .text_xs()
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(theme.accent)
                                                        .child(".*")
                                                        .into_any_element()
                                                } else {
                                                    icon(IconName::Tag, px(12.), theme.text_muted)
                                                        .into_any_element()
                                                })
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.text)
                                                        .child(kw.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id(("ng-del", idx))
                                                .w(px(18.))
                                                .h(px(18.))
                                                .rounded_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme.danger_subtle))
                                                .on_click(move |_, _, cx| {
                                                    e_del.update(cx, |this, cx| {
                                                        this.remove_ng_keyword(idx, cx);
                                                    });
                                                })
                                                .child(icon(IconName::X, px(11.), theme.text_muted)),
                                        )
                                },
                            )),
                    ),
            )
            .into_any_element()
    }
}
