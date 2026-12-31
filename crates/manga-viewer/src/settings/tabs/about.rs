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
use crate::i18n;
use crate::platform::updater::{detect_current_channel, is_dev_build, now_unix_epoch, UpdateState};
use crate::ui::components::{toggle_switch, ui_button, ButtonVariant};
use crate::ui::icon::{icon, spinning_icon, IconName};
use crate::ui::theme::ThemeTokens;
use manga_core::UpdateChannelKind;

impl SettingsModal {
    pub(in crate::settings) fn render_about(&self, theme: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_mit = ent.clone();
        let ent_apache = ent.clone();
        let ent_copy = ent.clone();
        let ent_lic_clear = self.license_search_input.clone();

        let search_query = self.license_search_input.read(cx).text().to_string();
        let filtered_crates = filter_third_party_licenses(&search_query);

        let s = i18n::t();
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
                    .child(section_header(s.about_title, s.about_desc, theme))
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
                                                            .child(s.about_tagline),
                                                    ),
                                            ),
                                    )
                                    .child(ui_button(
                                        "btn-copy-ver",
                                        s.about_copy_version,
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
                                                    message: i18n::t()
                                                        .about_version_copied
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
                                                s.about_app_version,
                                                format!("v{}", APP_VERSION),
                                                theme,
                                            ))
                                            .child(about_meta_item(
                                                s.about_core_version,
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
                                                s.about_tech_stack,
                                                TECH_STACK.to_string(),
                                                theme,
                                            ))
                                            .child(about_meta_item(
                                                s.about_copyright,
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
                                                            .child(i18n::fmt_project_license(
                                                                LICENSE_SUMMARY,
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .min_w_0()
                                                            .text_xs()
                                                            .text_color(theme.text_secondary)
                                                            .child(s.about_dual_license_note),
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
            // ソフトウェア更新
            .child(self.render_update_section(theme, cx))
            // オープンソースライセンス一覧
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        s.about_oss_title,
                        s.about_oss_desc,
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
                                                .child(s.about_oss_empty),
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
                        s.about_assets_title,
                        s.about_assets_desc,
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

    fn render_update_section(&self, theme: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let s = i18n::t();
        let ent = cx.entity().clone();
        let ent_check = ent.clone();
        let ent_install = ent.clone();
        let ent_open = ent.clone();
        let ent_skip = ent.clone();
        let ent_notes = ent.clone();
        let ent_auto = ent.clone();

        let channel = detect_current_channel();
        let dev_build = is_dev_build();
        let channel_text = match channel {
            UpdateChannelKind::Installer => s.update_channel_installer,
            UpdateChannelKind::Portable => s.update_channel_portable,
        };

        let last_checked_text = self
            .draft
            .last_update_check_epoch
            .map(|ep| i18n::fmt_update_last_checked(ep, now_unix_epoch()));

        let (status_icon, status_text, status_color) = match &self.update_state {
            UpdateState::Idle => (
                icon(IconName::Info, px(15.), theme.text_muted).into_any_element(),
                if self.draft.last_update_check_epoch.is_some() {
                    s.update_status_idle_checked
                } else {
                    s.update_status_idle
                }
                .to_string(),
                Hsla::from(theme.text_secondary),
            ),
            UpdateState::Checking => (
                spinning_icon(IconName::RefreshCw, px(15.), theme.accent).into_any_element(),
                s.update_status_checking.to_string(),
                Hsla::from(theme.text),
            ),
            UpdateState::UpToDate { .. } => (
                icon(IconName::Check, px(15.), theme.accent).into_any_element(),
                s.update_status_up_to_date.to_string(),
                Hsla::from(theme.text),
            ),
            UpdateState::Available(rel) => (
                icon(IconName::Sparkles, px(15.), theme.accent).into_any_element(),
                i18n::fmt_update_available(&rel.version.to_string()),
                Hsla::from(theme.accent),
            ),
            UpdateState::Error(msg) => (
                icon(IconName::AlertTriangle, px(15.), theme.danger).into_any_element(),
                format!("{}: {msg}", s.update_error_prefix),
                Hsla::from(theme.danger),
            ),
        };

        let is_busy = self.update_state.is_busy();
        let available_release = self.update_state.available_release().cloned();
        let show_notes = self.show_update_notes;
        let auto_check_enabled = self.draft.check_updates_on_startup;

        let mut action_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.));

        if let Some(rel) = available_release.clone() {
            let can_install = !is_busy
                && !dev_build
                && rel.asset_for_channel(channel).is_some()
                && rel.checksums.is_some();
            let release_url = rel.html_url.clone();
            let ver_str = rel.version.to_string();
            action_row = action_row
                .child(ui_button(
                    "btn-update-install",
                    s.update_btn_install,
                    Some(IconName::RefreshCw),
                    ButtonVariant::Primary,
                    !can_install,
                    theme,
                    move |_, _, cx| {
                        ent_install.update(cx, |_, cx| {
                            cx.emit(SettingsModalEvent::StartUpdate);
                        });
                    },
                ))
                .child(ui_button(
                    "btn-update-open-page",
                    s.update_btn_open_page,
                    Some(IconName::Info),
                    ButtonVariant::Secondary,
                    false,
                    theme,
                    move |_, _, cx| {
                        let url = release_url.clone();
                        ent_open.update(cx, |_, cx| {
                            cx.emit(SettingsModalEvent::OpenReleasePage(url));
                        });
                    },
                ))
                .child({
                    let is_skipped = !manga_core::should_notify_update(
                        rel.version,
                        manga_core::UpdateVersion {
                            major: 0,
                            minor: 0,
                            patch: 0,
                        },
                        self.draft.skipped_update_version.as_deref(),
                    );
                    ui_button(
                        "btn-update-skip",
                        if is_skipped {
                            s.update_btn_skipped
                        } else {
                            s.update_btn_skip
                        },
                        None,
                        ButtonVariant::Ghost,
                        is_skipped,
                        theme,
                        move |_, _, cx| {
                            let ver = ver_str.clone();
                            ent_skip.update(cx, |_, cx| {
                                cx.emit(SettingsModalEvent::SkipUpdateVersion(ver));
                            });
                        },
                    )
                })
                .when(!rel.notes.trim().is_empty(), |row| {
                    row.child(ui_button(
                        "btn-update-toggle-notes",
                        if show_notes {
                            s.update_btn_hide_notes
                        } else {
                            s.update_btn_show_notes
                        },
                        Some(if show_notes {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        }),
                        ButtonVariant::Ghost,
                        false,
                        theme,
                        move |_, _, cx| {
                            ent_notes.update(cx, |this, cx| {
                                this.show_update_notes = !this.show_update_notes;
                                cx.notify();
                            });
                        },
                    ))
                });
        } else {
            action_row = action_row.child(ui_button(
                "btn-update-check",
                s.update_btn_check,
                Some(IconName::RefreshCw),
                ButtonVariant::Secondary,
                is_busy,
                theme,
                move |_, _, cx| {
                    ent_check.update(cx, |_, cx| {
                        cx.emit(SettingsModalEvent::CheckForUpdates);
                    });
                },
            ));
        }

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_header(
                s.update_section_title,
                s.update_section_desc,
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
                                    .gap(px(8.))
                                    .child(status_icon)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(status_color)
                                            .child(status_text),
                                    ),
                            )
                            .when_some(last_checked_text, |el, txt| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.text_muted)
                                        .child(txt),
                                )
                            }),
                    )
                    .child(action_row)
                    .when(dev_build && available_release.is_some(), |card| {
                        card.child(
                            div()
                                .text_xs()
                                .text_color(theme.text_muted)
                                .child(s.update_channel_dev_note),
                        )
                    })
                    .when_some(
                        available_release.filter(|r| show_notes && !r.notes.trim().is_empty()),
                        |card, rel| {
                            card.child(
                                div()
                                    .id("update-release-notes")
                                    .w_full()
                                    .min_w_0()
                                    .max_h(px(180.))
                                    .overflow_x_hidden()
                                    .overflow_y_scroll()
                                    .p(px(12.))
                                    .rounded(px(8.))
                                    .bg(theme.bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(rel.notes),
                            )
                        },
                    )
                    .child(group_divider(theme))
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
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(s.update_channel_label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text_secondary)
                                    .child(channel_text),
                            ),
                    )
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
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text)
                                            .child(s.update_auto_check_label),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_secondary)
                                            .child(s.update_auto_check_desc),
                                    ),
                            )
                            .child(toggle_switch(
                                "toggle-auto-update-check",
                                auto_check_enabled,
                                theme,
                                move |_, cx| {
                                    ent_auto.update(cx, |this, cx| {
                                        this.toggle_check_updates_on_startup(cx);
                                    });
                                },
                            )),
                    ),
            )
            .into_any_element()
    }
}
