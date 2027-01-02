use super::*;

/// 括弧補完種別
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RenameBracketType {
    Square,
    Round,
}

/// リネーム入力中のカーソル位置括弧コンテキスト（バイトインデックス基準）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveBracketContext {
    pub bracket_type: RenameBracketType,
    pub open_byte_index: usize,
    pub replace_end_byte_index: usize,
    pub query: String,
}

/// リネーム欄の文字列とカーソルバイト位置から編集中括弧コンテキストを検出する
pub fn detect_active_bracket_context(text: &str, cursor_byte: usize) -> Option<ActiveBracketContext> {
    if text.is_empty() || cursor_byte == 0 || cursor_byte > text.len() || !text.is_char_boundary(cursor_byte) {
        return None;
    }

    let mut active_type: Option<RenameBracketType> = None;
    let mut active_open_byte = 0usize;
    let mut depth = 0usize;

    for (byte_idx, ch) in text[..cursor_byte].char_indices() {
        match active_type {
            None => {
                if matches!(ch, '[' | '［') {
                    active_type = Some(RenameBracketType::Square);
                    active_open_byte = byte_idx;
                    depth = 1;
                } else if matches!(ch, '(' | '（') {
                    active_type = Some(RenameBracketType::Round);
                    active_open_byte = byte_idx;
                    depth = 1;
                }
            }
            Some(RenameBracketType::Square) => {
                if matches!(ch, '[' | '［') {
                    depth += 1;
                } else if matches!(ch, ']' | '］') {
                    depth -= 1;
                    if depth == 0 {
                        active_type = None;
                    }
                }
            }
            Some(RenameBracketType::Round) => {
                if matches!(ch, '(' | '（') {
                    depth += 1;
                } else if matches!(ch, ')' | '）') {
                    depth -= 1;
                    if depth == 0 {
                        active_type = None;
                    }
                } else if matches!(ch, '[' | '［') {
                    active_type = Some(RenameBracketType::Square);
                    active_open_byte = byte_idx;
                    depth = 1;
                }
            }
        }
    }

    let bracket_type = active_type?;
    let open_ch_len = text[active_open_byte..].chars().next()?.len_utf8();
    let query = text[(active_open_byte + open_ch_len)..cursor_byte].to_string();

    let mut replace_end = cursor_byte;
    let mut scan_depth = depth;
    for (rel_idx, ch) in text[cursor_byte..].char_indices() {
        let abs_idx = cursor_byte + rel_idx;
        match bracket_type {
            RenameBracketType::Square => {
                if matches!(ch, '[' | '［') {
                    break;
                } else if matches!(ch, ']' | '］') {
                    scan_depth -= 1;
                    if scan_depth == 0 {
                        replace_end = abs_idx + ch.len_utf8();
                        break;
                    }
                }
            }
            RenameBracketType::Round => {
                if matches!(ch, '(' | '（' | '[' | '［') {
                    break;
                } else if matches!(ch, ')' | '）') {
                    scan_depth -= 1;
                    if scan_depth == 0 {
                        replace_end = abs_idx + ch.len_utf8();
                        break;
                    }
                }
            }
        }
    }

    Some(ActiveBracketContext {
        bracket_type,
        open_byte_index: active_open_byte,
        replace_end_byte_index: replace_end,
        query,
    })
}

/// リネーム括弧補完候補アイテム（`BookRenameModal.svelte` 準拠）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameSuggestionItem {
    pub value: String,
    pub formatted: String,
    pub bracket_type: RenameBracketType,
    pub category: KeywordCategory,
    pub count: usize,
}

