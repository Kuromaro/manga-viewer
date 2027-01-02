use manga_core::{format_clean_book_base_name, validate_file_name};

use crate::i18n;

/// ファイル名を `(base, ext)` に分割する
pub fn split_file_name(file_name: &str) -> (&str, &str) {
    match file_name.rfind('.') {
        Some(dot) if dot > 0 => (&file_name[..dot], &file_name[dot..]),
        _ => (file_name, ""),
    }
}

/// リネーム入力のバリデーションと整形を共通化
pub fn validate_and_build_new_filename(base_name: &str, ext: &str) -> Result<String, String> {
    let trimmed = base_name.trim();
    if trimmed.is_empty() {
        return Err(i18n::t().shelf_rename_empty_error.to_string());
    }
    let full = format!("{}{}", trimmed, ext);
    validate_file_name(&full)?;
    Ok(full)
}

/// ベース名を整形ルールでクリーニングする
pub fn clean_rename_base(base_name: &str) -> String {
    format_clean_book_base_name(base_name)
}

/// 長いファイルパスを読みやすく中略する（`bookUtils.ts` `formatSmartPath` 準拠）
pub fn format_smart_path(path_str: &str, max_len: usize) -> String {
    if path_str.is_empty() || path_str.chars().count() <= max_len {
        return path_str.to_string();
    }

    let is_windows = path_str.contains('\\');
    let sep = if is_windows { '\\' } else { '/' };
    let parts: Vec<&str> = path_str
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();

    if parts.len() <= 2 {
        return path_str.to_string();
    }

    let root = if is_windows && path_str.starts_with(r"\\") {
        format!(r"\\{}\", parts[0])
    } else if is_windows && path_str.contains(':') {
        if parts[0].contains(':') {
            format!("{}\\", parts[0])
        } else {
            format!("{}:\\", parts[0])
        }
    } else if path_str.starts_with('/') {
        "/".to_string()
    } else {
        format!("{}{}", parts[0], sep)
    };

    let mut tail_parts: Vec<&str> = Vec::new();
    let mut current_len = root.chars().count() + 4;

    for i in (1..parts.len()).rev() {
        let part = parts[i];
        let part_len = part.chars().count() + 1;
        if tail_parts.is_empty() || current_len + part_len <= max_len {
            tail_parts.insert(0, part);
            current_len += part_len;
        } else {
            break;
        }
    }

    format!("{}...{}{}", root, sep, tail_parts.join(&sep.to_string()))
}

/// 全角括弧・全角空白・タブを正規化し、連続空白を単一スペースに詰める（小文字化なし）。
pub(super) fn normalize_bracket_text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '［' => '[',
            '］' => ']',
            '（' => '(',
            '）' => ')',
            '\u{3000}' | '\t' => ' ',
            other => other,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 括弧トークン比較用の正規化キー（全角→半角、空白正規化、小文字化）。
pub(super) fn normalize_token_key(token: &str) -> String {
    normalize_bracket_text(token).to_lowercase()
}

/// `chars[open_idx]` が角括弧または丸括弧（全角含む）の開き括弧なら、
/// 対応する閉じ括弧の `chars` インデックスを返す（ネスト考慮）。
pub(super) fn find_matching_bracket_close(chars: &[(usize, char)], open_idx: usize) -> Option<usize> {
    let (_, open_ch) = *chars.get(open_idx)?;
    let (o1, c1, o2, c2) = match open_ch {
        '[' | '［' => ('[', ']', '［', '］'),
        '(' | '（' => ('(', ')', '（', '）'),
        _ => return None,
    };
    let mut depth = 1usize;
    let mut j = open_idx + 1;
    while j < chars.len() {
        let (_, ch) = chars[j];
        if ch == o1 || ch == o2 {
            depth += 1;
        } else if ch == c1 || ch == c2 {
            depth -= 1;
            if depth == 0 {
                return Some(j);
            }
        }
        j += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_file_name_handles_dotfiles_multidot_and_no_ext() {
        assert_eq!(split_file_name("book.vol1.zip"), ("book.vol1", ".zip"));
        assert_eq!(split_file_name(".zip"), (".zip", ""));
        assert_eq!(split_file_name("noext"), ("noext", ""));
    }

    #[test]
    fn validate_and_build_new_filename_rejects_invalid_names() {
        assert_eq!(
            validate_and_build_new_filename("  valid_book  ", ".zip").unwrap(),
            "valid_book.zip"
        );
        assert!(validate_and_build_new_filename("   ", ".zip").is_err());
        assert!(validate_and_build_new_filename("CON", ".zip").is_err());
        assert!(validate_and_build_new_filename("a/b", ".zip").is_err());
        assert!(validate_and_build_new_filename("a:b", ".zip").is_err());
    }

    #[test]
    fn bracket_normalization_and_matching_handle_nested_and_fullwidth() {
        assert_eq!(
            normalize_bracket_text("［作者\u{3000}A］　（DL版）"),
            "[作者 A] (DL版)"
        );
        assert_eq!(normalize_token_key("［AbC\t123］"), "[abc 123]");

        let nested: Vec<(usize, char)> = "[[inner]]".char_indices().collect();
        assert_eq!(find_matching_bracket_close(&nested, 0), Some(8));
        assert_eq!(find_matching_bracket_close(&nested, 1), Some(7));

        let fullwidth: Vec<(usize, char)> = "（テスト(内)）".char_indices().collect();
        assert_eq!(find_matching_bracket_close(&fullwidth, 0), Some(7));

        let unclosed: Vec<(usize, char)> = "[open".char_indices().collect();
        assert_eq!(find_matching_bracket_close(&unclosed, 0), None);
        assert_eq!(find_matching_bracket_close(&unclosed, 1), None);
    }

    #[test]
    fn format_smart_path_handles_short_unc_posix_and_japanese() {
        assert_eq!(format_smart_path("", 10), "");
        assert_eq!(format_smart_path("short/path", 20), "short/path");
        assert_eq!(format_smart_path("a/b", 1), "a/b");
        let unc = format_smart_path(r"\\server\share\very\long\folder\books", 24);
        assert!(unc.starts_with(r"\\server\...\"), "got: {unc}");
        assert!(unc.ends_with("books"), "got: {unc}");
        let posix = format_smart_path("/mnt/nas/manga/series/volume_01", 18);
        assert!(posix.starts_with("/.../"), "got: {posix}");
        let jp = format_smart_path(r"D:\漫画\お気に入り\長いシリーズ名\第01巻", 20);
        assert!(jp.contains("..."), "got: {jp}");
        assert!(jp.ends_with("第01巻"), "got: {jp}");
    }
}
