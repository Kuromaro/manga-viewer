use super::*;

/// 削除確認モーダル（1件・複数件共通）の状態
pub struct DeleteConfirmModalState {
    pub books: Vec<MangaBookItem>,
    pub focused_button: ConfirmButton,
}

impl DeleteConfirmModalState {
    pub fn new(books: Vec<MangaBookItem>) -> Self {
        Self {
            books,
            focused_button: ConfirmModalState::default_focus(true),
        }
    }

    pub fn handle_key(&mut self, key: &str, has_cmd_mod: bool) -> ConfirmKeyResult {
        if has_cmd_mod {
            return ConfirmKeyResult::Ignored;
        }
        match key {
            "escape" => ConfirmKeyResult::Cancel,
            "left" | "right" | "tab" => {
                self.focused_button = match self.focused_button {
                    ConfirmButton::Cancel => ConfirmButton::Confirm,
                    ConfirmButton::Confirm => ConfirmButton::Cancel,
                };
                ConfirmKeyResult::FocusChanged
            }
            "enter" | "space" => match self.focused_button {
                ConfirmButton::Cancel => ConfirmKeyResult::Cancel,
                ConfirmButton::Confirm => ConfirmKeyResult::Confirm,
            },
            _ => ConfirmKeyResult::Ignored,
        }
    }
}

pub enum DeleteConfirmAction {
    Confirm,
    Cancel,
}

pub fn render_delete_confirm_modal(
    state: &DeleteConfirmModalState,
    scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    on_action: impl Fn(DeleteConfirmAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let s = i18n::t();
    let count = state.books.len();
    let is_single = count == 1;

    let cb_close = on_action.clone();
    let cb_cancel = on_action.clone();
    let cb_confirm = on_action;

    let title = if is_single {
        s.shelf_delete_title
    } else {
        s.shelf_batch_delete_title
    };
    let desc = if is_single {
        s.shelf_delete_confirm_single_desc.to_string()
    } else {
        i18n::fmt_delete_confirm_batch_desc(count)
    };

    const MAX_DELETE_DISPLAY_ROWS: usize = 200;
    let remaining_delete_rows = count.saturating_sub(MAX_DELETE_DISPLAY_ROWS);
    let mut target_rows: Vec<AnyElement> = state
        .books
        .iter()
        .take(MAX_DELETE_DISPLAY_ROWS)
        .enumerate()
        .map(|(idx, book)| {
            div()
                .id(("delete-target-row", idx))
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(px(17.))
                        .text_color(theme.text)
                        .child(book.file_name.clone()),
                )
                .into_any_element()
        })
        .collect();
    if remaining_delete_rows > 0 {
        target_rows.push(
            div()
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .text_xs()
                .text_color(theme.text_muted)
                .child(format!("... (+{})", remaining_delete_rows))
                .into_any_element(),
        );
    }

    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .text_sm()
                .line_height(px(20.))
                .text_color(theme.text_secondary)
                .child(desc),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_secondary)
                                .child(s.shelf_delete_target_header),
                        )
                        .when(!is_single, |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(i18n::fmt_ctx_selected_count(count)),
                            )
                        }),
                )
                .child(
                    attach_popup_scrollbar(
                        div()
                            .relative()
                            .w_full()
                            .rounded(px(8.))
                            .bg(theme.bg_tertiary)
                            .border_1()
                            .border_color(theme.border)
                            .p(px(6.))
                            .child(
                                div()
                                    .id("delete-targets-scroll")
                                    .track_scroll(&scrollbar.handle)
                                    .max_h(px(260.))
                                    .overflow_y_scroll()
                                    .when(scrollbar.metrics.is_some(), |el| el.pr(px(14.)))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .children(target_rows),
                            ),
                        "delete-targets-scrollbar",
                        &scrollbar,
                        theme,
                    ),
                ),
        )
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(focus_ring_wrap(
            state.focused_button == ConfirmButton::Cancel,
            theme,
            ui_button(
                "confirm-cancel-btn",
                s.cancel,
                None,
                ButtonVariant::Secondary,
                false,
                theme,
                move |_, w, cx| cb_cancel(DeleteConfirmAction::Cancel, w, cx),
            ),
        ))
        .child(focus_ring_wrap(
            state.focused_button == ConfirmButton::Confirm,
            theme,
            ui_button(
                "confirm-ok-btn",
                s.shelf_delete_confirm,
                Some(IconName::Trash),
                ButtonVariant::Danger,
                false,
                theme,
                move |_, w, cx| cb_confirm(DeleteConfirmAction::Confirm, w, cx),
            ),
        ))
        .into_any_element();

    modal_shell(
        ModalShellProps {
            id: "delete-confirm-modal".into(),
            width: px(540.),
            title: title.into(),
            title_icon: IconName::AlertTriangle,
            spin_icon: false,
            icon_color: Hsla::from(theme.danger),
            close_enabled: true,
            theme,
        },
        move |w, cx| cb_close(DeleteConfirmAction::Cancel, w, cx),
        body,
        Some(footer),
    )
}
