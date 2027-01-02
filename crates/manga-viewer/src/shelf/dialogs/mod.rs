mod batch_rename_modal;
mod context_menu;
mod delete_confirm_modal;
mod drop_import_modal;
mod duplicate_pregen_modal;
mod rename_modal;
mod rename_suggest;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{format_clean_book_base_name, CategorizedKeyword, KeywordCategory, MangaBookItem};

use crate::i18n;
use crate::shelf::batch_rename::{
    build_batch_rename_preview, BatchRenameMode, BatchRenameParams,
};
pub use crate::shelf::naming::{
    clean_rename_base, format_smart_path, validate_and_build_new_filename,
};
use crate::shelf::naming::{find_matching_bracket_close, normalize_bracket_text, split_file_name};
use crate::ui::components::{format_thousands, ui_button, ButtonVariant};
use crate::ui::icon::{icon, IconName};
use crate::ui::modal::{
    focus_ring_wrap, modal_shell, modal_shell_with_card_mouse_down, ConfirmButton,
    ConfirmKeyResult, ConfirmModalState, ModalShellProps,
};
use crate::ui::scrollbar::{
    render_vertical_scrollbar, ScrollbarMetrics, ScrollbarProps, COMPACT_TRACK_PAD_Y_PX,
};
use crate::ui::text_input::TextInput;
use crate::ui::theme::ThemeTokens;

pub use batch_rename_modal::{render_batch_rename_modal, BatchRenameAction, BatchRenameModalState};
#[cfg(test)]
use batch_rename_modal::select_batch_preview_display_rows;
pub use context_menu::{render_context_menu, BookContextMenuState, ContextMenuAction};
pub use delete_confirm_modal::{
    render_delete_confirm_modal, DeleteConfirmAction, DeleteConfirmModalState,
};
pub use drop_import_modal::{
    render_drop_import_modal, DropImportAction, DropImportFocus, DropImportModalState,
};
pub use duplicate_pregen_modal::{
    render_duplicate_pregen_modal, DuplicatePreGenAction, DuplicatePreGenFocus,
    DuplicatePreGenModalState,
};
#[cfg(test)]
use rename_modal::handle_rename_button_key;
pub use rename_modal::{render_rename_modal, RenameAction, RenameFocus, RenameModalState};
pub use rename_suggest::{
    apply_bracket_suggestion, collect_rename_suggestion_items, detect_active_bracket_context,
    filter_bracket_suggestions, ActiveBracketContext, RenameBracketType, RenameSuggestionItem,
};

pub(super) fn keyword_category_style(category: KeywordCategory, theme: ThemeTokens) -> (IconName, Hsla) {
    match category {
        KeywordCategory::Classification => (IconName::Folder, Hsla::from(theme.text_secondary)),
        KeywordCategory::Circle => (IconName::Flag, Hsla::from(theme.accent)),
        KeywordCategory::Author => (IconName::User, Hsla::from(theme.accent)),
        KeywordCategory::Title => (IconName::BookOpen, Hsla::from(theme.warning_amber)),
        KeywordCategory::Tag => (IconName::Tag, Hsla::from(theme.text_secondary)),
    }
}

type ScrollbarHoverCallback = Rc<dyn Fn(bool, &mut Window, &mut App)>;

type ScrollbarMouseDownCallback =
    Rc<dyn Fn(&MouseDownEvent, f32, ScrollbarMetrics, &mut Window, &mut App)>;

/// ダイアログ・メニュー内リストのオーバーレイスクロールバー描画情報
pub struct PopupScrollbarArg {
    pub handle: ScrollHandle,
    pub metrics: Option<ScrollbarMetrics>,
    pub track_origin_y: f32,
    pub is_hovered: bool,
    pub is_dragging: bool,
    pub on_hover: ScrollbarHoverCallback,
    pub on_mouse_down: ScrollbarMouseDownCallback,
}

fn attach_popup_scrollbar(
    el: Div,
    id: &'static str,
    sb: &PopupScrollbarArg,
    theme: ThemeTokens,
) -> Div {
    let origin_y = sb.track_origin_y;
    let is_hovered = sb.is_hovered;
    let is_dragging = sb.is_dragging;
    let on_hover = sb.on_hover.clone();
    let on_mouse_down = sb.on_mouse_down.clone();
    el.when_some(sb.metrics, move |el, metrics| {
        el.child(render_vertical_scrollbar(
            id,
            ScrollbarProps {
                metrics,
                track_pad_y: COMPACT_TRACK_PAD_Y_PX,
                is_hovered,
                is_dragging,
                theme,
            },
            move |hovered, window, cx| on_hover(hovered, window, cx),
            move |ev, window, cx| on_mouse_down(ev, origin_y, metrics, window, cx),
        ))
    })
}

fn radio_choice(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let selector_id = id.clone();
    div()
        .id(id)
        .debug_selector(move || match &selector_id {
            ElementId::Name(name) => name.to_string(),
            other => format!("{other:?}"),
        })
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(
            div()
                .w(px(14.))
                .h(px(14.))
                .rounded_full()
                .border_2()
                .border_color(if selected {
                    theme.accent
                } else {
                    theme.border_hover
                })
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |el| {
                    el.child(div().w(px(6.)).h(px(6.)).rounded_full().bg(theme.accent))
                }),
        )
        .child(div().text_xs().text_color(theme.text).child(label))
        .into_any_element()
}

fn format_keyword_label(kw: &str) -> String {
    let char_count = kw.chars().count();
    if char_count > 30 {
        let truncated: String = kw.chars().take(30).collect();
        format!("{}…", truncated)
    } else {
        kw.to_string()
    }
}

#[cfg(test)]
mod tests;
