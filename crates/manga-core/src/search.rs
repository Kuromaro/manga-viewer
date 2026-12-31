//! 書籍の検索クエリ解析、NG キーワードフィルタ、カテゴリ別キーワード抽出、
//! ファイル名バリデーションおよびリネーム補助ユーティリティモジュール。

use std::collections::{HashMap, HashSet};

use regex::Regex;

use crate::library::MangaBookItem;
use crate::naming::{natural_compare, BRACKET_PAIRS, SEPARATOR_CHARS};

/// 抽出されたキーワードのカテゴリ区分
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordCategory {
    /// 分類（例: `(一般コミック)`）
    Classification,
    /// サークル名
    Circle,
    /// 作者名
    Author,
    /// 作品タイトル
    Title,
    /// タグ・その他括弧内キーワード
    Tag,
}

/// カテゴリ情報付きの抽出キーワード
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategorizedKeyword {
    /// 抽出・サニタイズ済みのキーワード文字列
    pub text: String,
    /// カテゴリ区分
    pub category: KeywordCategory,
    /// UI 表示用カテゴリラベル
    pub category_label: &'static str,
}

/// 最上位（トップレベル）括弧ノード
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TopBracketNode {
    pub open_char: char,
    pub close_char: char,
    pub start_index: usize,
    pub content: String,
}

/// 全角英数字・全角括弧・スペースなどを ASCII ベースへ簡易 NFKC 正規化する
pub(crate) fn normalize_nfkc_compat(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => {
                char::from_u32((ch as u32) - 0xFEE0).unwrap_or(ch)
            }
            '〜' => '~',
            '‐' | '‑' | '‒' | '–' | '—' | '―' | '−' => '-',
            '’' | '´' => '\'',
            '”' | '“' => '"',
            _ => ch,
        };
        out.push(mapped);
    }
    out
}

