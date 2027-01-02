use std::collections::HashSet;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{normalize_folder_path, AppConfig, RecentFolderEntry, SortOrder, ViewMode};

use super::super::ShelfView;
use super::{
    DROPDOWN_TOP_PX, HEADER_GAP_PX, ICON_BTN_SIZE_PX, RECENT_DROPDOWN_LEFT_PX,
    SORT_DROPDOWN_RIGHT_PX,
};
use crate::i18n;
use crate::shelf::dialogs::format_smart_path;
use crate::ui::icon::{icon, IconName};
use crate::ui::scrollbar::{
    render_vertical_scrollbar, ScrollbarProps, COMPACT_MIN_THUMB_HEIGHT_PX, COMPACT_TRACK_PAD_Y_PX,
};
use crate::ui::theme::ThemeTokens;

impl ShelfView {
    pub(in crate::shelf) fn render_recent_dropdown(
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

    pub(in crate::shelf) fn render_search_dropdown(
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

    pub(in crate::shelf) fn render_sort_dropdown(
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
