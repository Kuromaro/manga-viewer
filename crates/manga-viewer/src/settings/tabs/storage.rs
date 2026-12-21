use gpui::prelude::FluentBuilder;
use gpui::*;

use super::super::ui_helpers::{group_divider, section_header, settings_group_card};
use super::super::SettingsModal;
use crate::ui::components::{ui_button, ButtonVariant};
use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

impl SettingsModal {
    pub(in crate::settings) fn render_storage(&self, theme: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_pick = ent.clone();
        let ent_reset = ent.clone();
        let ent_clear = ent.clone();

        let cache_size_label = self
            .cache_size_bytes
            .map(manga_core::format_file_size)
            .unwrap_or_else(|| "計算中...".to_string());

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(section_header(
                "サムネイルキャッシュ",
                "高速サムネイル表示用のキャッシュ保存先および使用状況を管理します",
                theme,
            ))
            .child(
                settings_group_card(theme)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child("キャッシュ保存先フォルダ"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .px(px(10.))
                                    .py(px(7.))
                                    .rounded(px(6.))
                                    .bg(theme.bg_tertiary)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .child(icon(IconName::HardDrive, px(14.), theme.text_muted))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(theme.text)
                                            .child(self.preview_cache_dir.display().to_string()),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(theme.text_muted)
                                            .child("※高速なサムネイル読み込み・表示のため、SSD 上のフォルダを推奨します"),
                                    )
                                    .when(self.draft.custom_cache_dir.is_some(), |el| {
                                        el.child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .text_xs()
                                                .text_color(theme.text_muted)
                                                .child("※指定されたフォルダ内の MangaViewerCache サブフォルダに安全に隔離・保存されます"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(ui_button(
                                        "btn-cache-dir",
                                        "保存先を変更...",
                                        Some(IconName::Folder),
                                        ButtonVariant::Secondary,
                                        false,
                                        theme,
                                        move |_, _, cx| {
                                            ent_pick
                                                .update(cx, |this, cx| this.pick_custom_cache_dir(cx));
                                        },
                                    ))
                                    .when(self.draft.custom_cache_dir.is_some(), |el| {
                                        el.child(ui_button(
                                            "btn-cache-default",
                                            "標準に戻す",
                                            None,
                                            ButtonVariant::Secondary,
                                            false,
                                            theme,
                                            move |_, _, cx| {
                                                ent_reset.update(cx, |this, cx| {
                                                    this.draft.custom_cache_dir = None;
                                                    this.preview_cache_dir =
                                                        this.default_cache_dir.clone();
                                                    this.refresh_cache_size(cx);
                                                    cx.notify();
                                                });
                                            },
                                        ))
                                    }),
                            ),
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
                                            .child("現在のキャッシュ使用量"),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.text_secondary)
                                            .child(cache_size_label),
                                    ),
                            )
                            .child(ui_button(
                                "btn-cache-clear",
                                if self.is_clearing_cache {
                                    "削除中..."
                                } else {
                                    "キャッシュを全削除"
                                },
                                Some(IconName::Trash),
                                ButtonVariant::Danger,
                                self.is_clearing_cache
                                    || self.preview_cache_dir != self.active_cache_dir,
                                theme,
                                move |_, _, cx| {
                                    ent_clear.update(cx, |this, cx| this.request_clear_cache(cx));
                                },
                            )),
                    ),
            )
            .into_any_element()
    }
}
