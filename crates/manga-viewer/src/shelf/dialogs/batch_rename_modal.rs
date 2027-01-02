use super::*;

/// 一括リネームモーダルの状態
pub struct BatchRenameModalState {
    pub selected_books: Vec<MangaBookItem>,
    pub mode: BatchRenameMode,
    pub find_input: Entity<TextInput>,
    pub replace_input: Entity<TextInput>,
    pub prefix_input: Entity<TextInput>,
    pub suffix_input: Entity<TextInput>,
    pub common_tokens: Vec<String>,
    pub selected_common_token_idx: Option<usize>,
    pub common_replace_input: Entity<TextInput>,
    pub cached_preview: Option<crate::shelf::batch_rename::BatchRenamePreview>,
}

impl BatchRenameModalState {
    pub fn params(&self, cx: &App) -> BatchRenameParams {
        BatchRenameParams {
            find: self.find_input.read(cx).text().to_string(),
            replace: self.replace_input.read(cx).text().to_string(),
            prefix: self.prefix_input.read(cx).text().to_string(),
            suffix: self.suffix_input.read(cx).text().to_string(),
            selected_common_token: self
                .selected_common_token_idx
                .and_then(|idx| self.common_tokens.get(idx).cloned()),
            common_token_replacement: self.common_replace_input.read(cx).text().to_string(),
        }
    }

    pub fn recompute_preview(&mut self, all_books: &[MangaBookItem], cx: &App) {
        let params = self.params(cx);
        self.cached_preview = Some(build_batch_rename_preview(
            &self.selected_books,
            all_books,
            self.mode,
            &params,
        ));
    }
}

pub enum BatchRenameAction {
    SwitchMode(BatchRenameMode),
    SelectCommonToken(usize),
    Confirm,
    Cancel,
}

pub(super) fn select_batch_preview_display_rows(
    rows: &[crate::shelf::batch_rename::BatchRenamePreviewRow],
    max_rows: usize,
) -> (Vec<&crate::shelf::batch_rename::BatchRenamePreviewRow>, usize) {
    let remaining = rows.len().saturating_sub(max_rows);
    let display_rows = if remaining > 0 {
        rows.iter()
            .filter(|r| r.error.is_some())
            .chain(rows.iter().filter(|r| r.error.is_none()))
            .take(max_rows)
            .collect()
    } else {
        rows.iter().collect()
    };
    (display_rows, remaining)
}

