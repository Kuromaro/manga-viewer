//! 多言語対応（i18n）モジュール。
//!
//! 外部クレートを使用せず、型安全な構造体 [`Strings`] によって
//! 翻訳漏れをコンパイル時に検出する。

mod en;
mod ja;

use std::sync::atomic::{AtomicU8, Ordering};

use manga_core::{CoreError, Language};

use crate::platform::windows::detect_system_language_is_japanese;

/// アプリケーション内部で使用する実効ロケール
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Locale {
    /// 日本語
    Ja = 0,
    /// 英語
    En = 1,
}

static CURRENT_LOCALE: AtomicU8 = AtomicU8::new(Locale::Ja as u8);

/// テスト時にグローバルロケールを一時的に固定し、他のテストとの並列競合を防ぐガード。
#[doc(hidden)]
pub struct LocaleGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev: Locale,
}

impl LocaleGuard {
    /// グローバルロケールロックを取得して指定ロケールへ切り替える。
    pub fn set(locale: Locale) -> Self {
        static TEST_LOCALE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = TEST_LOCALE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = current_locale();
        set_locale(locale);
        Self { _lock: lock, prev }
    }
}

impl Drop for LocaleGuard {
    fn drop(&mut self) {
        set_locale(self.prev);
    }
}

/// [`Language`] 設定値を実効 [`Locale`] に解決する
pub fn resolve_locale(lang: Language) -> Locale {
    match lang {
        Language::Ja => Locale::Ja,
        Language::En => Locale::En,
        Language::System => {
            if detect_system_language_is_japanese() {
                Locale::Ja
            } else {
                Locale::En
            }
        }
    }
}

/// 現在の実効 [`Locale`] を取得する
#[inline]
pub fn current_locale() -> Locale {
    match CURRENT_LOCALE.load(Ordering::Relaxed) {
        1 => Locale::En,
        _ => Locale::Ja,
    }
}

/// 現在の実効 [`Locale`] を設定する
#[inline]
pub fn set_locale(locale: Locale) {
    CURRENT_LOCALE.store(locale as u8, Ordering::Relaxed);
}

/// [`Language`] 設定を解決して現在の実効ロケールとして適用する
pub fn apply_language(lang: Language) -> Locale {
    let locale = resolve_locale(lang);
    set_locale(locale);
    locale
}

/// 指定ロケールに対応する静的文字列テーブルを返す
#[inline]
pub fn strings_for(locale: Locale) -> &'static Strings {
    match locale {
        Locale::Ja => &ja::STRINGS,
        Locale::En => &en::STRINGS,
    }
}

/// 現在のロケールに対応する静的文字列テーブルを返す
#[inline]
pub fn t() -> &'static Strings {
    strings_for(current_locale())
}

/// ロケールごとの静的 UI 文字列テーブル
pub struct Strings {
    // ── 共通 ──
    pub cancel: &'static str,
    pub clear: &'static str,
    pub copy: &'static str,
    pub cut: &'static str,
    pub paste: &'static str,
    pub select_all: &'static str,
    pub add: &'static str,
    pub update: &'static str,

    // ── アプリ全体 / トースト ──
    pub app_last_book: &'static str,
    pub app_first_book: &'static str,
    pub app_thumb_generating: &'static str,

    // ── 設定: モーダル / タブ ──
    pub settings_title: &'static str,
    pub settings_tab_appearance: &'static str,
    pub settings_tab_controls: &'static str,
    pub settings_tab_storage: &'static str,
    pub settings_tab_ng_keywords: &'static str,
    pub settings_tab_about: &'static str,
    pub settings_ng_placeholder: &'static str,
    pub settings_license_search_placeholder: &'static str,
    pub settings_save_failed_prefix: &'static str,
    pub settings_clear_cache_title: &'static str,
    pub settings_clear_cache_message: &'static str,
    pub settings_clear_cache_confirm: &'static str,
    pub settings_cache_cleared: &'static str,
    pub settings_cache_clear_failed_prefix: &'static str,
    pub settings_pick_cache_dir_prompt: &'static str,
    pub settings_cache_unc_unsupported: &'static str,
    pub settings_change_cache_dir_title: &'static str,
    pub settings_change_cache_dir_confirm: &'static str,
    pub settings_cache_dir_not_writable: &'static str,
    pub settings_cache_dir_changed: &'static str,

