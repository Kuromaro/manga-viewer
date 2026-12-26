use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{
    extract_categorized_keywords, DuplicateBadgeInfo, DuplicateMatchReason, MangaBookItem,
};

use super::{ShelfEvent, ShelfView, CARD_INFO_HEIGHT_PX};
use crate::shelf::dialogs::BookContextMenuState;
use crate::ui::components::wrapped_tooltip_view;
use crate::i18n;
use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

const TITLE_TOOLTIP_MAX_WIDTH_PX: f32 = 360.0;

pub(super) struct BookCardProps<'a> {
    pub(super) pos: usize,
    pub(super) book: MangaBookItem,
    pub(super) thumb: Option<Arc<RenderImage>>,
    pub(super) is_thumb_failed: bool,
    pub(super) is_selected: bool,
    pub(super) is_multi_selected: bool,
    pub(super) dup_badge: Option<&'a DuplicateBadgeInfo>,
    pub(super) card_width: f32,
    pub(super) card_height: f32,
    pub(super) thumb_height: f32,
    pub(super) theme: ThemeTokens,
}

pub(super) fn render_book_card(
    props: BookCardProps<'_>,
    view_entity: &Entity<ShelfView>,
) -> AnyElement {
    let BookCardProps {
        pos,
        book,
        thumb,
        is_thumb_failed,
        is_selected,
        is_multi_selected,
        dup_badge,
        card_width,
        card_height,
        thumb_height,
        theme,
    } = props;
    let title = if book.metadata.title.is_empty() {
        book.file_name.clone()
    } else {
        book.metadata.title.clone()
    };

    let e_click = view_entity.clone();
    let e_rclick = view_entity.clone();
    let book_for_rclick = book.clone();
    let book_path_open = book.path.clone();
    let tooltip_text = book.file_name.clone();

    let media_badge = match book.media_type {
        1 => Some(
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(icon(IconName::PlayFilled, px(10.), rgb(0xf4f4f7)))
                .into_any_element(),
        ),
        2 => Some(
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(icon(IconName::PlayFilled, px(10.), rgb(0xf4f4f7)))
                .child(i18n::t().shelf_badge_ugoira)
                .into_any_element(),
        ),
        _ => book
            .page_count
            .map(|c| div().child(c.to_string()).into_any_element()),
    };

    let dup_overlay = dup_badge.map(|db| render_duplicate_badges(db, theme));
    let is_highlighted = is_selected || is_multi_selected;
    // GPUI の overflow_hidden() は角丸でクリップしないため、ボーダー幅を引いた内側半径を子要素にも適用する
    let thumb_radius = px(if is_highlighted { 8. } else { 9. });

    let hover_contact_shadow = BoxShadow {
        color: hsla(0., 0., 0., if theme.is_dark { 0.35 } else { 0.14 }),
        offset: point(px(0.), px(4.)),
        blur_radius: px(8.),
        spread_radius: px(0.),
        inset: false,
    };
    let hover_ambient_shadow = BoxShadow {
        color: hsla(0., 0., 0., if theme.is_dark { 0.50 } else { 0.22 }),
        offset: point(px(0.), px(12.)),
        blur_radius: px(28.),
        spread_radius: px(0.),
        inset: false,
    };

    div()
        .id(("book-card", pos))
        .debug_selector(move || format!("book-card-{pos}"))
        .relative()
        .flex()
        .flex_col()
        .w(px(card_width))
        .flex_shrink_0()
        .h(px(card_height))
        .rounded(px(10.))
        .overflow_hidden()
        .bg(if is_highlighted {
            theme.selected_bg
        } else {
            theme.card_bg
        })
        .when(is_highlighted, |el| {
            let hover_shadow = vec![
                BoxShadow {
                    color: theme.accent_subtle,
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(3.),
                    inset: false,
                },
                hover_contact_shadow.clone(),
                hover_ambient_shadow.clone(),
            ];
            el.border_2()
                .border_color(theme.accent)
                .shadow(vec![BoxShadow {
                    color: theme.accent_subtle,
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(3.),
                    inset: false,
                }])
                .hover(move |s| {
                    s.top(px(-4.))
                        .bg(theme.card_hover)
                        .border_color(theme.accent_hover)
                        .shadow(hover_shadow)
                })
        })
        .when(!is_highlighted, |el| {
            // レイアウトシフト 0 でフォーカス青枠（2px）と同じ太さに見せるため外側 1px リングを重ねる
            let hover_shadow = vec![
                BoxShadow {
                    color: theme.border_hover.into(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    inset: false,
                },
                hover_contact_shadow.clone(),
                hover_ambient_shadow.clone(),
            ];
            el.border_1()
                .border_color(theme.border)
                .shadow_sm()
                .hover(move |s| {
                    s.top(px(-4.))
                        .bg(theme.card_hover)
                        .border_color(theme.border_hover)
                        .shadow(hover_shadow)
                })
        })
        .cursor_pointer()
        .on_click(move |event, window, cx| {
            e_click.update(cx, |this, cx| {
                this.recent_dropdown_open = false;
                this.sort_dropdown_open = false;
                this.search_dropdown_open = false;
                let mods = event.modifiers();
                let ctrl = mods.control || mods.platform;
                let shift = mods.shift;
                if ctrl {
                    this.toggle_select_book_at(pos, cx);
                    this.focus(window, cx);
                } else if shift {
                    this.select_range_to(pos, cx);
                    this.focus(window, cx);
                } else {
                    this.select_single_book_at(pos);
                    this.focus(window, cx);
                    if event.click_count() >= 2 {
                        let p = book_path_open.clone();
                        this.emit_event(ShelfEvent::OpenBook(p), window, cx);
                    }
                }
                cx.notify();
            });
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            e_rclick.update(cx, |this, cx| {
                this.recent_dropdown_open = false;
                this.sort_dropdown_open = false;
                this.search_dropdown_open = false;
                let in_multi = this.selected_paths.len() >= 2
                    && this.selected_paths.contains(&book_for_rclick.path);
                if !in_multi {
                    this.select_single_book_at(pos);
                }
                this.focus(window, cx);
                let multi_count = if in_multi {
                    this.selected_paths.len()
                } else {
                    0
                };
                let ng = this.config_snapshot().ng_keywords;
                let keywords = if in_multi {
                    Vec::new()
                } else {
                    extract_categorized_keywords(&book_for_rclick.file_name, &ng)
                };
                this.context_menu = Some(BookContextMenuState {
                    book: book_for_rclick.clone(),
                    position: event.position,
                    keywords,
                    submenu_open: false,
                    multi_selected_count: multi_count,
                });
                cx.notify();
            });
        })
        // 表紙サムネイル枠 (1:1.42)
        .child(
            div()
                .relative()
                .w_full()
                .h(px(thumb_height))
                .rounded_t(thumb_radius)
                .bg(theme.bg_tertiary)
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(if let Some(t) = thumb {
                    img(t)
                        .size_full()
                        .rounded_t(thumb_radius)
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                } else if is_thumb_failed {
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .child(icon(
                            IconName::AlertTriangle,
                            px(26.),
                            Hsla::from(theme.text_muted).opacity(0.65),
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(Hsla::from(theme.text_muted).opacity(0.75))
                                .child(i18n::t().shelf_no_thumbnail),
                        )
                        .into_any_element()
                } else {
                    icon(
                        IconName::BookOpen,
                        px(34.),
                        Hsla::from(theme.text_muted).opacity(0.4),
                    )
                    .into_any_element()
                })
                .when_some(media_badge, |el, badge_content| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(6.))
                            .bottom(px(6.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme.card_thumb_overlay_bg)
                            .border_1()
                            .border_color(theme.card_thumb_overlay_border)
                            .shadow_sm()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xf4f4f7))
                            .child(badge_content),
                    )
                })
                .when(is_multi_selected, |el| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(6.))
                            .top(px(6.))
                            .w(px(22.))
                            .h(px(22.))
                            .rounded_full()
                            .bg(theme.accent)
                            .border_1()
                            .border_color(rgb(0xffffff))
                            .shadow_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconName::Check, px(13.), rgb(0xffffff))),
                    )
                })
                .when_some(dup_overlay, |el, dup_el| el.child(dup_el)),
        )
        // カード下部タイトル
        .child(
            div()
                .id(("book-card-title", pos))
                .w_full()
                .h(px(CARD_INFO_HEIGHT_PX))
                .px(px(10.))
                .py(px(7.))
                .overflow_hidden()
                .flex()
                .items_center()
                .tooltip(move |_, cx| {
                    wrapped_tooltip_view(tooltip_text.clone(), TITLE_TOOLTIP_MAX_WIDTH_PX, theme, cx)
                })
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_normal()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(px(17.))
                        .line_clamp(2)
                        .text_ellipsis()
                        .text_color(theme.text)
                        .child(title),
                ),
        )
        .into_any_element()
}

