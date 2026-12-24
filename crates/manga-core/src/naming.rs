//! 書籍ファイル名のパース（キーワード抽出）および Windows エクスプローラー準拠の自然順ソートモジュール。

use std::cmp::Ordering;
use serde::{Deserialize, Serialize};

/// ファイル名から解析された書籍メタデータ
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedBookName {
    /// クリーニング後の作品タイトル（ファイル名拡張子除去）
    pub title: String,
    /// 検索・絞り込み用キーワード一覧
    pub keywords: Vec<String>,
}

/// ファイル名解析器（括弧内キーワード分割抽出対応）
#[derive(Default, Clone, Debug)]
pub struct BookNameParser {
    /// キーワード抽出対象から除外する NG ワード一覧（大文字・小文字を区別しない）
    pub ng_words: Vec<String>,
}

/// 括弧ペアの定義（開き括弧, 閉じ括弧）
pub(crate) const BRACKET_PAIRS: &[(char, char)] = &[
    ('[', ']'),
    ('(', ')'),
    ('{', '}'),
    ('（', '）'),
    ('［', '］'),
];

/// 括弧内キーワードの分割に使用する区切り文字一覧
pub(crate) const SEPARATOR_CHARS: &[char] = &[',', '，', '、', '/', '／', ';', '；'];

impl BookNameParser {
    /// 指定された NG ワードリストを用いて [`BookNameParser`] を生成する
    pub fn new(ng_words: Vec<String>) -> Self {
        Self { ng_words }
    }

    /// 文字列から第1階層の括弧内のテキスト群と、括弧を除去した外側テキストを抽出する（O(N) 単一パス）
    fn parse_brackets_shallow(text: &str) -> (Vec<String>, String) {
        let mut open_stacks: [Vec<usize>; 5] = Default::default();
        let mut spans: Vec<(usize, usize, usize)> = Vec::new(); // (open_start, content_start, close_end)

        for (i, c) in text.char_indices() {
            if let Some(pair_idx) = BRACKET_PAIRS.iter().position(|(open_ch, _)| *open_ch == c) {
                open_stacks[pair_idx].push(i);
            } else if let Some(pair_idx) = BRACKET_PAIRS.iter().position(|(_, close_ch)| *close_ch == c) {
                if let Some(open_start) = open_stacks[pair_idx].pop() {
                    let content_start = open_start + BRACKET_PAIRS[pair_idx].0.len_utf8();
                    let close_end = i + c.len_utf8();
                    // この括弧ペアより内側にあった既存スパン・未閉鎖開き括弧を取り込む
                    while let Some(&(prev_start, _, _)) = spans.last() {
                        if prev_start > open_start {
                            spans.pop();
                        } else {
                            break;
                        }
                    }
                    for (other_idx, stack) in open_stacks.iter_mut().enumerate() {
                        if other_idx != pair_idx {
                            stack.retain(|&pos| pos < open_start);
                        }
                    }
                    spans.push((open_start, content_start, close_end));
                }
            }
        }

        let mut contents = Vec::new();
        let mut outside = String::with_capacity(text.len());
        let mut cursor = 0usize;

        for (open_start, content_start, close_end) in spans {
            if open_start > cursor {
                outside.push_str(&text[cursor..open_start]);
            }
            let content = &text[content_start..close_end - text[..close_end].chars().next_back().map_or(0, char::len_utf8)];
            if !content.trim().is_empty() {
                contents.push(content.to_string());
            }
            cursor = close_end;
        }
        if cursor < text.len() {
            outside.push_str(&text[cursor..]);
        }

        (contents, outside)
    }

    /// 括弧の入れ子（ネスト）の最大深度（スタックオーバーフロー・DoS攻撃防御）
    pub const MAX_BRACKET_DEPTH: usize = 16;

    /// 括弧の入れ子（ネスト）を再帰的に分解し、すべての括弧内テキストおよび括弧を除いた残りを抽出する
    /// 例: "[サークル名 (作家名)]" -> contents: ["サークル名", "作家名"], outside: ""
    fn parse_brackets(text: &str) -> (Vec<String>, String) {
        Self::parse_brackets_internal(text, 0)
    }