    // ── 設定: 外観タブ ──
    pub appearance_theme_title: &'static str,
    pub appearance_theme_desc: &'static str,
    pub appearance_theme_system: &'static str,
    pub appearance_theme_dark: &'static str,
    pub appearance_theme_light: &'static str,
    pub appearance_language_title: &'static str,
    pub appearance_language_desc: &'static str,
    pub appearance_language_system: &'static str,
    pub appearance_language_ja: &'static str,
    pub appearance_language_en: &'static str,
    pub appearance_material_title: &'static str,
    pub appearance_material_desc: &'static str,
    pub appearance_material_unsupported: &'static str,
    pub appearance_material_mica_desc: &'static str,
    pub appearance_material_mica_alt_desc: &'static str,
    pub appearance_material_solid_label: &'static str,
    pub appearance_material_solid_desc: &'static str,
    pub appearance_reader_bg_title: &'static str,
    pub appearance_reader_bg_desc: &'static str,
    pub appearance_reader_bg_black: &'static str,
    pub appearance_reader_bg_dark_gray: &'static str,
    pub appearance_reader_bg_gray: &'static str,
    pub appearance_reader_bg_white: &'static str,
    pub appearance_reader_bg_custom: &'static str,
    pub appearance_reader_bg_hex_invalid: &'static str,
    pub appearance_reading_title: &'static str,
    pub appearance_reading_desc: &'static str,
    pub appearance_auto_left_title: &'static str,
    pub appearance_auto_left_desc: &'static str,
    pub appearance_fsr_upscale_title: &'static str,
    pub appearance_fsr_upscale_desc: &'static str,

    // ── 設定: 操作タブ / キー・マウスラベル ──
    pub controls_title: &'static str,
    pub controls_desc: &'static str,
    pub controls_reset_default: &'static str,
    pub controls_waiting_input: &'static str,
    pub controls_unassigned: &'static str,
    pub controls_col_action: &'static str,
    pub controls_col_key1: &'static str,
    pub controls_col_key2: &'static str,
    pub controls_col_mouse: &'static str,
    pub controls_section_reader: &'static str,
    pub controls_section_shelf: &'static str,
    pub controls_section_shelf_desc: &'static str,

    pub key_viewer_next_page: &'static str,
    pub key_viewer_prev_page: &'static str,
    pub key_viewer_step_next_page: &'static str,
    pub key_viewer_next_book: &'static str,
    pub key_viewer_prev_book: &'static str,
    pub key_viewer_first_spread: &'static str,
    pub key_viewer_last_spread: &'static str,
    pub key_viewer_cycle_view_mode: &'static str,
    pub key_viewer_set_cover_page: &'static str,
    pub key_viewer_toggle_fullscreen: &'static str,
    pub key_viewer_back_to_shelf: &'static str,
    pub key_shelf_focus_search: &'static str,
    pub key_shelf_open_book: &'static str,
    pub key_shelf_rename_book: &'static str,
    pub key_shelf_reveal_in_explorer: &'static str,
    pub key_shelf_delete_book: &'static str,
    pub key_shelf_refresh: &'static str,

    pub desc_viewer_next_page: &'static str,
    pub desc_viewer_prev_page: &'static str,
    pub desc_viewer_step_next_page: &'static str,
    pub desc_viewer_next_book: &'static str,
    pub desc_viewer_prev_book: &'static str,
    pub desc_viewer_first_spread: &'static str,
    pub desc_viewer_last_spread: &'static str,
    pub desc_viewer_cycle_view_mode: &'static str,
    pub desc_viewer_set_cover_page: &'static str,
    pub desc_viewer_toggle_fullscreen: &'static str,
    pub desc_viewer_back_to_shelf: &'static str,
    pub desc_shelf_focus_search: &'static str,
    pub desc_shelf_open_book: &'static str,
    pub desc_shelf_rename_book: &'static str,
    pub desc_shelf_reveal_in_explorer: &'static str,
    pub desc_shelf_delete_book: &'static str,
    pub desc_shelf_refresh: &'static str,

