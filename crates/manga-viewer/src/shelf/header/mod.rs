mod dropdowns;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{normalize_folder_path, AppConfig, SortOrder, ViewMode};

use super::{ShelfEvent, ShelfView};
use crate::i18n;
use crate::shelf::dialogs::format_smart_path;
use crate::ui::components::{count_pill_badge, format_thousands, tooltip_view};
use crate::ui::icon::{icon, spinning_icon, IconName};
use crate::ui::text_input::TextInputEvent;
use crate::ui::theme::ThemeTokens;
use crate::ui::titlebar::{render_window_controls, CONTROL_BTN_HEIGHT, CONTROL_BTN_WIDTH};

const HEADER_HEIGHT_PX: f32 = CONTROL_BTN_HEIGHT;
const HEADER_PAD_LEFT_PX: f32 = 14.0;
pub(super) const HEADER_GAP_PX: f32 = 8.0;
pub(super) const ICON_BTN_SIZE_PX: f32 = 32.0;
const SEPARATOR_WIDTH_PX: f32 = 1.0;
const SEP_SPAN_PX: f32 = HEADER_GAP_PX + SEPARATOR_WIDTH_PX + HEADER_GAP_PX;
const SEARCH_BOX_WIDTH_PX: f32 = 250.0;
const WIN_CONTROLS_WIDTH_PX: f32 = CONTROL_BTN_WIDTH * 3.0;
pub(super) const DROPDOWN_TOP_PX: f32 = HEADER_HEIGHT_PX + 2.0;
pub(super) const RECENT_DROPDOWN_LEFT_PX: f32 = HEADER_PAD_LEFT_PX + ICON_BTN_SIZE_PX + HEADER_GAP_PX;
pub(super) const SORT_DROPDOWN_RIGHT_PX: f32 =
    WIN_CONTROLS_WIDTH_PX + SEP_SPAN_PX + ICON_BTN_SIZE_PX + SEP_SPAN_PX;

fn header_separator(theme: ThemeTokens) -> AnyElement {
    div()
        .w(px(SEPARATOR_WIDTH_PX))
        .h(px(18.))
        .flex_shrink_0()
        .bg(if theme.is_backdrop_active {
            theme.border_highlight
        } else {
            theme.border.into()
        })
        .into_any_element()
}

fn header_icon_button(
    id: impl Into<ElementId>,
    icon_el: AnyElement,
    tooltip: impl Into<SharedString>,
    active: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let tip: SharedString = tooltip.into();
    let (bg, bg_hover, border_col, border_hover_col) = if active {
        (
            theme.accent_subtle,
            theme.accent_subtle,
            Hsla::from(theme.accent),
            Hsla::from(theme.accent_hover),
        )
    } else {
        (
            Hsla::from(theme.bg_tertiary),
            Hsla::from(theme.surface_hover),
            Hsla::from(theme.border),
            Hsla::from(theme.border_hover),
        )
    };
    let id: ElementId = id.into();
    let selector_id = id.clone();
    div()
        .id(id)
        .debug_selector(move || match &selector_id {
            ElementId::Name(name) => name.to_string(),
            other => format!("{other:?}"),
        })
        .w(px(ICON_BTN_SIZE_PX))
        .h(px(ICON_BTN_SIZE_PX))
        .flex_shrink_0()
        .rounded(px(6.))
        .bg(bg)
        .border_1()
        .border_color(border_col)
        .cursor_pointer()
        .hover(move |s| s.bg(bg_hover).border_color(border_hover_col))
        .flex()
        .items_center()
        .justify_center()
        .tooltip(move |_, cx| tooltip_view(tip.clone(), theme, cx))
        .on_click(move |ev, window, cx| on_click(ev, window, cx))
        .child(icon_el)
        .into_any_element()
}

pub(super) struct ShelfHeaderState<'a> {
    pub(super) search_query: &'a str,
    pub(super) has_query: bool,
    pub(super) is_bookmarked: bool,
    pub(super) dup_group_count: usize,
}

