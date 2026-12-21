use std::collections::HashSet;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{normalize_folder_path, AppConfig, RecentFolderEntry, SortOrder, ViewMode};

use super::{ShelfEvent, ShelfView};
use crate::shelf::dialogs::format_smart_path;
use crate::ui::components::{count_pill_badge, format_thousands, kbd_hint, ui_button, ButtonVariant};
use crate::ui::icon::{icon, spinning_icon, IconName};
use crate::ui::scrollbar::{
    render_vertical_scrollbar, ScrollbarProps, COMPACT_MIN_THUMB_HEIGHT_PX, COMPACT_TRACK_PAD_Y_PX,
};
use crate::ui::theme::ThemeTokens;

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
            .unwrap_or(cfg.spread_mode);

        let all_count = self.all_books.len();
        let filtered_count = self.filtered_indices.len();
        let count_text = if self.duplicate_mode {
            format!(
                "{} / {} 冊 ({} 組)",
                format_thousands(filtered_count),
                format_thousands(all_count),
                format_thousands(dup_group_count)
            )
        } else if !search_query.trim().is_empty() {
            format!(
                "{} / {} 冊",
                format_thousands(filtered_count),
                format_thousands(all_count)
            )
        } else {
            format!("{} 冊", format_thousands(all_count))
        };

        let sort_label = match cfg.sort_order {
            SortOrder::NameNatural => "名前順",
            SortOrder::ModifiedDesc => "更新新しい順",
            SortOrder::ModifiedAsc => "更新古い順",
        };

        let search_focused = self.search_input.read(cx).focus_handle(cx).is_focused(window);
        let search_active = search_focused || self.search_dropdown_open;

        let q_for_star = search_query.to_string();

        div()
            .w_full()
            .px(px(16.))
            .py(px(10.))
            .bg(theme.surface)
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            // 左セクション: フォルダ選択・履歴ドロップダウン・表示モード・冊数バッジ
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(ui_button(
                                "btn-open-folder",
                                "",
                                Some(IconName::FolderOpen),
                                ButtonVariant::Icon,
                                false,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.open_folder_picker(window, cx);
                                }),
                            )),
                    )
                    .when(self.folder.is_some() || other_recents_count > 0, |el| {
                        let label = if current_folder_str.is_empty() {
                            "最近開いたフォルダを選択...".to_string()
                        } else {
                            format_smart_path(&current_folder_str, 48)
                        };
                        let clickable = other_recents_count > 0;
                        el.child(
                            div()
                                .id("btn-recent-folders")
                                .flex_1()
                                .min_w(px(120.))
                                .max_w(px(560.))
                                .px(px(10.))
                                .py(px(6.))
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
                    .when(self.folder.is_some() && all_count > 0, |el| {
                        let (vm_icon, vm_label) = match current_folder_mode {
                            ViewMode::Single => (IconName::File, "単頁"),
                            ViewMode::Spread => (IconName::BookOpen, "見開き"),
                        };
                        el.child(
                            div()
                                .flex_shrink_0()
                                .child(ui_button(
                                    "btn-folder-view-mode",
                                    vm_label,
                                    Some(vm_icon),
                                    ButtonVariant::Secondary,
                                    false,
                                    theme,
                                    cx.listener(|this, _, window, cx| {
                                        this.toggle_current_folder_view_mode(window, cx);
                                    }),
                                )),
                        )
                    })
                    .when(all_count > 0, |el| {
                        el.child(div().flex_shrink_0().child(count_pill_badge(count_text, theme)))
                    }),
            )
            // 右セクション: 重複チェック・検索バー・ソート・設定
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .flex_shrink_0()
                    .when(all_count > 0, |el| {
                        el.child(
                            div()
                                .id("btn-dup-check")
                                .px(px(11.))
                                .py(px(6.))
                                .rounded(px(6.))
                                .bg(if self.duplicate_mode {
                                    theme.accent_subtle
                                } else {
                                    Hsla::from(theme.bg_tertiary)
                                })
                                .border_1()
                                .border_color(if self.duplicate_mode {
                                    theme.accent
                                } else {
                                    theme.border
                                })
                                .hover(|s| {
                                    if self.duplicate_mode {
                                        s
                                    } else {
                                        s.bg(theme.surface_hover)
                                            .border_color(theme.border_hover)
                                    }
                                })
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if self.duplicate_mode {
                                    theme.accent
                                } else {
                                    theme.text
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_duplicate_mode(cx);
                                }))
                                .child(if self.is_checking_duplicates {
                                    spinning_icon(IconName::RefreshCw, px(14.), theme.accent)
                                        .into_any_element()
                                } else {
                                    icon(
                                        IconName::Copy,
                                        px(14.),
                                        if self.duplicate_mode {
                                            theme.accent
                                        } else {
                                            theme.text_secondary
                                        },
                                    )
                                    .into_any_element()
                                })
                                .child(if self.is_checking_duplicates {
                                    "判定中..."
                                } else {
                                    "重複チェック"
                                }),
                        )
                    })
                    // 検索ボックス
                    .child(
                        div()
                            .id("search-box-shell")
                            .w(px(230.))
                            .h(px(34.))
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
                    // ソート選択カスタムドロップダウン
                    .child(
                        div()
                            .id("btn-sort-dropdown")
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(theme.bg_tertiary)
                            .border_1()
                            .border_color(if self.sort_dropdown_open {
                                theme.accent
                            } else {
                                theme.border
                            })
                            .hover(|s| {
                                s.bg(theme.surface_hover)
                                    .border_color(theme.border_hover)
                            })
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sort_dropdown_open = !this.sort_dropdown_open;
                                this.recent_dropdown_open = false;
                                this.search_dropdown_open = false;
                                cx.notify();
                            }))
                            .child(icon(IconName::ArrowUpDown, px(13.), theme.text_muted))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(sort_label),
                            )
                            .child(icon(IconName::ChevronDown, px(12.), theme.text_muted)),
                    )
                    // 設定ボタン
                    .child(ui_button(
                        "btn-settings",
                        "",
                        Some(IconName::Settings),
                        ButtonVariant::Icon,
                        false,
                        theme,
                        cx.listener(|this, _, window, cx| {
                            this.recent_dropdown_open = false;
                            this.sort_dropdown_open = false;
                            this.search_dropdown_open = false;
                            this.emit_event(ShelfEvent::OpenSettings, window, cx);
                        }),
                    )),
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
                    .left(px(58.))
                    .top(px(52.))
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
                            .child("他の最近開いたフォルダはありません")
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
                                    ViewMode::Single => "単頁",
                                    ViewMode::Spread => "見開き",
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

        div()
            .id("search-history-menu")
            .absolute()
            .right(px(196.))
            .top(px(52.))
            .w(px(290.))
            .max_h(px(460.))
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
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("search-dropdown-scroll")
                            .track_scroll(&scroll_handle)
                            .size_full()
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
                                .child("お気に入り"),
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
                                .child("検索履歴"),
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
            (SortOrder::NameNatural, "名前 (昇順)"),
            (SortOrder::ModifiedDesc, "更新日時 (新しい順)"),
            (SortOrder::ModifiedAsc, "更新日時 (古い順)"),
        ];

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
                    .right(px(58.))
                    .top(px(52.))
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