    pub mouse_wheel_down: &'static str,
    pub mouse_wheel_up: &'static str,
    pub mouse_middle_click: &'static str,
    pub mouse_right_click: &'static str,
    pub mouse_side_back: &'static str,
    pub mouse_side_forward: &'static str,

    // ── 設定: ストレージタブ ──
    pub storage_title: &'static str,
    pub storage_desc: &'static str,
    pub storage_cache_dir_label: &'static str,
    pub storage_ssd_hint: &'static str,
    pub storage_subfolder_hint: &'static str,
    pub storage_change_dir: &'static str,
    pub storage_reset_default: &'static str,
    pub storage_current_usage: &'static str,
    pub storage_calculating: &'static str,
    pub storage_clearing: &'static str,
    pub storage_clear_all: &'static str,

    // ── 設定: NGワードタブ ──
    pub ng_title: &'static str,
    pub ng_desc: &'static str,
    pub ng_empty: &'static str,
    pub ng_invalid_regex_flags: &'static str,
    pub ng_invalid_regex_len: &'static str,
    pub ng_invalid_regex_syntax_prefix: &'static str,
    pub ng_invalid_regex_format: &'static str,
    pub ng_duplicate_keyword: &'static str,

    // ── 設定: アプリ情報タブ ──
    pub about_title: &'static str,
    pub about_desc: &'static str,
    pub about_tagline: &'static str,
    pub about_copy_version: &'static str,
    pub about_version_copied: &'static str,
    pub about_app_version: &'static str,
    pub about_core_version: &'static str,
    pub about_tech_stack: &'static str,
    pub about_copyright: &'static str,
    pub about_dual_license_note: &'static str,
    pub about_oss_title: &'static str,
    pub about_oss_desc: &'static str,
    pub about_oss_empty: &'static str,
    pub about_assets_title: &'static str,
    pub about_assets_desc: &'static str,
    pub update_section_title: &'static str,
    pub update_section_desc: &'static str,
    pub update_auto_check_label: &'static str,
    pub update_auto_check_desc: &'static str,
    pub update_channel_label: &'static str,
    pub update_channel_installer: &'static str,
    pub update_channel_portable: &'static str,
    pub update_channel_dev_note: &'static str,
    pub update_status_idle: &'static str,
    pub update_status_idle_checked: &'static str,
    pub update_status_checking: &'static str,
    pub update_status_up_to_date: &'static str,
    pub update_btn_check: &'static str,
    pub update_btn_install: &'static str,
    pub update_btn_open_page: &'static str,
    pub update_btn_skip: &'static str,
    pub update_btn_skipped: &'static str,
    pub update_btn_show_notes: &'static str,
    pub update_btn_hide_notes: &'static str,
    pub update_error_prefix: &'static str,

