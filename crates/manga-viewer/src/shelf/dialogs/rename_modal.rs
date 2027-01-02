use super::*;

/// リネームモーダルのキーボードフォーカス対象
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameFocus {
    Input,
    CleanButton,
    CancelButton,
    ConfirmButton,
}

/// リネームモーダルのボタンフォーカス時のキー処理（単体テスト容易性のため純粋関数として分離）
pub(super) fn handle_rename_button_key(
    focused: &mut RenameFocus,
    key: &str,
    shift: bool,
    has_cmd_mod: bool,
    can_clean: bool,
    can_submit: bool,
) -> (bool, bool, Option<RenameAction>) {
    if has_cmd_mod {
        return (false, false, None);
    }
    let move_focus = |cur_focus: &mut RenameFocus, delta: isize| {
        let items = RenameModalState::focusable_items(can_clean, can_submit);
        let cur = items
            .iter()
            .position(|&it| it == *cur_focus)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(items.len() as isize) as usize;
        *cur_focus = items[next];
        items[next]
    };
    match key {
        "escape" => (false, false, Some(RenameAction::Cancel)),
        "tab" => {
            let next = move_focus(focused, if shift { -1 } else { 1 });
            (true, next == RenameFocus::Input, None)
        }
        "right" | "down" => {
            let next = move_focus(focused, 1);
            (true, next == RenameFocus::Input, None)
        }
        "left" | "up" => {
            let next = move_focus(focused, -1);
            (true, next == RenameFocus::Input, None)
        }
        "enter" | "space" => {
            let action = match *focused {
                RenameFocus::Input => None,
                RenameFocus::CleanButton if can_clean => Some(RenameAction::CleanFormat),
                RenameFocus::CancelButton => Some(RenameAction::Cancel),
                RenameFocus::ConfirmButton if can_submit => Some(RenameAction::Confirm),
                _ => None,
            };
            (false, false, action)
        }
        _ => (false, false, None),
    }
}

/// カスタムリネームモーダルの状態
pub struct RenameModalState {
    pub book_path: PathBuf,
    pub original_base: String,
    pub extension: String,
    pub input: Entity<TextInput>,
    pub suggestions: Vec<RenameSuggestionItem>,
    pub existing_lower_names: HashSet<String>,
    pub error_message: Option<String>,
    pub suggestions_dismissed: bool,
    pub suppress_next_changed: bool,
    pub selected_suggestion_idx: usize,
    pub focused: RenameFocus,
}

impl RenameModalState {
    /// 現在の入力文字列から `(can_clean, can_submit, effective_error)` を計算する
    pub fn evaluate_input(&self, current_base: &str) -> (bool, bool, Option<String>) {
        let cleaned_preview = format_clean_book_base_name(current_base);
        let can_clean = !cleaned_preview.is_empty() && cleaned_preview != current_base;

        let live_err =
            if let Err(err) = validate_and_build_new_filename(current_base, &self.extension) {
                Some(err)
            } else {
                let candidate_full =
                    format!("{}{}", current_base.trim(), self.extension).to_lowercase();
                if self.existing_lower_names.contains(&candidate_full) {
                    Some(i18n::t().shelf_duplicate_name_error.to_string())
                } else {
                    None
                }
            };
        let effective_error = live_err.or_else(|| self.error_message.clone());
        let can_submit = effective_error.is_none() && !current_base.trim().is_empty();
        (can_clean, can_submit, effective_error)
    }

    pub fn focusable_items(can_clean: bool, can_submit: bool) -> Vec<RenameFocus> {
        let mut items = vec![RenameFocus::Input];
        if can_clean {
            items.push(RenameFocus::CleanButton);
        }
        items.push(RenameFocus::CancelButton);
        if can_submit {
            items.push(RenameFocus::ConfirmButton);
        }
        items
    }

    pub fn move_focus(&mut self, delta: isize, can_clean: bool, can_submit: bool) -> RenameFocus {
        let items = Self::focusable_items(can_clean, can_submit);
        let cur = items
            .iter()
            .position(|&it| it == self.focused)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(items.len() as isize) as usize;
        self.focused = items[next];
        self.focused
    }

