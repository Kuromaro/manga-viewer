use super::*;

/// 重複チェック前サムネイル生成モーダルのキーボードフォーカス対象
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicatePreGenFocus {
    Cancel,
    Start,
}

/// 重複チェック前サムネイル生成プログレスモーダルの状態
#[derive(Clone)]
pub struct DuplicatePreGenModalState {
    pub total_books: usize,
    pub pending_count: usize,
    pub processed_count: usize,
    pub failed_count: usize,
    pub is_generating: bool,
    pub is_cancelling: bool,
    pub focused_button: DuplicatePreGenFocus,
}

impl DuplicatePreGenModalState {
    pub fn toggle_focus(&mut self) {
        self.focused_button = match self.focused_button {
            DuplicatePreGenFocus::Cancel => DuplicatePreGenFocus::Start,
            DuplicatePreGenFocus::Start => DuplicatePreGenFocus::Cancel,
        };
    }

    pub fn handle_key(
        &mut self,
        key: &str,
        has_cmd_mod: bool,
    ) -> (bool, Option<DuplicatePreGenAction>) {
        if has_cmd_mod {
            return (false, None);
        }
        if self.is_generating {
            return match key {
                "escape" | "enter" | "space" if !self.is_cancelling => {
                    (false, Some(DuplicatePreGenAction::CancelGeneration))
                }
                _ => (false, None),
            };
        }
        match key {
            "escape" => (false, Some(DuplicatePreGenAction::Close)),
            "left" | "right" | "tab" => {
                self.toggle_focus();
                (true, None)
            }
            "enter" | "space" => {
                let action = match self.focused_button {
                    DuplicatePreGenFocus::Cancel => DuplicatePreGenAction::Close,
                    DuplicatePreGenFocus::Start => DuplicatePreGenAction::StartGeneration,
                };
                (false, Some(action))
            }
            _ => (false, None),
        }
    }
}

pub enum DuplicatePreGenAction {
    StartGeneration,
    CancelGeneration,
    Close,
}

pub fn render_duplicate_pregen_modal(
    state: &DuplicatePreGenModalState,
    theme: ThemeTokens,
    on_action: impl Fn(DuplicatePreGenAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let cb_start = on_action.clone();
    let cb_cancel_gen = on_action.clone();
    let cb_close = on_action.clone();
    let cb_cancel = on_action;

    let pending = state.pending_count;
    let clamped = state.processed_count.min(pending);
    let percent = if pending == 0 {
        0
    } else if clamped >= pending {
        100
    } else {
        ((clamped as f32 / pending as f32) * 100.0)
            .floor()
            .min(99.0) as usize
    };

    let body = if !state.is_generating {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_sm()
                    .line_height(px(20.))
                    .text_color(theme.text_secondary)
                    .child(i18n::t().shelf_dup_prep_desc),
            )
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(theme.bg_tertiary)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(i18n::t().shelf_dup_prep_missing_label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.text)
                                    .child(i18n::fmt_dup_missing_of_total(
                                        &format_thousands(pending),
                                        state.total_books,
                                        &format_thousands(state.total_books),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon(IconName::HardDrive, px(13.), theme.text_muted))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(i18n::t().shelf_dup_prep_cache_note),
                            ),
                    ),
            )
            .into_any_element()
    } else {
        let ratio = if pending == 0 {
            0.0
        } else {
            (clamped as f32 / pending as f32).clamp(0.0, 1.0)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.text_secondary)
                    .child(if state.is_cancelling {
                        i18n::t().shelf_dup_prep_cancelling
                    } else {
                        i18n::t().shelf_dup_prep_running
                    }),
            )
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(theme.bg_tertiary)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(i18n::fmt_dup_missing_of_total(
                                        &format_thousands(clamped),
                                        pending,
                                        &format_thousands(pending),
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.accent)
                                    .child(format!("{}%", percent)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(8.))
                            .rounded_full()
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(ratio))
                                    .rounded_full()
                                    .bg(theme.accent),
                            ),
                    )
                    .when(state.failed_count > 0, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.warning_amber)
                                .child(i18n::fmt_dup_skipped(state.failed_count)),
                        )
                    }),
            )
            .into_any_element()
    };

    let footer = if !state.is_generating {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(focus_ring_wrap(
                state.focused_button == DuplicatePreGenFocus::Cancel,
                theme,
                ui_button(
                    "pregen-cancel",
                    i18n::t().cancel,
                    None,
                    ButtonVariant::Secondary,
                    false,
                    theme,
                    move |_, w, cx| cb_cancel(DuplicatePreGenAction::Close, w, cx),
                ),
            ))
            .child(focus_ring_wrap(
                state.focused_button == DuplicatePreGenFocus::Start,
                theme,
                ui_button(
                    "pregen-start",
                    i18n::t().shelf_dup_prep_start,
                    None,
                    ButtonVariant::Primary,
                    false,
                    theme,
                    move |_, w, cx| cb_start(DuplicatePreGenAction::StartGeneration, w, cx),
                ),
            ))
            .into_any_element()
    } else {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(focus_ring_wrap(
                !state.is_cancelling,
                theme,
                ui_button(
                    "pregen-abort",
                    if state.is_cancelling {
                        i18n::t().shelf_dup_prep_aborting
                    } else {
                        i18n::t().shelf_dup_prep_abort
                    },
                    None,
                    ButtonVariant::Secondary,
                    state.is_cancelling,
                    theme,
                    move |_, w, cx| cb_cancel_gen(DuplicatePreGenAction::CancelGeneration, w, cx),
                ),
            ))
            .into_any_element()
    };

    modal_shell(
        ModalShellProps {
            id: "duplicate-pregen-modal".into(),
            width: px(480.),
            title: if state.is_generating {
                i18n::t().shelf_dup_prep_title_running
            } else {
                i18n::t().shelf_dup_prep_title_idle
            }
            .into(),
            title_icon: if state.is_generating {
                IconName::RefreshCw
            } else {
                IconName::Copy
            },
            spin_icon: state.is_generating,
            icon_color: Hsla::from(theme.accent),
            close_enabled: !state.is_generating,
            theme,
        },
        move |w, cx| cb_close(DuplicatePreGenAction::Close, w, cx),
        body,
        Some(footer),
    )
}