pub fn render_batch_rename_modal(
    state: &BatchRenameModalState,
    all_books: &[MangaBookItem],
    scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    cx: &App,
    on_action: impl Fn(BatchRenameAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let fallback_preview;
    let preview = match state.cached_preview.as_ref() {
        Some(p) => p,
        None => {
            let params = state.params(cx);
            fallback_preview =
                build_batch_rename_preview(&state.selected_books, all_books, state.mode, &params);
            &fallback_preview
        }
    };
    let can_submit = preview.can_submit();
    let s = i18n::t();

    let cb_close = on_action.clone();
    let cb_cancel = on_action.clone();
    let cb_confirm = on_action.clone();

    let modes = [
        (BatchRenameMode::Replace, s.shelf_batch_rename_mode_replace),
        (BatchRenameMode::Affix, s.shelf_batch_rename_mode_affix),
        (BatchRenameMode::CleanFormat, s.shelf_batch_rename_mode_clean),
        (BatchRenameMode::CommonToken, s.shelf_batch_rename_mode_common),
    ];

    let mode_tabs = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .p(px(4.))
        .rounded(px(8.))
        .bg(theme.bg_tertiary)
        .border_1()
        .border_color(theme.border)
        .children(modes.into_iter().enumerate().map(|(idx, (mode, label))| {
            let active = state.mode == mode;
            let cb = on_action.clone();
            div()
                .id(("batch-rename-tab", idx))
                .debug_selector(move || format!("batch-rename-tab-{idx}"))
                .flex_1()
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .text_xs()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme.text
                } else {
                    theme.text_secondary
                })
                .bg(if active {
                    Hsla::from(theme.surface_elevated)
                } else {
                    gpui::transparent_black()
                })
                .when(active, |el| el.border_1().border_color(theme.border_hover))
                .cursor_pointer()
                .hover(|st| {
                    st.bg(if active {
                        theme.surface_elevated
                    } else {
                        theme.surface_hover
                    })
                })
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                    cx.stop_propagation();
                    cb(BatchRenameAction::SwitchMode(mode), w, cx);
                })
                .child(label)
        }));

    let controls = match state.mode {
        BatchRenameMode::Replace => div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_find_label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(state.find_input.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_replace_label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(state.replace_input.clone()),
                    ),
            )
            .into_any_element(),
        BatchRenameMode::Affix => div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_prefix_label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(state.prefix_input.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_suffix_label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(state.suffix_input.clone()),
                    ),
            )
            .into_any_element(),
        BatchRenameMode::CleanFormat => div()
            .p(px(10.))
            .rounded(px(6.))
            .bg(theme.bg_tertiary)
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.text_secondary)
            .child(s.shelf_batch_rename_clean_desc)
            .into_any_element(),
        BatchRenameMode::CommonToken => {
            if state.common_tokens.is_empty() {
                div()
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(theme.bg_tertiary)
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(s.shelf_batch_rename_common_empty)
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(s.shelf_batch_rename_common_label),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .children(state.common_tokens.iter().enumerate().map(|(i, tok)| {
                                let selected = state.selected_common_token_idx == Some(i);
                                let cb = on_action.clone();
                                div()
                                    .id(("batch-common-tok", i))
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .text_xs()
                                    .bg(if selected {
                                        theme.accent_subtle
                                    } else {
                                        Hsla::from(theme.bg_tertiary)
                                    })
                                    .border_1()
                                    .border_color(if selected {
                                        theme.accent
                                    } else {
                                        theme.border
                                    })
                                    .text_color(if selected {
                                        theme.text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                        cx.stop_propagation();
                                        cb(BatchRenameAction::SelectCommonToken(i), w, cx);
                                    })
                                    .child(tok.clone())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(s.shelf_batch_rename_common_replace_label),
                            )
                            .child(
                                div()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .child(state.common_replace_input.clone()),
                            ),
                    )
                    .into_any_element()
            }
        }
    };

    let preview_section = div()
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
                        .child(s.shelf_batch_rename_preview_title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if preview.error_count > 0 {
                            theme.danger
                        } else {
                            theme.text_muted
                        })
                        .child(i18n::fmt_batch_rename_summary(
                            preview.changed_count,
                            preview.error_count,
                        )),
                ),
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
                            .id("batch-rename-preview-scroll")
                            .track_scroll(&scrollbar.handle)
                            .max_h(px(210.))
                            .overflow_y_scroll()
                            .when(scrollbar.metrics.is_some(), |el| el.pr(px(14.)))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .children({
                                const MAX_PREVIEW_DISPLAY_ROWS: usize = 200;
                                // 上限超え時でも確定ボタン無効化の原因となるエラー行を先頭優先で表示する
                                let (display_rows, remaining) = select_batch_preview_display_rows(
                                    &preview.rows,
                                    MAX_PREVIEW_DISPLAY_ROWS,
                                );
                                let mut row_els: Vec<AnyElement> = display_rows
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, row)| {
                                        div()
                                            .id(("batch-preview-row", i))
                                            .px(px(8.))
                                            .py(px(5.))
                                            .rounded(px(5.))
                                            .bg(if row.error.is_some() {
                                                theme.danger_subtle
                                            } else {
                                                Hsla::from(theme.surface)
                                            })
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .truncate()
                                                    .text_color(theme.text_muted)
                                                    .child(row.old_file_name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .truncate()
                                                    .font_weight(if row.changed {
                                                        FontWeight::MEDIUM
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if row.error.is_some() {
                                                        theme.danger
                                                    } else if row.changed {
                                                        theme.text
                                                    } else {
                                                        theme.text_muted
                                                    })
                                                    .child(if row.changed {
                                                        format!("→ {}", row.new_file_name)
                                                    } else {
                                                        format!(
                                                            "→ {}",
                                                            s.shelf_batch_rename_no_changes
                                                        )
                                                    }),
                                            )
                                            .when_some(row.error.clone(), |el, err| {
                                                el.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.danger)
                                                        .child(err),
                                                )
                                            })
                                            .into_any_element()
                                    })
                                    .collect();
                                if remaining > 0 {
                                    row_els.push(
                                        div()
                                            .px(px(8.))
                                            .py(px(5.))
                                            .text_xs()
                                            .text_color(theme.text_muted)
                                            .child(format!("... (+{})", remaining))
                                            .into_any_element(),
                                    );
                                }
                                row_els
                            }),
                    ),
                "batch-rename-preview-scrollbar",
                &scrollbar,
                theme,
            ),
        );

    let body = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(mode_tabs)
        .child(controls)
        .child(preview_section)
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(ui_button(
            "batch-rename-cancel-btn",
            s.cancel,
            None,
            ButtonVariant::Secondary,
            false,
            theme,
            move |_, w, cx| cb_cancel(BatchRenameAction::Cancel, w, cx),
        ))
        .child(ui_button(
            "batch-rename-ok-btn",
            s.shelf_batch_rename_confirm,
            None,
            ButtonVariant::Primary,
            !can_submit,
            theme,
            move |_, w, cx| cb_confirm(BatchRenameAction::Confirm, w, cx),
        ))
        .into_any_element();

    modal_shell(
        ModalShellProps {
            id: "batch-rename-modal".into(),
            width: px(600.),
            title: format!(
                "{} ({})",
                s.shelf_batch_rename_title,
                i18n::fmt_ctx_selected_count(state.selected_books.len())
            )
            .into(),
            title_icon: IconName::Edit,
            spin_icon: false,
            icon_color: Hsla::from(theme.accent),
            close_enabled: true,
            theme,
        },
        move |w, cx| cb_close(BatchRenameAction::Cancel, w, cx),
        body,
        Some(footer),
    )
}