    /// ボタンフォーカス時のキー入力を処理し、`(再描画要否, 入力欄へフォーカス復帰するか, 実行アクション)` を返す
    pub fn handle_key_on_button(
        &mut self,
        key: &str,
        shift: bool,
        has_cmd_mod: bool,
        can_clean: bool,
        can_submit: bool,
    ) -> (bool, bool, Option<RenameAction>) {
        handle_rename_button_key(
            &mut self.focused,
            key,
            shift,
            has_cmd_mod,
            can_clean,
            can_submit,
        )
    }

    /// 現在のカーソル位置で表示すべきインライン括弧補完候補を返す
    pub fn active_suggestions(
        &self,
        cx: &App,
    ) -> Option<(ActiveBracketContext, Vec<RenameSuggestionItem>)> {
        if self.suggestions_dismissed {
            return None;
        }
        let ti = self.input.read(cx);
        if ti.has_selection() {
            return None;
        }
        let ctx = detect_active_bracket_context(ti.text(), ti.cursor_offset())?;
        let list = filter_bracket_suggestions(&self.suggestions, &ctx, 8);
        if list.is_empty() {
            None
        } else {
            Some((ctx, list))
        }
    }
}

pub enum RenameAction {
    Confirm,
    Cancel,
    CleanFormat,
    DismissSuggestions,
    HoverSuggestion(usize),
    ApplyBracketSuggestion(ActiveBracketContext, String),
}