fn render_duplicate_badges(db: &DuplicateBadgeInfo, theme: ThemeTokens) -> AnyElement {
    div()
        .absolute()
        .left(px(6.))
        .top(px(6.))
        .right(px(6.))
        .flex()
        .flex_col()
        .items_start()
        .gap(px(4.))
        .child(
            div()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(5.))
                .bg(theme.dup_group_bg)
                .border_1()
                .border_color(theme.dup_group_border)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.dup_group_text)
                .child(format!("#{} ({})", db.group_id, db.formatted_size)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .children(db.reasons.iter().map(|reason| {
                    let s = i18n::t();
                    let (ic, bg, border, fg, label) = match reason {
                        DuplicateMatchReason::Size => (
                            IconName::HardDrive,
                            theme.dup_size_bg,
                            theme.dup_size_border,
                            theme.dup_size_text,
                            s.shelf_dup_reason_size,
                        ),
                        DuplicateMatchReason::Title => (
                            IconName::File,
                            theme.dup_title_bg,
                            theme.dup_title_border,
                            theme.dup_title_text,
                            s.shelf_dup_reason_title,
                        ),
                        DuplicateMatchReason::Visual => (
                            IconName::BookOpen,
                            theme.dup_visual_bg,
                            theme.dup_visual_border,
                            theme.dup_visual_text,
                            s.shelf_dup_reason_visual,
                        ),
                    };
                    div()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .bg(bg)
                        .border_1()
                        .border_color(border)
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .child(icon(ic, px(10.), fg))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child(label),
                        )
                })),
        )
        .into_any_element()
}
