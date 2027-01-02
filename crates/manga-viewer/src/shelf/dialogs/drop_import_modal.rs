use super::*;

/// 外部 D&D 追加モーダルのキーボードフォーカス対象
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropImportFocus {
    OverwriteRadio,
    SkipRadio,
    MoveButton,
    CopyButton,
    OpenButton,
    CancelButton,
}

/// 外部 D&D 追加モーダルの状態
#[derive(Clone)]
pub struct DropImportModalState {
    pub dropped_files: Vec<PathBuf>,
    pub target_folder: Option<PathBuf>,
    pub conflicts: Vec<String>,
    pub overwrite: bool,
    pub focused: DropImportFocus,
}

impl DropImportModalState {
    pub fn all_skipped(&self) -> bool {
        if self.target_folder.is_none() || self.conflicts.is_empty() || self.overwrite {
            return false;
        }
        let conflict_set: HashSet<String> = self.conflicts.iter().map(|s| s.to_lowercase()).collect();
        self.dropped_files.iter().all(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| conflict_set.contains(&n.to_lowercase()))
        })
    }

    pub fn default_focus(has_folder: bool, all_skipped: bool) -> DropImportFocus {
        if has_folder {
            if all_skipped {
                DropImportFocus::CancelButton
            } else {
                DropImportFocus::MoveButton
            }
        } else {
            DropImportFocus::OpenButton
        }
    }

    pub fn focusable_items(&self) -> Vec<DropImportFocus> {
        let mut items = Vec::new();
        let has_folder = self.target_folder.is_some();
        let all_skipped = self.all_skipped();

        if has_folder && !self.conflicts.is_empty() {
            items.push(DropImportFocus::OverwriteRadio);
            items.push(DropImportFocus::SkipRadio);
        }
        if has_folder {
            if !all_skipped {
                items.push(DropImportFocus::MoveButton);
                items.push(DropImportFocus::CopyButton);
            }
        } else {
            items.push(DropImportFocus::OpenButton);
        }
        items.push(DropImportFocus::CancelButton);
        items
    }

    pub fn normalize_focus(&mut self) {
        let items = self.focusable_items();
        if !items.contains(&self.focused) {
            self.focused = Self::default_focus(self.target_folder.is_some(), self.all_skipped());
        }
    }

    pub fn move_focus(&mut self, delta: isize) {
        let items = self.focusable_items();
        if items.is_empty() {
            return;
        }
        let cur = items
            .iter()
            .position(|&it| it == self.focused)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(items.len() as isize) as usize;
        self.focused = items[next];
    }

    /// キー入力を処理し、実行すべきアクション（またはフォーカス変更）を返す
    pub fn handle_key(
        &mut self,
        key: &str,
        shift: bool,
        has_cmd_mod: bool,
    ) -> (bool, Option<DropImportAction>) {
        if has_cmd_mod {
            return (false, None);
        }
        match key {
            "escape" => (false, Some(DropImportAction::Cancel)),
            "tab" => {
                self.move_focus(if shift { -1 } else { 1 });
                (true, None)
            }
            "right" | "down" => {
                self.move_focus(1);
                (true, None)
            }
            "left" | "up" => {
                self.move_focus(-1);
                (true, None)
            }
            "enter" | "space" => {
                let action = match self.focused {
                    DropImportFocus::OverwriteRadio => Some(DropImportAction::ToggleOverwrite(true)),
                    DropImportFocus::SkipRadio => Some(DropImportAction::ToggleOverwrite(false)),
                    DropImportFocus::MoveButton => {
                        if self.all_skipped() {
                            None
                        } else {
                            Some(DropImportAction::MoveToFolder)
                        }
                    }
                    DropImportFocus::CopyButton => {
                        if self.all_skipped() {
                            None
                        } else {
                            Some(DropImportAction::CopyToFolder)
                        }
                    }
                    DropImportFocus::OpenButton => Some(DropImportAction::OpenFirstDirectly),
                    DropImportFocus::CancelButton => Some(DropImportAction::Cancel),
                };
                (false, action)
            }
            _ => (false, None),
        }
    }
}

pub enum DropImportAction {
    ToggleOverwrite(bool),
    MoveToFolder,
    CopyToFolder,
    OpenFirstDirectly,
    Cancel,
}

