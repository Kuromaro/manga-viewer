use gpui::{Keystroke, MouseButton, NavigationDirection};
use manga_core::{KeyBindings, MouseAction, MouseBindings};

/// リーダー画面で実行可能な操作アクション（廃止済みの画質補正は除外）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderAction {
    NextPage,
    PrevPage,
    StepNextPage,
    NextBook,
    PrevBook,
    FirstSpread,
    LastSpread,
    CycleViewMode,
    SetCoverPage,
    ToggleFullscreen,
    BackToShelf,
}

/// 本棚画面で実行可能な操作アクション
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfAction {
    FocusSearch,
    OpenBook,
    RenameBook,
    RevealInExplorer,
    DeleteBook,
    Refresh,
}

/// GPUI の `Keystroke` を `settings.toml` 用の正規キー文字列表現（例: `"Left"`, `"Space"`, `"Ctrl+F"`）へ変換する
pub fn normalize_keystroke_to_config_str(ks: &Keystroke) -> Option<String> {
    let raw_key = ks.key.as_str();
    if raw_key.is_empty()
        || matches!(
            raw_key,
            "control" | "shift" | "alt" | "meta" | "platform" | "super"
        )
    {
        return None;
    }

    let has_ctrl = ks.modifiers.control || ks.modifiers.platform;
    let has_alt = ks.modifiers.alt;
    let has_shift = ks.modifiers.shift;

    // 修飾キーなしの単一記号文字（'/' 等、配列により Shift を伴う記号）は印字文字優先。
    // ASCII 英字は Shift+S 等を個別割当できるよう除外する。
    let is_ascii_alpha = raw_key.len() == 1 && raw_key.as_bytes()[0].is_ascii_alphabetic();
    if !has_ctrl && !has_alt && !is_ascii_alpha && raw_key.chars().count() == 1 && raw_key != " " {
        if let Some(ch) = ks.key_char.as_deref() {
            if ch.chars().count() == 1 && ch != " " {
                return Some(ch.to_string());
            }
        }
        return Some(raw_key.to_string());
    }

    let mut parts = Vec::new();
    if has_ctrl {
        parts.push("Ctrl".to_string());
    }
    if has_alt {
        parts.push("Alt".to_string());
    }
    if has_shift {
        parts.push("Shift".to_string());
    }

    let mapped = normalize_key_name(raw_key, has_ctrl || has_alt);
    parts.push(mapped);
    Some(parts.join("+"))
}