/// 文字列から第1階層の括弧ブロック一覧と括弧外文字列を抽出する
pub(crate) fn find_top_level_brackets(text: &str) -> (Vec<TopBracketNode>, String) {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut brackets = Vec::new();
    let mut outside = String::with_capacity(text.len());
    let mut i = 0;

    while i < len {
        let c = chars[i];
        if let Some(&(_, close_ch)) = BRACKET_PAIRS.iter().find(|&&(open, _)| open == c) {
            let start = i + 1;
            let mut depth = 1usize;
            let mut j = start;
            while j < len {
                if chars[j] == c {
                    depth += 1;
                } else if chars[j] == close_ch {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if j < len && depth == 0 {
                let content: String = chars[start..j].iter().collect();
                brackets.push(TopBracketNode {
                    open_char: c,
                    close_char: close_ch,
                    start_index: i,
                    content,
                });
                i = j + 1;
                continue;
            }
        }
        outside.push(c);
        i += 1;
    }

    (brackets, outside)
}

/// 括弧一覧のうち `is_excluded(idx, node)` が `true` の括弧のみを除いて文字列を再構築する
pub(crate) fn rebuild_text_excluding_brackets(
    text: &str,
    brackets: &[TopBracketNode],
    is_excluded: impl Fn(usize, &TopBracketNode) -> bool,
) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (idx, b) in brackets.iter().enumerate() {
        let start = b.start_index;
        let end = (start + b.content.chars().count() + 2).min(chars.len());
        if cursor < start {
            out.extend(&chars[cursor..start]);
        }
        if !is_excluded(idx, b) {
            out.extend(&chars[start..end]);
        }
        cursor = end;
    }
    if cursor < chars.len() {
        out.extend(&chars[cursor..]);
    }
    out
}

/// 先頭にある丸括弧ブロック（分類ラベル等）のインデックスを返す
pub(crate) fn find_leading_classification_idx(
    text: &str,
    brackets: &[TopBracketNode],
) -> Option<usize> {
    brackets
        .first()
        .filter(|b| {
            matches!(b.open_char, '(' | '（')
                && text.chars().take(b.start_index).all(char::is_whitespace)
        })
        .map(|_| 0usize)
}

fn parse_brackets_recursive(text: &str, depth: usize) -> (Vec<String>, String) {
    let (nodes, outside) = find_top_level_brackets(text);
    let shallow_contents: Vec<String> = nodes
        .into_iter()
        .map(|n| n.content)
        .filter(|c| !c.trim().is_empty())
        .collect();

    if shallow_contents.is_empty() || depth >= 16 {
        return (shallow_contents, outside);
    }

    let mut final_contents = Vec::new();
    for content in shallow_contents {
        let (sub_contents, sub_outside) = parse_brackets_recursive(&content, depth + 1);
        let trimmed_out = sub_outside.trim();
        if !trimmed_out.is_empty() {
            final_contents.push(trimmed_out.to_string());
        }
        final_contents.extend(sub_contents);
    }
    (final_contents, outside)
}

#[derive(Clone, Copy, Default)]
struct RegexFlags {
    case_insensitive: bool,
    multi_line: bool,
    dot_matches_new_line: bool,
    unicode: bool,
}

/// 文字列が `/pattern/flags` 形式の正規表現リテラルなら `(pattern, RegexFlags)` を返す
fn parse_regex_literal(raw: &str) -> Option<(&str, RegexFlags)> {
    if !raw.starts_with('/') {
        return None;
    }
    let rest = &raw[1..];
    let last_slash = rest.rfind('/')?;
    if last_slash == 0 {
        return None;
    }
    let pattern = &rest[..last_slash];
    let flags_str = &rest[last_slash + 1..];
    if !flags_str
        .chars()
        .all(|c| matches!(c, 'i' | 'm' | 's' | 'u' | 'g'))
    {
        return None;
    }
    Some((
        pattern,
        RegexFlags {
            case_insensitive: flags_str.contains('i'),
            multi_line: flags_str.contains('m'),
            dot_matches_new_line: flags_str.contains('s'),
            unicode: true, // Rust regex はデフォルト Unicode 有効
        },
    ))
}

enum CompiledNgRule {
    LiteralLower(String),
    Regex(Regex),
    InvalidRegexFallback { pattern: String, raw: String },
}

/// NG キーワード一覧を事前コンパイルして保持する内部フィルタ
struct CompiledNgKeywords {
    rules: Vec<CompiledNgRule>,
}

impl CompiledNgKeywords {
    fn new(ng_keywords: &[String]) -> Self {
        let mut rules = Vec::with_capacity(ng_keywords.len());
        for ng in ng_keywords {
            let trimmed_ng = ng.trim();
            if trimmed_ng.is_empty() {
                continue;
            }
            if let Some((pattern, flags)) = parse_regex_literal(trimmed_ng) {
                let compiled = crate::compile_safe_regex_with_flags(
                    pattern,
                    flags.case_insensitive,
                    flags.multi_line,
                    flags.dot_matches_new_line,
                    flags.unicode,
                )
                .ok();
                if let Some(re) = compiled {
                    rules.push(CompiledNgRule::Regex(re));
                } else {
                    rules.push(CompiledNgRule::InvalidRegexFallback {
                        pattern: pattern.to_string(),
                        raw: trimmed_ng.to_string(),
                    });
                }
            } else {
                rules.push(CompiledNgRule::LiteralLower(trimmed_ng.to_lowercase()));
            }
        }
        Self { rules }
    }

    fn sanitize(&self, word: &str) -> Option<String> {
        let mut current = word.trim().to_string();
        if current.is_empty() {
            return None;
        }
        if current.chars().count() > 256 {
            current = current.chars().take(256).collect::<String>().trim().to_string();
        }

        for rule in &self.rules {
            match rule {
                CompiledNgRule::Regex(re) => {
                    if re.is_match(&current) {
                        current = re.replace_all(&current, "").trim().to_string();
                        if current.is_empty() {
                            return None;
                        }
                    }
                }
                CompiledNgRule::InvalidRegexFallback { pattern, raw } => {
                    if current.eq_ignore_ascii_case(pattern) || current.eq_ignore_ascii_case(raw) {
                        return None;
                    }
                }
                CompiledNgRule::LiteralLower(lower_ng) => {
                    if current.to_lowercase() == *lower_ng {
                        return None;
                    }
                }
            }
        }

        if current.is_empty() {
            None
        } else {
            Some(current)
        }
    }
}

/// 単語を NG キーワード一覧でサニタイズ（正規表現マッチ部分を除去）し、完全除外なら `None` を返す
pub fn sanitize_or_exclude_word(word: &str, ng_keywords: &[String]) -> Option<String> {
    CompiledNgKeywords::new(ng_keywords).sanitize(word)
}

/// ファイル名から拡張子を除去したベース名を返す
pub(crate) fn split_book_extension(file_name: &str) -> (&str, &str) {
    match file_name.rfind('.') {
        Some(dot) if dot > 0 => (&file_name[..dot], &file_name[dot..]),
        _ => (file_name, ""),
    }
}

/// ファイル名からカテゴリ分類付きの検索・絞り込み用キーワードを抽出する
pub fn extract_categorized_keywords(
    file_name: &str,
    ng_keywords: &[String],
) -> Vec<CategorizedKeyword> {
    let (base_name, _) = split_book_extension(file_name);
    let (brackets, _outside) = find_top_level_brackets(base_name);

    let mut raw_classifications = Vec::new();
    let mut raw_circle: Option<String> = None;
    let mut raw_authors = Vec::new();
    let mut raw_tags = Vec::new();

    let classification_idx = find_leading_classification_idx(base_name, &brackets);

    if let Some(idx) = classification_idx {
        for part in brackets[idx].content.split(|c| SEPARATOR_CHARS.contains(&c)) {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                raw_classifications.push(trimmed.to_string());
            }
        }
    }

    let mut main_bracket_idx = brackets.iter().enumerate().find_map(|(idx, b)| {
        if Some(idx) != classification_idx && matches!(b.open_char, '[' | '［') {
            Some(idx)
        } else {
            None
        }
    });

    if main_bracket_idx.is_none() {
        main_bracket_idx = brackets.iter().enumerate().find_map(|(idx, b)| {
            if Some(idx) != classification_idx
                && base_name
                    .chars()
                    .take(b.start_index)
                    .all(char::is_whitespace)
            {
                Some(idx)
            } else {
                None
            }
        });
    }

    if let Some(idx) = main_bracket_idx {
        let main = &brackets[idx];
        let (inner_contents, inner_outside) = parse_brackets_recursive(&main.content, 0);
        if !inner_contents.is_empty() {
            let circle = inner_outside.trim();
            if !circle.is_empty() {
                raw_circle = Some(circle.to_string());
            }
            for auth in inner_contents {
                for part in auth.split(|c| SEPARATOR_CHARS.contains(&c)) {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        raw_authors.push(trimmed.to_string());
                    }
                }
            }
        } else {
            for part in main.content.split(|c| SEPARATOR_CHARS.contains(&c)) {
                let trimmed = part.trim();
                if !trimmed.is_empty() {
                    raw_authors.push(trimmed.to_string());
                }
            }
        }
    }

    // 分類・メイン（サークル/作者）以外の括弧について、末尾の角括弧（例: `[DL版]`）と
    // その直前（または末尾）の丸括弧1つ（例: `(EEE, FFF)`）をタグ扱いとし、
    // それ以外（例: タイトル途中の `(D)`）はタイトル本体の一部として残す
    let mut tag_bracket_indices = HashSet::new();
    let mut seen_trailing_round = false;
    for (idx, b) in brackets.iter().enumerate().rev() {
        if Some(idx) == classification_idx || Some(idx) == main_bracket_idx {
            continue;
        }
        let is_round = matches!(b.open_char, '(' | '（');
        let is_square = matches!(b.open_char, '[' | '［');
        if is_square && !seen_trailing_round {
            tag_bracket_indices.insert(idx);
        } else if is_round && !seen_trailing_round {
            tag_bracket_indices.insert(idx);
            seen_trailing_round = true;
        } else if tag_bracket_indices.is_empty() {
            tag_bracket_indices.insert(idx);
            break;
        } else {
            break;
        }
    }

    for (idx, b) in brackets.iter().enumerate() {
        if !tag_bracket_indices.contains(&idx) {
            continue;
        }
        let (inner_contents, inner_outside) = parse_brackets_recursive(&b.content, 0);
        for txt in std::iter::once(inner_outside).chain(inner_contents) {
            for part in txt.split(|c| SEPARATOR_CHARS.contains(&c)) {
                let trimmed = part.trim();
                if !trimmed.is_empty() {
                    raw_tags.push(trimmed.to_string());
                }
            }
        }
    }

    let title_buf = rebuild_text_excluding_brackets(base_name, &brackets, |idx, _| {
        Some(idx) == classification_idx
            || Some(idx) == main_bracket_idx
            || tag_bracket_indices.contains(&idx)
    });

    let compiled_ng = CompiledNgKeywords::new(ng_keywords);
    let mut result = Vec::new();
    let mut seen = HashSet::new();

    let mut add_if_valid = |raw: &str, category: KeywordCategory, category_label: &'static str| {
        if let Some(sanitized) = compiled_ng.sanitize(raw) {
            let key = sanitized.to_lowercase();
            if seen.insert(key) {
                result.push(CategorizedKeyword {
                    text: sanitized,
                    category,
                    category_label,
                });
            }
        }
    };

    for cls in &raw_classifications {
        add_if_valid(cls, KeywordCategory::Classification, "分　類");
    }
    if let Some(circle) = &raw_circle {
        add_if_valid(circle, KeywordCategory::Circle, "サークル");
    }
    for author in &raw_authors {
        add_if_valid(author, KeywordCategory::Author, "作　者");
    }
    let title = title_buf.trim();
    if !title.is_empty() {
        add_if_valid(title, KeywordCategory::Title, "タイトル");
    }
    for tag in &raw_tags {
        add_if_valid(tag, KeywordCategory::Tag, "タ　グ");
    }

    result
}

