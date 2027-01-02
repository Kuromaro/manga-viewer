use gpui::*;
use manga_core::parse_search_tokens;

use super::super::{ShelfEvent, ShelfView};
use crate::shelf::dialogs::ContextMenuAction;

impl ShelfView {
    pub(in crate::shelf) fn handle_context_menu_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ContextMenuAction::HoverMainItem(open) => {
                if let Some(cm) = &mut self.context_menu {
                    if cm.submenu_open != open {
                        cm.submenu_open = open;
                        cx.notify();
                    }
                }
                return;
            }
            ContextMenuAction::Dismiss => {
                self.context_menu = None;
            }
            ContextMenuAction::OpenBook(path) => {
                self.context_menu = None;
                self.emit_event(ShelfEvent::OpenBook(path), window, cx);
            }
            ContextMenuAction::RenameBook(book) => {
                self.context_menu = None;
                self.open_rename_modal(book, window, cx);
            }
            ContextMenuAction::BatchRename => {
                self.context_menu = None;
                let selected = self.effective_selected_books();
                self.open_batch_rename_modal(selected, window, cx);
            }
            ContextMenuAction::BatchDelete => {
                self.context_menu = None;
                let selected = self.effective_selected_books();
                self.request_batch_delete_books(selected, cx);
            }
            ContextMenuAction::ClearSelection => {
                self.context_menu = None;
                self.clear_multi_selection(cx);
            }
            ContextMenuAction::RevealInExplorer(path) => {
                self.context_menu = None;
                cx.reveal_path(&path);
            }
            ContextMenuAction::DeleteBook(book) => {
                self.context_menu = None;
                self.request_delete_book(book, cx);
            }
            ContextMenuAction::SearchKeyword {
                keyword,
                append_and,
            } => {
                self.context_menu = None;
                cx.write_to_clipboard(ClipboardItem::new_string(keyword.clone()));
                if self.pre_search_book_path.is_none() {
                    self.pre_search_book_path = self.selected_book().map(|b| b.path.clone());
                }
                let formatted_tok = if keyword.contains(' ')
                    || keyword.contains('\u{3000}')
                    || keyword.contains('|')
                    || keyword.starts_with('-')
                    || keyword == "OR"
                {
                    format!("\"{}\"", keyword)
                } else {
                    keyword.clone()
                };
                self.search_input.update(cx, |ti, cx| {
                    if append_and {
                        let cur = ti.text().trim();
                        if cur.is_empty() {
                            ti.set_text(&formatted_tok, cx);
                        } else {
                            let kw_lower = keyword.to_lowercase();
                            let already_present = parse_search_tokens(cur).is_some_and(|parsed| {
                                parsed
                                    .include_groups
                                    .iter()
                                    .any(|group| group.len() == 1 && group[0] == kw_lower)
                            });
                            if !already_present {
                                let next = format!("{} {}", cur, formatted_tok);
                                ti.set_text(&next, cx);
                            }
                        }
                    } else {
                        ti.set_text(&formatted_tok, cx);
                    }
                });
                let applied = self.search_input.read(cx).text().to_string();
                self.record_search_history(&applied, cx);
                self.rebuild_filtered_indices(cx);
                self.scroll_to_selected_nearest();
            }
        }
        cx.notify();
    }

}