impl ShelfView {
    pub(super) fn render_header(
        &self,
        cfg: &AppConfig,
        state: ShelfHeaderState<'_>,
        theme: ThemeTokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ShelfHeaderState {
            search_query,
            has_query,
            is_bookmarked,
            dup_group_count,
        } = state;
        let current_folder_str = self
            .folder
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let current_norm = self.folder.as_ref().map(|p| normalize_folder_path(p));
        let other_recents_count = cfg
            .recent_folders
            .iter()
            .filter(|e| current_norm.as_ref() != Some(&normalize_folder_path(&e.path)))
            .count();

        let current_folder_mode = self
            .folder
            .as_ref()
            .map(|p| cfg.get_folder_view_mode(p))
            .unwrap_or_default();

        let all_count = self.all_books.len();
        let filtered_count = self.filtered_indices.len();
        let count_text = if self.duplicate_mode {
            i18n::fmt_books_filtered_dup(
                &format_thousands(filtered_count),
                all_count,
                &format_thousands(all_count),
                dup_group_count,
                &format_thousands(dup_group_count),
            )
        } else if !search_query.trim().is_empty() {
            i18n::fmt_books_filtered(
                &format_thousands(filtered_count),
                all_count,
                &format_thousands(all_count),
            )
        } else {
            i18n::fmt_book_count(all_count, &format_thousands(all_count))
        };

        let s = i18n::t();
        let current_sort = self
            .folder
            .as_ref()
            .map(|p| cfg.get_folder_sort_order(p))
            .unwrap_or_default();
        let sort_label = match current_sort {
            SortOrder::NameNatural => s.shelf_sort_name_short,
            SortOrder::ModifiedDesc => s.shelf_sort_mod_desc_short,
            SortOrder::ModifiedAsc => s.shelf_sort_mod_asc_short,
        };

        let search_focused = self.search_input.read(cx).focus_handle(cx).is_focused(window);
        let search_active = search_focused || self.search_dropdown_open;

        let q_for_star = search_query.to_string();

        div()
            .w_full()
            .h(px(HEADER_HEIGHT_PX))
            .pl(px(HEADER_PAD_LEFT_PX))
            .bg(theme.header_bg)
            .border_b_1()
            .border_color(if theme.is_backdrop_active {
                theme.border_highlight
            } else {
                theme.border.into()
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(HEADER_GAP_PX))
            // 左セクション: フォルダ選択・履歴ドロップダウン・表示モード・冊数バッジ
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(HEADER_GAP_PX))
                    .child(header_icon_button(
                        "btn-open-folder",
                        icon(IconName::FolderOpen, px(15.), theme.text).into_any_element(),
                        s.shelf_open_folder,
                        false,
                        theme,
                        cx.listener(|this, _, window, cx| {
                            this.open_folder_picker(window, cx);
                        }),
                    ))
                    .when(self.folder.is_some() || other_recents_count > 0, |el| {
                        let label = if current_folder_str.is_empty() {
                            s.shelf_recent_folders_placeholder.to_string()
                        } else {
                            format_smart_path(&current_folder_str, 48)
                        };
                        let clickable = other_recents_count > 0;
                        el.child(
                            div()
                                .id("btn-recent-folders")
                                .flex_1()
                                .min_w(px(110.))
                                .max_w(px(480.))
                                .h(px(ICON_BTN_SIZE_PX))
                                .px(px(10.))
                                .rounded(px(6.))
                                .bg(theme.bg_tertiary)
                                .border_1()
                                .border_color(if self.recent_dropdown_open {
                                    theme.accent
                                } else {
                                    theme.border
                                })
                                .when(clickable, |b| {
                                    b.cursor_pointer()
                                        .hover(|s| {
                                            s.bg(theme.surface_hover)
                                                .border_color(theme.border_hover)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.recent_dropdown_open = !this.recent_dropdown_open;
                                            this.sort_dropdown_open = false;
                                            this.search_dropdown_open = false;
                                            cx.notify();
                                        }))
                                })
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(icon(IconName::Folder, px(14.), theme.text_secondary))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.text)
                                        .child(label),
                                )
                                .when(clickable, |b| {
                                    b.child(icon(
                                        IconName::ChevronDown,
                                        px(12.),
                                        theme.text_muted,
                                    ))
                                }),
                        )
                    })
                    .when(all_count > 0, |el| {
                        el.child(div().flex_shrink_0().child(count_pill_badge(count_text, theme)))
                    })
                    // カスタムタイトルバー用のドラッグ可能余白（コントロール群と非競合）
                    .child(
                        div()
                            .id("titlebar-drag-spacer")
                            .flex_1()
                            .min_w(px(24.))
                            .h(px(HEADER_HEIGHT_PX))
                            .window_control_area(WindowControlArea::Drag),
                    ),
            )
            // 右セクション: 検索バー・表示モード・重複チェック・ソート │ 設定 │ ウィンドウコントロール
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(HEADER_GAP_PX))
                    .flex_shrink_0()
                    // 検索ボックス
                    .child(
                        div()
                            .id("search-box-shell")
                            .debug_selector(|| "search-box-shell".to_string())
                            .w(px(SEARCH_BOX_WIDTH_PX))
                            .h(px(ICON_BTN_SIZE_PX))
                            .px(px(9.))
                            .rounded(px(6.))
                            .bg(theme.bg_tertiary)
                            .border_1()
                            .border_color(if search_active {
                                theme.accent
                            } else {
                                theme.border
                            })
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .cursor_text()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    let handle = this.search_focus_handle(cx);
                                    if handle.is_focused(window) {
                                        this.handle_search_input_event(
                                            &TextInputEvent::ClickedWhileFocused,
                                            window,
                                            cx,
                                        );
                                    } else {
                                        window.focus(&handle, cx);
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(icon(IconName::Search, px(14.), theme.text_muted))
                            .child(div().flex_1().min_w_0().child(self.search_input.clone()))
                            .when(has_query, |el| {
                                el.when(!search_query.trim().is_empty(), |el2| {
                                    let q_clone = q_for_star.clone();
                                    el2.child(
                                        div()
                                            .id("btn-search-bookmark")
                                            .w(px(22.))
                                            .h(px(22.))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(theme.surface_hover))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_search_bookmark(&q_clone, cx);
                                                }),
                                            )
                                            .child(icon(
                                                if is_bookmarked {
                                                    IconName::StarFilled
                                                } else {
                                                    IconName::Star
                                                },
                                                px(13.),
                                                if is_bookmarked {
                                                    theme.warning_amber
                                                } else {
                                                    theme.text_secondary
                                                },
                                            )),
                                    )
                                })
                                .child(
                                    div()
                                        .id("btn-clear-search")
                                        .debug_selector(|| "btn-clear-search".to_string())
                                        .w(px(22.))
                                        .h(px(22.))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.clear_search(cx);
                                            }),
                                        )
                                        .child(icon(IconName::X, px(13.), theme.text_secondary)),
                                )
                            }),
                    )
                    // 表示モード切替（見開き ↔ 単頁・フォルダ選択時のみ表示）
                    .when(self.folder.is_some(), |el| {
                        let (vm_icon, vm_tip) = match current_folder_mode {
                            ViewMode::Single => {
                                (IconName::File, i18n::t().shelf_view_single_tooltip)
                            }
                            ViewMode::Spread => {
                                (IconName::BookOpen, i18n::t().shelf_view_spread_tooltip)
                            }
                        };
                        el.child(header_icon_button(
                            "btn-folder-view-mode",
                            icon(vm_icon, px(15.), theme.text).into_any_element(),
                            vm_tip,
                            false,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_current_folder_view_mode(window, cx);
                            }),
                        ))
                    })
                    // ソート選択（アイコンのみ・フォルダ選択時のみ表示）
                    .when(self.folder.is_some(), |el| {
                        el.child(header_icon_button(
                            "btn-sort-dropdown",
                            icon(
                                IconName::ArrowUpDown,
                                px(15.),
                                if self.sort_dropdown_open {
                                    theme.accent
                                } else {
                                    theme.text_secondary
                                },
                            )
                            .into_any_element(),
                            i18n::fmt_sort_label(sort_label),
                            self.sort_dropdown_open,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.sort_dropdown_open = !this.sort_dropdown_open;
                                this.recent_dropdown_open = false;
                                this.search_dropdown_open = false;
                                cx.notify();
                            }),
                        ))
                    })
                    // 重複チェック
                    .when(all_count > 0, |el| {
                        let dup_icon = if self.is_checking_duplicates {
                            spinning_icon(IconName::RefreshCw, px(15.), theme.accent)
                                .into_any_element()
                        } else {
                            icon(
                                IconName::Copy,
                                px(15.),
                                if self.duplicate_mode {
                                    theme.accent
                                } else {
                                    theme.text_secondary
                                },
                            )
                            .into_any_element()
                        };
                        let dup_tip = if self.is_checking_duplicates {
                            i18n::t().shelf_dup_checking
                        } else if self.duplicate_mode {
                            i18n::t().shelf_dup_exit
                        } else {
                            i18n::t().shelf_dup_check
                        };
                        el.child(header_icon_button(
                            "btn-dup-check",
                            dup_icon,
                            dup_tip,
                            self.duplicate_mode,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_duplicate_mode(cx);
                            }),
                        ))
                    })
                    .child(header_separator(theme))
                    // 設定ボタン（新バージョン通知時は右上に小さなドットバッジを重ねる）
                    .child({
                        let settings_tip = match &self.update_badge_version {
                            Some(ver) => i18n::fmt_update_settings_tooltip(ver),
                            None => i18n::t().shelf_settings.to_string(),
                        };
                        let has_update_badge = self.update_badge_version.is_some();
                        div()
                            .relative()
                            .flex_shrink_0()
                            .child(header_icon_button(
                                "btn-settings",
                                icon(IconName::Settings, px(15.), theme.text).into_any_element(),
                                settings_tip,
                                false,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.recent_dropdown_open = false;
                                    this.sort_dropdown_open = false;
                                    this.search_dropdown_open = false;
                                    this.emit_event(ShelfEvent::OpenSettings, window, cx);
                                }),
                            ))
                            .when(has_update_badge, |el| {
                                el.child(
                                    div()
                                        .id("settings-update-dot")
                                        .absolute()
                                        .top(px(4.))
                                        .right(px(4.))
                                        .w(px(7.))
                                        .h(px(7.))
                                        .rounded_full()
                                        .bg(theme.accent)
                                        .border_1()
                                        .border_color(theme.bg_tertiary),
                                )
                            })
                    })
                    .child(header_separator(theme))
                    // タイトルバー統合ウィンドウコントロール（最小化・最大化/復元・閉じる）
                    .child(render_window_controls(window.is_maximized(), theme)),
            )
            .into_any_element()
    }

}