    // ── 本棚 ──
    pub shelf_rename_placeholder: &'static str,
    pub shelf_duplicate_name_error: &'static str,
    pub shelf_delete_title: &'static str,
    pub shelf_delete_confirm: &'static str,
    pub shelf_delete_confirm_single_desc: &'static str,
    pub shelf_delete_target_header: &'static str,
    pub shelf_deleted_toast: &'static str,
    pub shelf_delete_failed_prefix: &'static str,
    pub shelf_no_supported_drop: &'static str,
    pub shelf_moving_files: &'static str,
    pub shelf_copying_files: &'static str,
    pub shelf_add_failed_prefix: &'static str,
    pub shelf_badge_ugoira: &'static str,
    pub shelf_no_thumbnail: &'static str,
    pub shelf_rename_format_btn: &'static str,
    pub shelf_rename_hint: &'static str,
    pub shelf_rename_confirm: &'static str,
    pub shelf_rename_title: &'static str,
    pub shelf_rename_empty_error: &'static str,
    pub shelf_batch_rename_title: &'static str,
    pub shelf_batch_rename_mode_replace: &'static str,
    pub shelf_batch_rename_mode_affix: &'static str,
    pub shelf_batch_rename_mode_clean: &'static str,
    pub shelf_batch_rename_mode_common: &'static str,
    pub shelf_batch_rename_find_label: &'static str,
    pub shelf_batch_rename_find_placeholder: &'static str,
    pub shelf_batch_rename_replace_label: &'static str,
    pub shelf_batch_rename_replace_placeholder: &'static str,
    pub shelf_batch_rename_prefix_label: &'static str,
    pub shelf_batch_rename_prefix_placeholder: &'static str,
    pub shelf_batch_rename_suffix_label: &'static str,
    pub shelf_batch_rename_suffix_placeholder: &'static str,
    pub shelf_batch_rename_clean_desc: &'static str,
    pub shelf_batch_rename_common_label: &'static str,
    pub shelf_batch_rename_common_empty: &'static str,
    pub shelf_batch_rename_common_replace_label: &'static str,
    pub shelf_batch_rename_common_replace_placeholder: &'static str,
    pub shelf_batch_rename_conflict_error: &'static str,
    pub shelf_batch_rename_preview_title: &'static str,
    pub shelf_batch_rename_no_changes: &'static str,
    pub shelf_batch_rename_confirm: &'static str,
    pub shelf_batch_delete_title: &'static str,
    pub shelf_ctx_batch_rename: &'static str,
    pub shelf_ctx_clear_selection: &'static str,
    pub shelf_drop_dest_label: &'static str,
    pub shelf_drop_conflict_badge: &'static str,
    pub shelf_drop_overwrite: &'static str,
    pub shelf_drop_skip: &'static str,
    pub shelf_drop_move: &'static str,
    pub shelf_drop_copy: &'static str,
    pub shelf_drop_open_directly: &'static str,
    pub shelf_drop_title: &'static str,
    pub shelf_dup_prep_desc: &'static str,
    pub shelf_dup_prep_missing_label: &'static str,
    pub shelf_dup_prep_cache_note: &'static str,
    pub shelf_dup_prep_cancelling: &'static str,
    pub shelf_dup_prep_running: &'static str,
    pub shelf_dup_prep_start: &'static str,
    pub shelf_dup_prep_aborting: &'static str,
    pub shelf_dup_prep_abort: &'static str,
    pub shelf_dup_prep_title_running: &'static str,
    pub shelf_dup_prep_title_idle: &'static str,
    pub shelf_ctx_open: &'static str,
    pub shelf_ctx_filter: &'static str,
    pub shelf_ctx_rename: &'static str,
    pub shelf_ctx_reveal: &'static str,
    pub shelf_sort_name_short: &'static str,
    pub shelf_sort_mod_desc_short: &'static str,
    pub shelf_sort_mod_asc_short: &'static str,
    pub shelf_sort_name_full: &'static str,
    pub shelf_sort_mod_desc_full: &'static str,
    pub shelf_sort_mod_asc_full: &'static str,
    pub shelf_open_folder: &'static str,
    pub shelf_recent_folders_placeholder: &'static str,
    pub shelf_view_single_tooltip: &'static str,
    pub shelf_view_spread_tooltip: &'static str,
    pub shelf_dup_checking: &'static str,
    pub shelf_dup_exit: &'static str,
    pub shelf_dup_check: &'static str,
    pub shelf_settings: &'static str,
    pub shelf_no_other_recent: &'static str,
    pub shelf_view_single_short: &'static str,
    pub shelf_view_spread_short: &'static str,
    pub shelf_favorites: &'static str,
    pub shelf_search_history: &'static str,
    pub shelf_search_placeholder: &'static str,
    pub shelf_status_initial: &'static str,
    pub shelf_status_folder_missing_prefix: &'static str,
    pub shelf_status_scanning_prefix: &'static str,
    pub shelf_status_scan_error_prefix: &'static str,
    pub shelf_folder_view_spread_toast: &'static str,
    pub shelf_folder_view_single_toast: &'static str,
    pub shelf_pick_folder_prompt: &'static str,
    pub shelf_empty_scanning: &'static str,
    pub shelf_empty_no_folder: &'static str,
    pub shelf_empty_no_duplicates: &'static str,
    pub shelf_empty_no_books: &'static str,
    pub shelf_empty_no_matches: &'static str,
    pub shelf_watcher_disabled: &'static str,
    pub shelf_dup_reason_size: &'static str,
    pub shelf_dup_reason_title: &'static str,
    pub shelf_dup_reason_visual: &'static str,

