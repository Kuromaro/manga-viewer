use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{ThemeMode, ViewMode};

use super::super::ui_helpers::{group_divider, section_header, settings_group_card};
use super::super::SettingsModal;
use crate::ui::components::toggle_switch;
use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

impl SettingsModal {
    pub(in crate::settings) fn render_appearance(&self, theme: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_spread = ent.clone();
        let ent_auto = ent.clone();

        let theme_cards = [
            (ThemeMode::System, IconName::Monitor, "システム連動"),
            (ThemeMode::Dark, IconName::Moon, "ダーク"),
            (ThemeMode::Light, IconName::Sun, "ライト"),
        ];

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(24.))
            // カラーテーマ
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        "カラーテーマ",
                        "アプリケーションの外観スタイルを選択します",
                        theme,
                    ))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .gap(px(12.))
                            .children(theme_cards.into_iter().enumerate().map(
                                |(i, (mode, ic, title))| {
                                    let selected = self.draft.theme == mode;
                                    let e = ent.clone();
                                    let preview = match mode {
                                        ThemeMode::System => div()
                                            .w_full()
                                            .h(px(60.))
                                            .rounded(px(6.))
                                            .overflow_hidden()
                                            .border_1()
                                            .border_color(theme.border)
                                            .flex()
                                            .flex_row()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .h_full()
                                                    .bg(rgb(0x121214))
                                                    .border_r_1()
                                                    .border_color(rgb(0x333338)),
                                            )
                                            .child(div().flex_1().h_full().bg(rgb(0xf8fafc))),
                                        ThemeMode::Dark => div()
                                            .w_full()
                                            .h(px(60.))
                                            .rounded(px(6.))
                                            .p(px(8.))
                                            .bg(rgb(0x121214))
                                            .border_1()
                                            .border_color(theme.border)
                                            .child(
                                                div()
                                                    .w(relative(0.6))
                                                    .h(px(14.))
                                                    .rounded(px(3.))
                                                    .bg(rgb(0x3b82f6)),
                                            ),
                                        ThemeMode::Light => div()
                                            .w_full()
                                            .h(px(60.))
                                            .rounded(px(6.))
                                            .p(px(8.))
                                            .bg(rgb(0xf8fafc))
                                            .border_1()
                                            .border_color(theme.border)
                                            .child(
                                                div()
                                                    .w(relative(0.6))
                                                    .h(px(14.))
                                                    .rounded(px(3.))
                                                    .bg(rgb(0x2563eb)),
                                            ),
                                    };

                                    div()
                                        .id(("theme-card", i))
                                        .relative()
                                        .flex_1()
                                        .min_w_0()
                                        .p(px(10.))
                                        .rounded(px(10.))
                                        .bg(theme.surface)
                                        .border_2()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .hover(|s| {
                                            s.bg(theme.surface_hover)
                                                .border_color(theme.border_hover)
                                        })
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap(px(8.))
                                        .on_click(move |_, _, cx| {
                                            e.update(cx, |this, cx| {
                                                this.draft.theme = mode;
                                                this.apply_preview_theme(mode, cx);
                                            });
                                        })
                                        .child(preview)
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.text)
                                                .child(icon(ic, px(15.), theme.text))
                                                .child(title),
                                        )
                                        .when(selected, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .top(px(6.))
                                                    .right(px(6.))
                                                    .w(px(18.))
                                                    .h(px(18.))
                                                    .rounded_full()
                                                    .bg(theme.accent)
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(icon(
                                                        IconName::Check,
                                                        px(11.),
                                                        theme.accent_text,
                                                    )),
                                            )
                                        })
                                },
                            )),
                    ),
            )
            // ビューアー表示設定
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        "ビューアー表示",
                        "漫画表示時のレイアウト動作を設定します",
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
                                                    .child("見開き表示で開く"),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .text_color(theme.text_secondary)
                                                    .child("書籍を開いた際の基本レイアウトを2ページ見開きにします（1ページ目は表紙単独、横長画像は常に全幅表示）。本ごと・フォルダごとの個別設定がある場合はそちらが優先されます。"),
                                            ),
                                    )
                                    .child(toggle_switch(
                                        "toggle-spread-mode",
                                        self.draft.spread_mode == ViewMode::Spread,
                                        theme,
                                        move |_, cx| {
                                            ent_spread.update(cx, |this, cx| {
                                                this.draft.spread_mode =
                                                    if this.draft.spread_mode == ViewMode::Spread {
                                                        ViewMode::Single
                                                    } else {
                                                        ViewMode::Spread
                                                    };
                                                cx.notify();
                                            });
                                        },
                                    )),
                            )
                            .child(group_divider(theme))
                            .child(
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
                                                    .child("見開きの開始位置を自動調整"),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .text_color(theme.text_secondary)
                                                    .child("表紙の次のページを自動判別し、本文なら左側単独（右側白紙）から開始して見開きズレを防ぎます。"),
                                            ),
                                    )
                                    .child(toggle_switch(
                                        "toggle-auto-left",
                                        self.draft.auto_left_second_page,
                                        theme,
                                        move |_, cx| {
                                            ent_auto.update(cx, |this, cx| {
                                                this.draft.auto_left_second_page =
                                                    !this.draft.auto_left_second_page;
                                                cx.notify();
                                            });
                                        },
                                    )),
                            ),
                    ),
            )
            .into_any_element()
    }
}
