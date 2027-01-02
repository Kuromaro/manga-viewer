use super::{
    apply_bracket_suggestion, collect_rename_suggestion_items, detect_active_bracket_context,
    filter_bracket_suggestions, format_smart_path, handle_rename_button_key, DropImportAction,
    DropImportFocus, DropImportModalState, DuplicatePreGenAction, DuplicatePreGenFocus,
    DuplicatePreGenModalState, RenameAction, RenameBracketType, RenameFocus, RenameModalState,
    RenameSuggestionItem,
};
use manga_core::{KeywordCategory, MangaBookItem, ParsedBookName};
use std::path::PathBuf;

#[test]
fn smart_path_keeps_short_and_truncates_middle_for_long_paths() {
    assert_eq!(format_smart_path(r"D:\Manga", 48), r"D:\Manga");
    let long = r"E:\Archive\Doujin\2025\Winter\FavoriteCircle\Shelf";
    let shortened = format_smart_path(long, 32);
    assert!(shortened.starts_with(r"E:\...\"));
    assert!(shortened.ends_with("Shelf"));
    assert!(
        shortened.chars().count() <= 32,
        "expected <= 32 chars, got {} chars: {shortened}",
        shortened.chars().count()
    );
}

#[test]
fn bracket_context_detects_filters_and_applies_suggestion() {
    let text = "(同人誌) [サーク テスト作品";
    let cursor_byte = "(同人誌) [サーク".len();
    let ctx = detect_active_bracket_context(text, cursor_byte).unwrap();
    assert_eq!(ctx.bracket_type, RenameBracketType::Square);
    assert_eq!(ctx.query, "サーク");

    let pool = vec![
        RenameSuggestionItem {
            value: "サークルA".to_string(),
            formatted: "[サークルA]".to_string(),
            bracket_type: RenameBracketType::Square,
            category: KeywordCategory::Author,
            count: 5,
        },
        RenameSuggestionItem {
            value: "別名サークル".to_string(),
            formatted: "[別名サークル]".to_string(),
            bracket_type: RenameBracketType::Square,
            category: KeywordCategory::Author,
            count: 2,
        },
        RenameSuggestionItem {
            value: "同人誌".to_string(),
            formatted: "(同人誌)".to_string(),
            bracket_type: RenameBracketType::Round,
            category: KeywordCategory::Classification,
            count: 10,
        },
    ];
    let filtered = filter_bracket_suggestions(&pool, &ctx, 8);
    let labels: Vec<&str> = filtered.iter().map(|i| i.formatted.as_str()).collect();
    assert_eq!(labels, vec!["[サークルA]", "[別名サークル]"]);

    let (updated, next_cur) = apply_bracket_suggestion(text, &ctx, "[サークルA]");
    assert_eq!(updated, "(同人誌) [サークルA] テスト作品");
    assert_eq!(next_cur, "(同人誌) [サークルA]".len());
}

#[test]
fn ignores_sumitsuki_brackets_in_suggestions() {
    let books = vec![
        MangaBookItem {
            path: PathBuf::from(r"C:\Manga\【サークル名】作品1.zip"),
            file_name: "【サークル名】作品1.zip".to_string(),
            metadata: ParsedBookName {
                title: "作品1".to_string(),
                keywords: Vec::new(),
            },
            file_size: 100,
            modified_time: 0,
            page_count: None,
            media_type: 0,
            thumbnail_path: None,
            cover_dhash: None,
        },
        MangaBookItem {
            path: PathBuf::from(r"C:\Manga\現在選択.zip"),
            file_name: "現在選択.zip".to_string(),
            metadata: ParsedBookName {
                title: "現在選択".to_string(),
                keywords: Vec::new(),
            },
            file_size: 100,
            modified_time: 0,
            page_count: None,
            media_type: 0,
            thumbnail_path: None,
            cover_dhash: None,
        },
    ];
    let items = collect_rename_suggestion_items(&books, "現在選択.zip");
    assert!(!items.iter().any(|i| i.formatted == "[サークル名]"));
}

#[test]
fn drop_import_keyboard_navigation_respects_skipped_state() {
    let mut dm = DropImportModalState {
        dropped_files: vec![PathBuf::from(r"C:\In\a.zip")],
        target_folder: Some(PathBuf::from(r"C:\Manga")),
        conflicts: vec!["a.zip".to_string()],
        overwrite: false,
        focused: DropImportModalState::default_focus(true, true),
    };
    assert!(dm.all_skipped());
    assert_eq!(dm.focused, DropImportFocus::CancelButton);
    assert_eq!(
        dm.focusable_items(),
        vec![
            DropImportFocus::OverwriteRadio,
            DropImportFocus::SkipRadio,
            DropImportFocus::CancelButton,
        ]
    );

    let (moved, act) = dm.handle_key("tab", false, false);
    assert!(moved);
    assert!(act.is_none());
    assert_eq!(dm.focused, DropImportFocus::OverwriteRadio);

    let (moved, act) = dm.handle_key("enter", false, false);
    assert!(!moved);
    assert!(matches!(act, Some(DropImportAction::ToggleOverwrite(true))));
    dm.overwrite = true;
    assert!(!dm.all_skipped());

    let (moved, act) = dm.handle_key("right", false, false);
    assert!(moved);
    assert!(act.is_none());
    assert_eq!(dm.focused, DropImportFocus::SkipRadio);

    let (moved, act) = dm.handle_key("tab", false, false);
    assert!(moved);
    assert!(act.is_none());
    assert_eq!(dm.focused, DropImportFocus::MoveButton);

    let (moved, act) = dm.handle_key("enter", false, true);
    assert!(!moved);
    assert!(act.is_none());

    let (_, act) = dm.handle_key("enter", false, false);
    assert!(matches!(act, Some(DropImportAction::MoveToFolder)));
}

#[test]
fn drop_import_without_target_folder_focuses_open_and_cancel() {
    let mut dm = DropImportModalState {
        dropped_files: vec![PathBuf::from(r"C:\In\a.zip")],
        target_folder: None,
        conflicts: Vec::new(),
        overwrite: false,
        focused: DropImportModalState::default_focus(false, false),
    };
    assert_eq!(dm.focused, DropImportFocus::OpenButton);
    assert_eq!(
        dm.focusable_items(),
        vec![DropImportFocus::OpenButton, DropImportFocus::CancelButton]
    );
    let (_, act) = dm.handle_key("enter", false, false);
    assert!(matches!(act, Some(DropImportAction::OpenFirstDirectly)));

    let (moved, _) = dm.handle_key("tab", true, false);
    assert!(moved);
    assert_eq!(dm.focused, DropImportFocus::CancelButton);
    let (_, act) = dm.handle_key("space", false, false);
    assert!(matches!(act, Some(DropImportAction::Cancel)));
}

#[test]
fn pregen_modal_keyboard_handles_before_and_during_generation() {
    let mut pm = DuplicatePreGenModalState {
        total_books: 10,
        pending_count: 4,
        processed_count: 0,
        failed_count: 0,
        is_generating: false,
        is_cancelling: false,
        focused_button: DuplicatePreGenFocus::Start,
    };
    let (_, act) = pm.handle_key("enter", true);
    assert!(act.is_none());

    let (_, act) = pm.handle_key("enter", false);
    assert!(matches!(act, Some(DuplicatePreGenAction::StartGeneration)));

    let (moved, act) = pm.handle_key("left", false);
    assert!(moved);
    assert!(act.is_none());
    assert_eq!(pm.focused_button, DuplicatePreGenFocus::Cancel);

    let (_, act) = pm.handle_key("space", false);
    assert!(matches!(act, Some(DuplicatePreGenAction::Close)));

    pm.is_generating = true;
    let (_, act) = pm.handle_key("escape", false);
    assert!(matches!(act, Some(DuplicatePreGenAction::CancelGeneration)));

    pm.is_cancelling = true;
    let (_, act) = pm.handle_key("enter", false);
    assert!(act.is_none());
}

#[test]
fn rename_focus_items_skip_disabled_buttons() {
    assert_eq!(
        RenameModalState::focusable_items(false, true),
        vec![
            RenameFocus::Input,
            RenameFocus::CancelButton,
            RenameFocus::ConfirmButton,
        ]
    );
    assert_eq!(
        RenameModalState::focusable_items(true, false),
        vec![
            RenameFocus::Input,
            RenameFocus::CleanButton,
            RenameFocus::CancelButton,
        ]
    );
    assert_eq!(
        RenameModalState::focusable_items(true, true),
        vec![
            RenameFocus::Input,
            RenameFocus::CleanButton,
            RenameFocus::CancelButton,
            RenameFocus::ConfirmButton,
        ]
    );
}

#[test]
fn rename_button_key_transitions_and_modifier_guard() {
    let mut focus = RenameFocus::CancelButton;

    let (moved, focus_input, act) =
        handle_rename_button_key(&mut focus, "tab", false, true, true, true);
    assert!(!moved && !focus_input && act.is_none());

    let (moved, focus_input, _) =
        handle_rename_button_key(&mut focus, "tab", false, false, true, true);
    assert!(moved && !focus_input);
    assert_eq!(focus, RenameFocus::ConfirmButton);
    assert!(matches!(
        handle_rename_button_key(&mut focus, "enter", false, false, true, true).2,
        Some(RenameAction::Confirm)
    ));

    let (moved, focus_input, _) =
        handle_rename_button_key(&mut focus, "tab", false, false, true, true);
    assert!(moved && focus_input);
    assert_eq!(focus, RenameFocus::Input);

    let (moved, focus_input, _) =
        handle_rename_button_key(&mut focus, "tab", true, false, true, true);
    assert!(moved && !focus_input);
    assert_eq!(focus, RenameFocus::ConfirmButton);
    assert!(matches!(
        handle_rename_button_key(&mut focus, "escape", false, false, true, true).2,
        Some(RenameAction::Cancel)
    ));
}

#[test]
fn batch_preview_display_rows_prioritizes_errors_above_limit() {
    use crate::shelf::batch_rename::BatchRenamePreviewRow;
    let rows: Vec<BatchRenamePreviewRow> = (0..250)
        .map(|i| BatchRenamePreviewRow {
            path: PathBuf::from(format!("book_{i}.zip")),
            old_file_name: format!("book_{i}.zip"),
            new_file_name: format!("renamed_{i}.zip"),
            extension: ".zip".to_string(),
            changed: true,
            error: (i == 210 || i == 249).then(|| format!("err_{i}")),
        })
        .collect();

    let (display, remaining) = super::select_batch_preview_display_rows(&rows, 200);
    assert_eq!(display.len(), 200);
    assert_eq!(remaining, 50);
    assert_eq!(display[0].old_file_name, "book_210.zip");
    assert_eq!(display[1].old_file_name, "book_249.zip");
    assert_eq!(display[2].old_file_name, "book_0.zip");

    let (small_display, small_remaining) =
        super::select_batch_preview_display_rows(&rows[..10], 200);
    assert_eq!(small_display.len(), 10);
    assert_eq!(small_remaining, 0);
    assert_eq!(small_display[0].old_file_name, "book_0.zip");
}
