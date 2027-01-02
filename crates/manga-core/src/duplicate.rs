//! 重複・類似書籍の 3 段階統合検出（ファイルサイズ一致、タイトル＋作者一致、64-bit dHash 類似）モジュール。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::library::MangaBookItem;
use crate::naming::{natural_compare, SEPARATOR_CHARS};
use crate::search::{
    find_leading_classification_idx, find_top_level_brackets, format_file_size,
    normalize_nfkc_compat, rebuild_text_excluding_brackets, split_book_extension,
};

/// 重複判定に一致した理由種別
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DuplicateMatchReason {
    /// ファイルサイズ完全一致
    Size,
    /// 正規化コアタイトル＋作者一致
    Title,
    /// 表紙画像の 64-bit dHash ビジュアル類似
    Visual,
}

impl DuplicateMatchReason {
    /// UI 表示用の短縮ラベルを返す
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Size => "サイズ",
            Self::Title => "タイトル",
            Self::Visual => "表紙",
        }
    }

    /// UI ツールチップ等向けのフルラベルを返す
    pub fn full_label(self) -> &'static str {
        match self {
            Self::Size => "サイズ一致",
            Self::Title => "タイトル一致",
            Self::Visual => "表紙類似",
        }
    }
}

/// 各書籍に付与される重複グループバッジ情報
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateBadgeInfo {
    /// 1 始まりの重複グループ番号（#1, #2...）
    pub group_id: usize,
    /// 同一グループ内の総冊数
    pub group_size: usize,
    /// 最も優先度の高い代表判定理由（Size > Title > Visual）
    pub reason: DuplicateMatchReason,
    /// 該当したすべての判定理由（優先度順）
    pub reasons: Vec<DuplicateMatchReason>,
    /// 人間が読みやすいフォーマット済みファイルサイズ
    pub formatted_size: String,
}

/// 重複検出結果一式
#[derive(Debug, Clone, Default)]
pub struct DuplicateDetectionResult {
    /// 重複グループ順に並んだ書籍の元インデックス配列
    pub duplicate_indices: Vec<usize>,
    /// 書籍パス -> 重複バッジ情報のマップ
    pub badge_by_path: HashMap<PathBuf, DuplicateBadgeInfo>,
    /// 検出された重複グループ総数
    pub group_count: usize,
}

/// 重複判定用の正規化キー
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedDuplicateKey {
    /// 空白や装飾記号を除いた正規化コアタイトル
    pub core_title: String,
    /// 正規化済みの作者・サークル名一覧
    pub authors: Vec<String>,
    /// 巻数・話数・前後編等の識別トークン一覧
    pub volume_tokens: Vec<String>,
}

const DISTINCT_PART_TOKENS: &[&str] = &[
    "前編",
    "中編",
    "後編",
    "前後編",
    "導入編",
    "解決編",
    "完結編",
    "番外編",
    "特別編",
    "外伝",
    "続編",
    "総集編",
    "プロローグ",
    "エピローグ",
    "上",
    "中",
    "下",
    "上下巻",
];

fn normalize_volume_part_token(token: &str) -> &str {
    match token {
        "上巻" => "上",
        "中巻" => "中",
        "下巻" => "下",
        _ => token,
    }
}