/// 事前パース済み検索トークン（AND / OR / NOT）
///
/// 優先順位: `OR` / `|` はスペース区切り `AND` より強く結合する。
/// 例: `A OR B C -D` → `(A OR B) AND C AND NOT D`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSearchTokens {
    /// すべて満たす必要がある OR グループ群（各グループ内はいずれか 1 つを含めば一致、小文字化済み）
    pub include_groups: Vec<Vec<String>>,
    /// 1つでも含まれると除外される検索語（小文字化済み）
    pub exclude: Vec<String>,
}

/// 検索クエリ文字列をスペース区切り AND / `OR`・`|` / `-ワード` NOT / `"フレーズ"` トークンへ分解する
///
/// 大文字 `OR` と `|` を OR 演算子として扱い、小文字 `or` および引用符内の `OR` / `|` は通常語として扱う。
/// OR は AND より優先度が高い（例: `A OR B C` → `(A OR B) AND C`）。
pub fn parse_search_tokens(raw_query: &str) -> Option<ParsedSearchTokens> {
    let q = raw_query.trim();
    if q.is_empty() {
        return None;
    }

    let mut include_groups: Vec<Vec<String>> = Vec::new();
    let mut exclude: Vec<String> = Vec::new();
    let mut pending_or = false;

    let chars: Vec<char> = q.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        while i < len && (chars[i].is_whitespace() || chars[i] == '\u{3000}') {
            i += 1;
        }
        if i >= len {
            break;
        }

        if chars[i] == '|' {
            if !include_groups.is_empty() {
                pending_or = true;
            }
            i += 1;
            continue;
        }

        let mut is_neg = false;
        if chars[i] == '-'
            && i + 1 < len
            && !chars[i + 1].is_whitespace()
            && chars[i + 1] != '\u{3000}'
            && chars[i + 1] != '|'
        {
            is_neg = true;
            i += 1;
        }

        let mut is_quoted = false;
        let mut token = String::new();
        if i < len && chars[i] == '"' {
            is_quoted = true;
            i += 1;
            while i < len && chars[i] != '"' {
                token.push(chars[i]);
                i += 1;
            }
            if i < len && chars[i] == '"' {
                i += 1;
            }
        } else {
            while i < len
                && !chars[i].is_whitespace()
                && chars[i] != '\u{3000}'
                && chars[i] != '|'
            {
                token.push(chars[i]);
                i += 1;
            }
        }

        if token.is_empty() {
            continue;
        }
        if !is_neg && !is_quoted && token == "OR" {
            if !include_groups.is_empty() {
                pending_or = true;
            }
            continue;
        }

        let lower = token.to_lowercase();
        if is_neg {
            exclude.push(lower);
            pending_or = false;
        } else if pending_or {
            if let Some(last) = include_groups.last_mut() {
                last.push(lower);
            } else {
                include_groups.push(vec![lower]);
            }
            pending_or = false;
        } else {
            include_groups.push(vec![lower]);
        }
    }

    if include_groups.is_empty() && exclude.is_empty() {
        None
    } else {
        Some(ParsedSearchTokens {
            include_groups,
            exclude,
        })
    }
}