fn normalize_key_name(key: &str, uppercase_single: bool) -> String {
    match key.to_ascii_lowercase().as_str() {
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "space" => "Space".to_string(),
        "escape" | "esc" => "Escape".to_string(),
        "enter" | "return" => "Enter".to_string(),
        "tab" => "Tab".to_string(),
        "backspace" => "Backspace".to_string(),
        "delete" => "Delete".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        "f1" => "F1".to_string(),
        "f2" => "F2".to_string(),
        "f3" => "F3".to_string(),
        "f4" => "F4".to_string(),
        "f5" => "F5".to_string(),
        "f6" => "F6".to_string(),
        "f7" => "F7".to_string(),
        "f8" => "F8".to_string(),
        "f9" => "F9".to_string(),
        "f10" => "F10".to_string(),
        "f11" => "F11".to_string(),
        "f12" => "F12".to_string(),
        other if uppercase_single && other.chars().count() == 1 => other.to_ascii_uppercase(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedBinding {
    ctrl: bool,
    alt: bool,
    shift: bool,
    key_lower: String,
}

fn canonicalize_key_name(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "esc" | "escape" => "escape".to_string(),
        "return" | "enter" => "enter".to_string(),
        "del" | "delete" => "delete".to_string(),
        other => other.to_string(),
    }
}

fn parse_binding(binding: &str) -> ParsedBinding {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut rem = binding;

    loop {
        let lower = rem.to_ascii_lowercase();
        if let Some((prefix_len, kind)) = [
            ("ctrl+", 1),
            ("control+", 1),
            ("cmd+", 1),
            ("meta+", 1),
            ("alt+", 2),
            ("option+", 2),
            ("shift+", 3),
        ]
        .iter()
        .find_map(|(p, k)| if lower.starts_with(p) { Some((p.len(), *k)) } else { None })
        {
            match kind {
                1 => ctrl = true,
                2 => alt = true,
                3 => shift = true,
                _ => {}
            }
            rem = &rem[prefix_len..];
        } else {
            break;
        }
    }

    ParsedBinding {
        ctrl,
        alt,
        shift,
        key_lower: canonicalize_key_name(rem),
    }
}

/// GPUI `Keystroke` が設定文字列（例: `"Left"`, `"Space"`, `"Ctrl+F"`）に一致するか判定する
pub fn matches_key_binding(ks: &Keystroke, binding: &str) -> bool {
    if binding.is_empty() {
        return false;
    }
    let parsed = parse_binding(binding);
    let has_ctrl = ks.modifiers.control || ks.modifiers.platform;
    let has_alt = ks.modifiers.alt;
    let has_shift = ks.modifiers.shift;

    // 単独の記号印字文字（例: "/" が日本語配列や英語配列で Shift 押下を伴う場合も含む）。
    // ASCII 英字は Shift+S 等を区別するため対象外とする。
    let is_ascii_alpha =
        parsed.key_lower.len() == 1 && parsed.key_lower.as_bytes()[0].is_ascii_alphabetic();
    if !parsed.ctrl
        && !parsed.alt
        && !parsed.shift
        && !is_ascii_alpha
        && parsed.key_lower.chars().count() == 1
        && !has_ctrl
        && !has_alt
    {
        if let Some(ch) = ks.key_char.as_deref() {
            if ch.to_ascii_lowercase() == parsed.key_lower {
                return true;
            }
        }
    }

    if has_ctrl != parsed.ctrl || has_alt != parsed.alt || has_shift != parsed.shift {
        return false;
    }

    let ks_key = canonicalize_key_name(&ks.key);
    ks_key == parsed.key_lower
}

/// 2つのキー設定文字列が論理的に同一のショートカットを指すか判定する（例: `"Left"` と `"left"`、`"Ctrl+f"` と `"Ctrl+F"`）
pub fn binding_str_equals(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    parse_binding(a) == parse_binding(b)
}

fn matches_any(ks: &Keystroke, list: &[String]) -> bool {
    list.iter().any(|b| matches_key_binding(ks, b))
}

/// リーダー画面でのキー入力に対応するアクションを解決する
pub fn resolve_reader_key_action(ks: &Keystroke, kb: &KeyBindings) -> Option<ReaderAction> {
    if matches_any(ks, &kb.viewer_next_page) {
        Some(ReaderAction::NextPage)
    } else if matches_any(ks, &kb.viewer_prev_page) {
        Some(ReaderAction::PrevPage)
    } else if matches_any(ks, &kb.viewer_step_next_page) {
        Some(ReaderAction::StepNextPage)
    } else if matches_any(ks, &kb.viewer_next_book) {
        Some(ReaderAction::NextBook)
    } else if matches_any(ks, &kb.viewer_prev_book) {
        Some(ReaderAction::PrevBook)
    } else if matches_any(ks, &kb.viewer_first_spread) {
        Some(ReaderAction::FirstSpread)
    } else if matches_any(ks, &kb.viewer_last_spread) {
        Some(ReaderAction::LastSpread)
    } else if matches_any(ks, &kb.viewer_cycle_view_mode) {
        Some(ReaderAction::CycleViewMode)
    } else if matches_any(ks, &kb.viewer_set_cover_page) {
        Some(ReaderAction::SetCoverPage)
    } else if matches_any(ks, &kb.viewer_toggle_fullscreen) {
        Some(ReaderAction::ToggleFullscreen)
    } else if matches_any(ks, &kb.viewer_back_to_shelf) {
        Some(ReaderAction::BackToShelf)
    } else {
        None
    }
}

/// 本棚画面でのキー入力に対応するアクションを解決する
pub fn resolve_shelf_key_action(ks: &Keystroke, kb: &KeyBindings) -> Option<ShelfAction> {
    if matches_any(ks, &kb.shelf_focus_search) {
        Some(ShelfAction::FocusSearch)
    } else if matches_any(ks, &kb.shelf_open_book) {
        Some(ShelfAction::OpenBook)
    } else if matches_any(ks, &kb.shelf_rename_book) {
        Some(ShelfAction::RenameBook)
    } else if matches_any(ks, &kb.shelf_reveal_in_explorer) {
        Some(ShelfAction::RevealInExplorer)
    } else if matches_any(ks, &kb.shelf_delete_book) {
        Some(ShelfAction::DeleteBook)
    } else if matches_any(ks, &kb.shelf_refresh) {
        Some(ShelfAction::Refresh)
    } else {
        None
    }
}

/// 設定保存用の `MouseAction` をリーダーアクションへ変換
pub fn mouse_action_to_reader_action(action: MouseAction) -> Option<ReaderAction> {
    match action {
        MouseAction::None => None,
        MouseAction::NextPage => Some(ReaderAction::NextPage),
        MouseAction::PrevPage => Some(ReaderAction::PrevPage),
        MouseAction::StepNextPage => Some(ReaderAction::StepNextPage),
        MouseAction::NextBook => Some(ReaderAction::NextBook),
        MouseAction::PrevBook => Some(ReaderAction::PrevBook),
        MouseAction::ToggleFullscreen => Some(ReaderAction::ToggleFullscreen),
        MouseAction::BackToShelf => Some(ReaderAction::BackToShelf),
        MouseAction::CycleViewMode => Some(ReaderAction::CycleViewMode),
        MouseAction::SetCoverPage => Some(ReaderAction::SetCoverPage),
        MouseAction::FirstSpread => Some(ReaderAction::FirstSpread),
        MouseAction::LastSpread => Some(ReaderAction::LastSpread),
    }
}

/// マウスボタンに対応するリーダーアクションを解決する
pub fn resolve_mouse_button_action(
    button: MouseButton,
    mb: &MouseBindings,
) -> Option<ReaderAction> {
    let action = match button {
        MouseButton::Middle => mb.middle_click,
        MouseButton::Right => mb.right_click,
        MouseButton::Navigate(NavigationDirection::Back) => mb.side_back,
        MouseButton::Navigate(NavigationDirection::Forward) => mb.side_forward,
        _ => return None,
    };
    mouse_action_to_reader_action(action)
}

/// ホイール垂直スクロール量に対応するリーダーアクションを解決する
pub fn resolve_wheel_action(delta_y: f32, mb: &MouseBindings) -> Option<ReaderAction> {
    if delta_y < 0.0 {
        mouse_action_to_reader_action(mb.wheel_down)
    } else if delta_y > 0.0 {
        mouse_action_to_reader_action(mb.wheel_up)
    } else {
        None
    }
}

/// UI 表示用のキー名フォーマット（`"Left"` -> `"←"`, `"PageDown"` -> `"PgDn"` 等）
pub fn format_key_display(binding: &str) -> String {
    if binding == "+" {
        return "+".to_string();
    }
    let (mods, last): (Vec<&str>, &str) = if let Some(prefix) = binding.strip_suffix("++") {
        (prefix.split('+').filter(|s| !s.is_empty()).collect(), "+")
    } else {
        let parts: Vec<&str> = binding.split('+').collect();
        if let Some((&last, mods)) = parts.split_last() {
            (mods.to_vec(), last)
        } else {
            return binding.to_string();
        }
    };

    let key_disp = match last.to_ascii_lowercase().as_str() {
        "left" => "←".to_string(),
        "right" => "→".to_string(),
        "up" => "↑".to_string(),
        "down" => "↓".to_string(),
        "escape" | "esc" => "Esc".to_string(),
        "space" => "Space".to_string(),
        "delete" => "Del".to_string(),
        "pagedown" => "PgDn".to_string(),
        "pageup" => "PgUp".to_string(),
        "backspace" => "BS".to_string(),
        _ if last.len() == 1 => last.to_ascii_uppercase(),
        _ => last.to_string(),
    };
    if mods.is_empty() {
        key_disp
    } else {
        format!("{}+{}", mods.join("+"), key_disp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    #[test]
    fn matches_config_key_names_with_gpui_keystrokes() {
        let kb = KeyBindings::default();

        let left = Keystroke::parse("left").unwrap();
        assert_eq!(resolve_reader_key_action(&left, &kb), Some(ReaderAction::NextPage));

        let space = Keystroke::parse("space").unwrap();
        assert_eq!(resolve_reader_key_action(&space, &kb), Some(ReaderAction::NextPage));

        let ctrl_f = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
            key: "f".to_string(),
            key_char: None,
        };
        assert_eq!(resolve_shelf_key_action(&ctrl_f, &kb), Some(ShelfAction::FocusSearch));

        let slash = Keystroke {
            modifiers: Modifiers::default(),
            key: "/".to_string(),
            key_char: Some("/".to_string()),
        };
        assert_eq!(resolve_shelf_key_action(&slash, &kb), Some(ShelfAction::FocusSearch));
    }

    #[test]
    fn normalizes_gpui_keystroke_to_config_format() {
        let left = Keystroke::parse("left").unwrap();
        assert_eq!(normalize_keystroke_to_config_str(&left).as_deref(), Some("Left"));

        let space = Keystroke::parse("space").unwrap();
        assert_eq!(normalize_keystroke_to_config_str(&space).as_deref(), Some("Space"));

        let ctrl_e = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
            key: "e".to_string(),
            key_char: None,
        };
        assert_eq!(normalize_keystroke_to_config_str(&ctrl_e).as_deref(), Some("Ctrl+E"));
    }

    #[test]
    fn compares_key_bindings_case_insensitively() {
        assert!(binding_str_equals("Left", "left"));
        assert!(binding_str_equals("Space", "space"));
        assert!(binding_str_equals("Ctrl+f", "ctrl+F"));
        assert!(!binding_str_equals("a", "Ctrl+a"));
        assert!(!binding_str_equals("", "a"));
    }

    #[test]
    fn formats_key_display_including_plus_key() {
        assert_eq!(format_key_display("+"), "+");
        assert_eq!(format_key_display("Ctrl++"), "Ctrl++");
        assert_eq!(format_key_display("PageDown"), "PgDn");
        assert_eq!(format_key_display("PageUp"), "PgUp");
        assert_eq!(format_key_display("Backspace"), "BS");
        assert_eq!(format_key_display("Space"), "Space");
        assert_eq!(format_key_display("Left"), "←");
    }
}