    // ── リーダー ──
    pub reader_set_cover_current: &'static str,
    pub reader_set_cover_right: &'static str,
    pub reader_set_cover_left: &'static str,
    pub reader_exit_fullscreen: &'static str,
    pub reader_enter_fullscreen: &'static str,
    pub reader_back_to_shelf: &'static str,
    pub reader_step_one_page: &'static str,
    pub reader_view_mode_label: &'static str,
    pub reader_view_mode_spread_toast: &'static str,
    pub reader_view_mode_single_toast: &'static str,
    pub reader_video_no_cover: &'static str,
    pub reader_set_cover_failed_prefix: &'static str,
    pub reader_page_load_error_prefix: &'static str,
    pub reader_opening_book: &'static str,
    pub reader_open_failed_prefix: &'static str,
    pub reader_last_page: &'static str,
    pub reader_first_page: &'static str,
    pub reader_ugoira_looping: &'static str,
    pub reader_ugoira_extracting: &'static str,
    pub reader_video_loading: &'static str,
}

pub fn fmt_change_cache_dir_message(path: &str) -> String {
    match current_locale() {
        Locale::Ja => format!(
            "キャッシュ保存先を次のフォルダに変更しますか？\n{}\n（既存のキャッシュは削除され、必要に応じて自動再生成されます）",
            path
        ),
        Locale::En => format!(
            "Change the cache folder to the following location?\n{}\n(Existing cache files will be deleted and regenerated as needed.)",
            path
        ),
    }
}

pub fn fmt_project_license(name: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("プロジェクトライセンス ({})", name),
        Locale::En => format!("Project License ({})", name),
    }
}

pub fn fmt_renamed_toast(file_name: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("名前を変更しました: {}", file_name),
        Locale::En => format!("Renamed to: {}", file_name),
    }
}

pub fn fmt_delete_confirm_batch_desc(count: usize) -> String {
    match current_locale() {
        Locale::Ja => {
            format!("選択中の {count} 件のファイルを完全に削除しますか？（この操作は取り消せません）")
        }
        Locale::En => format!(
            "Permanently delete the {count} selected {}? This action cannot be undone.",
            plural_en(count, "file", "files")
        ),
    }
}

pub fn fmt_delete_confirm_message(name: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("「{}」を完全に削除しますか？（この操作は取り消せません）", name),
        Locale::En => format!(
            "Permanently delete \"{}\"? This action cannot be undone.",
            name
        ),
    }
}

pub fn fmt_batch_delete_confirm_message(count: usize, preview_names: &[String]) -> String {
    let mut lines: Vec<String> = preview_names
        .iter()
        .take(5)
        .map(|n| format!("・{n}"))
        .collect();
    if count > 5 {
        let rest = count - 5;
        lines.push(match current_locale() {
            Locale::Ja => format!("…ほか {rest} 件"),
            Locale::En => format!("...and {rest} more"),
        });
    }
    let list = lines.join("\n");
    match current_locale() {
        Locale::Ja => format!(
            "選択中の {count} 件を完全に削除しますか？（この操作は取り消せません）\n{list}"
        ),
        Locale::En => format!(
            "Permanently delete {count} selected {}? This action cannot be undone.\n{list}",
            plural_en(count, "item", "items")
        ),
    }
}