/// パース済み検索トークンで書籍 1 件が検索条件に一致するか判定する
pub fn matches_search_tokens(book: &MangaBookItem, tokens: &ParsedSearchTokens) -> bool {
    let file_lower = book.file_name.to_lowercase();

    for neg in &tokens.exclude {
        if file_lower.contains(neg) {
            return false;
        }
    }
    for group in &tokens.include_groups {
        if !group.iter().any(|inc| file_lower.contains(inc)) {
            return false;
        }
    }
    true
}

/// Windows ファイル名の禁止文字・制御文字・予約語・末尾記号をチェックする
pub fn validate_file_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("ファイル名を入力してください".to_string());
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return Err("ファイル名に次の文字は使えません: \\ / : * ? \" < > |".to_string());
    }
    if name.chars().any(char::is_control) {
        return Err("ファイル名に無効な制御文字が含まれています".to_string());
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err("ファイル名の末尾にスペースやピリオドは使えません".to_string());
    }

    let (base_without_ext, _) = split_book_extension(trimmed);
    let first_stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .trim_end()
        .to_ascii_uppercase();
    let upper_base = base_without_ext.to_ascii_uppercase();
    let upper_full = trimmed.to_ascii_uppercase();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&upper_base.as_str())
        || RESERVED.contains(&upper_full.as_str())
        || RESERVED.contains(&first_stem.as_str())
    {
        return Err(format!("「{}」は Windows のシステム予約名のため使用できません", trimmed));
    }

    Ok(())
}