    fn parse_brackets_internal(text: &str, depth: usize) -> (Vec<String>, String) {
        let (raw_contents, outside) = Self::parse_brackets_shallow(text);
        if raw_contents.is_empty() {
            return (Vec::new(), outside);
        }

        let mut final_contents = Vec::new();

        for content in raw_contents {
            if depth < Self::MAX_BRACKET_DEPTH {
                let (sub_contents, sub_outside) = Self::parse_brackets_internal(&content, depth + 1);
                let trimmed_sub_outside = sub_outside.trim();
                if !trimmed_sub_outside.is_empty() {
                    final_contents.push(trimmed_sub_outside.to_string());
                }
                final_contents.extend(sub_contents);
            } else {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    final_contents.push(trimmed.to_string());
                }
            }
        }

        (final_contents, outside)
    }

    /// 括弧内のコンテンツを区切り文字で分割し、クレンジング・重複排除・NGワード除外を行う
    pub fn extract_keywords(&self, text: &str) -> Vec<String> {
        let (bracket_contents, title_without_brackets) = Self::parse_brackets(text);
        let mut keywords = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for content in bracket_contents {
            let parts = content.split(|c| SEPARATOR_CHARS.contains(&c));
            for part in parts {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    continue;
                }

                // NGワード判定（大文字小文字無視）
                let is_ng = self.ng_words.iter().any(|ng| {
                    trimmed.eq_ignore_ascii_case(ng)
                });
                if is_ng {
                    continue;
                }

                let key = trimmed.to_lowercase();
                if seen.insert(key) {
                    keywords.push(trimmed.to_string());
                }
            }
        }

        // 括弧を除いたタイトル本体部分もキーワード（絞り込み用）として追加
        let trimmed_title = title_without_brackets.trim();
        if !trimmed_title.is_empty() {
            let is_ng = self.ng_words.iter().any(|ng| trimmed_title.eq_ignore_ascii_case(ng));
            if !is_ng {
                let key = trimmed_title.to_lowercase();
                if seen.insert(key) {
                    keywords.push(trimmed_title.to_string());
                }
            }
        }

        keywords
    }

    /// ファイル名（拡張子付きまたはなし）から拡張子を除去してメタデータを生成する
    ///
    /// # Examples
    ///
    /// ```
    /// use manga_core::BookNameParser;
    ///
    /// let parser = BookNameParser::new(vec!["DL版".to_string()]);
    /// let parsed = parser.parse("[サークルA (作者B)] テスト作品 [DL版].zip");
    /// assert_eq!(parsed.title, "[サークルA (作者B)] テスト作品 [DL版]");
    /// assert!(parsed.keywords.contains(&"サークルA".to_string()));
    /// assert!(!parsed.keywords.contains(&"DL版".to_string()));
    /// ```
    pub fn parse(&self, file_name: &str) -> ParsedBookName {
        let stem = match file_name.rfind('.') {
            Some(dot) if dot > 0 => &file_name[..dot],
            _ => file_name,
        };

        let keywords = self.extract_keywords(stem);

        ParsedBookName {
            title: stem.trim().to_string(),
            keywords,
        }
    }

    /// 高速スキャン用：全件走査時のキーワード抽出をスキップし、拡張子除去タイトルのみを瞬時に生成
    pub fn parse_fast(file_name: &str) -> ParsedBookName {
        let stem = match file_name.rfind('.') {
            Some(dot) if dot > 0 => &file_name[..dot],
            _ => file_name,
        };

        ParsedBookName {
            title: stem.trim().to_string(),
            keywords: Vec::new(),
        }
    }
}

#[cfg(windows)]
mod windows_sort {
    use std::cmp::Ordering;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shlwapi")]
    extern "system" {
        fn StrCmpLogicalW(psz1: *const u16, psz2: *const u16) -> i32;
    }

    enum WideStrBuf<'a> {
        Stack(&'a [u16]),
        Heap(Vec<u16>),
    }

    impl<'a> WideStrBuf<'a> {
        fn as_ptr(&self) -> *const u16 {
            match self {
                WideStrBuf::Stack(slice) => slice.as_ptr(),
                WideStrBuf::Heap(vec) => vec.as_ptr(),
            }
        }
    }

