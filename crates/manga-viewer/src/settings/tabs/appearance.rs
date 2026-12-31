use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{parse_hex_color, Language, ReaderBackground, ThemeMode, WindowMaterial};

use super::super::ui_helpers::{group_divider, section_header, settings_group_card};
use super::super::SettingsModal;
use crate::i18n;
use crate::platform::windows::is_mica_supported;
use crate::ui::components::toggle_switch;
use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

impl SettingsModal {
    pub(in crate::settings) fn render_appearance(&self, theme: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_auto = ent.clone();
        let ent_fsr = ent.clone();

        let s = i18n::t();
        let theme_cards = [
            (ThemeMode::System, IconName::Monitor, s.appearance_theme_system),
            (ThemeMode::Dark, IconName::Moon, s.appearance_theme_dark),
            (ThemeMode::Light, IconName::Sun, s.appearance_theme_light),
        ];
        let language_cards = [
            (Language::System, s.appearance_language_system),
            (Language::Ja, s.appearance_language_ja),
            (Language::En, s.appearance_language_en),
        ];
        let material_cards = [
            (
                WindowMaterial::Mica,
                "Mica",
                s.appearance_material_mica_desc,
            ),
            (
                WindowMaterial::MicaAlt,
                "Mica Alt",
                s.appearance_material_mica_alt_desc,
            ),
            (
                WindowMaterial::Solid,
                s.appearance_material_solid_label,
                s.appearance_material_solid_desc,
            ),
        ];
        let mica_supported = is_mica_supported();
        let material_desc = if mica_supported {
            s.appearance_material_desc
        } else {
            s.appearance_material_unsupported
        };
        let reader_bg_cards = [
            (
                ReaderBackground::Black,
                0x000000,
                "#000000",
                s.appearance_reader_bg_black,
            ),
            (
                ReaderBackground::DarkGray,
                0x18181b,
                "#18181B",
                s.appearance_reader_bg_dark_gray,
            ),
            (
                ReaderBackground::Gray,
                0x404040,
                "#404040",
                s.appearance_reader_bg_gray,
            ),
            (
                ReaderBackground::White,
                0xffffff,
                "#FFFFFF",
                s.appearance_reader_bg_white,
            ),
        ];
        let custom_selected = self.draft.reader_background == ReaderBackground::Custom;
        let custom_input_text = self.reader_bg_input.read(cx).text().to_string();
        let custom_parsed = parse_hex_color(&custom_input_text);
        let custom_is_invalid = !custom_input_text.trim().is_empty() && custom_parsed.is_none();
        let custom_swatch_rgb = custom_parsed
            .unwrap_or_else(|| ReaderBackground::Custom.resolve_rgb(&self.draft.reader_background_custom));
        let ent_custom_row = ent.clone();

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(24.))
            // 言語 / Language
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        s.appearance_language_title,
                        s.appearance_language_desc,
                        theme,
                    ))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .gap(px(12.))
                            .children(language_cards.into_iter().enumerate().map(
                                |(i, (lang, title))| {
                                    let selected = self.draft.language == lang;
                                    let e = ent.clone();
                                    div()
                                        .id(("language-card", i))
                                        .debug_selector(move || format!("language-card-{i}"))
                                        .relative()
                                        .flex_1()
                                        .min_w_0()
                                        .p(px(12.))
                                        .rounded(px(10.))
                                        .bg(theme.surface)
                                        .border_2()
                                        .border_color(if selected {
                                            theme.accent
                                        } else {
                                            theme.border
                                        })
                                        .cursor_pointer()
                                        .hover(|st| {
                                            st.bg(theme.surface_hover).border_color(if selected {
                                                theme.accent_hover
                                            } else {
                                                theme.border_hover
                                            })
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(move |_, _, cx| {
                                            e.update(cx, |this, cx| {
                                                this.apply_preview_language(lang, cx);
                                            });
                                        })
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.text)
                                                .child(title),
                                        )
                                        .when(selected, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .top(px(8.))
                                                    .right(px(8.))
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
            // カラーテーマ
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        s.appearance_theme_title,
                        s.appearance_theme_desc,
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
                                        .debug_selector(move || format!("theme-card-{i}"))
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
            // ウィンドウ背景
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(s.appearance_material_title, material_desc, theme))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .gap(px(12.))
                            .children(material_cards.into_iter().enumerate().map(
                                |(i, (material, title, desc))| {
                                    let selected = self.draft.window_material == material;
                                    let e = ent.clone();
                                    div()
                                        .id(("material-card", i))
                                        .relative()
                                        .flex_1()
                                        .min_w_0()
                                        .p(px(12.))
                                        .rounded(px(10.))
                                        .bg(theme.surface)
                                        .border_2()
                                        .border_color(if selected {
                                            theme.accent
                                        } else {
                                            theme.border
                                        })
                                        .cursor_pointer()
                                        .hover(|s| {
                                            s.bg(theme.surface_hover)
                                                .border_color(if selected {
                                                    theme.accent_hover
                                                } else {
                                                    theme.border_hover
                                                })
                                        })
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .on_click(move |_, _, cx| {
                                            e.update(cx, |this, cx| {
                                                this.apply_preview_material(material, cx);
                                            });
                                        })
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.text)
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.text_secondary)
                                                .child(desc),
                                        )
                                        .when(selected, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .top(px(8.))
                                                    .right(px(8.))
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
            // 閲覧画面の背景
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section_header(
                        s.appearance_reader_bg_title,
                        s.appearance_reader_bg_desc,
                        theme,
                    ))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .gap(px(12.))
                            .children(reader_bg_cards.into_iter().enumerate().map(
                                |(i, (preset, color_rgb, hex_label, label))| {
                                    let selected = self.draft.reader_background == preset;
                                    let e = ent.clone();
                                    div()
                                        .id(("reader-bg-card", i))
                                        .debug_selector(move || format!("reader-bg-card-{i}"))
                                        .relative()
                                        .flex_1()
                                        .min_w_0()
                                        .p(px(10.))
                                        .rounded(px(10.))
                                        .bg(theme.surface)
                                        .border_2()
                                        .border_color(if selected {
                                            theme.accent
                                        } else {
                                            theme.border
                                        })
                                        .cursor_pointer()
                                        .hover(|st| {
                                            st.bg(theme.surface_hover).border_color(if selected {
                                                theme.accent_hover
                                            } else {
                                                theme.border_hover
                                            })
                                        })
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap(px(8.))
                                        .on_click(move |_, _, cx| {
                                            e.update(cx, |this, cx| {
                                                this.draft.reader_background = preset;
                                                this.apply_preview_reader_background(cx);
                                            });
                                        })
                                        .child(
                                            div()
                                                .w_full()
                                                .h(px(40.))
                                                .rounded(px(6.))
                                                .bg(rgb(color_rgb))
                                                .border_1()
                                                .border_color(theme.border),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .items_center()
                                                .gap(px(1.))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.text)
                                                        .child(label),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.text_muted)
                                                        .child(hex_label),
                                                ),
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
                    )
                    .child(
                        div()
                            .id("reader-bg-custom-row")
                            .w_full()
                            .min_w_0()
                            .p(px(12.))
                            .rounded(px(10.))
                            .bg(theme.surface)
                            .border_2()
                            .border_color(if custom_is_invalid {
                                theme.danger
                            } else if custom_selected {
                                theme.accent
                            } else {
                                theme.border
                            })
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .on_click(move |_, window, cx| {
                                ent_custom_row.update(cx, |this, cx| {
                                    let raw = this.reader_bg_input.read(cx).text().to_string();
                                    if parse_hex_color(&raw).is_some()
                                        && this.draft.reader_background != ReaderBackground::Custom
                                    {
                                        this.draft.reader_background = ReaderBackground::Custom;
                                        this.apply_preview_reader_background(cx);
                                    }
                                    let h = this.reader_bg_input.read(cx).focus_handle(cx);
                                    window.focus(&h, cx);
                                });
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .w(px(28.))
                                            .h(px(28.))
                                            .rounded(px(6.))
                                            .flex_shrink_0()
                                            .bg(rgb(custom_swatch_rgb))
                                            .border_1()
                                            .border_color(theme.border),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(s.appearance_reader_bg_custom),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(10.))
                                    .when(custom_is_invalid, |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.danger)
                                                .child(s.appearance_reader_bg_hex_invalid),
                                        )
                                    })
                                    .child(
                                        div()
                                            .w(px(110.))
                                            .rounded(px(6.))
                                            .bg(theme.bg_tertiary)
                                            .border_1()
                                            .border_color(if custom_is_invalid {
                                                theme.danger
                                            } else {
                                                theme.border
                                            })
                                            .px(px(4.))
                                            .child(self.reader_bg_input.clone()),
                                    )
                                    .when(custom_selected, |el| {
                                        el.child(
                                            div()
                                                .w(px(18.))
                                                .h(px(18.))
                                                .flex_shrink_0()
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
                                    }),
                            ),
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
                        s.appearance_reading_title,
                        s.appearance_reading_desc,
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
                                                    .child(s.appearance_auto_left_title),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .text_color(theme.text_secondary)
                                                    .child(s.appearance_auto_left_desc),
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
                                                this.commit_draft(cx);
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
                                                    .child(s.appearance_fsr_upscale_title),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .text_color(theme.text_secondary)
                                                    .child(s.appearance_fsr_upscale_desc),
                                            ),
                                    )
                                    .child(toggle_switch(
                                        "toggle-fsr-upscale",
                                        self.draft.enable_fsr_upscale,
                                        theme,
                                        move |_, cx| {
                                            ent_fsr.update(cx, |this, cx| {
                                                this.draft.enable_fsr_upscale =
                                                    !this.draft.enable_fsr_upscale;
                                                this.commit_draft(cx);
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
