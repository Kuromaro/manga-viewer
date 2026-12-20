use std::path::{Path, PathBuf};

use manga_core::{validate_safe_regex_pattern, KeyBindings, MouseAction, MouseBindings};

use crate::input_bindings::binding_str_equals;
use crate::settings::licenses::{RustCrateLicense, RUST_THIRD_PARTY_LICENSES};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyActionScope {
    Reader,
    Shelf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyActionField {
    ViewerNextPage,
    ViewerPrevPage,
    ViewerStepNextPage,
    ViewerNextBook,
    ViewerPrevBook,
    ViewerFirstSpread,
    ViewerLastSpread,
    ViewerCycleViewMode,
    ViewerSetCoverPage,
    ViewerToggleFullscreen,
    ViewerBackToShelf,
    ShelfFocusSearch,
    ShelfOpenBook,
    ShelfRenameBook,
    ShelfRevealInExplorer,
    ShelfDeleteBook,
    ShelfRefresh,
}

impl KeyActionField {
    pub const READER: &[Self] = &[
        Self::ViewerNextPage,
        Self::ViewerPrevPage,
        Self::ViewerStepNextPage,
        Self::ViewerNextBook,
        Self::ViewerPrevBook,
        Self::ViewerFirstSpread,
        Self::ViewerLastSpread,
        Self::ViewerCycleViewMode,
        Self::ViewerSetCoverPage,
        Self::ViewerToggleFullscreen,
        Self::ViewerBackToShelf,
    ];

    pub const SHELF: &[Self] = &[
        Self::ShelfFocusSearch,
        Self::ShelfOpenBook,
        Self::ShelfRenameBook,
        Self::ShelfRevealInExplorer,
        Self::ShelfDeleteBook,
        Self::ShelfRefresh,
    ];

    #[allow(dead_code)]
    pub const ALL: &[Self] = &[
        Self::ViewerNextPage,
        Self::ViewerPrevPage,
        Self::ViewerStepNextPage,
        Self::ViewerNextBook,
        Self::ViewerPrevBook,
        Self::ViewerFirstSpread,
        Self::ViewerLastSpread,
        Self::ViewerCycleViewMode,
        Self::ViewerSetCoverPage,
        Self::ViewerToggleFullscreen,
        Self::ViewerBackToShelf,
        Self::ShelfFocusSearch,
        Self::ShelfOpenBook,
        Self::ShelfRenameBook,
        Self::ShelfRevealInExplorer,
        Self::ShelfDeleteBook,
        Self::ShelfRefresh,
    ];

    pub fn scope(self) -> KeyActionScope {
        match self {
            Self::ViewerNextPage
            | Self::ViewerPrevPage
            | Self::ViewerStepNextPage
            | Self::ViewerNextBook
            | Self::ViewerPrevBook
            | Self::ViewerFirstSpread
            | Self::ViewerLastSpread
            | Self::ViewerCycleViewMode
            | Self::ViewerSetCoverPage
            | Self::ViewerToggleFullscreen
            | Self::ViewerBackToShelf => KeyActionScope::Reader,
            Self::ShelfFocusSearch
            | Self::ShelfOpenBook
            | Self::ShelfRenameBook
            | Self::ShelfRevealInExplorer
            | Self::ShelfDeleteBook
            | Self::ShelfRefresh => KeyActionScope::Shelf,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ViewerNextPage => "進む",
            Self::ViewerPrevPage => "戻る",
            Self::ViewerStepNextPage => "1ページ進む",
            Self::ViewerNextBook => "次の本",
            Self::ViewerPrevBook => "前の本",
            Self::ViewerFirstSpread => "最初のページ",
            Self::ViewerLastSpread => "最後のページ",
            Self::ViewerCycleViewMode => "表示モード切替",
            Self::ViewerSetCoverPage => "表紙に設定",
            Self::ViewerToggleFullscreen => "全画面",
            Self::ViewerBackToShelf => "本棚に戻る",
            Self::ShelfFocusSearch => "検索フォーカス",
            Self::ShelfOpenBook => "本を開く",
            Self::ShelfRenameBook => "名前変更",
            Self::ShelfRevealInExplorer => "エクスプローラーで表示",
            Self::ShelfDeleteBook => "削除",
            Self::ShelfRefresh => "再読み込み",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ViewerNextPage => "次のページへ移動",
            Self::ViewerPrevPage => "前のページへ移動",
            Self::ViewerStepNextPage => "見開きでも1ページだけ進む",
            Self::ViewerNextBook => "フォルダ内の次の本を開く",
            Self::ViewerPrevBook => "フォルダ内の前の本を開く",
            Self::ViewerFirstSpread => "先頭のページへ移動",
            Self::ViewerLastSpread => "末尾のページへ移動",
            Self::ViewerCycleViewMode => "見開き / 単ページを切り替え",
            Self::ViewerSetCoverPage => "現在のページを表紙に設定",
            Self::ViewerToggleFullscreen => "全画面表示の切り替え",
            Self::ViewerBackToShelf => "ビューアーを閉じて本棚へ戻る",
            Self::ShelfFocusSearch => "検索ボックスへカーソルを移動",
            Self::ShelfOpenBook => "選択中の本を開く",
            Self::ShelfRenameBook => "選択中の本のファイル名を変更",
            Self::ShelfRevealInExplorer => "選択中の本をエクスプローラーで表示",
            Self::ShelfDeleteBook => "選択中の本を削除",
            Self::ShelfRefresh => "ライブラリを再スキャン",
        }
    }

    pub fn mouse_action(self) -> Option<MouseAction> {
        match self {
            Self::ViewerNextPage => Some(MouseAction::NextPage),
            Self::ViewerPrevPage => Some(MouseAction::PrevPage),
            Self::ViewerStepNextPage => Some(MouseAction::StepNextPage),
            Self::ViewerNextBook => Some(MouseAction::NextBook),
            Self::ViewerPrevBook => Some(MouseAction::PrevBook),
            Self::ViewerFirstSpread => Some(MouseAction::FirstSpread),
            Self::ViewerLastSpread => Some(MouseAction::LastSpread),
            Self::ViewerCycleViewMode => Some(MouseAction::CycleViewMode),
            Self::ViewerSetCoverPage => Some(MouseAction::SetCoverPage),
            Self::ViewerToggleFullscreen => Some(MouseAction::ToggleFullscreen),
            Self::ViewerBackToShelf => Some(MouseAction::BackToShelf),
            _ => None,
        }
    }

    pub fn get(self, kb: &KeyBindings) -> &Vec<String> {
        match self {
            Self::ViewerNextPage => &kb.viewer_next_page,
            Self::ViewerPrevPage => &kb.viewer_prev_page,
            Self::ViewerStepNextPage => &kb.viewer_step_next_page,
            Self::ViewerNextBook => &kb.viewer_next_book,
            Self::ViewerPrevBook => &kb.viewer_prev_book,
            Self::ViewerFirstSpread => &kb.viewer_first_spread,
            Self::ViewerLastSpread => &kb.viewer_last_spread,
            Self::ViewerCycleViewMode => &kb.viewer_cycle_view_mode,
            Self::ViewerSetCoverPage => &kb.viewer_set_cover_page,
            Self::ViewerToggleFullscreen => &kb.viewer_toggle_fullscreen,
            Self::ViewerBackToShelf => &kb.viewer_back_to_shelf,
            Self::ShelfFocusSearch => &kb.shelf_focus_search,
            Self::ShelfOpenBook => &kb.shelf_open_book,
            Self::ShelfRenameBook => &kb.shelf_rename_book,
            Self::ShelfRevealInExplorer => &kb.shelf_reveal_in_explorer,
            Self::ShelfDeleteBook => &kb.shelf_delete_book,
            Self::ShelfRefresh => &kb.shelf_refresh,
        }
    }

    pub fn get_mut(self, kb: &mut KeyBindings) -> &mut Vec<String> {
        match self {
            Self::ViewerNextPage => &mut kb.viewer_next_page,
            Self::ViewerPrevPage => &mut kb.viewer_prev_page,
            Self::ViewerStepNextPage => &mut kb.viewer_step_next_page,
            Self::ViewerNextBook => &mut kb.viewer_next_book,
            Self::ViewerPrevBook => &mut kb.viewer_prev_book,
            Self::ViewerFirstSpread => &mut kb.viewer_first_spread,
            Self::ViewerLastSpread => &mut kb.viewer_last_spread,
            Self::ViewerCycleViewMode => &mut kb.viewer_cycle_view_mode,
            Self::ViewerSetCoverPage => &mut kb.viewer_set_cover_page,
            Self::ViewerToggleFullscreen => &mut kb.viewer_toggle_fullscreen,
            Self::ViewerBackToShelf => &mut kb.viewer_back_to_shelf,
            Self::ShelfFocusSearch => &mut kb.shelf_focus_search,
            Self::ShelfOpenBook => &mut kb.shelf_open_book,
            Self::ShelfRenameBook => &mut kb.shelf_rename_book,
            Self::ShelfRevealInExplorer => &mut kb.shelf_reveal_in_explorer,
            Self::ShelfDeleteBook => &mut kb.shelf_delete_book,
            Self::ShelfRefresh => &mut kb.shelf_refresh,
        }
    }
}

/// 指定スコープ内で同一キーの重複割当を自動解除しつつスロットへキーを設定する
pub fn set_key_binding_slot(
    kb: &mut KeyBindings,
    field: KeyActionField,
    slot: usize,
    new_key: String,
) {
    if new_key.is_empty() {
        return;
    }
    let scope_fields = match field.scope() {
        KeyActionScope::Reader => KeyActionField::READER,
        KeyActionScope::Shelf => KeyActionField::SHELF,
    };

    for &other in scope_fields {
        let list = other.get_mut(kb);
        let mut idx = 0usize;
        list.retain(|existing| {
            let cur_idx = idx;
            idx += 1;
            if other == field && cur_idx == slot {
                return true;
            }
            !binding_str_equals(existing, &new_key) && existing != &new_key
        });
    }

    let list = field.get_mut(kb);
    if slot == 0 {
        if list.is_empty() {
            list.push(new_key);
        } else {
            list[0] = new_key;
        }
    } else if list.len() <= 1 {
        list.push(new_key);
    } else {
        list[1] = new_key;
    }
    list.retain(|k| !k.is_empty());
    if list.len() > 2 {
        list.truncate(2);
    }
}

pub fn clear_key_binding_slot(kb: &mut KeyBindings, field: KeyActionField, slot: usize) {
    let list = field.get_mut(kb);
    if slot < list.len() {
        list.remove(slot);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseInputKey {
    WheelDown,
    WheelUp,
    MiddleClick,
    RightClick,
    SideBack,
    SideForward,
}

impl MouseInputKey {
    pub fn label(self) -> &'static str {
        match self {
            Self::WheelDown => "ホイール下",
            Self::WheelUp => "ホイール上",
            Self::MiddleClick => "中クリック",
            Self::RightClick => "右クリック",
            Self::SideBack => "サイド戻る",
            Self::SideForward => "サイド進む",
        }
    }
}

pub fn find_mouse_input_for_action(
    mb: &MouseBindings,
    action: MouseAction,
) -> Option<MouseInputKey> {
    if mb.wheel_down == action {
        Some(MouseInputKey::WheelDown)
    } else if mb.wheel_up == action {
        Some(MouseInputKey::WheelUp)
    } else if mb.middle_click == action {
        Some(MouseInputKey::MiddleClick)
    } else if mb.right_click == action {
        Some(MouseInputKey::RightClick)
    } else if mb.side_back == action {
        Some(MouseInputKey::SideBack)
    } else if mb.side_forward == action {
        Some(MouseInputKey::SideForward)
    } else {
        None
    }
}

pub fn set_mouse_input_for_action(
    mb: &mut MouseBindings,
    action: MouseAction,
    input: Option<MouseInputKey>,
) {
    if mb.wheel_down == action {
        mb.wheel_down = MouseAction::None;
    }
    if mb.wheel_up == action {
        mb.wheel_up = MouseAction::None;
    }
    if mb.middle_click == action {
        mb.middle_click = MouseAction::None;
    }
    if mb.right_click == action {
        mb.right_click = MouseAction::None;
    }
    if mb.side_back == action {
        mb.side_back = MouseAction::None;
    }
    if mb.side_forward == action {
        mb.side_forward = MouseAction::None;
    }

    if let Some(inp) = input {
        match inp {
            MouseInputKey::WheelDown => mb.wheel_down = action,
            MouseInputKey::WheelUp => mb.wheel_up = action,
            MouseInputKey::MiddleClick => mb.middle_click = action,
            MouseInputKey::RightClick => mb.right_click = action,
            MouseInputKey::SideBack => mb.side_back = action,
            MouseInputKey::SideForward => mb.side_forward = action,
        }
    }
}

/// `/pattern/flags` 形式の正規表現リテラルを解析する
pub fn parse_regex_literal(word: &str) -> Option<(&str, &str)> {
    let trimmed = word.trim();
    if !trimmed.starts_with('/') || trimmed.len() < 3 {
        return None;
    }
    let rest = &trimmed[1..];
    let last_slash = rest.rfind('/')?;
    if last_slash == 0 {
        return None;
    }
    let pattern = &rest[..last_slash];
    let flags = &rest[(last_slash + 1)..];
    if !flags.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    Some((pattern, flags))
}

pub fn is_regex_keyword(word: &str) -> bool {
    parse_regex_literal(word).is_some()
}

/// NG キーワード入力文字列の正規表現構文・安全サイズ・重複を検証する
pub fn validate_ng_keyword_input(
    raw: &str,
    existing: &[String],
    editing_index: Option<usize>,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with('/') {
        if let Some((pattern, flags)) = parse_regex_literal(trimmed) {
            let mut seen_flags = [false; 5];
            for ch in flags.chars() {
                let slot = match ch {
                    'i' => 0,
                    'm' => 1,
                    's' => 2,
                    'u' => 3,
                    'g' => 4,
                    _ => {
                        return Some(
                            "正規表現のフラグは i / m / s / u / g のみ使用できます".to_string(),
                        );
                    }
                };
                if seen_flags[slot] {
                    return Some(
                        "正規表現のフラグは i / m / s / u / g のみ使用できます".to_string(),
                    );
                }
                seen_flags[slot] = true;
            }
            if let Err(err) = validate_safe_regex_pattern(pattern) {
                if err.contains("1..=256") {
                    return Some(
                        "正規表現パターンは 1〜256 文字以内で入力してください".to_string(),
                    );
                }
                return Some(format!("正規表現の構文または複雑度が不正です: {}", err));
            }
        } else {
            return Some(
                "正規表現は /pattern/flags の形式で入力してください（例: /^C\\d+$/i）"
                    .to_string(),
            );
        }
    }

    let trimmed_lower = trimmed.to_lowercase();
    let duplicate = existing
        .iter()
        .enumerate()
        .any(|(i, k)| Some(i) != editing_index && k.to_lowercase() == trimmed_lower);
    if duplicate {
        return Some("すでに登録されているキーワードです".to_string());
    }

    None
}

/// カスタムキャッシュフォルダ指定時の実保存先（`MangaViewerCache` サブフォルダ自動付与・重複回避）を返す
pub fn resolve_preview_cache_dir(custom_dir: Option<&Path>, default_dir: &Path) -> PathBuf {
    match custom_dir {
        Some(custom) => {
            let ends_with_cache = custom
                .file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case("MangaViewerCache"))
                .unwrap_or(false);
            if ends_with_cache {
                custom.to_path_buf()
            } else {
                custom.join("MangaViewerCache")
            }
        }
        None => default_dir.to_path_buf(),
    }
}

pub fn is_unc_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("\\\\") || s.starts_with("//")
}

