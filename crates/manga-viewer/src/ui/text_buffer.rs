//! UTF-8 バイト位置と UTF-16 コード単位位置の相互変換・文字境界操作（GPUI 非依存）。

use std::ops::Range;

/// `offset` を `text` 内の有効な UTF-8 文字境界へ切り下げる。
pub(super) fn clamp_to_char_boundary(text: &str, offset: usize) -> usize {
    let mut idx = offset.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// 範囲の両端を文字境界へ丸め、常に `start <= end` の昇順範囲に正規化する。
pub(super) fn sanitize_range(text: &str, range: Range<usize>) -> Range<usize> {
    let a = clamp_to_char_boundary(text, range.start);
    let b = clamp_to_char_boundary(text, range.end);
    if a <= b {
        a..b
    } else {
        b..a
    }
}

/// UTF-8 バイト位置を UTF-16 コード単位オフセットへ変換する。
pub(super) fn offset_to_utf16(text: &str, offset: usize) -> usize {
    let idx = clamp_to_char_boundary(text, offset);
    text[..idx].encode_utf16().count()
}

/// UTF-16 コード単位オフセットを UTF-8 バイト位置へ変換する（末尾超過時は `text.len()`）。
pub(super) fn offset_from_utf16(text: &str, utf16_offset: usize) -> usize {
    let mut utf16_count = 0;
    for (byte_idx, ch) in text.char_indices() {
        if utf16_count >= utf16_offset {
            return byte_idx;
        }
        utf16_count += ch.len_utf16();
    }
    text.len()
}

/// UTF-8 バイト範囲を UTF-16 コード単位範囲へ変換する。
pub(super) fn range_to_utf16(text: &str, range: &Range<usize>) -> Range<usize> {
    offset_to_utf16(text, range.start)..offset_to_utf16(text, range.end)
}

/// UTF-16 コード単位範囲を UTF-8 バイト範囲へ変換する。
pub(super) fn range_from_utf16(text: &str, range_utf16: &Range<usize>) -> Range<usize> {
    offset_from_utf16(text, range_utf16.start)..offset_from_utf16(text, range_utf16.end)
}

/// 1 つ前の UTF-8 文字境界を返す（先頭では `0`）。
pub(super) fn prev_char_boundary(text: &str, offset: usize) -> usize {
    let clamped = clamp_to_char_boundary(text, offset);
    if clamped == 0 {
        return 0;
    }
    text[..clamped]
        .char_indices()
        .next_back()
        .map(|(idx, _)| idx)
        .unwrap_or(0)
}

/// 1 つ次の UTF-8 文字境界を返す（末尾では `text.len()`）。
pub(super) fn next_char_boundary(text: &str, offset: usize) -> usize {
    let clamped = clamp_to_char_boundary(text, offset);
    if clamped >= text.len() {
        return text.len();
    }
    let mut iter = text[clamped..].char_indices();
    iter.next();
    iter.next()
        .map(|(rel, _)| clamped + rel)
        .unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_and_sanitizes_multibyte_and_reversed_ranges() {
        // "あ"(0..3), "📚"(3..7), "a"(7..8)
        let s = "あ📚a";
        assert_eq!(clamp_to_char_boundary(s, 0), 0);
        assert_eq!(clamp_to_char_boundary(s, 2), 0);
        assert_eq!(clamp_to_char_boundary(s, 5), 3);
        assert_eq!(clamp_to_char_boundary(s, 99), 8);
        assert_eq!(sanitize_range(s, Range { start: 7, end: 2 }), 0..7);
    }

    #[test]
    fn converts_utf8_and_utf16_with_surrogate_pairs() {
        // "あ"(UTF-16: 1), "📚"(UTF-16: 2), "a"(UTF-16: 1)
        let s = "あ📚a";
        assert_eq!(offset_to_utf16(s, 0), 0);
        assert_eq!(offset_to_utf16(s, 3), 1);
        assert_eq!(offset_to_utf16(s, 7), 3);
        assert_eq!(offset_to_utf16(s, 8), 4);
        assert_eq!(offset_from_utf16(s, 0), 0);
        assert_eq!(offset_from_utf16(s, 1), 3);
        assert_eq!(offset_from_utf16(s, 3), 7);
        assert_eq!(offset_from_utf16(s, 4), 8);
        assert_eq!(offset_from_utf16(s, 99), 8);
        assert_eq!(range_to_utf16(s, &(3..8)), 1..4);
        assert_eq!(range_from_utf16(s, &(1..4)), 3..8);
    }

    #[test]
    fn moves_prev_and_next_char_boundaries_safely() {
        let s = "あ📚a";
        assert_eq!(prev_char_boundary(s, 0), 0);
        assert_eq!(prev_char_boundary(s, 8), 7);
        assert_eq!(prev_char_boundary(s, 7), 3);
        assert_eq!(prev_char_boundary(s, 5), 0);
        assert_eq!(next_char_boundary(s, 0), 3);
        assert_eq!(next_char_boundary(s, 3), 7);
        assert_eq!(next_char_boundary(s, 7), 8);
        assert_eq!(next_char_boundary(s, 8), 8);
    }
}