fn is_part_bracket_exact(norm: &str) -> bool {
    if matches!(
        norm,
        "前後編"
            | "上下巻"
            | "前編"
            | "中編"
            | "後編"
            | "導入編"
            | "解決編"
            | "完結編"
            | "番外編"
            | "特別編"
            | "外伝"
            | "続編"
            | "総集編"
            | "プロローグ"
            | "エピローグ"
            | "上巻"
            | "中巻"
            | "下巻"
            | "上"
            | "中"
            | "下"
            | "i"
            | "ii"
            | "iii"
            | "iv"
            | "v"
            | "vi"
            | "vii"
            | "viii"
            | "ix"
    ) {
        return true;
    }

    if !norm.is_empty() && norm.len() <= 3 && norm.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }

    let stripped_dai = norm.strip_prefix('第').unwrap_or(norm);
    for suffix in ['巻', '話', '部', '章', '編', '幕', '回', '冊'] {
        if let Some(num) = stripped_dai.strip_suffix(suffix) {
            if !num.is_empty() && num.len() <= 3 && num.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }

    for prefix in [
        "volume", "vol", "part", "pt", "episode", "ep", "chapter", "ch", "number", "no", "#",
    ] {
        if let Some(rest) = norm.strip_prefix(prefix) {
            let trimmed = rest.trim_start_matches('.').trim();
            if !trimmed.is_empty()
                && trimmed.len() <= 3
                && trimmed.bytes().all(|b| b.is_ascii_digit())
            {
                return true;
            }
        }
    }

    false
}

fn extract_part_token_from_bracket(content: &str) -> Option<String> {
    let norm = normalize_nfkc_compat(content)
        .to_lowercase()
        .replace('篇', "編")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !norm.is_empty() && is_part_bracket_exact(&norm) {
        Some(norm)
    } else {
        None
    }
}

fn clean_author_token(raw: &str) -> String {
    normalize_nfkc_compat(raw)
        .to_lowercase()
        .chars()
        .filter(|&c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '-' | '_' | '・' | '、' | '，' | ',' | '.' | '/' | '／'
                )
        })
        .collect()
}