/// サードパーティクレート一覧をパッケージ名・バージョン・ライセンス・説明で絞り込む（スペース区切り AND 対応）
pub fn filter_third_party_licenses(query: &str) -> Vec<&'static RustCrateLicense> {
    let tokens: Vec<String> = query
        .split(|c: char| c.is_whitespace() || c == '\u{3000}')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return RUST_THIRD_PARTY_LICENSES.iter().collect();
    }
    RUST_THIRD_PARTY_LICENSES
        .iter()
        .filter(|entry| {
            let haystack = format!(
                "{} {} {} {}",
                entry.name, entry.version, entry.license, entry.description
            )
            .to_lowercase();
            tokens.iter().all(|tok| haystack.contains(tok))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use manga_core::{KeyBindings, MouseAction, MouseBindings};

    use super::{
        clear_key_binding_slot, filter_third_party_licenses, find_mouse_input_for_action,
        is_regex_keyword, resolve_preview_cache_dir, set_key_binding_slot,
        set_mouse_input_for_action, validate_ng_keyword_input, KeyActionField, MouseInputKey,
    };

    #[test]
    fn key_binding_slot_deduplicates_within_same_scope_only() {
        let mut kb = KeyBindings::default();
        // リーダー内で Right (PrevPage) を NextPage の slot 1 に割り当てると PrevPage からは自動除去される
        set_key_binding_slot(&mut kb, KeyActionField::ViewerNextPage, 1, "right".to_string());
        assert_eq!(kb.viewer_next_page, vec!["Left", "right"]);
        assert!(kb.viewer_prev_page.is_empty());

        // 本棚操作に同じキーを割り当ててもリーダー側とは干渉しない
        set_key_binding_slot(
            &mut kb,
            KeyActionField::ShelfFocusSearch,
            0,
            "Left".to_string(),
        );
        assert_eq!(kb.shelf_focus_search, vec!["Left", "Ctrl+F"]);
        assert_eq!(kb.viewer_next_page, vec!["Left", "right"]);

        clear_key_binding_slot(&mut kb, KeyActionField::ViewerNextPage, 1);
        assert_eq!(kb.viewer_next_page, vec!["Left"]);
    }

    #[test]
    fn mouse_binding_replaces_previous_assignment() {
        let mut mb = MouseBindings::default();
        assert_eq!(
            find_mouse_input_for_action(&mb, MouseAction::ToggleFullscreen),
            Some(MouseInputKey::MiddleClick)
        );

        // NextPage に MiddleClick を割り当てると、元々 MiddleClick だった ToggleFullscreen は解除され、
        // 元々 NextPage にあった WheelDown も解放される
        set_mouse_input_for_action(
            &mut mb,
            MouseAction::NextPage,
            Some(MouseInputKey::MiddleClick),
        );
        assert_eq!(
            find_mouse_input_for_action(&mb, MouseAction::NextPage),
            Some(MouseInputKey::MiddleClick)
        );
        assert_eq!(
            find_mouse_input_for_action(&mb, MouseAction::ToggleFullscreen),
            None
        );
        assert_eq!(mb.wheel_down, MouseAction::None);

        set_mouse_input_for_action(&mut mb, MouseAction::NextPage, None);
        assert_eq!(
            find_mouse_input_for_action(&mb, MouseAction::NextPage),
            None
        );
    }

    #[test]
    fn ng_keyword_validation_detects_regex_syntax_and_duplicates() {
        let existing = vec!["DL版".to_string(), "/^C\\d+$/i".to_string()];

        assert!(is_regex_keyword("/^C\\d+$/i"));
        assert!(!is_regex_keyword("DL版"));
        assert!(!is_regex_keyword("/incomplete"));

        // 形式エラー・不正正規表現・不正フラグ
        assert!(validate_ng_keyword_input("/unclosed", &existing, None).is_some());
        assert!(validate_ng_keyword_input("/[unclosed/", &existing, None).is_some());
        assert!(validate_ng_keyword_input("/test/xyz", &existing, None).is_some());
        assert!(validate_ng_keyword_input("/test/ii", &existing, None).is_some());
        assert!(validate_ng_keyword_input("/^test$/i", &existing, None).is_none());

        // 重複チェック（新規 vs 編集時自身除外、Unicode 小文字化含む）
        assert!(validate_ng_keyword_input("dl版", &existing, None).is_some());
        assert!(validate_ng_keyword_input("dl版", &existing, Some(0)).is_none());
        assert!(validate_ng_keyword_input("/^C\\d+$/i", &existing, Some(0)).is_some());
        let unicode_existing = vec!["ＡＢＣ".to_string()];
        assert!(validate_ng_keyword_input("ａｂｃ", &unicode_existing, None).is_some());
    }

    #[test]
    fn preview_cache_dir_appends_subfolder_without_double_nesting() {
        let def = Path::new("C:\\Users\\test\\AppData\\Local\\MangaViewer\\cache");
        assert_eq!(resolve_preview_cache_dir(None, def), def);
        assert_eq!(
            resolve_preview_cache_dir(Some(Path::new("D:\\Cache")), def),
            Path::new("D:\\Cache\\MangaViewerCache")
        );
        assert_eq!(
            resolve_preview_cache_dir(Some(Path::new("D:\\Cache\\MangaViewerCache")), def),
            Path::new("D:\\Cache\\MangaViewerCache")
        );
    }

    #[test]
    fn filters_third_party_licenses_by_name_and_spdx() {
        let all = filter_third_party_licenses("");
        assert!(!all.is_empty());

        let gpui_only = filter_third_party_licenses("gpui");
        assert!(!gpui_only.is_empty());
        assert!(gpui_only.iter().any(|e| e.name == "gpui"));

        let and_match = filter_third_party_licenses("gpui Apache-2.0");
        assert!(!and_match.is_empty());
        assert!(and_match.iter().any(|e| e.name == "gpui"));

        let mit_list = filter_third_party_licenses("MIT");
        assert!(mit_list.len() >= 2);
        assert!(filter_third_party_licenses("no-such-crate-xyz").is_empty());
    }
}