pub fn fmt_batch_deleted_toast(deleted: usize, failed: usize) -> String {
    match current_locale() {
        Locale::Ja => {
            if failed == 0 {
                format!("{deleted} 件を削除しました")
            } else {
                format!("{deleted} 件を削除しました（{failed} 件失敗）")
            }
        }
        Locale::En => {
            if failed == 0 {
                format!("Deleted {deleted} {}", plural_en(deleted, "item", "items"))
            } else {
                format!(
                    "Deleted {deleted} {} ({failed} failed)",
                    plural_en(deleted, "item", "items")
                )
            }
        }
    }
}

pub fn fmt_batch_renamed_toast(renamed: usize, failed: usize) -> String {
    match current_locale() {
        Locale::Ja => {
            if failed == 0 {
                format!("{renamed} 件の名前を変更しました")
            } else {
                format!("{renamed} 件の名前を変更しました（{failed} 件失敗）")
            }
        }
        Locale::En => {
            if failed == 0 {
                format!("Renamed {renamed} {}", plural_en(renamed, "item", "items"))
            } else {
                format!(
                    "Renamed {renamed} {} ({failed} failed)",
                    plural_en(renamed, "item", "items")
                )
            }
        }
    }
}

pub fn fmt_batch_rename_summary(changed: usize, errors: usize) -> String {
    match current_locale() {
        Locale::Ja => {
            if errors > 0 {
                format!("変更対象 {changed} 件 / エラー {errors} 件")
            } else {
                format!("変更対象 {changed} 件")
            }
        }
        Locale::En => {
            if errors > 0 {
                format!("{changed} to rename / {errors} {}", plural_en(errors, "error", "errors"))
            } else {
                format!("{changed} to rename")
            }
        }
    }
}

pub fn fmt_ctx_selected_count(count: usize) -> String {
    match current_locale() {
        Locale::Ja => format!("{count} 件を選択中"),
        Locale::En => format!("{count} selected"),
    }
}

pub fn fmt_book_count(count: usize, formatted: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("{} 冊", formatted),
        Locale::En => format!("{} {}", formatted, plural_en(count, "book", "books")),
    }
}

pub fn fmt_book_count_compact(count: usize, formatted: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("{}冊", formatted),
        Locale::En => format!("{} {}", formatted, plural_en(count, "book", "books")),
    }
}

pub fn fmt_books_filtered(filtered: &str, all_count: usize, all: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("{} / {} 冊", filtered, all),
        Locale::En => format!("{} / {} {}", filtered, all, plural_en(all_count, "book", "books")),
    }
}

pub fn fmt_books_filtered_dup(
    filtered: &str,
    all_count: usize,
    all: &str,
    groups: usize,
    groups_fmt: &str,
) -> String {
    match current_locale() {
        Locale::Ja => format!("{} / {} 冊 ({} 組)", filtered, all, groups_fmt),
        Locale::En => format!(
            "{} / {} {} ({} {})",
            filtered,
            all,
            plural_en(all_count, "book", "books"),
            groups_fmt,
            plural_en(groups, "group", "groups")
        ),
    }
}

pub fn fmt_added_items(count: usize) -> String {
    match current_locale() {
        Locale::Ja => format!("{} 件を追加しました", count),
        Locale::En => format!("Added {} {}", count, plural_en(count, "item", "items")),
    }
}

pub fn fmt_drop_to_folder(count: usize) -> String {
    match current_locale() {
        Locale::Ja => format!(
            "現在開いている本棚フォルダへ、ドロップされた {} 件の書籍ファイルを移動またはコピーしますか？",
            count
        ),
        Locale::En => format!(
            "Move or copy {} dropped book {} into the current shelf folder?",
            count,
            plural_en(count, "file", "files")
        ),
    }
}

pub fn fmt_drop_no_folder(count: usize) -> String {
    match current_locale() {
        Locale::Ja => format!(
            "現在開いている本棚フォルダがありません。ドロップされた {} 件の最初のファイルを直接開きますか？",
            count
        ),
        Locale::En => format!(
            "No shelf folder is currently open. Open the first of {} dropped {} directly?",
            count,
            plural_en(count, "file", "files")
        ),
    }
}