    // 259文字以内ならスタック上のバッファを使い、malloc をゼロ化（NUL文字はU+FFFDへ置換し単一走査）
    fn to_wide_str<'a>(s: &str, stack: &'a mut [u16; 260]) -> WideStrBuf<'a> {
        let mut iter = std::ffi::OsStr::new(s)
            .encode_wide()
            .map(|c| if c == 0 { 0xFFFD } else { c });
        let mut idx = 0;
        while idx < 259 {
            match iter.next() {
                Some(c) => {
                    stack[idx] = c;
                    idx += 1;
                }
                None => {
                    stack[idx] = 0;
                    return WideStrBuf::Stack(&stack[..=idx]);
                }
            }
        }
        let mut v = Vec::with_capacity(260 + s.len().saturating_sub(259));
        v.extend_from_slice(&stack[..idx]);
        v.extend(iter);
        v.push(0);
        WideStrBuf::Heap(v)
    }

    pub fn compare_logical(a: &str, b: &str) -> Ordering {
        let mut buf_a = [0u16; 260];
        let mut buf_b = [0u16; 260];
        let wide_a = to_wide_str(a, &mut buf_a);
        let wide_b = to_wide_str(b, &mut buf_b);

        // SAFETY: `wide_a` と `wide_b` はどちらも NUL 終端済みの有効な UTF-16 バッファを指しており、
        // 呼び出しの間はスタックまたはヒープ上に生存し続けるため安全。
        let res = unsafe { StrCmpLogicalW(wide_a.as_ptr(), wide_b.as_ptr()) };
        res.cmp(&0).then_with(|| a.cmp(b))
    }
}