pub fn render_rename_modal(
    state: &RenameModalState,
    is_context_menu_open: bool,
    scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    cx: &App,
    on_action: impl Fn(RenameAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let current_base = state.input.read(cx).text().to_string();
    let (can_clean, can_submit, effective_error) = state.evaluate_input(&current_base);

    let active_sug = if is_context_menu_open {
        None
    } else {
        state.active_suggestions(cx)
    };
    let selected_idx = state.selected_suggestion_idx;

    let cb_clean = on_action.clone();
    let cb_cancel = on_action.clone();
    let cb_close = on_action.clone();
    let cb_confirm = on_action.clone();
    let cb_dismiss_sug = on_action.clone();

    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        // 入力行（テキスト入力 + フローティング補完リスト + 拡張子）
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_mouse_down(MouseButton::Right, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(state.input.clone()),
                        )
                        .when_some(active_sug, |el, (ctx, list)| {
                            let clamped_sel = selected_idx.min(list.len().saturating_sub(1));
                            el.child(
                                deferred(
                                    div()
                                        .absolute()
                                        .top(px(38.))
                                        .left_0()
                                        .right_0()
                                        .p(px(4.))
                                        .rounded(px(8.))
                                        .bg(theme.surface_elevated)
                                        .border_1()
                                        .border_color(theme.border)
                                        .shadow_lg()
                                        .occlude()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_mouse_down(MouseButton::Right, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_scroll(|_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            attach_popup_scrollbar(
                                                div().relative().w_full().child(
                                                    div()
                                                        .id("rename-suggestions-scroll")
                                                        .track_scroll(&scrollbar.handle)
                                                        .max_h(px(232.))
                                                        .overflow_y_scroll()
                                                        .when(scrollbar.metrics.is_some(), |el| {
                                                            el.pr(px(14.))
                                                        })
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(2.))
                                                        .children(list.into_iter().enumerate().map(
                                                    |(i, item)| {
                                                        let cb_pick = on_action.clone();
                                                        let cb_hover = on_action.clone();
                                                        let ctx_clone = ctx.clone();
                                                        let formatted_clone =
                                                            item.formatted.clone();
                                                        let is_sel = i == clamped_sel;
                                                        let (cat_icon, cat_color) =
                                                            keyword_category_style(
                                                                item.category,
                                                                theme,
                                                            );

                                                        div()
                                                            .id(("rename-inline-sug", i))
                                                            .px(px(8.))
                                                            .py(px(6.))
                                                            .rounded(px(5.))
                                                            .when(is_sel, |s| {
                                                                s.bg(theme.accent_subtle)
                                                            })
                                                            .hover(|s| s.bg(theme.surface_hover))
                                                            .cursor_pointer()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .on_hover(move |&hovered, w, cx| {
                                                                if hovered {
                                                                    cb_hover(
                                                                        RenameAction::HoverSuggestion(i),
                                                                        w,
                                                                        cx,
                                                                    );
                                                                }
                                                            })
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                move |_, w, cx| {
                                                                    cx.stop_propagation();
                                                                    cb_pick(
                                                                        RenameAction::ApplyBracketSuggestion(
                                                                            ctx_clone.clone(),
                                                                            formatted_clone.clone(),
                                                                        ),
                                                                        w,
                                                                        cx,
                                                                    );
                                                                },
                                                            )
                                                            .child(icon(
                                                                cat_icon,
                                                                px(13.),
                                                                cat_color,
                                                            ))
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .truncate()
                                                                    .text_xs()
                                                                    .text_color(theme.text)
                                                                    .child(item.formatted),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme.text_muted)
                                                                    .child(i18n::fmt_book_count_compact(
                                                                        item.count,
                                                                        &format_thousands(
                                                                            item.count
                                                                        ),
                                                                    )),
                                                            )
                                                    },
                                                )),
                                                ),
                                                "rename-suggestions-scrollbar",
                                                &scrollbar,
                                                theme,
                                            ),
                                        ),
                                )
                                .with_priority(1),
                            )
                        }),
                )
                .when(!state.extension.is_empty(), |el| {
                    el.child(
                        div()
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(theme.bg_tertiary)
                            .border_1()
                            .border_color(theme.border)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .child(state.extension.clone()),
                    )
                }),
        )
        // バリデーションエラー
        .when_some(effective_error, |el, err| {
            el.child(
                div()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .bg(theme.danger_subtle)
                    .border_1()
                    .border_color(theme.danger)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(icon(IconName::AlertTriangle, px(13.), theme.danger))
                    .child(div().text_xs().text_color(theme.danger).child(err)),
            )
        })
        // 下部アシストバー（Tauri 版 BookRenameModal.svelte 準拠）
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .pt(px(2.))
                .child(focus_ring_wrap(
                    state.focused == RenameFocus::CleanButton && can_clean,
                    theme,
                    ui_button(
                        "rename-clean-btn",
                        i18n::t().shelf_rename_format_btn,
                        Some(IconName::Check),
                        ButtonVariant::Secondary,
                        !can_clean,
                        theme,
                        move |_, w, cx| cb_clean(RenameAction::CleanFormat, w, cx),
                    ),
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .child(i18n::t().shelf_rename_hint),
                ),
        )
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(focus_ring_wrap(
            state.focused == RenameFocus::CancelButton,
            theme,
            ui_button(
                "rename-cancel-btn",
                i18n::t().cancel,
                None,
                ButtonVariant::Secondary,
                false,
                theme,
                move |_, w, cx| cb_cancel(RenameAction::Cancel, w, cx),
            ),
        ))
        .child(focus_ring_wrap(
            state.focused == RenameFocus::ConfirmButton && can_submit,
            theme,
            ui_button(
                "rename-ok-btn",
                i18n::t().shelf_rename_confirm,
                None,
                ButtonVariant::Primary,
                !can_submit,
                theme,
                move |_, w, cx| cb_confirm(RenameAction::Confirm, w, cx),
            ),
        ))
        .into_any_element();

    modal_shell_with_card_mouse_down(
        ModalShellProps {
            id: "rename-modal".into(),
            width: px(520.),
            title: i18n::t().shelf_rename_title.into(),
            title_icon: IconName::Edit,
            spin_icon: false,
            icon_color: Hsla::from(theme.accent),
            close_enabled: true,
            theme,
        },
        move |w, cx| cb_close(RenameAction::Cancel, w, cx),
        move |w, cx| cb_dismiss_sug(RenameAction::DismissSuggestions, w, cx),
        body,
        Some(footer),
    )
}