pub fn fmt_drop_conflict_count(count: usize) -> String {
    match current_locale() {
        Locale::Ja => format!("追加先フォルダに同名のファイルが {} 件あります", count),
        Locale::En => format!(
            "{} {} with the same name already {} in the destination folder",
            count,
            plural_en(count, "file", "files"),
            plural_en(count, "exists", "exist")
        ),
    }
}

pub fn fmt_dup_missing_of_total(missing: &str, total_count: usize, total: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("{} 冊 / 全 {} 冊", missing, total),
        Locale::En => format!(
            "{} / {} {}",
            missing,
            total,
            plural_en(total_count, "book", "books")
        ),
    }
}

pub fn fmt_dup_skipped(count: usize) -> String {
    match current_locale() {
        Locale::Ja => format!("生成スキップ・読込不可: {} 件", count),
        Locale::En => format!("Skipped / unreadable: {}", count),
    }
}

pub fn fmt_sort_label(label: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("並び替え: {}", label),
        Locale::En => format!("Sort: {}", label),
    }
}

pub fn fmt_back_to_shelf_with_key(key: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("本棚に戻る ({})", key),
        Locale::En => format!("Back to shelf ({})", key),
    }
}

pub fn fmt_cover_set_toast(page_num: usize) -> String {
    match current_locale() {
        Locale::Ja => format!("{} ページ目を表紙に設定しました", page_num),
        Locale::En => format!("Set page {} as cover", page_num),
    }
}

pub fn fmt_ugoira_loading(loaded: usize, total: usize) -> String {
    match current_locale() {
        Locale::Ja => format!("うごイラ読込中 ({}/{}F)...", loaded, total),
        Locale::En => format!("Loading Ugoira ({}/{}F)...", loaded, total),
    }
}

pub fn fmt_ugoira_playing(loaded: usize, total: usize) -> String {
    match current_locale() {
        Locale::Ja => format!("うごイラ再生中（読込 {}/{}F）", loaded, total),
        Locale::En => format!("Playing Ugoira (loaded {}/{}F)", loaded, total),
    }
}

pub fn fmt_loading_page(page_num: usize) -> String {
    match current_locale() {
        Locale::Ja => format!("ページ {} を読込中...", page_num),
        Locale::En => format!("Loading page {}...", page_num),
    }
}

/// [`CoreError`] を現在のロケール向けのユーザー表示文字列へ変換する
#[allow(dead_code)]
pub fn format_core_error(err: &CoreError) -> String {
    match current_locale() {
        Locale::Ja => err.to_string(),
        Locale::En => match err {
            CoreError::Io(e) => format!("I/O error: {e}"),
            CoreError::Zip(e) => format!("Failed to process ZIP archive: {e}"),
            CoreError::SevenZ(e) => format!("Failed to process 7z archive: {e}"),
            CoreError::Pdf(e) => format!("Failed to process PDF document: {e}"),
            CoreError::Image(e) => format!("Failed to decode image: {e}"),
            CoreError::Json(e) => format!("Failed to serialize/deserialize settings: {e}"),
            CoreError::TomlSer(e) => format!("Failed to serialize TOML settings: {e}"),
            CoreError::TomlDe(e) => format!("Failed to deserialize TOML settings: {e}"),
            CoreError::ZipBombDetected { entry_name, max_size } => {
                format!("ZIP entry exceeds size limit ({max_size} bytes): {entry_name}")
            }
            CoreError::ImageDimensionTooLarge {
                actual_width,
                actual_height,
                max_dimension,
            } => format!(
                "Image dimensions exceed limit ({max_dimension}px): {actual_width}x{actual_height}"
            ),
            CoreError::PathTraversalDetected(p) => {
                format!("Path points outside parent directory: {}", p.display())
            }
            CoreError::NoValidImages(p) => {
                format!("No valid image entries found in archive: {}", p.display())
            }
            CoreError::EncryptedPdf(p) => {
                format!("Encrypted or protected PDF is not supported: {}", p.display())
            }
            CoreError::PasswordProtectedZip(p) => {
                format!("Password-protected archive is not supported: {}", p.display())
            }
            CoreError::PasswordProtectedSevenZ(p) => {
                format!("Password-protected archive is not supported: {}", p.display())
            }
            CoreError::UnsupportedFormat(p) => {
                format!("Unsupported file format: {}", p.display())
            }
            CoreError::NotUgoira(p) => {
                format!("Not an Ugoira archive: {}", p.display())
            }
            CoreError::Cancelled => "Operation cancelled".to_string(),
            CoreError::ImagePixelsTooLarge { width, height } => {
                format!("Image pixel count exceeds limit: {width}x{height}")
            }
            CoreError::VideoDecode(e) => format!("Failed to decode video: {e}"),
            CoreError::ArchiveMemoryLimitExceeded(e) => {
                format!("Archive extraction memory limit exceeded: {e}")
            }
        },
    }
}