#[cfg(not(windows))]
mod windows_sort {
    use std::cmp::Ordering;
    pub fn compare_logical(a: &str, b: &str) -> Ordering {
        let mut ia = a.chars().peekable();
        let mut ib = b.chars().peekable();
        loop {
            match (ia.peek(), ib.peek()) {
                (None, None) => return a.cmp(b),
                (None, Some(_)) => return Ordering::Less,
                (Some(_), None) => return Ordering::Greater,
                (Some(&ca), Some(&cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                    let mut na = 0u64;
                    let mut len_a = 0usize;
                    while let Some(&d) = ia.peek() {
                        if let Some(digit) = d.to_digit(10) {
                            na = na.saturating_mul(10).saturating_add(digit as u64);
                            len_a += 1;
                            ia.next();
                        } else {
                            break;
                        }
                    }
                    let mut nb = 0u64;
                    let mut len_b = 0usize;
                    while let Some(&d) = ib.peek() {
                        if let Some(digit) = d.to_digit(10) {
                            nb = nb.saturating_mul(10).saturating_add(digit as u64);
                            len_b += 1;
                            ib.next();
                        } else {
                            break;
                        }
                    }
                    let ord = na.cmp(&nb).then_with(|| len_a.cmp(&len_b));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                (Some(&ca), Some(&cb)) => {
                    let ord = ca
                        .to_lowercase()
                        .cmp(cb.to_lowercase())
                        .then_with(|| ca.cmp(&cb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    ia.next();
                    ib.next();
                }
            }
        }
    }
}

/// Windows エクスプローラー標準の自然順（`StrCmpLogicalW`）で2つの文字列を比較する
///
/// # Examples
///
/// ```
/// use std::cmp::Ordering;
/// use manga_core::natural_compare;
///
/// assert_eq!(natural_compare("page2.jpg", "page10.jpg"), Ordering::Less);
/// ```
pub fn natural_compare(a: &str, b: &str) -> Ordering {
    windows_sort::compare_logical(a, b)
}

/// スライスを自然順でインプレースソートする
pub fn sort_by_natural_order<T, F>(items: &mut [T], mut key_fn: F)
where
    F: FnMut(&T) -> &str,
{
    items.sort_by(|a, b| natural_compare(key_fn(a), key_fn(b)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_fast_and_parse_stem() {
        let fast = BookNameParser::parse_fast("[吾峠呼世晴] 鬼滅の刃 第01巻.zip");
        assert_eq!(fast.title, "[吾峠呼世晴] 鬼滅の刃 第01巻");
        assert!(fast.keywords.is_empty());

        let parser = BookNameParser::default();
        let parsed = parser.parse("[吾峠呼世晴] 鬼滅の刃 第01巻.zip");

        assert_eq!(parsed.title, "[吾峠呼世晴] 鬼滅の刃 第01巻");
        assert_eq!(parsed.keywords, vec!["吾峠呼世晴", "鬼滅の刃 第01巻"]);
    }

    #[test]
    fn test_extract_keywords_with_delimiters() {
        let parser = BookNameParser::new(vec!["1080p".to_string(), "AI生成".to_string()]);
        let parsed = parser.parse(
            "[Akira377] 篠澤広 (R-18, AI生成, 女の子、可愛い / 魅惑のふともも; 金髪; 1080p).zip",
        );

        assert_eq!(parsed.title, "[Akira377] 篠澤広 (R-18, AI生成, 女の子、可愛い / 魅惑のふともも; 金髪; 1080p)");
        // NGワード（AI生成, 1080p）が除外され、各種区切り文字で分割され、タイトルも含まれること
        assert_eq!(
            parsed.keywords,
            vec![
                "Akira377",
                "R-18",
                "女の子",
                "可愛い",
                "魅惑のふともも",
                "金髪",
                "篠澤広",
            ]
        );
    }

    #[test]
    fn test_extract_keywords_user_sample() {
        let parser = BookNameParser::default();
        let parsed = parser.parse("[ゆーつー] リリム　バック (AI生成,うごイラ,魔界ノりりむ,にじさんじ,バック,vtuber).zip");

        assert_eq!(
            parsed.keywords,
            vec![
                "ゆーつー",
                "AI生成",
                "うごイラ",
                "魔界ノりりむ",
                "にじさんじ",
                "バック",
                "vtuber",
                "リリム　バック",
            ]
        );
    }

    #[test]
    fn test_extract_keywords_nested_brackets() {
        let parser = BookNameParser::default();
        let parsed = parser.parse("[サークル名 (作家名)] 僕の漫画タイトル.zip");

        assert_eq!(
            parsed.keywords,
            vec![
                "サークル名",
                "作家名",
                "僕の漫画タイトル",
            ]
        );

        // 複数作家・イベント名の組み合わせ
        let parsed2 = parser.parse("(C100) [サークルA (作家1, 作家2)] アンソロジー.zip");
        assert_eq!(
            parsed2.keywords,
            vec![
                "C100",
                "サークルA",
                "作家1",
                "作家2",
                "アンソロジー",
            ]
        );
    }

    #[test]
    fn test_natural_sort_ordering() {
        let mut titles = vec![
            "第10巻",
            "第1巻",
            "第2巻",
            "第20巻",
            "第3巻",
        ];

        sort_by_natural_order(&mut titles, |s| s);

        assert_eq!(titles, vec![
            "第1巻",
            "第2巻",
            "第3巻",
            "第10巻",
            "第20巻",
        ]);
    }

    #[test]
    fn test_extract_keywords_deeply_nested_brackets_does_not_overflow() {
        // 1. 100層に及ぶ過剰な入れ子括弧が入力されてもスタックオーバーフローを起こさずに安全に終了すること
        let mut deep = String::from("DeepContent");
        for _ in 0..100 {
            deep = format!("[{}]", deep);
        }
        let parser = BookNameParser::default();
        let parsed = parser.parse(&format!("{}.zip", deep));
        assert!(
            parsed.keywords.iter().all(|k| !k.is_empty()),
            "空キーワードが混入してはならない: {:?}",
            parsed.keywords
        );
        assert!(
            !parsed.keywords.is_empty(),
            "100層ネストでも安全に処理されること"
        );

        // 2. 上限以内の入れ子（5層）は最深部のキーワードまで正しく抽出されること
        let mut normal_nest = String::from("InnerTarget");
        for _ in 0..5 {
            normal_nest = format!("[{}]", normal_nest);
        }
        let parsed_normal = parser.parse(&format!("{}.zip", normal_nest));
        assert!(parsed_normal.keywords.contains(&"InnerTarget".to_string()));
    }

    #[test]
    fn test_natural_compare_edge_cases() {
        assert_eq!(natural_compare("", ""), Ordering::Equal);
        assert_eq!(natural_compare("", "a"), Ordering::Less);
        // Windows StrCmpLogicalW 準拠: "01" < "1"
        assert_eq!(natural_compare("01", "1"), Ordering::Less);
        assert_eq!(natural_compare("vol2", "vol10"), Ordering::Less);
        // u64 を超える長大数値文字列でもパニックせず全順序を保って比較できること
        let huge_a = "item99999999999999999999";
        let huge_b = "item100000000000000000000";
        assert_eq!(natural_compare(huge_a, huge_a), Ordering::Equal);
        assert_ne!(natural_compare(huge_a, huge_b), Ordering::Equal);
        assert_eq!(
            natural_compare(huge_a, huge_b),
            natural_compare(huge_b, huge_a).reverse()
        );
        assert_eq!(natural_compare("第2話", "第10話"), Ordering::Less);
    }
}