/// リネーム向けに書籍ベース名の括弧・全角記号・空白の表記ゆれを整える
pub fn format_clean_book_base_name(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }

    let mut normalized = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '［' => normalized.push('['),
            '］' => normalized.push(']'),
            '（' => normalized.push('('),
            '）' => normalized.push(')'),
            '｛' => normalized.push('{'),
            '｝' => normalized.push('}'),
            '\u{3000}' | '\t' => normalized.push(' '),
            other => normalized.push(other),
        }
    }

    // 開き括弧直後の空白と閉じ括弧直前の空白を除去
    let chars: Vec<char> = normalized.chars().collect();
    let mut no_inner_space = String::with_capacity(normalized.len());
    let len = chars.len();
    let mut i = 0;
    while i < len {
        let c = chars[i];
        if matches!(c, '[' | '(' | '{') {
            no_inner_space.push(c);
            i += 1;
            while i < len && chars[i].is_whitespace() {
                i += 1;
            }
            continue;
        }
        if c.is_whitespace() {
            let mut j = i;
            while j < len && chars[j].is_whitespace() {
                j += 1;
            }
            if j < len && matches!(chars[j], ']' | ')' | '}') {
                i = j;
                continue;
            }
            no_inner_space.push(' ');
            i = j;
            continue;
        }
        no_inner_space.push(c);
        i += 1;
    }

    // 括弧境界のスペース補完と連続スペース圧縮
    let spaced_chars: Vec<char> = no_inner_space.chars().collect();
    let mut result = String::with_capacity(no_inner_space.len() + 8);
    for (idx, &c) in spaced_chars.iter().enumerate() {
        if matches!(c, '[' | '(' | '{') {
            if let Some(prev) = result.chars().next_back() {
                if !prev.is_whitespace() && !matches!(prev, '[' | '(' | '{') {
                    result.push(' ');
                }
            }
        }
        result.push(c);
        if matches!(c, ']' | ')' | '}') {
            if let Some(&next) = spaced_chars.get(idx + 1) {
                if !next.is_whitespace()
                    && !matches!(
                        next,
                        ']' | ')' | '}' | ',' | '，' | '、' | '.' | ';' | '；'
                    )
                {
                    result.push(' ');
                }
            }
        }
    }

    result
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 本棚内の既存書籍からリネーム補完用の頻出括弧候補（`[...]`・`(...)`）を出現頻度順に収集する
pub fn collect_rename_bracket_suggestions(books: &[MangaBookItem]) -> Vec<String> {
    let mut counts: HashMap<String, (String, usize)> = HashMap::new();

    for book in books {
        let (base, _) = split_book_extension(&book.file_name);
        let normalized: String = base
            .chars()
            .map(|c| match c {
                '［' => '[',
                '］' => ']',
                '（' => '(',
                '）' => ')',
                other => other,
            })
            .collect();

        let (brackets, _) = find_top_level_brackets(&normalized);
        for b in brackets {
            let content = b
                .content
                .replace(['\u{3000}', '\t'], " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if content.is_empty() {
                continue;
            }
            let formatted = match b.open_char {
                '[' => format!("[{}]", content),
                '(' => format!("({})", content),
                _ => continue,
            };
            let key = formatted.to_lowercase();
            counts
                .entry(key)
                .and_modify(|(_, c)| *c += 1)
                .or_insert((formatted, 1));
        }
    }

    let mut items: Vec<(String, usize)> = counts.into_values().collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| natural_compare(&a.0, &b.0)));
    items.into_iter().map(|(s, _)| s).collect()
}