/// 英語の単数形 / 複数形を返すヘルパー
#[inline]
#[allow(dead_code)]
pub fn plural_en<'a>(count: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 {
        singular
    } else {
        plural
    }
}

/// 新バージョン検出時の表示文字列
pub fn fmt_update_available(version: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("新しいバージョン v{version} が利用可能です"),
        Locale::En => format!("New version v{version} is available"),
    }
}

/// 本棚の設定ボタンに重ねる更新バッジ付きツールチップ文字列
pub fn fmt_update_settings_tooltip(version: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("設定（新バージョン v{version} が利用可能）"),
        Locale::En => format!("Settings (New version v{version} available)"),
    }
}

/// スキップ実行時のトースト文字列
pub fn fmt_update_skipped_toast(version: &str) -> String {
    match current_locale() {
        Locale::Ja => format!("v{version} の通知をスキップしました"),
        Locale::En => format!("Skipped update notification for v{version}"),
    }
}

/// 最終確認日時の表示文字列（経過秒に基づく相対表記）
pub fn fmt_update_last_checked(last_epoch: u64, now_epoch: u64) -> String {
    let elapsed = now_epoch.saturating_sub(last_epoch);
    match current_locale() {
        Locale::Ja => {
            if elapsed < 60 {
                "最終確認: たった今".to_string()
            } else if elapsed < 3600 {
                format!("最終確認: {} 分前", elapsed / 60)
            } else if elapsed < 86400 {
                format!("最終確認: {} 時間前", elapsed / 3600)
            } else {
                format!("最終確認: {} 日前", elapsed / 86400)
            }
        }
        Locale::En => {
            if elapsed < 60 {
                "Last checked: just now".to_string()
            } else if elapsed < 3600 {
                let m = elapsed / 60;
                format!("Last checked: {m} {} ago", plural_en(m as usize, "minute", "minutes"))
            } else if elapsed < 86400 {
                let h = elapsed / 3600;
                format!("Last checked: {h} {} ago", plural_en(h as usize, "hour", "hours"))
            } else {
                let d = elapsed / 86400;
                format!("Last checked: {d} {} ago", plural_en(d as usize, "day", "days"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_for_returns_expected_strings_without_mutating_global_locale() {
        assert_eq!(strings_for(Locale::Ja).appearance_theme_dark, "ダーク");
        assert_eq!(strings_for(Locale::En).appearance_theme_dark, "Dark");
    }

    #[test]
    fn resolve_locale_respects_explicit_language() {
        assert_eq!(resolve_locale(Language::Ja), Locale::Ja);
        assert_eq!(resolve_locale(Language::En), Locale::En);
    }

    #[test]
    fn plural_en_handles_singular_and_plural() {
        assert_eq!(plural_en(0, "book", "books"), "books");
        assert_eq!(plural_en(1, "book", "books"), "book");
        assert_eq!(plural_en(2, "book", "books"), "books");
    }
}