pub fn render_drop_import_modal(
    state: &DropImportModalState,
    scrollbar: PopupScrollbarArg,
    theme: ThemeTokens,
    on_action: impl Fn(DropImportAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let cb_move = on_action.clone();
    let cb_copy = on_action.clone();
    let cb_open = on_action.clone();
    let cb_cancel = on_action.clone();
    let cb_close = on_action.clone();
    let cb_ov_true = on_action.clone();
    let cb_ov_false = on_action;

    let count = state.dropped_files.len();
    let has_folder = state.target_folder.is_some();
    let conflict_set: HashSet<String> = state.conflicts.iter().map(|s| s.to_lowercase()).collect();
    let all_skipped = has_folder
        && !state.conflicts.is_empty()
        && !state.overwrite
        && state.dropped_files.iter().all(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| conflict_set.contains(&n.to_lowercase()))
        });

    let body = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .text_sm()
                .text_color(theme.text_secondary)
                .child(if has_folder {
                    i18n::fmt_drop_to_folder(count)
                } else {
                    i18n::fmt_drop_no_folder(count)
                }),
        )
        .child(
            div()
                .p(px(10.))
                .rounded(px(8.))
                .bg(theme.bg_tertiary)
                .border_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap(px(8.))
                .when_some(state.target_folder.clone(), |el, folder| {
                    el.child(
                        div()
                            .pb(px(6.))
                            .border_b_1()
                            .border_color(theme.border)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(i18n::t().shelf_drop_dest_label),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(folder.display().to_string()),
                            ),
                    )
                })
                .child(
                    attach_popup_scrollbar(
                        div().relative().w_full().child(
                            div()
                                .id("drop-file-list")
                                .track_scroll(&scrollbar.handle)
                                .max_h(px(170.))
                                .overflow_y_scroll()
                                .when(scrollbar.metrics.is_some(), |el| el.pr(px(14.)))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .children(state.dropped_files.iter().map(|p| {
                            let name = p
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| p.display().to_string());
                            let is_conflict = conflict_set.contains(&name.to_lowercase());
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .px(px(6.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .flex_1()
                                        .overflow_hidden()
                                        .child(icon(IconName::Book, px(13.), theme.text_secondary))
                                        .child(
                                            div()
                                                .flex_1()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.text)
                                                .child(name),
                                        ),
                                )
                                .when(is_conflict, |el| {
                                    el.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .bg(theme.danger_subtle)
                                            .border_1()
                                            .border_color(theme.danger)
                                            .text_xs()
                                            .text_color(theme.danger)
                                            .child(i18n::t().shelf_drop_conflict_badge),
                                    )
                                })
                        })),
                        ),
                        "drop-file-list-scrollbar",
                        &scrollbar,
                        theme,
                    ),
                ),
        )
        .when(has_folder && !state.conflicts.is_empty(), |el| {
            el.child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(theme.danger_subtle)
                    .border_1()
                    .border_color(theme.danger)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(icon(IconName::AlertTriangle, px(14.), theme.warning_amber))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(i18n::fmt_drop_conflict_count(state.conflicts.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(focus_ring_wrap(
                                state.focused == DropImportFocus::OverwriteRadio,
                                theme,
                                radio_choice(
                                    "drop-opt-overwrite",
                                    i18n::t().shelf_drop_overwrite,
                                    state.overwrite,
                                    theme,
                                    move |w, cx| {
                                        cb_ov_true(DropImportAction::ToggleOverwrite(true), w, cx)
                                    },
                                ),
                            ))
                            .child(focus_ring_wrap(
                                state.focused == DropImportFocus::SkipRadio,
                                theme,
                                radio_choice(
                                    "drop-opt-skip",
                                    i18n::t().shelf_drop_skip,
                                    !state.overwrite,
                                    theme,
                                    move |w, cx| {
                                        cb_ov_false(DropImportAction::ToggleOverwrite(false), w, cx)
                                    },
                                ),
                            )),
                    ),
            )
        })
        .into_any_element();

    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .when(has_folder, |el| {
            el.child(focus_ring_wrap(
                state.focused == DropImportFocus::MoveButton && !all_skipped,
                theme,
                ui_button(
                    "drop-move-btn",
                    i18n::t().shelf_drop_move,
                    None,
                    ButtonVariant::Primary,
                    all_skipped,
                    theme,
                    move |_, w, cx| cb_move(DropImportAction::MoveToFolder, w, cx),
                ),
            ))
            .child(focus_ring_wrap(
                state.focused == DropImportFocus::CopyButton && !all_skipped,
                theme,
                ui_button(
                    "drop-copy-btn",
                    i18n::t().shelf_drop_copy,
                    None,
                    ButtonVariant::Secondary,
                    all_skipped,
                    theme,
                    move |_, w, cx| cb_copy(DropImportAction::CopyToFolder, w, cx),
                ),
            ))
        })
        .when(!has_folder, |el| {
            el.child(focus_ring_wrap(
                state.focused == DropImportFocus::OpenButton,
                theme,
                ui_button(
                    "drop-open-btn",
                    i18n::t().shelf_drop_open_directly,
                    Some(IconName::BookOpen),
                    ButtonVariant::Primary,
                    false,
                    theme,
                    move |_, w, cx| cb_open(DropImportAction::OpenFirstDirectly, w, cx),
                ),
            ))
        })
        .child(focus_ring_wrap(
            state.focused == DropImportFocus::CancelButton,
            theme,
            ui_button(
                "drop-cancel-btn",
                i18n::t().cancel,
                None,
                ButtonVariant::Secondary,
                false,
                theme,
                move |_, w, cx| cb_cancel(DropImportAction::Cancel, w, cx),
            ),
        ))
        .into_any_element();

    modal_shell(
        ModalShellProps {
            id: "drop-import-modal".into(),
            width: px(540.),
            title: i18n::t().shelf_drop_title.into(),
            title_icon: IconName::Folder,
            spin_icon: false,
            icon_color: Hsla::from(theme.accent),
            close_enabled: true,
            theme,
        },
        move |w, cx| cb_close(DropImportAction::Cancel, w, cx),
        body,
        Some(footer),
    )
}