/// バイト数を人間が読みやすいファイルサイズ表記（B / KB / MB / GB）へ変換する
pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::naming::ParsedBookName;
    use std::path::PathBuf;

    fn dummy_book(file_name: &str) -> MangaBookItem {
        MangaBookItem {
            path: PathBuf::from(format!(r"C:\Manga\{}", file_name)),
            file_name: file_name.to_string(),
            metadata: ParsedBookName {
                title: file_name.to_string(),
                keywords: Vec::new(),
            },
            file_size: 1024,
            modified_time: 0,
            page_count: Some(20),
            media_type: 0,
            thumbnail_path: None,
            cover_dhash: None,
        }
    }

    #[test]
    fn test_extract_categorized_keywords_keeps_title_parentheses() {
        let kws1 = extract_categorized_keywords("[AAA (BBB, CCC)] XXXX (D) (EEE, FFF).zip", &[]);
        assert_eq!(
            kws1,
            vec![
                CategorizedKeyword {
                    text: "AAA".to_string(),
                    category: KeywordCategory::Circle,
                    category_label: "サークル",
                },
                CategorizedKeyword {
                    text: "BBB".to_string(),
                    category: KeywordCategory::Author,
                    category_label: "作　者",
                },
                CategorizedKeyword {
                    text: "CCC".to_string(),
                    category: KeywordCategory::Author,
                    category_label: "作　者",
                },
                CategorizedKeyword {
                    text: "XXXX (D)".to_string(),
                    category: KeywordCategory::Title,
                    category_label: "タイトル",
                },
                CategorizedKeyword {
                    text: "EEE".to_string(),
                    category: KeywordCategory::Tag,
                    category_label: "タ　グ",
                },
                CategorizedKeyword {
                    text: "FFF".to_string(),
                    category: KeywordCategory::Tag,
                    category_label: "タ　グ",
                },
            ]
        );

        let kws2 = extract_categorized_keywords("[BBB] XXXX (D) (EEE, FFF).zip", &[]);
        assert_eq!(
            kws2,
            vec![
                CategorizedKeyword {
                    text: "BBB".to_string(),
                    category: KeywordCategory::Author,
                    category_label: "作　者",
                },
                CategorizedKeyword {
                    text: "XXXX (D)".to_string(),
                    category: KeywordCategory::Title,
                    category_label: "タイトル",
                },
                CategorizedKeyword {
                    text: "EEE".to_string(),
                    category: KeywordCategory::Tag,
                    category_label: "タ　グ",
                },
                CategorizedKeyword {
                    text: "FFF".to_string(),
                    category: KeywordCategory::Tag,
                    category_label: "タ　グ",
                },
            ]
        );

        let kws3 = extract_categorized_keywords("(GGG) [BBB] XXXX (D) (EEE, FFF).zip", &[]);
        assert_eq!(
            kws3,
            vec![
                CategorizedKeyword {
                    text: "GGG".to_string(),
                    category: KeywordCategory::Classification,
                    category_label: "分　類",
                },
                CategorizedKeyword {
                    text: "BBB".to_string(),
                    category: KeywordCategory::Author,
                    category_label: "作　者",
                },
                CategorizedKeyword {
                    text: "XXXX (D)".to_string(),
                    category: KeywordCategory::Title,
                    category_label: "タイトル",
                },
                CategorizedKeyword {
                    text: "EEE".to_string(),
                    category: KeywordCategory::Tag,
                    category_label: "タ　グ",
                },
                CategorizedKeyword {
                    text: "FFF".to_string(),
                    category: KeywordCategory::Tag,
                    category_label: "タ　グ",
                },
            ]
        );

        let kws4 = extract_categorized_keywords(
            "[BBB] XXXX (D) (EEE, FFF) [DL版].zip",
            &["DL版".to_string()],
        );
        assert_eq!(
            kws4,
            vec![
                CategorizedKeyword {
                    text: "BBB".to_string(),
                    category: KeywordCategory::Author,
                    category_label: "作　者",
                },
                CategorizedKeyword {
                    text: "XXXX (D)".to_string(),
                    category: KeywordCategory::Title,
                    category_label: "タイトル",
                },
                CategorizedKeyword {
                    text: "EEE".to_string(),
                    category: KeywordCategory::Tag,
                    category_label: "タ　グ",
                },
                CategorizedKeyword {
                    text: "FFF".to_string(),
                    category: KeywordCategory::Tag,
                    category_label: "タ　グ",
                },
            ]
        );
    }

    #[test]
    fn test_extract_categorized_keywords_and_ng_regex() {
        let ng = vec!["DL版".to_string(), r"/\s*デジタル修正版$/i".to_string()];
        let kws = extract_categorized_keywords(
            "(同人誌) [サークルA (作者B)] テスト作品 デジタル修正版 [DL版].zip",
            &ng,
        );
        assert!(kws.iter().any(|k| k.category == KeywordCategory::Classification && k.text == "同人誌"));
        assert!(kws.iter().any(|k| k.category == KeywordCategory::Circle && k.text == "サークルA"));
        assert!(kws.iter().any(|k| k.category == KeywordCategory::Author && k.text == "作者B"));
        assert!(kws.iter().any(|k| k.category == KeywordCategory::Title && k.text == "テスト作品"));
        assert!(!kws.iter().any(|k| k.text == "DL版"));
    }

    #[test]
    fn test_search_tokens_and_not() {
        let tokens = parse_search_tokens(r#"作者A "テスト 作品" -除外"#).unwrap();
        assert!(matches_search_tokens(
            &dummy_book("[作者A] テスト 作品.zip"),
            &tokens
        ));
        assert!(!matches_search_tokens(
            &dummy_book("[作者A] テスト 作品 (除外).zip"),
            &tokens
        ));
    }

    #[test]
    fn test_search_tokens_or_and_precedence() {
        // OR は AND より優先度が高い: (作者A OR 作者B) AND 作品 -除外
        let tokens = parse_search_tokens("作者A OR 作者B 作品 -除外").unwrap();
        assert_eq!(
            tokens.include_groups,
            vec![
                vec!["作者a".to_string(), "作者b".to_string()],
                vec!["作品".to_string()],
            ]
        );
        assert_eq!(tokens.exclude, vec!["除外".to_string()]);
        assert!(matches_search_tokens(&dummy_book("[作者A] 作品1.zip"), &tokens));
        assert!(matches_search_tokens(&dummy_book("[作者B] 作品2.zip"), &tokens));
        assert!(!matches_search_tokens(&dummy_book("[作者C] 作品1.zip"), &tokens));
        assert!(!matches_search_tokens(&dummy_book("[作者A] 別物.zip"), &tokens));
        assert!(!matches_search_tokens(
            &dummy_book("[作者A] 作品1 (除外).zip"),
            &tokens
        ));

        // パイプ記法（スペースあり・なし両方）と 3 語以上の OR 連鎖
        let pipe = parse_search_tokens("foo|bar | baz").unwrap();
        assert_eq!(
            pipe.include_groups,
            vec![vec!["foo".to_string(), "bar".to_string(), "baz".to_string()]]
        );
        assert!(matches_search_tokens(&dummy_book("BAR.zip"), &pipe));
        assert!(!matches_search_tokens(&dummy_book("qux.zip"), &pipe));

        // 小文字 or および引用符内 OR / | は通常語として扱う
        let literal_or = parse_search_tokens(r#"or "A OR B" "x|y""#).unwrap();
        assert_eq!(
            literal_or.include_groups,
            vec![
                vec!["or".to_string()],
                vec!["a or b".to_string()],
                vec!["x|y".to_string()],
            ]
        );

        // 先頭・末尾・連続の OR / | は無視する
        assert!(parse_search_tokens("OR").is_none());
        assert!(parse_search_tokens("| ||").is_none());
        let edge = parse_search_tokens("OR alpha || OR beta |").unwrap();
        assert_eq!(
            edge.include_groups,
            vec![vec!["alpha".to_string(), "beta".to_string()]]
        );
    }

    #[test]
    fn test_validate_file_name_and_clean() {
        assert!(validate_file_name("valid_name").is_ok());
        assert!(validate_file_name("bad:name").is_err());
        assert!(validate_file_name("CON.zip").is_err());
        assert!(validate_file_name("trail.").is_err());
        assert_eq!(
            format_clean_book_base_name("（同人誌）［ サークルA （ 作者B ） ］テスト作品"),
            "(同人誌) [サークルA (作者B)] テスト作品"
        );
    }

    #[test]
    fn test_search_tokens_empty_whitespace_and_case_insensitive() {
        assert!(parse_search_tokens("").is_none());
        assert!(parse_search_tokens("   　  ").is_none());

        let tokens = parse_search_tokens("author_a　-sample").unwrap();
        assert!(matches_search_tokens(
            &dummy_book("[AUTHOR_A] Main Book.zip"),
            &tokens
        ));
        assert!(!matches_search_tokens(
            &dummy_book("[AUTHOR_A] Sample Book.zip"),
            &tokens
        ));
    }

    #[test]
    fn test_extract_categorized_keywords_ignores_invalid_ng_regex() {
        let ng = vec!["/[unclosed".to_string(), "DL版".to_string()];
        let kws = extract_categorized_keywords("[作者A] 作品名 [DL版].zip", &ng);
        assert!(kws.iter().any(|k| k.text == "作者A"));
        assert!(kws.iter().any(|k| k.text == "作品名"));
        assert!(!kws.iter().any(|k| k.text == "DL版"));
    }

    #[test]
    fn test_validate_file_name_edge_cases() {
        assert!(validate_file_name("").is_err());
        assert!(validate_file_name("   ").is_err());
        assert!(validate_file_name("NUL").is_err());
        assert!(validate_file_name("PRN.cbz").is_err());
        assert!(validate_file_name("a/b").is_err());
        assert!(validate_file_name("a*b").is_err());
        assert!(validate_file_name("trail ").is_err());
    }
}