/// 本棚内の既存書籍からリネーム括弧補完候補（カテゴリ・出現冊数付き）を収集する
pub fn collect_rename_suggestion_items(
    books: &[MangaBookItem],
    exclude_file_name: &str,
) -> Vec<RenameSuggestionItem> {
    let mut map: HashMap<(RenameBracketType, String), (String, KeywordCategory, usize)> =
        HashMap::new();

    for book in books {
        if !exclude_file_name.is_empty() && book.file_name.eq_ignore_ascii_case(exclude_file_name)
        {
            continue;
        }
        let (base, _) = split_file_name(&book.file_name);
        let chars: Vec<(usize, char)> = base.char_indices().collect();
        let mut i = 0usize;
        let mut seen_non_ws = false;
        while i < chars.len() {
            let (start_byte, c) = chars[i];
            if c.is_whitespace() {
                i += 1;
                continue;
            }
            if matches!(c, '[' | '［' | '(' | '（') {
                let is_square = matches!(c, '[' | '［');
                let is_leading = !seen_non_ws;
                if let Some(j) = find_matching_bracket_close(&chars, i) {
                    let (end_byte, _) = chars[j];
                    let raw_inner = &base[(start_byte + c.len_utf8())..end_byte];
                    let cleaned = normalize_bracket_text(raw_inner);
                    if !cleaned.is_empty() {
                        let (btype, cat) = if is_square {
                            let cat = if (cleaned.contains('(') && cleaned.contains(')'))
                                || (cleaned.contains('（') && cleaned.contains('）'))
                            {
                                KeywordCategory::Circle
                            } else {
                                KeywordCategory::Author
                            };
                            (RenameBracketType::Square, cat)
                        } else {
                            let cat = if is_leading {
                                KeywordCategory::Classification
                            } else {
                                KeywordCategory::Tag
                            };
                            (RenameBracketType::Round, cat)
                        };
                        let key = (btype, cleaned.to_lowercase());
                        map.entry(key)
                            .and_modify(|(_, existing_cat, cnt)| {
                                *cnt += 1;
                                if cat == KeywordCategory::Classification {
                                    *existing_cat = KeywordCategory::Classification;
                                }
                            })
                            .or_insert((cleaned, cat, 1));
                    }
                    seen_non_ws = true;
                    i = j + 1;
                    continue;
                }
            }
            seen_non_ws = true;
            i += 1;
        }
    }

    let mut items: Vec<RenameSuggestionItem> = map
        .into_iter()
        .map(|((btype, _), (value, category, count))| {
            let formatted = match btype {
                RenameBracketType::Square => format!("[{}]", value),
                RenameBracketType::Round => format!("({})", value),
            };
            RenameSuggestionItem {
                value,
                formatted,
                bracket_type: btype,
                category,
                count,
            }
        })
        .collect();

    items.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    items
}

/// 編集中括弧コンテキストに応じてサジェスト候補（`[...]` / `(...)`）を絞り込む
pub fn filter_bracket_suggestions(
    suggestions: &[RenameSuggestionItem],
    ctx: &ActiveBracketContext,
    limit: usize,
) -> Vec<RenameSuggestionItem> {
    if limit == 0 {
        return Vec::new();
    }
    let query_norm = ctx
        .query
        .replace(['\u{3000}', '\t'], " ")
        .trim()
        .to_lowercase();

    let mut prefix_matches = Vec::new();
    let mut partial_matches = Vec::new();

    for item in suggestions {
        if item.bracket_type != ctx.bracket_type {
            continue;
        }
        if query_norm.is_empty() {
            prefix_matches.push(item.clone());
        } else {
            let lower = item.value.to_lowercase();
            if lower.starts_with(&query_norm) {
                prefix_matches.push(item.clone());
            } else if lower.contains(&query_norm) {
                partial_matches.push(item.clone());
            }
        }
    }

    prefix_matches.extend(partial_matches);
    prefix_matches.truncate(limit);
    prefix_matches
}

/// サジェストトークンを括弧コンテキストへ適用した `(更新後テキスト, 次カーソルバイト位置)` を返す
pub fn apply_bracket_suggestion(
    text: &str,
    ctx: &ActiveBracketContext,
    suggestion_token: &str,
) -> (String, usize) {
    if ctx.open_byte_index > ctx.replace_end_byte_index
        || ctx.replace_end_byte_index > text.len()
        || !text.is_char_boundary(ctx.open_byte_index)
        || !text.is_char_boundary(ctx.replace_end_byte_index)
    {
        return (text.to_string(), text.len());
    }
    let before = &text[..ctx.open_byte_index];
    let after = &text[ctx.replace_end_byte_index..];
    let needs_space_after = !after.is_empty() && !after.starts_with(char::is_whitespace);
    let inserted = if needs_space_after {
        format!("{} ", suggestion_token)
    } else {
        suggestion_token.to_string()
    };
    let next_cursor = before.len() + inserted.len();
    let next_text = format!("{}{}{}", before, inserted, after);
    (next_text, next_cursor)
}
