use std::collections::HashSet;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{normalize_folder_path, AppConfig, RecentFolderEntry, SortOrder, ViewMode};

use super::{ShelfEvent, ShelfView};
use crate::i18n;
use crate::shelf::dialogs::format_smart_path;
use crate::ui::components::{
    count_pill_badge, format_thousands, kbd_hint, tooltip_view,
};
use crate::ui::icon::{icon, spinning_icon, IconName};
use crate::ui::scrollbar::{
    render_vertical_scrollbar, ScrollbarProps, COMPACT_MIN_THUMB_HEIGHT_PX, COMPACT_TRACK_PAD_Y_PX,
};
use crate::ui::text_input::TextInputEvent;
use crate::ui::theme::ThemeTokens;
use crate::ui::titlebar::{render_window_controls, CONTROL_BTN_HEIGHT, CONTROL_BTN_WIDTH};

const HEADER_HEIGHT_PX: f32 = CONTROL_BTN_HEIGHT;
const HEADER_PAD_LEFT_PX: f32 = 14.0;
const HEADER_GAP_PX: f32 = 8.0;
const ICON_BTN_SIZE_PX: f32 = 32.0;
const SEPARATOR_WIDTH_PX: f32 = 1.0;
const SEP_SPAN_PX: f32 = HEADER_GAP_PX + SEPARATOR_WIDTH_PX + HEADER_GAP_PX;
const SEARCH_BOX_WIDTH_PX: f32 = 250.0;
const WIN_CONTROLS_WIDTH_PX: f32 = CONTROL_BTN_WIDTH * 3.0;
const DROPDOWN_TOP_PX: f32 = HEADER_HEIGHT_PX + 2.0;
const RECENT_DROPDOWN_LEFT_PX: f32 = HEADER_PAD_LEFT_PX + ICON_BTN_SIZE_PX + HEADER_GAP_PX;
const SORT_DROPDOWN_RIGHT_PX: f32 =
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
                            .when(!has_query, |el| el.child(kbd_hint("/ or Ctrl+F", theme)))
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

    pub(super) fn render_recent_dropdown(
        &mut self,
        recents: &[RecentFolderEntry],
        theme: ThemeTokens,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_select = ent.clone();
        let ent_remove = ent.clone();
        let ent_hover = ent.clone();
        let ent_down = ent.clone();
        let (scroll_metrics, scroll_origin_y) = self
            .recent_scroll
            .metrics(COMPACT_TRACK_PAD_Y_PX, COMPACT_MIN_THUMB_HEIGHT_PX);
        let scroll_handle = self.recent_scroll.handle.clone();
        let scroll_hovered = self.recent_scroll.state.is_hovered();
        let scroll_dragging = self.recent_scroll.state.is_dragging();
        let has_scrollbar = scroll_metrics.is_some();
        let current_norm = self.folder.as_ref().map(|p| normalize_folder_path(p));

        let other_entries: Vec<&RecentFolderEntry> = recents
            .iter()
            .filter(|e| current_norm.as_ref() != Some(&normalize_folder_path(&e.path)))
            .collect();

        div()
            .id("recent-backdrop")
            .absolute()
            .inset_0()
            .on_scroll(|_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                ent.update(cx, |this, cx| {
                    this.recent_dropdown_open = false;
                    cx.notify();
                });
            })
            .child(
                div()
                    .absolute()
                    .left(px(RECENT_DROPDOWN_LEFT_PX))
                    .top(px(DROPDOWN_TOP_PX))
                    .w(px(560.))
                    .max_w(px(640.))
                    .max_h(px(420.))
                    .p(px(6.))
                    .rounded(px(8.))
                    .bg(theme.surface_elevated)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(if other_entries.is_empty() {
                        div()
                            .p(px(10.))
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(i18n::t().shelf_no_other_recent)
                            .into_any_element()
                    } else {
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(
                                div()
                                    .id("recent-list-scroll")
                                    .track_scroll(&scroll_handle)
                                    .size_full()
                                    .overflow_y_scroll()
                                    .when(has_scrollbar, |el| el.pr(px(14.)))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .children(other_entries.into_iter().enumerate().map(|(idx, entry)| {
                                let p_open = entry.path.clone();
                                let p_del = entry.path.clone();
                                let e1 = ent_select.clone();
                                let e2 = ent_remove.clone();
                                let display =
                                    format_smart_path(&entry.path.to_string_lossy(), 44);
                                let mode_badge = match entry.view_mode {
                                    ViewMode::Single => i18n::t().shelf_view_single_short,
                                    ViewMode::Spread => i18n::t().shelf_view_spread_short,
                                };

                                div()
                                    .id(("recent-row", idx))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .px(px(6.))
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .child(
                                        div()
                                            .id(("recent-pick", idx))
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .px(px(4.))
                                            .py(px(3.))
                                            .cursor_pointer()
                                            .on_click(move |_, window, cx| {
                                                e1.update(cx, |this, cx| {
                                                    this.load_folder(p_open.clone(), cx);
                                                    this.focus(window, cx);
                                                });
                                            })
                                            .child(icon(
                                                IconName::Folder,
                                                px(14.),
                                                theme.text_secondary,
                                            ))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(theme.text)
                                                    .child(display),
                                            )
                                            .child(
                                                div()
                                                    .px(px(6.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(theme.bg_tertiary)
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .text_xs()
                                                    .text_color(theme.text_secondary)
                                                    .child(mode_badge),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("recent-del", idx))
                                            .w(px(24.))
                                            .h(px(24.))
                                            .rounded(px(4.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(theme.danger_subtle))
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                e2.update(cx, |this, cx| {
                                                    {
                                                        let mut mgr = this.config_manager.lock();
                                                        mgr.config_mut()
                                                            .remove_recent_folder(&p_del);
                                                    }
                                                    this.save_config_async(cx);
                                                    cx.notify();
                                                });
                                            })
                                            .child(icon(IconName::X, px(13.), theme.text_muted)),
                                    )
                            })),
                            )
                            .when_some(scroll_metrics, |el, metrics| {
                                el.child(render_vertical_scrollbar(
                                    "recent-list-scrollbar",
                                    ScrollbarProps {
                                        metrics,
                                        track_pad_y: COMPACT_TRACK_PAD_Y_PX,
                                        is_hovered: scroll_hovered,
                                        is_dragging: scroll_dragging,
                                        theme,
                                    },
                                    move |hovered, _window, cx| {
                                        ent_hover.update(cx, |this, cx| {
                                            if this.recent_scroll.state.set_hovered(hovered) {
                                                cx.notify();
                                            }
                                        });
                                    },
                                    move |ev, _window, cx| {
                                        ent_down.update(cx, |this, cx| {
                                            if let Some(seek_y) = this.recent_scroll.state.begin_drag(
                                                f32::from(ev.position.y),
                                                scroll_origin_y,
                                                metrics,
                                            ) {
                                                this.recent_scroll.set_offset_y(seek_y);
                                            }
                                            cx.notify();
                                        });
                                    },
                                ))
                            })
                            .into_any_element()
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_search_dropdown(
        &mut self,
        cfg: &AppConfig,
        theme: ThemeTokens,
        cx: &Context<Self>,
    ) -> AnyElement {
        let current_query = self.search_input.read(cx).text().trim().to_string();
        let ent = cx.entity().clone();
        let ent_hover = ent.clone();
        let ent_down = ent.clone();
        let (scroll_metrics, scroll_origin_y) = self
            .search_scroll
            .metrics(COMPACT_TRACK_PAD_Y_PX, COMPACT_MIN_THUMB_HEIGHT_PX);
        let scroll_handle = self.search_scroll.handle.clone();
        let scroll_hovered = self.search_scroll.state.is_hovered();
        let scroll_dragging = self.search_scroll.state.is_dragging();
        let has_scrollbar = scroll_metrics.is_some();
        let mut seen = HashSet::new();
        let bookmarks: Vec<String> = cfg
            .search_bookmarks
            .iter()
            .filter(|q| seen.insert((*q).clone()))
            .cloned()
            .collect();
        let histories: Vec<String> = cfg
            .search_history
            .iter()
            .filter(|q| seen.insert((*q).clone()))
            .cloned()
            .collect();

        let mut flat_idx = 0usize;
        let has_books = !self.all_books.is_empty();
        let has_sort_btn = self.folder.is_some();
        let has_view_toggle = self.folder.is_some();
        let search_right_px = SORT_DROPDOWN_RIGHT_PX
            + if has_sort_btn {
                ICON_BTN_SIZE_PX + HEADER_GAP_PX
            } else {
                0.0
            }
            + if has_books {
                ICON_BTN_SIZE_PX + HEADER_GAP_PX
            } else {
                0.0
            }
            + if has_view_toggle {
                ICON_BTN_SIZE_PX + HEADER_GAP_PX
            } else {
                0.0
            };

        div()
            .id("search-history-menu")
            .absolute()
            .right(px(search_right_px))
            .top(px(DROPDOWN_TOP_PX))
            .w(px(290.))
            .p(px(6.))
            .rounded(px(8.))
            .bg(theme.surface_elevated)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_scroll(|_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("search-dropdown-scroll")
                            .track_scroll(&scroll_handle)
                            .w_full()
                            .max_h(px(448.))
                            .overflow_y_scroll()
                            .when(has_scrollbar, |el| el.pr(px(14.)))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                    .when(!bookmarks.is_empty(), |el| {
                        el.child(
                            div()
                                .px(px(8.))
                                .py(px(3.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child(i18n::t().shelf_favorites),
                        )
                        .children(bookmarks.iter().map(|kw| {
                            let idx = flat_idx;
                            flat_idx += 1;
                            let highlighted = self.search_dropdown_highlight == Some(idx)
                                || (!current_query.is_empty() && current_query == *kw);
                            let e_pick = ent.clone();
                            let e_unstar = ent.clone();
                            let kw_pick = kw.clone();
                            let kw_unstar = kw.clone();

                            div()
                                .id(("search-bm", idx))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .px(px(6.))
                                .py(px(4.))
                                .rounded(px(5.))
                                .when(highlighted, |s| s.bg(theme.accent_subtle))
                                .hover(|s| s.bg(theme.surface_hover))
                                .child(
                                    div()
                                        .id(("search-bm-pick", idx))
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                            cx.stop_propagation();
                                            e_pick.update(cx, |this, cx| {
                                                this.suppress_blur_history_once = true;
                                                this.apply_search_dropdown_choice(
                                                    &kw_pick,
                                                    Some(w),
                                                    cx,
                                                );
                                            });
                                        })
                                        .child(icon(
                                            IconName::StarFilled,
                                            px(13.),
                                            theme.warning_amber,
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.text)
                                                .child(kw.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("search-bm-del", idx))
                                        .w(px(22.))
                                        .h(px(22.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(theme.danger_subtle))
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            cx.stop_propagation();
                                            e_unstar.update(cx, |this, cx| {
                                                this.toggle_search_bookmark(&kw_unstar, cx);
                                            });
                                        })
                                        .child(icon(IconName::X, px(12.), theme.text_muted)),
                                )
                        }))
                    })
                    .when(!histories.is_empty(), |el| {
                        el.when(!bookmarks.is_empty(), |el2| {
                            el2.child(div().h(px(1.)).my(px(4.)).bg(theme.border_subtle))
                        })
                        .child(
                            div()
                                .px(px(8.))
                                .py(px(3.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child(i18n::t().shelf_search_history),
                        )
                        .children(histories.iter().map(|kw| {
                            let idx = flat_idx;
                            flat_idx += 1;
                            let highlighted = self.search_dropdown_highlight == Some(idx)
                                || (!current_query.is_empty() && current_query == *kw);
                            let e_pick = ent.clone();
                            let e_star = ent.clone();
                            let e_del = ent.clone();
                            let kw_pick = kw.clone();
                            let kw_star = kw.clone();
                            let kw_del = kw.clone();

                            div()
                                .id(("search-hist", idx))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .px(px(6.))
                                .py(px(4.))
                                .rounded(px(5.))
                                .when(highlighted, |s| s.bg(theme.accent_subtle))
                                .hover(|s| s.bg(theme.surface_hover))
                                .child(
                                    div()
                                        .id(("search-hist-pick", idx))
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                            cx.stop_propagation();
                                            e_pick.update(cx, |this, cx| {
                                                this.suppress_blur_history_once = true;
                                                this.apply_search_dropdown_choice(
                                                    &kw_pick,
                                                    Some(w),
                                                    cx,
                                                );
                                            });
                                        })
                                        .child(icon(IconName::Search, px(13.), theme.text_muted))
                                        .child(
                                            div()
                                                .flex_1()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.text)
                                                .child(kw.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("search-hist-star", idx))
                                        .w(px(22.))
                                        .h(px(22.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            cx.stop_propagation();
                                            e_star.update(cx, |this, cx| {
                                                this.toggle_search_bookmark(&kw_star, cx);
                                            });
                                        })
                                        .child(icon(
                                            IconName::Star,
                                            px(12.),
                                            theme.text_secondary,
                                        )),
                                )
                                .child(
                                    div()
                                        .id(("search-hist-del", idx))
                                        .w(px(22.))
                                        .h(px(22.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(theme.danger_subtle))
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            cx.stop_propagation();
                                            e_del.update(cx, |this, cx| {
                                                this.remove_search_history_item(&kw_del, cx);
                                            });
                                        })
                                        .child(icon(IconName::X, px(12.), theme.text_muted)),
                                )
                        }))
                    }),
                    )
                    .when_some(scroll_metrics, |el, metrics| {
                        el.child(render_vertical_scrollbar(
                            "search-dropdown-scrollbar",
                            ScrollbarProps {
                                metrics,
                                track_pad_y: COMPACT_TRACK_PAD_Y_PX,
                                is_hovered: scroll_hovered,
                                is_dragging: scroll_dragging,
                                theme,
                            },
                            move |hovered, _window, cx| {
                                ent_hover.update(cx, |this, cx| {
                                    if this.search_scroll.state.set_hovered(hovered) {
                                        cx.notify();
                                    }
                                });
                            },
                            move |ev, _window, cx| {
                                ent_down.update(cx, |this, cx| {
                                    if let Some(seek_y) = this.search_scroll.state.begin_drag(
                                        f32::from(ev.position.y),
                                        scroll_origin_y,
                                        metrics,
                                    ) {
                                        this.search_scroll.set_offset_y(seek_y);
                                    }
                                    cx.notify();
                                });
                            },
                        ))
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_sort_dropdown(
        &self,
        current: SortOrder,
        theme: ThemeTokens,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ent = cx.entity().clone();
        let ent_pick = ent.clone();
        let options = [
            (SortOrder::NameNatural, i18n::t().shelf_sort_name_full),
            (SortOrder::ModifiedDesc, i18n::t().shelf_sort_mod_desc_full),
            (SortOrder::ModifiedAsc, i18n::t().shelf_sort_mod_asc_full),
        ];

        let sort_right_px = SORT_DROPDOWN_RIGHT_PX
            + if !self.all_books.is_empty() {
                ICON_BTN_SIZE_PX + HEADER_GAP_PX
            } else {
                0.0
            };
        div()
            .id("sort-backdrop")
            .absolute()
            .inset_0()
            .on_scroll(|_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                ent.update(cx, |this, cx| {
                    this.sort_dropdown_open = false;
                    cx.notify();
                });
            })
            .child(
                div()
                    .absolute()
                    .right(px(sort_right_px))
                    .top(px(DROPDOWN_TOP_PX))
                    .w(px(195.))
                    .p(px(5.))
                    .rounded(px(8.))
                    .bg(theme.surface_elevated)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(options.into_iter().enumerate().map(|(i, (order, label))| {
                        let active = current == order;
                        let e = ent_pick.clone();
                        div()
                            .id(("sort-opt", i))
                            .debug_selector(move || format!("sort-opt-{i}"))
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .when(active, |s| s.bg(theme.accent_subtle))
                            .hover(|s| s.bg(theme.surface_hover))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                e.update(cx, |this, cx| this.set_sort_order(order, cx));
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active { theme.accent } else { theme.text })
                                    .child(label),
                            )
                            .when(active, |s| {
                                s.child(icon(IconName::Check, px(13.), theme.accent))
                            })
                    })),
            )
            .into_any_element()
    }
}
