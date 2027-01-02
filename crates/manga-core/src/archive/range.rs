//! HTTP Range 要求の解決および範囲読み出し結果型

/// HTTP Range 要求の指定（`bytes=start-end` / `bytes=start-` / `bytes=-suffix`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRangeSpec {
    /// 先頭オフセット指定（終了省略時は末尾まで）
    FromTo {
        /// 開始バイト位置（0始まり）
        start: u64,
        /// 終了バイト位置（両端含む・省略時は末尾まで）
        end: Option<u64>,
    },
    /// 末尾からのバイト数指定（`bytes=-suffix`）
    Suffix(u64),
}

/// バイト範囲指定を `[start, end]`（両端含む）へ解決する（範囲外なら `None`）
pub fn resolve_byte_range(spec: ByteRangeSpec, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    match spec {
        ByteRangeSpec::Suffix(suffix) => {
            if suffix == 0 {
                return None;
            }
            let start = total_len.saturating_sub(suffix);
            Some((start, total_len - 1))
        }
        ByteRangeSpec::FromTo { start, end } => {
            if start >= total_len {
                return None;
            }
            let resolved_end = match end {
                Some(e) => e.min(total_len - 1),
                None => total_len - 1,
            };
            if start > resolved_end {
                None
            } else {
                Some((start, resolved_end))
            }
        }
    }
}

/// 範囲読み出し結果（200 全量・206 部分・416 範囲外を統一表現）
#[derive(Debug, Clone)]
pub struct MediaRangeResult {
    /// 読み出したバイト列（範囲外時は空）
    pub data: Vec<u8>,
    /// リソース全体のバイト長
    pub total_len: u64,
    /// 206 Partial Content 時の実範囲 `(start, end)`（両端含む）。200 OK 時は `None`
    pub range: Option<(u64, u64)>,
    /// 要求範囲が不正・範囲外（416 Range Not Satisfiable）かどうか
    pub unsatisfiable: bool,
}

impl MediaRangeResult {
    /// 全量レスポンス（200 OK）を構築
    pub fn full(data: Vec<u8>) -> Self {
        let total_len = data.len() as u64;
        Self {
            data,
            total_len,
            range: None,
            unsatisfiable: false,
        }
    }

    /// 部分レスポンス（206 Partial Content）を構築
    pub fn partial(data: Vec<u8>, total_len: u64, start: u64, end: u64) -> Self {
        Self {
            data,
            total_len,
            range: Some((start, end)),
            unsatisfiable: false,
        }
    }

    /// 範囲外レスポンス（416 Range Not Satisfiable）を構築
    pub fn unsatisfiable(total_len: u64) -> Self {
        Self {
            data: Vec::new(),
            total_len,
            range: None,
            unsatisfiable: true,
        }
    }

    /// スライスから任意の Range 指定を適用して構築
    pub fn from_slice_range(slice: &[u8], range: Option<ByteRangeSpec>) -> Self {
        let total_len = slice.len() as u64;
        match range {
            Some(spec) => match resolve_byte_range(spec, total_len) {
                Some((start, end)) => Self::partial(
                    slice[start as usize..=end as usize].to_vec(),
                    total_len,
                    start,
                    end,
                ),
                None => Self::unsatisfiable(total_len),
            },
            None => Self::full(slice.to_vec()),
        }
    }

    /// 全量バイト列から任意の Range 指定を適用して構築
    pub fn from_full_bytes(bytes: Vec<u8>, range: Option<ByteRangeSpec>) -> Self {
        if let Some(spec) = range {
            let total_len = bytes.len() as u64;
            return match resolve_byte_range(spec, total_len) {
                Some((start, end)) => Self::partial(
                    bytes[start as usize..=end as usize].to_vec(),
                    total_len,
                    start,
                    end,
                ),
                None => Self::unsatisfiable(total_len),
            };
        }
        Self::full(bytes)
    }
}

/// 動画プレビュー（`video-preview`）の範囲読み出し結果
#[derive(Debug, Clone)]
pub struct VideoPreviewRangeResult {
    /// 範囲読み出しデータ
    pub range_result: MediaRangeResult,
    /// 先頭マジックバイトが WebM (EBML) かどうか
    pub is_webm: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_byte_range_covers_edge_boundaries() {
        assert_eq!(
            resolve_byte_range(ByteRangeSpec::FromTo { start: 0, end: None }, 0),
            None
        );
        assert_eq!(resolve_byte_range(ByteRangeSpec::Suffix(0), 10), None);
        assert_eq!(
            resolve_byte_range(ByteRangeSpec::Suffix(50), 10),
            Some((0, 9))
        );
        assert_eq!(
            resolve_byte_range(ByteRangeSpec::FromTo { start: 10, end: None }, 10),
            None
        );
        assert_eq!(
            resolve_byte_range(ByteRangeSpec::FromTo { start: 6, end: Some(3) }, 10),
            None
        );
        assert_eq!(
            resolve_byte_range(ByteRangeSpec::FromTo { start: 7, end: Some(99) }, 10),
            Some((7, 9))
        );
    }

    #[test]
    fn media_range_result_handles_full_partial_and_unsatisfiable() {
        let data = b"0123456789";
        let full = MediaRangeResult::from_slice_range(data, None);
        assert!(!full.unsatisfiable);
        assert_eq!(full.range, None);
        assert_eq!(full.data, data);

        let partial = MediaRangeResult::from_slice_range(
            data,
            Some(ByteRangeSpec::FromTo {
                start: 2,
                end: Some(4),
            }),
        );
        assert!(!partial.unsatisfiable);
        assert_eq!(partial.range, Some((2, 4)));
        assert_eq!(partial.data, b"234");

        let bad = MediaRangeResult::from_full_bytes(data.to_vec(), Some(ByteRangeSpec::Suffix(0)));
        assert!(bad.unsatisfiable);
        assert!(bad.data.is_empty());
        assert_eq!(bad.total_len, 10);
    }
}
