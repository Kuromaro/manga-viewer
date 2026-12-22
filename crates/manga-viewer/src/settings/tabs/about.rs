use gpui::prelude::FluentBuilder;
use gpui::*;

use super::super::helpers::filter_third_party_licenses;
use super::super::licenses::{
    format_app_version_summary, APP_NAME, APP_VERSION, COPYRIGHT, CORE_VERSION,
    LICENSE_APACHE_TEXT, LICENSE_MIT_TEXT, LICENSE_SUMMARY, TECH_STACK, THIRD_PARTY_ASSET_LICENSES,
};
use super::super::ui_helpers::{
    about_meta_item, group_divider, license_spdx_badge, section_header, settings_group_card,
};
use super::super::{LicenseTab, SettingsModal, SettingsModalEvent};
use crate::ui::components::{ui_button, ButtonVariant};
use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

impl SettingsModal {
    pub(in crate::settings) fn render_about(&self, theme: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_mit = ent.clone();
        let ent_apache = ent.clone();
        let ent_copy = ent.clone();
        let ent_lic_clear = self.license_search_input.clone();

        let search_query = self.license_search_input.read(cx).text().to_string();
        let filtered_crates = filter_third_party_licenses(&search_query);

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(20.))
            // アプリケーション情報
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        "アプリケーション情報",
                        "バージョン情報、著作権表記、および本ソフトウェアのライセンスを確認できます",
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
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(12.))
                                            .child(
                                                div()
                                                    .w(px(44.))
                                                    .h(px(44.))
                                                    .flex_shrink_0()
                                                    .rounded(px(10.))
                                                    .bg(theme.accent_subtle)
                                                    .border_1()
                                                    .border_color(theme.accent)
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(icon(
                                                        IconName::BookOpen,
                                                        px(22.),
                                                        theme.accent,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(3.))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .child(
                                                                div()
                                                                    .text_base()
                                                                    .font_weight(FontWeight::BOLD)
                                                                    .text_color(theme.text)
                                                                    .child(APP_NAME),
                                                            )
                                                            .child(
                                                                div()
                                                                    .px(px(8.))
                                                                    .py(px(2.))
                                                                    .rounded_full()
                                                                    .bg(theme.accent_subtle)
                                                                    .text_xs()
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(theme.accent)
                                                                    .child(format!(
                                                                        "v{}",
                                                                        APP_VERSION
                                                                    )),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(theme.text_secondary)
                                                            .child("高速な見開き・単頁対応デスクトップ漫画ビューアー"),
                                                    ),
                                            ),
                                    )
                                    .child(ui_button(
                                        "btn-copy-ver",
                                        "バージョン情報をコピー",
                                        Some(IconName::Copy),
                                        ButtonVariant::Secondary,
                                        false,
                                        theme,
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                format_app_version_summary(),
                                            ));
                                            ent_copy.update(cx, |_, cx| {
                                                cx.emit(SettingsModalEvent::ShowToast {
                                                    message: "バージョン情報をコピーしました"
                                                        .to_string(),
                                                    is_error: false,
                                                });
                                            });
                                        },
                                    )),
                            )
                            .child(group_divider(theme))
                            // 2x2 メタ情報グリッド
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .flex_row()
                                            .gap(px(12.))
                                            .child(about_meta_item(
                                                "アプリバージョン",
                                                format!("v{}", APP_VERSION),
                                                theme,
                                            ))
                                            .child(about_meta_item(
                                                "コアエンジン (manga-core)",
                                                format!("v{}", CORE_VERSION),
                                                theme,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .flex_row()
                                            .gap(px(12.))
                                            .child(about_meta_item(
                                                "技術スタック",
                                                TECH_STACK.to_string(),
                                                theme,
                                            ))
                                            .child(about_meta_item(
                                                "著作権・作者",
                                                COPYRIGHT.to_string(),
                                                theme,
                                            )),
                                    ),
                            )
                            .child(group_divider(theme))
                            // プロジェクトライセンス
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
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
                                                            .w_full()
                                                            .min_w_0()
                                                            .text_sm()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.text)
                                                            .child(format!(
                                                                "プロジェクトライセンス ({})",
                                                                LICENSE_SUMMARY
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .min_w_0()
                                                            .text_xs()
                                                            .text_color(theme.text_secondary)
                                                            .child("本ソフトウェアは MIT License または Apache License 2.0 のデュアルライセンスで提供されています"),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.))
                                                    .child(ui_button(
                                                        "tab-mit",
                                                        "LICENSE-MIT",
                                                        Some(IconName::File),
                                                        if self.selected_license
                                                            == Some(LicenseTab::Mit)
                                                        {
                                                            ButtonVariant::ToggleActive
                                                        } else {
                                                            ButtonVariant::Secondary
                                                        },
                                                        false,
                                                        theme,
                                                        move |_, _, cx| {
                                                            ent_mit.update(cx, |this, cx| {
                                                                this.selected_license =
                                                                    if this.selected_license
                                                                        == Some(LicenseTab::Mit)
                                                                    {
                                                                        None
                                                                    } else {
                                                                        Some(LicenseTab::Mit)
                                                                    };
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .child(ui_button(
                                                        "tab-apache",
                                                        "LICENSE-APACHE",
                                                        Some(IconName::File),
                                                        if self.selected_license
                                                            == Some(LicenseTab::Apache)
                                                        {
                                                            ButtonVariant::ToggleActive
                                                        } else {
                                                            ButtonVariant::Secondary
                                                        },
                                                        false,
                                                        theme,
                                                        move |_, _, cx| {
                                                            ent_apache.update(cx, |this, cx| {
                                                                this.selected_license =
                                                                    if this.selected_license
                                                                        == Some(LicenseTab::Apache)
                                                                    {
                                                                        None
                                                                    } else {
                                                                        Some(LicenseTab::Apache)
                                                                    };
                                                                cx.notify();
                                                            });
                                                        },
                                                    )),
                                            ),
                                    )
                                    .when_some(self.selected_license, |el, lic| {
                                        let (title, spdx, body) = match lic {
                                            LicenseTab::Mit => {
                                                ("MIT License", "MIT", LICENSE_MIT_TEXT)
                                            }
                                            LicenseTab::Apache => (
                                                "Apache License, Version 2.0",
                                                "Apache-2.0",
                                                LICENSE_APACHE_TEXT,
                                             ),
                                        };
                                        el.child(
                                            div()
                                                .rounded(px(8.))
                                                .bg(theme.bg)
                                                .border_1()
                                                .border_color(theme.border)
                                                .overflow_hidden()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    div()
                                                        .px(px(12.))
                                                        .py(px(8.))
                                                        .bg(theme.bg_tertiary)
                                                        .border_b_1()
                                                        .border_color(theme.border_subtle)
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(theme.text)
                                                                .child(title),
                                                        )
                                                        .child(license_spdx_badge(spdx, theme)),
                                                )
                                                .child(
                                                    div()
                                                        .id("project-license-body")
                                                        .w_full()
                                                        .min_w_0()
                                                        .h(px(200.))
                                                        .overflow_x_hidden()
                                                        .overflow_y_scroll()
                                                        .p(px(12.))
                                                        .text_xs()
                                                        .text_color(theme.text_secondary)
                                                        .child(body),
                                                ),
                                        )
                                    }),
                            ),
                    ),
            )
            // オープンソースライセンス一覧
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        "オープンソースライセンス一覧",
                        "本ソフトウェアが利用している主要サードパーティライブラリ (Rust クレート)",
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
                                    .px(px(10.))
                                    .rounded(px(6.))
                                    .bg(theme.bg_tertiary)
                                    .border_1()
                                    .border_color(theme.border)
                                    .child(icon(IconName::Search, px(14.), theme.text_muted))
                                    .child(div().flex_1().min_w_0().child(self.license_search_input.clone()))
                                    .when(!search_query.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .id("license-search-clear")
                                                .w(px(22.))
                                                .h(px(22.))
                                                .rounded_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme.surface_hover))
                                                .on_click(move |_, _, cx| {
                                                    ent_lic_clear
                                                        .update(cx, |ti, cx| ti.clear(cx));
                                                })
                                                .child(icon(
                                                    IconName::X,
                                                    px(12.),
                                                    theme.text_muted,
                                                )),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .when(filtered_crates.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .py(px(16.))
                                                .flex()
                                                .justify_center()
                                                .text_xs()
                                                .text_color(theme.text_muted)
                                                .child("条件に一致するライブラリが見つかりません"),
                                        )
                                    })
                                    .children(filtered_crates.into_iter().map(|entry| {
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
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(theme.text)
                                                                    .child(entry.name),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme.text_muted)
                                                                    .child(format!(
                                                                        "v{}",
                                                                        entry.version
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .px(px(5.))
                                                                    .py(px(1.))
                                                                    .rounded(px(4.))
                                                                    .bg(theme.accent_subtle)
                                                                    .text_xs()
                                                                    .text_color(theme.accent)
                                                                    .child("Rust"),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_xs()
                                                            .text_color(theme.text_secondary)
                                                            .child(entry.description),
                                                    ),
                                            )
                                            .child(license_spdx_badge(entry.license, theme))
                                    })),
                            ),
                    ),
            )
            // サードパーティ製アセット
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        "サードパーティ製アセット",
                        "本ソフトウェアに同梱されているアイコン等のライセンス表記",
                        theme,
                    ))
                    .child(settings_group_card(theme).children(
                        THIRD_PARTY_ASSET_LICENSES.iter().map(|entry| {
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
                                                        .child(entry.name),
                                                )
                                                .child(
                                                    div()
                                                        .px(px(5.))
                                                        .py(px(1.))
                                                        .rounded(px(4.))
                                                        .bg(theme.accent_subtle)
                                                        .text_xs()
                                                        .text_color(theme.accent)
                                                        .child("Asset"),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.text_secondary)
                                                .child(entry.description),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.text_muted)
                                                .child(entry.copyright),
                                        ),
                                )
                                .child(license_spdx_badge(entry.license, theme))
                        }),
                    )),
            )
            .into_any_element()
    }
}
