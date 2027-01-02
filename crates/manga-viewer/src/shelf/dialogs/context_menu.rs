use super::*;

/// 右クリックコンテキストメニューの状態
#[derive(Clone)]
pub struct BookContextMenuState {
    pub book: MangaBookItem,
    pub position: Point<Pixels>,
    pub keywords: Vec<CategorizedKeyword>,
    pub submenu_open: bool,
    pub multi_selected_count: usize,
}

pub enum ContextMenuAction {
    OpenBook(PathBuf),
    RenameBook(MangaBookItem),
    BatchRename,
    BatchDelete,
    ClearSelection,
    RevealInExplorer(PathBuf),
    DeleteBook(MangaBookItem),
    SearchKeyword { keyword: String, append_and: bool },
    HoverMainItem(bool),
    Dismiss,
}


pub fn render_context_menu(
    state: &BookContextMenuState,
    viewport: Size<Pixels>,
    submenu_scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    on_action: impl Fn(ContextMenuAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let menu_w = px(230.);
    let est_h = px(180.);
    let x = state
        .position
        .x
        .min((viewport.width - menu_w - px(12.)).max(px(8.)))
        .max(px(8.));
    let y = state
        .position
        .y
        .min((viewport.height - est_h - px(12.)).max(px(8.)))
        .max(px(8.));

    let submenu_w = px(268.);
    let flip_left = f32::from(x + menu_w + submenu_w) > f32::from(viewport.width) - 12.0;
    let submenu_x = if flip_left {
        (x - submenu_w + px(4.)).max(px(8.))
    } else {
        x + menu_w - px(4.)
    };
    let submenu_est_h = px(((state.keywords.len().min(10) as f32) * 30.0 + 44.0).min(360.0));
    let flip_up = f32::from(y + px(40.) + submenu_est_h) > f32::from(viewport.height) - 12.0;
    let submenu_y = if flip_up {
        (viewport.height - submenu_est_h - px(12.)).max(px(8.))
    } else {
        y + px(34.)
    };

    let cb_bg_l = on_action.clone();
    let cb_bg_r = on_action.clone();
    let cb_bg_m = on_action.clone();
    let cb_bg_s = on_action.clone();
    let cb_open = on_action.clone();
    let cb_rename = on_action.clone();
    let cb_reveal = on_action.clone();
    let cb_delete = on_action.clone();
    let cb_hover_close = on_action.clone();
    let cb_hover_open = on_action.clone();

    let path_open = state.book.path.clone();
    let book_rename = state.book.clone();
    let path_reveal = state.book.path.clone();
    let book_delete = state.book.clone();
    let has_keywords = !state.keywords.is_empty();

    if state.multi_selected_count >= 2 {
        let cb_batch_rename = on_action.clone();
        let cb_clear = on_action.clone();
        let cb_batch_delete = on_action;
        return div()
            .id("ctx-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                cb_bg_l(ContextMenuAction::Dismiss, w, cx);
            })
            .on_mouse_down(MouseButton::Right, move |_, w, cx| {
                cb_bg_r(ContextMenuAction::Dismiss, w, cx);
            })
            .on_mouse_down(MouseButton::Middle, move |_, w, cx| {
                cb_bg_m(ContextMenuAction::Dismiss, w, cx);
            })
            .on_scroll(move |_, w, cx| {
                cb_bg_s(ContextMenuAction::Dismiss, w, cx);
            })
            .child(
                div()
                    .absolute()
                    .left(x)
                    .top(y)
                    .w(menu_w)
                    .p(px(5.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(5.))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child(i18n::fmt_ctx_selected_count(state.multi_selected_count)),
                    )
                    .child(ctx_menu_row(
                        CtxMenuRowProps {
                            id: "ctx-batch-rename".into(),
                            ic: IconName::Edit,
                            label: i18n::t().shelf_ctx_batch_rename,
                            shortcut: Some("F2"),
                            is_danger: false,
                            disabled: false,
                            theme,
                        },
                        None,
                        move |w, cx| {
                            cb_batch_rename(ContextMenuAction::BatchRename, w, cx);
                        },
                    ))
                    .child(ctx_menu_row(
                        CtxMenuRowProps {
                            id: "ctx-clear-selection".into(),
                            ic: IconName::X,
                            label: i18n::t().shelf_ctx_clear_selection,
                            shortcut: Some("Esc"),
                            is_danger: false,
                            disabled: false,
                            theme,
                        },
                        None,
                        move |w, cx| {
                            cb_clear(ContextMenuAction::ClearSelection, w, cx);
                        },
                    ))
                    .child(div().h(px(1.)).my(px(2.)).bg(theme.border_subtle))
                    .child(ctx_menu_row(
                        CtxMenuRowProps {
                            id: "ctx-batch-delete".into(),
                            ic: IconName::Trash,
                            label: i18n::t().key_shelf_delete_book,
                            shortcut: Some("Del"),
                            is_danger: true,
                            disabled: false,
                            theme,
                        },
                        None,
                        move |w, cx| {
                            cb_batch_delete(ContextMenuAction::BatchDelete, w, cx);
                        },
                    )),
            )
            .into_any_element();
    }

    div()
        .id("ctx-menu-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            cb_bg_l(ContextMenuAction::Dismiss, w, cx);
        })
        .on_mouse_down(MouseButton::Right, move |_, w, cx| {
            cb_bg_r(ContextMenuAction::Dismiss, w, cx);
        })
        .on_mouse_down(MouseButton::Middle, move |_, w, cx| {
            cb_bg_m(ContextMenuAction::Dismiss, w, cx);
        })
        .on_scroll(move |_, w, cx| {
            cb_bg_s(ContextMenuAction::Dismiss, w, cx);
        })
        .child(
            div()
                .absolute()
                .left(x)
                .top(y)
                .w(menu_w)
                .p(px(5.))
                .rounded(px(8.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_down(MouseButton::Right, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(ctx_menu_row(
                    CtxMenuRowProps {
                        id: "ctx-open".into(),
                        ic: IconName::BookOpen,
                        label: i18n::t().shelf_ctx_open,
                        shortcut: None,
                        is_danger: false,
                        disabled: false,
                        theme,
                    },
                    Some({
                        let cb = cb_hover_close.clone();
                        Box::new(move |hovered, w, cx| {
                            if hovered {
                                cb(ContextMenuAction::HoverMainItem(false), w, cx);
                            }
                        })
                    }),
                    move |w, cx| {
                        cb_open(ContextMenuAction::OpenBook(path_open.clone()), w, cx);
                    },
                ))
                .child(
                    div()
                        .id("ctx-filter-sub")
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .when(!has_keywords, |el| el.opacity(0.45))
                        .when(has_keywords, |el| {
                            el.cursor_pointer()
                                .when(state.submenu_open, |s| s.bg(theme.surface_hover))
                                .hover(|s| s.bg(theme.surface_hover))
                                .on_hover(move |&hovered, w, cx| {
                                    if hovered {
                                        cb_hover_open(ContextMenuAction::HoverMainItem(true), w, cx);
                                    }
                                })
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(icon(IconName::Search, px(14.), theme.text_secondary))
                                .child(div().text_xs().text_color(theme.text).child(i18n::t().shelf_ctx_filter)),
                        )
                        .child(icon(IconName::ChevronRight, px(12.), theme.text_muted)),
                )
                .child(ctx_menu_row(
                    CtxMenuRowProps {
                        id: "ctx-rename".into(),
                        ic: IconName::Edit,
                        label: i18n::t().shelf_ctx_rename,
                        shortcut: Some("F2"),
                        is_danger: false,
                        disabled: false,
                        theme,
                    },
                    Some({
                        let cb = cb_hover_close.clone();
                        Box::new(move |hovered, w, cx| {
                            if hovered {
                                cb(ContextMenuAction::HoverMainItem(false), w, cx);
                            }
                        })
                    }),
                    move |w, cx| {
                        cb_rename(ContextMenuAction::RenameBook(book_rename.clone()), w, cx);
                    },
                ))
                .child(ctx_menu_row(
                    CtxMenuRowProps {
                        id: "ctx-reveal".into(),
                        ic: IconName::FolderOpen,
                        label: i18n::t().shelf_ctx_reveal,
                        shortcut: Some("Ctrl+E"),
                        is_danger: false,
                        disabled: false,
                        theme,
                    },
                    Some({
                        let cb = cb_hover_close.clone();
                        Box::new(move |hovered, w, cx| {
                            if hovered {
                                cb(ContextMenuAction::HoverMainItem(false), w, cx);
                            }
                        })
                    }),
                    move |w, cx| {
                        cb_reveal(ContextMenuAction::RevealInExplorer(path_reveal.clone()), w, cx);
                    },
                ))
                .child(div().h(px(1.)).my(px(2.)).bg(theme.border_subtle))
                .child(ctx_menu_row(
                    CtxMenuRowProps {
                        id: "ctx-delete".into(),
                        ic: IconName::Trash,
                        label: i18n::t().key_shelf_delete_book,
                        shortcut: Some("Del"),
                        is_danger: true,
                        disabled: false,
                        theme,
                    },
                    Some({
                        let cb = cb_hover_close;
                        Box::new(move |hovered, w, cx| {
                            if hovered {
                                cb(ContextMenuAction::HoverMainItem(false), w, cx);
                            }
                        })
                    }),
                    move |w, cx| {
                        cb_delete(ContextMenuAction::DeleteBook(book_delete.clone()), w, cx);
                    },
                )),
        )
        .when(state.submenu_open && has_keywords, |el| {
            let kw_rows = state.keywords.iter().take(16).enumerate().map(|(idx, kw)| {
                let cb = on_action.clone();
                let kw_text = kw.text.clone();
                let (cat_icon, cat_color) = keyword_category_style(kw.category, theme);
                div()
                    .id(("ctx-kw", idx))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .hover(|s| s.bg(theme.surface_hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                        cx.stop_propagation();
                        let append_and = ev.modifiers.control || ev.modifiers.platform;
                        cb(
                            ContextMenuAction::SearchKeyword {
                                keyword: kw_text.clone(),
                                append_and,
                            },
                            w,
                            cx,
                        );
                    })
                    .child(icon(cat_icon, px(13.), cat_color))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(theme.text)
                            .child(format_keyword_label(&kw.text)),
                    )
            });

            el.child(
                div()
                    .id("ctx-submenu-panel")
                    .absolute()
                    .left(submenu_x)
                    .top(submenu_y)
                    .w(submenu_w)
                    .max_h(px(360.))
                    .p(px(5.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        attach_popup_scrollbar(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .child(
                                    div()
                                        .id("ctx-submenu-scroll")
                                        .track_scroll(&submenu_scrollbar.handle)
                                        .size_full()
                                        .overflow_y_scroll()
                                        .when(submenu_scrollbar.metrics.is_some(), |el| {
                                            el.pr(px(14.))
                                        })
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.))
                                        .children(kw_rows),
                                ),
                            "ctx-submenu-scrollbar",
                            &submenu_scrollbar,
                            theme,
                        ),
                    ),
            )
        })
        .into_any_element()
}

type HoverCallback = Box<dyn Fn(bool, &mut Window, &mut App) + 'static>;

struct CtxMenuRowProps {
    id: ElementId,
    ic: IconName,
    label: &'static str,
    shortcut: Option<&'static str>,
    is_danger: bool,
    disabled: bool,
    theme: ThemeTokens,
}

fn ctx_menu_row(
    props: CtxMenuRowProps,
    on_hover: Option<HoverCallback>,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let CtxMenuRowProps {
        id,
        ic,
        label,
        shortcut,
        is_danger,
        disabled,
        theme,
    } = props;
    let fg = if is_danger {
        theme.danger
    } else {
        theme.text
    };
    let ic_col = if is_danger {
        theme.danger
    } else {
        theme.text_secondary
    };

    div()
        .id(id)
        .px(px(10.))
        .py(px(7.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .when(disabled, |el| el.opacity(0.45))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.surface_hover))
                .when_some(on_hover, |el, h_cb| {
                    el.on_hover(move |&hovered, w, cx| h_cb(hovered, w, cx))
                })
                .on_click(move |_, w, cx| on_click(w, cx))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(ic, px(14.), ic_col))
                .child(div().text_xs().text_color(fg).child(label)),
        )
        .when_some(shortcut, |el, sc| {
            el.child(div().text_xs().text_color(theme.text_muted).child(sc))
        })
        .into_any_element()
}