fn strip_leading_zeros(digits: &str) -> String {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 2 つの 64-bit dHash（16桁16進数文字列）間のハミング距離（0〜64）を算出する
pub fn compute_dhash_hamming_distance(hex_a: &str, hex_b: &str) -> Option<u32> {
    if hex_a.len() != 16 || hex_b.len() != 16 {
        return None;
    }
    let a = u64::from_str_radix(hex_a, 16).ok()?;
    let b = u64::from_str_radix(hex_b, 16).ok()?;
    Some((a ^ b).count_ones())
}

fn parse_dhash_u64(hex: Option<&str>) -> Option<u64> {
    let s = hex?;
    if s.len() != 16 {
        return None;
    }
    u64::from_str_radix(s, 16).ok()
}

/// ファイル名から重複判定用の正規化コアタイトル・作者・巻数/パートトークンを抽出する
pub fn extract_normalized_duplicate_key(file_name: &str) -> NormalizedDuplicateKey {
    let (base, _) = split_book_extension(file_name);
    let normalized_base: String = base
        .chars()
        .map(|c| match c {
            '［' => '[',
            '］' => ']',
            '（' => '(',
            '）' => ')',
            other => other,
        })
        .collect();

    let (brackets, _outside) = find_top_level_brackets(&normalized_base);

    let classification_idx = find_leading_classification_idx(&normalized_base, &brackets);

    let main_author_idx = brackets.iter().enumerate().find_map(|(idx, b)| {
        if Some(idx) != classification_idx && b.open_char == '[' {
            Some(idx)
        } else {
            None
        }
    });

    let mut authors = Vec::new();
    let mut bracket_part_tokens = Vec::new();
    let mut is_meta_bracket = vec![false; brackets.len()];

    for (idx, b) in brackets.iter().enumerate() {
        if Some(idx) == classification_idx {
            is_meta_bracket[idx] = true;
            continue;
        }
        if Some(idx) != main_author_idx {
            if let Some(part_token) = extract_part_token_from_bracket(&b.content) {
                bracket_part_tokens.push(part_token);
                is_meta_bracket[idx] = true;
                continue;
            }
        }
        if Some(idx) == main_author_idx && b.open_char == '[' {
            is_meta_bracket[idx] = true;
            let (inner_nodes, inner_outside) = find_top_level_brackets(&b.content);
            let pieces = std::iter::once(inner_outside)
                .chain(inner_nodes.into_iter().map(|n| n.content));
            for piece in pieces {
                for seg in piece.split(|c| SEPARATOR_CHARS.contains(&c)) {
                    let cleaned = clean_author_token(seg);
                    if !cleaned.is_empty() && !authors.contains(&cleaned) {
                        authors.push(cleaned);
                    }
                }
            }
        }
    }

    // タイトル本体の途中にある括弧（全角・半角問わず）および、
    // 分類・作者・パート以外の丸括弧（(...) / （...））はタイトルの一部として保持する
    let base_chars: Vec<char> = normalized_base.chars().collect();
    let spans: Vec<(usize, usize)> = brackets
        .iter()
        .map(|b| (b.start_index, b.start_index + b.content.chars().count() + 2))
        .collect();
    let mut is_outside_char = vec![true; base_chars.len()];
    for &(start, end) in &spans {
        for flag in is_outside_char.iter_mut().take(end.min(base_chars.len())).skip(start) {
            *flag = false;
        }
    }
    let first_outside_non_ws = (0..base_chars.len()).find(|&i| is_outside_char[i] && !base_chars[i].is_whitespace());
    let last_outside_non_ws = (0..base_chars.len()).rev().find(|&i| is_outside_char[i] && !base_chars[i].is_whitespace());

    let title_text = rebuild_text_excluding_brackets(&normalized_base, &brackets, |idx, b| {
        if is_meta_bracket[idx] {
            return true;
        }
        let start = b.start_index;
        let end = (start + b.content.chars().count() + 2).min(base_chars.len());
        let is_title_bracket = b.open_char == '('
            || matches!(
                (first_outside_non_ws, last_outside_non_ws),
                (Some(first), Some(last)) if first < start && end <= last
            );
        !is_title_bracket
    });

    let raw_outside = normalize_nfkc_compat(&title_text)
        .to_lowercase()
        .replace('篇', "編");
    let raw_title = if bracket_part_tokens.is_empty() {
        raw_outside.clone()
    } else {
        format!("{} {}", raw_outside, bracket_part_tokens.join(" "))
    };

    let mut volume_tokens = Vec::new();
    let mut digit_buf = String::new();
    for c in raw_title.chars() {
        if c.is_ascii_digit() {
            digit_buf.push(c);
        } else if !digit_buf.is_empty() {
            volume_tokens.push(strip_leading_zeros(&digit_buf));
            digit_buf.clear();
        }
    }
    if !digit_buf.is_empty() {
        volume_tokens.push(strip_leading_zeros(&digit_buf));
    }

    const INLINE_PARTS: &[&str] = &[
        "前後編",
        "上下巻",
        "前編",
        "中編",
        "後編",
        "導入編",
        "解決編",
        "完結編",
        "番外編",
        "特別編",
        "外伝",
        "続編",
        "総集編",
        "プロローグ",
        "エピローグ",
        "上巻",
        "中巻",
        "下巻",
    ];
    let mut matched_ranges: Vec<(usize, usize)> = Vec::new();
    for &pt in INLINE_PARTS {
        for (start, _) in raw_outside.match_indices(pt) {
            let end = start + pt.len();
            let overlaps = matched_ranges
                .iter()
                .any(|&(ms, me)| start < me && ms < end);
            if overlaps {
                continue;
            }
            matched_ranges.push((start, end));
            let norm_pt = normalize_volume_part_token(pt).to_string();
            if !volume_tokens.contains(&norm_pt) {
                volume_tokens.push(norm_pt);
            }
        }
    }
    for pt in &bracket_part_tokens {
        let norm_pt = normalize_volume_part_token(pt);
        if DISTINCT_PART_TOKENS.contains(&norm_pt)
            && !volume_tokens.iter().any(|v| v == norm_pt)
        {
            volume_tokens.push(norm_pt.to_string());
        }
    }

    // ゼロ埋め数値正規化と装飾記号の除去
    let mut core_title = String::with_capacity(raw_title.len());
    let mut core_digits = String::new();
    for c in raw_title.chars() {
        if c.is_ascii_digit() {
            core_digits.push(c);
        } else {
            if !core_digits.is_empty() {
                core_title.push_str(&strip_leading_zeros(&core_digits));
                core_digits.clear();
            }
            if !c.is_whitespace()
                && !matches!(
                    c,
                    '-' | '_'
                        | '~'
                        | '〜'
                        | '・'
                        | ':'
                        | '：'
                        | ';'
                        | '；'
                        | '!'
                        | '！'
                        | '?'
                        | '？'
                        | '、'
                        | '，'
                        | ','
                        | '.'
                        | '。'
                        | '\''
                        | '"'
                        | '”'
                        | '’'
                        | '`'
                        | '´'
                )
            {
                core_title.push(c);
            }
        }
    }
    if !core_digits.is_empty() {
        core_title.push_str(&strip_leading_zeros(&core_digits));
    }

    volume_tokens.sort();
    NormalizedDuplicateKey {
        core_title,
        authors,
        volume_tokens,
    }
}

fn has_volume_token_mismatch(vol_a: &[String], vol_b: &[String]) -> bool {
    if !vol_a.is_empty() && !vol_b.is_empty() {
        return vol_a != vol_b;
    }
    if vol_a.len() != vol_b.len() {
        let non_empty = if !vol_a.is_empty() { vol_a } else { vol_b };
        return non_empty.iter().any(|t| {
            DISTINCT_PART_TOKENS.contains(&t.as_str())
                || (t != "1" && !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
        });
    }
    false
}

/// Level 1（サイズ一致）・Level 2（正規化タイトル＋作者一致）・Level 3（表紙 dHash 類似）の
/// 3 段階統合アルゴリズムで重複・類似書籍グループを高速検出する
pub fn detect_duplicate_books(
    books: &[MangaBookItem],
    visual_threshold: u32,
) -> DuplicateDetectionResult {
    let n = books.len();
    if n < 2 {
        return DuplicateDetectionResult::default();
    }

    const REASON_SIZE: u8 = 1;
    const REASON_TITLE: u8 = 2;
    const REASON_VISUAL: u8 = 4;

    let mut parsed_keys = Vec::with_capacity(n);
    let mut dhashes = Vec::new();
    for (idx, b) in books.iter().enumerate() {
        parsed_keys.push(extract_normalized_duplicate_key(&b.file_name));
        if let Some(h) = parse_dhash_u64(b.cover_dhash.as_deref()) {
            dhashes.push((idx, h));
        }
    }

    let mut parent: Vec<usize> = (0..n).collect();
    let mut reason_mask = vec![0u8; n];

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        let mut root = x;
        while parent[root] != root {
            root = parent[root];
        }
        while x != root {
            let nxt = parent[x];
            parent[x] = root;
            x = nxt;
        }
        root
    }

    let mut unite = |a: usize, b: usize, bit: u8| {
        reason_mask[a] |= bit;
        reason_mask[b] |= bit;
        let ra = find(&mut parent, a);
        let rb = find(&mut parent, b);
        if ra != rb {
            if ra < rb {
                parent[rb] = ra;
            } else {
                parent[ra] = rb;
            }
        }
    };

    // Level 1: ファイルサイズ完全一致
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, b) in books.iter().enumerate() {
        if b.file_size > 0 {
            by_size.entry(b.file_size).or_default().push(idx);
        }
    }
    for indices in by_size.values() {
        if indices.len() < 2 {
            continue;
        }
        for i in 0..indices.len() {
            let a = indices[i];
            let pc_a = books[a].page_count.unwrap_or(0);
            for &b in &indices[(i + 1)..] {
                let pc_b = books[b].page_count.unwrap_or(0);
                if pc_a > 0 && pc_b > 0 && pc_a != pc_b {
                    continue;
                }
                unite(a, b, REASON_SIZE);
            }
        }
    }

    // Level 2: 正規化コアタイトル + 作者一致
    let mut by_title: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, key) in parsed_keys.iter().enumerate() {
        if key.core_title.chars().count() >= 2 {
            by_title.entry(key.core_title.as_str()).or_default().push(idx);
        }
    }
    for indices in by_title.values() {
        if indices.len() < 2 {
            continue;
        }
        for i in 0..indices.len() {
            let a = indices[i];
            let pc_a = books[a].page_count.unwrap_or(0);
            for &b in &indices[(i + 1)..] {
                let auth_a = &parsed_keys[a].authors;
                let auth_b = &parsed_keys[b].authors;
                if !auth_a.is_empty()
                    && !auth_b.is_empty()
                    && !auth_a.iter().any(|x| auth_b.contains(x))
                {
                    continue;
                }
                if has_volume_token_mismatch(
                    &parsed_keys[a].volume_tokens,
                    &parsed_keys[b].volume_tokens,
                ) {
                    continue;
                }
                let pc_b = books[b].page_count.unwrap_or(0);
                if pc_a > 0 && pc_b > 0 {
                    let diff = pc_a.abs_diff(pc_b);
                    let min_pc = pc_a.min(pc_b);
                    if diff > 20 && (diff as f64) > (min_pc as f64) * 0.5 {
                        continue;
                    }
                }
                unite(a, b, REASON_TITLE);
            }
        }
    }

    // Level 3: 表紙 64-bit dHash 類似（256件超時は Multi-Index Hashing）
    if dhashes.len() >= 2 {
        let mut check_pair = |pos_a: usize, pos_b: usize| {
            let (idx_a, hash_a) = dhashes[pos_a];
            let (idx_b, hash_b) = dhashes[pos_b];
            if (hash_a ^ hash_b).count_ones() > visual_threshold {
                return;
            }
            let pc_a = books[idx_a].page_count.unwrap_or(0);
            let pc_b = books[idx_b].page_count.unwrap_or(0);
            if pc_a > 0 && pc_b > 0 {
                let diff = pc_a.abs_diff(pc_b);
                let min_pc = pc_a.min(pc_b);
                let max_allowed = ((min_pc as f64 * 0.15).round() as usize).max(4);
                if diff > max_allowed {
                    return;
                }
            }
            if has_volume_token_mismatch(
                &parsed_keys[idx_a].volume_tokens,
                &parsed_keys[idx_b].volume_tokens,
            ) {
                return;
            }
            unite(idx_a, idx_b, REASON_VISUAL);
        };

        if visual_threshold <= 7 && dhashes.len() > 256 {
            let num_chunks = (visual_threshold as usize + 1).max(2);
            let base_w = 64 / num_chunks;
            let rem = 64 % num_chunks;
            let mut slices = Vec::with_capacity(num_chunks);
            let mut cursor = 0usize;
            for c in 0..num_chunks {
                let w = if c < rem { base_w + 1 } else { base_w };
                let mask = if w >= 64 { u64::MAX } else { (1u64 << w) - 1 };
                slices.push((cursor, mask));
                cursor += w;
            }

            let mut tables: Vec<HashMap<u64, Vec<usize>>> =
                vec![HashMap::new(); num_chunks];
            for (pos, &(_, hash)) in dhashes.iter().enumerate() {
                for (c, &(shift, mask)) in slices.iter().enumerate() {
                    let key = (hash >> shift) & mask;
                    tables[c].entry(key).or_default().push(pos);
                }
            }

            let mut seen_pair = HashSet::new();
            for (pos_a, &(_, hash)) in dhashes.iter().enumerate() {
                seen_pair.clear();
                for (c, &(shift, mask)) in slices.iter().enumerate() {
                    let key = (hash >> shift) & mask;
                    if let Some(bucket) = tables[c].get(&key) {
                        if bucket.len() < 2 {
                            continue;
                        }
                        for &pos_b in bucket {
                            if pos_b <= pos_a || !seen_pair.insert(pos_b) {
                                continue;
                            }
                            check_pair(pos_a, pos_b);
                        }
                    }
                }
            }
        } else {
            for i in 0..dhashes.len() {
                for j in (i + 1)..dhashes.len() {
                    check_pair(i, j);
                }
            }
        }
    }

    let mut groups_map: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        groups_map.entry(root).or_default().push(i);
    }

    let mut multi_groups: Vec<Vec<usize>> = groups_map
        .into_values()
        .filter(|g| g.len() >= 2)
        .collect();

    for group in &mut multi_groups {
        group.sort_by(|&a, &b| {
            books[b]
                .file_size
                .cmp(&books[a].file_size)
                .then_with(|| natural_compare(&books[a].file_name, &books[b].file_name))
        });
    }

    multi_groups.sort_by(|a, b| {
        natural_compare(&books[a[0]].file_name, &books[b[0]].file_name)
    });

    let group_count = multi_groups.len();
    let mut duplicate_indices = Vec::new();
    let mut badge_by_path = HashMap::new();

    for (g_idx, group) in multi_groups.into_iter().enumerate() {
        let group_id = g_idx + 1;
        let group_size = group.len();
        for idx in group {
            let book = &books[idx];
            let mask = reason_mask[idx];
            let mut reasons = Vec::new();
            if mask & REASON_SIZE != 0 {
                reasons.push(DuplicateMatchReason::Size);
            }
            if mask & REASON_TITLE != 0 {
                reasons.push(DuplicateMatchReason::Title);
            }
            if mask & REASON_VISUAL != 0 {
                reasons.push(DuplicateMatchReason::Visual);
            }
            if reasons.is_empty() {
                reasons.push(DuplicateMatchReason::Title);
            }
            let reason = reasons[0];
            duplicate_indices.push(idx);
            badge_by_path.insert(
                book.path.clone(),
                DuplicateBadgeInfo {
                    group_id,
                    group_size,
                    reason,
                    reasons,
                    formatted_size: format_file_size(book.file_size),
                },
            );
        }
    }

    DuplicateDetectionResult {
        duplicate_indices,
        badge_by_path,
        group_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::naming::ParsedBookName;

    fn make_book(name: &str, size: u64, pages: Option<usize>, dhash: Option<&str>) -> MangaBookItem {
        MangaBookItem {
            path: PathBuf::from(format!(r"C:\Manga\{}", name)),
            file_name: name.to_string(),
            metadata: ParsedBookName {
                title: name.to_string(),
                keywords: Vec::new(),
            },
            file_size: size,
            modified_time: 0,
            page_count: pages,
            media_type: 0,
            thumbnail_path: None,
            cover_dhash: dhash.map(|s| s.to_string()),
        }
    }

    #[test]
    fn test_dhash_distance_and_volume_guard() {
        assert_eq!(
            compute_dhash_hamming_distance("0000000000000000", "000000000000000f"),
            Some(4)
        );

        let books = vec![
            make_book("[作者A] 作品名 第01巻.zip", 10_000, Some(30), Some("0000000000000000")),
            make_book("[作者A] 作品名 第1巻 [DL版].cbz", 12_000, Some(30), Some("0000000000000001")),
            make_book("[作者A] 作品名 第02巻.zip", 11_000, Some(32), Some("0000000000000000")),
        ];
        let res = detect_duplicate_books(&books, 5);
        assert_eq!(res.group_count, 1);
        assert_eq!(res.duplicate_indices.len(), 2);
        assert!(res.badge_by_path.contains_key(&books[0].path));
        assert!(res.badge_by_path.contains_key(&books[1].path));
        assert_eq!(
            res.badge_by_path[&books[0].path].group_id,
            res.badge_by_path[&books[1].path].group_id
        );
        assert!(!res.badge_by_path.contains_key(&books[2].path));
    }

    #[test]
    fn test_inline_title_brackets_distinguish_titles() {
        // タイトル途中の括弧（全角・半角問わず）はタイトルの一部として区別される
        let zenkaku = vec![
            make_book("[XXX] YYYYYYZZZZ.zip", 10_000, Some(20), None),
            make_book("[XXX] YYYYYY（A）ZZZZ.zip", 12_000, Some(22), None),
        ];
        assert_eq!(detect_duplicate_books(&zenkaku, 5).group_count, 0);

        let hankaku = vec![
            make_book("[XXX] YYYYYYZZZZ.zip", 10_000, Some(20), None),
            make_book("[XXX] YYYYYY(A)ZZZZ.zip", 12_000, Some(22), None),
        ];
        assert_eq!(detect_duplicate_books(&hankaku, 5).group_count, 0);

        // 全角・半角の違いのみなら同じタイトルとして一致する
        let same_width_diff = vec![
            make_book("[XXX] YYYYYY（A）ZZZZ.zip", 10_000, Some(20), None),
            make_book("[XXX] YYYYYY(A)ZZZZ.zip", 12_000, Some(22), None),
        ];
        assert_eq!(detect_duplicate_books(&same_width_diff, 5).group_count, 1);

        // 末尾のタグ括弧 [DL版] は従来どおり除外されて一致する
        let trailing_tag = vec![
            make_book("[XXX] YYYYYY（A）ZZZZ.zip", 10_000, Some(20), None),
            make_book("[XXX] YYYYYY(A)ZZZZ [DL版].cbz", 12_000, Some(22), None),
        ];
        assert_eq!(detect_duplicate_books(&trailing_tag, 5).group_count, 1);

        // 全角角括弧の別作者・同名作品は誤一致しない
        let zenkaku_authors = vec![
            make_book("［作者A］ 作品名.zip", 10_000, Some(20), None),
            make_book("［作者B］ 作品名.zip", 12_000, Some(22), None),
        ];
        assert_eq!(detect_duplicate_books(&zenkaku_authors, 5).group_count, 0);

        // タイトル末尾に連続する丸括弧 (A) (C) vs (B) (C) も不一致として扱う
        let trailing_round_diff = vec![
            make_book("[XXX] YYYYYY (A) (C).zip", 10_000, Some(20), None),
            make_book("[XXX] YYYYYY (B) (C).zip", 12_000, Some(22), None),
        ];
        assert_eq!(detect_duplicate_books(&trailing_round_diff, 5).group_count, 0);

        // 末尾の丸括弧が同一かつ [DL版] の有無のみなら一致する
        let trailing_round_same = vec![
            make_book("[XXX] YYYYYY (A) (C).zip", 10_000, Some(20), None),
            make_book("[XXX] YYYYYY （A） （C） [DL版].cbz", 12_000, Some(22), None),
        ];
        assert_eq!(detect_duplicate_books(&trailing_round_same, 5).group_count, 1);
    }

    #[test]
    fn test_inline_and_bracket_zenkaku_part_tokens_match() {
        let books = vec![
            make_book("[作者A] 作品名 前後編.zip", 10_000, Some(20), None),
            make_book("[作者A] 作品名 (前後編).cbz", 12_000, Some(20), None),
        ];
        let res = detect_duplicate_books(&books, 5);
        assert_eq!(res.group_count, 1);
        assert_eq!(res.duplicate_indices.len(), 2);
    }

    #[test]
    fn test_empty_single_and_no_duplicates() {
        let empty: Vec<MangaBookItem> = Vec::new();
        let res_empty = detect_duplicate_books(&empty, 5);
        assert_eq!(res_empty.group_count, 0);
        assert!(res_empty.duplicate_indices.is_empty());

        let single = vec![make_book("[作者A] 単巻.zip", 10_000, Some(20), None)];
        let res_single = detect_duplicate_books(&single, 5);
        assert_eq!(res_single.group_count, 0);
        assert!(res_single.duplicate_indices.is_empty());

        let distinct = vec![
            make_book("[作者A] 作品Alpha.zip", 10_000, Some(20), Some("0000000000000000")),
            make_book("[作者B] 作品Beta.zip", 20_000, Some(40), Some("ffffffffffffffff")),
        ];
        let res_distinct = detect_duplicate_books(&distinct, 5);
        assert_eq!(res_distinct.group_count, 0);
        assert!(res_distinct.badge_by_path.is_empty());
    }

    #[test]
    fn test_exact_file_size_match_detects_different_names() {
        let books = vec![
            make_book("[作者A] 元の名前.zip", 123_456, Some(30), None),
            make_book("別名アーカイブ.cbz", 123_456, Some(30), None),
        ];
        let res = detect_duplicate_books(&books, 5);
        assert_eq!(res.group_count, 1);
        assert_eq!(res.duplicate_indices.len(), 2);
        assert_eq!(
            res.badge_by_path[&books[0].path].reason,
            DuplicateMatchReason::Size
        );
    }

    #[test]
    fn test_dhash_threshold_boundary_and_invalid_hex() {
        assert_eq!(
            compute_dhash_hamming_distance("invalid", "0000000000000000"),
            None
        );
        assert_eq!(
            compute_dhash_hamming_distance("0000", "0000"),
            None
        );
        // ハミング距離 2（閾値 2 で重複、閾値 1 で非重複）
        let books = vec![
            make_book("book_x.zip", 10_000, Some(20), Some("0000000000000000")),
            make_book("book_y.zip", 15_000, Some(20), Some("0000000000000003")),
        ];
        let within = detect_duplicate_books(&books, 2);
        assert_eq!(within.group_count, 1);
        let outside = detect_duplicate_books(&books, 1);
        assert_eq!(outside.group_count, 0);
    }

    #[test]
    fn test_volume_token_order_independence() {
        let key_a = extract_normalized_duplicate_key("作品名 第2巻 前編.zip");
        let key_b = extract_normalized_duplicate_key("作品名 前編 2.zip");
        assert!(!has_volume_token_mismatch(
            &key_a.volume_tokens,
            &key_b.volume_tokens
        ));
        let key_c = extract_normalized_duplicate_key("作品名 第2巻 後編.zip");
        assert!(has_volume_token_mismatch(
            &key_a.volume_tokens,
            &key_c.volume_tokens
        ));
    }

    #[test]
    fn test_multi_index_hashing_matches_brute_force_over_256_books() {
        let mut books = Vec::with_capacity(270);
        // 決定論的に散らした 64-bit ハッシュを生成し、特定ペアのみハミング距離 3 (閾値 5 以内) に設定
        for i in 0..270u64 {
            let hash = if i == 10 {
                0xA5A5_5A5A_1234_5678u64
            } else if i == 250 {
                0xA5A5_5A5A_1234_5678u64 ^ 0b10101 // distance = 3
            } else {
                // 互いに十分離れた疑似ハッシュ（SplitMix64 1ステップ）
                let mut z = (i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                z ^ (z >> 31)
            };
            // 巻数トークンの衝突による Level 3 除外を避けるため英字のみのファイル名を使用
            let c0 = (b'a' + (i / 26) as u8) as char;
            let c1 = (b'a' + (i % 26) as u8) as char;
            books.push(make_book(
                &format!("book_{c0}{c1}.zip"),
                100_000 + i * 97,
                Some(20),
                Some(&format!("{hash:016x}")),
            ));
        }
        // visual_threshold = 5 && len > 256 で Multi-Index Hashing 経路を通る
        let res = detect_duplicate_books(&books, 5);
        assert_eq!(res.group_count, 1);
        // duplicate_indices はグループ内で file_size 降順に並ぶ（250 > 10）
        assert_eq!(res.duplicate_indices, vec![250, 10]);
    }
}
