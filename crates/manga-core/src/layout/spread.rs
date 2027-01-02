//! 見開きページ構成計算（[`LayoutEngine`]・[`PageSpread`]）とシークバー・細幅右ページ補助

use serde::{Deserialize, Serialize};

use super::FrontMatterSpec;

/// 表示モード
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    /// 見開き表示（横長画像は自動で1枚全幅表示）
    #[default]
    Spread,
    /// 単ページ表示（すべての画像を1枚ずつ表示）
    Single,
}

/// ページの配置状態
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PageSpread {
    /// 単独表示（表紙、横長画像、あるいはSingleモード）
    Single {
        /// 表示対象のページインデックス（0始まり）
        page_index: usize,
    },
    /// 日本の漫画（右開き見開き）
    /// 右側に前ページ（若い番号）、左側に次ページ
    Spread {
        /// 右側に配置されるページインデックス（0始まり）
        #[serde(skip_serializing_if = "Option::is_none")]
        right_page: Option<usize>,
        /// 左側に配置されるページインデックス（0始まり）
        #[serde(skip_serializing_if = "Option::is_none")]
        left_page: Option<usize>,
    },
}

impl PageSpread {
    /// このスプレッドに含まれる全ページインデックスを返す
    pub fn page_indices(&self) -> Vec<usize> {
        match self {
            PageSpread::Single { page_index } => vec![*page_index],
            PageSpread::Spread { right_page, left_page } => {
                let mut pages = Vec::new();
                if let Some(right) = right_page {
                    pages.push(*right);
                }
                if let Some(left) = left_page {
                    pages.push(*left);
                }
                pages
            }
        }
    }

    /// 指定されたページインデックスがこのスプレッドに含まれているか
    pub fn contains_page(&self, page: usize) -> bool {
        match self {
            PageSpread::Single { page_index } => *page_index == page,
            PageSpread::Spread { right_page, left_page } => {
                *right_page == Some(page) || *left_page == Some(page)
            }
        }
    }
}

/// 画像の寸法とアスペクト比情報
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageDimension {
    /// 画像の幅（ピクセル）
    pub width: u32,
    /// 画像の高さ（ピクセル）
    pub height: u32,
}

impl ImageDimension {
    /// 指定された幅と高さから [`ImageDimension`] を生成する
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// 横長画像（アスペクト比 > 1.15）かどうかを判定
    /// 2ページぶち抜きの見開きスキャン画像などを検出する
    pub fn is_landscape(&self) -> bool {
        if self.height == 0 {
            return false;
        }
        (self.width as f64 / self.height as f64) > 1.15
    }
}

/// [`LayoutEngine::calculate_spreads_full`] の追加オプション
#[derive(Debug, Clone, Copy, Default)]
pub struct SpreadLayoutOptions<'a> {
    /// 見開き基準ページ（手動アンカー指定）
    pub anchor_page: Option<usize>,
    /// 冒頭ページ構成仕様
    pub front_matter: Option<FrontMatterSpec>,
    /// 単独表示を強制する動画ページ番号一覧
    pub video_pages: &'a [usize],
}

/// レイアウト計算エンジン（1ページ目＝表紙の単独表示は固定）
#[derive(Debug, Clone)]
pub struct LayoutEngine {
    /// 2ページ目が本文の場合に左側単独で開始するか（袖・見返し自動判別 / 見開き左右ズレ自動防止）
    pub auto_left_second_page: bool,
}

impl Default for LayoutEngine {
    fn default() -> Self {
        Self {
            auto_left_second_page: true,
        }
    }
}

impl LayoutEngine {
    /// デフォルト設定（`auto_left_second_page: true`）で [`LayoutEngine`] を生成する
    pub fn new() -> Self {
        Self {
            auto_left_second_page: true,
        }
    }

    /// 2ページ目単独開始の自動調整オプションを指定して [`LayoutEngine`] を生成する
    pub fn with_options(auto_left_second_page: bool) -> Self {
        Self {
            auto_left_second_page,
        }
    }

    /// ページ一覧と画像寸法から、スプレッド（画面単位）のシーケンスを生成する
    ///
    /// # Examples
    ///
    /// ```
    /// use manga_core::{ImageDimension, LayoutEngine, PageSpread, ViewMode};
    ///
    /// let engine = LayoutEngine::new();
    /// let dims = vec![
    ///     Some(ImageDimension::new(800, 1200)),
    ///     Some(ImageDimension::new(800, 1200)),
    ///     Some(ImageDimension::new(800, 1200)),
    /// ];
    /// let spreads = engine.calculate_spreads(3, &dims, ViewMode::Spread, true);
    /// assert_eq!(spreads.len(), 2);
    /// assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
    /// assert_eq!(spreads[1], PageSpread::Spread { right_page: Some(1), left_page: Some(2) });
    /// ```
    pub fn calculate_spreads(
        &self,
        total_pages: usize,
        dimensions: &[Option<ImageDimension>],
        mode: ViewMode,
        is_window_landscape: bool,
    ) -> Vec<PageSpread> {
        self.calculate_spreads_full(
            total_pages,
            dimensions,
            mode,
            is_window_landscape,
            SpreadLayoutOptions::default(),
        )
    }

    /// 指定された基準ページ（anchor_page）が見開きの開始（右ページ）となるよう前後のスプレッドを生成する。
    pub fn calculate_spreads_with_anchor(
        &self,
        total_pages: usize,
        dimensions: &[Option<ImageDimension>],
        mode: ViewMode,
        is_window_landscape: bool,
        anchor_page: Option<usize>,
    ) -> Vec<PageSpread> {
        self.calculate_spreads_full(
            total_pages,
            dimensions,
            mode,
            is_window_landscape,
            SpreadLayoutOptions {
                anchor_page,
                ..SpreadLayoutOptions::default()
            },
        )
    }

    /// 基準ページ、冒頭ページ構成仕様（FrontMatterSpec）、およびWebM動画ページを考慮してスプレッドを生成する
    pub fn calculate_spreads_full(
        &self,
        total_pages: usize,
        dimensions: &[Option<ImageDimension>],
        mode: ViewMode,
        _is_window_landscape: bool,
        options: SpreadLayoutOptions<'_>,
    ) -> Vec<PageSpread> {
        let SpreadLayoutOptions {
            anchor_page,
            front_matter,
            video_pages,
        } = options;
        if total_pages == 0 {
            return Vec::new();
        }

        // 実際の表示が見開きかどうかを決定
        let use_spread = match mode {
            ViewMode::Single => false,
            ViewMode::Spread => true,
        };

        if !use_spread {
            // 単ページモード: すべて1枚ずつ
            return (0..total_pages)
                .map(|page_index| PageSpread::Single { page_index })
                .collect();
        }

        // 横長画像、またはWebM動画ページは常に単独全幅表示（中央）
        let is_force_single = |idx: usize| -> bool {
            video_pages.contains(&idx)
                || dimensions
                    .get(idx)
                    .copied()
                    .flatten()
                    .map(|d| d.is_landscape())
                    .unwrap_or(false)
        };

        // 冒頭レイアウト（FrontMatterSpec）の適用条件:
        // - anchor_page が未指定（手動アンカーが優先）
        // - 総ページ数が2以上
        // - front_matter が解決済み（自動検出またはユーザー手動保存設定: MV-072）
        if anchor_page.is_none() && total_pages >= 2 {
            if let Some(spec) = front_matter {
                let mut spreads = Vec::new();
                let body_start = spec.body_start.min(total_pages - 1).max(1);

                // 0ページ目: 表紙単独
                spreads.push(PageSpread::Single { page_index: 0 });

                if body_start >= 2 {
                    // 1 .. body_start - 2 は単頁として消化（横長帯など）
                    for idx in 1..(body_start - 1) {
                        spreads.push(PageSpread::Single { page_index: idx });
                    }

                    let prev = body_start - 1;
                    if spec.pair_prev_with_body
                        && !is_force_single(prev)
                        && !is_force_single(body_start)
                    {
                        spreads.push(PageSpread::Spread {
                            right_page: Some(prev),
                            left_page: Some(body_start),
                        });
                    } else {
                        spreads.push(PageSpread::Single { page_index: prev });
                        if is_force_single(body_start) || body_start == total_pages - 1 {
                            spreads.push(PageSpread::Single { page_index: body_start });
                        } else {
                            spreads.push(PageSpread::Spread {
                                right_page: None,
                                left_page: Some(body_start),
                            });
                        }
                    }
                } else {
                    // body_start == 1: 2ページ目が本文1（最終ページの場合は中央単独表示）
                    if is_force_single(1) || body_start == total_pages - 1 {
                        spreads.push(PageSpread::Single { page_index: 1 });
                    } else {
                        spreads.push(PageSpread::Spread {
                            right_page: None,
                            left_page: Some(1),
                        });
                    }
                }

                // body_start + 1 以降を通常ペアリング
                let mut idx = body_start + 1;
                while idx < total_pages {
                    if is_force_single(idx) {
                        spreads.push(PageSpread::Single { page_index: idx });
                        idx += 1;
                    } else if idx + 1 < total_pages {
                        if is_force_single(idx + 1) {
                            spreads.push(PageSpread::Single { page_index: idx });
                            idx += 1;
                        } else {
                            spreads.push(PageSpread::Spread {
                                right_page: Some(idx),
                                left_page: Some(idx + 1),
                            });
                            idx += 2;
                        }
                    } else {
                        spreads.push(PageSpread::Single { page_index: idx });
                        idx += 1;
                    }
                }
                return spreads;
            }
        }

        // anchor_page が指定されている場合はそのページを境界とし、
        // 未指定の場合は表紙（0ページ目）単独表示のため 1 を前方ペアリング開始位置とする
        let anchor = match anchor_page {
            Some(a) => a.min(total_pages - 1),
            None => 1.min(total_pages),
        };

        let mut spreads = Vec::new();

        // 1. anchor より前のページ (0 .. anchor) を anchor から逆方向にペアリング
        if anchor > 0 {
            let mut backward_spreads = Vec::new();
            let mut r = anchor;
            while r > 0 {
                let curr = r - 1;
                if is_force_single(curr) {
                    backward_spreads.push(PageSpread::Single { page_index: curr });
                    r -= 1;
                } else if curr >= 1 {
                    let prev = curr - 1;
                    if is_force_single(prev) {
                        backward_spreads.push(PageSpread::Single { page_index: curr });
                        r -= 1;
                    } else {
                        backward_spreads.push(PageSpread::Spread {
                            right_page: Some(prev),
                            left_page: Some(curr),
                        });
                        r -= 2;
                    }
                } else {
                    // 先頭ページ (0) が1枚余った場合は単独表示
                    backward_spreads.push(PageSpread::Single { page_index: 0 });
                    r -= 1;
                }
            }
            backward_spreads.reverse();
            spreads.extend(backward_spreads);
        }

        // 2. anchor 以降のページ (anchor .. total_pages) を順方向にペアリング
        let mut idx = anchor;
        while idx < total_pages {
            if is_force_single(idx) {
                // 横長画像またはWebM動画は1枚で全幅単独表示
                spreads.push(PageSpread::Single { page_index: idx });
                idx += 1;
            } else if idx + 1 < total_pages {
                if is_force_single(idx + 1) {
                    // 次のページが単独必須の場合は、現在のページを単独で表示し、次ページに備える
                    spreads.push(PageSpread::Single { page_index: idx });
                    idx += 1;
                } else {
                    // 2ページ通常ペアリング（右開き: right = idx, left = idx + 1）
                    spreads.push(PageSpread::Spread {
                        right_page: Some(idx),
                        left_page: Some(idx + 1),
                    });
                    idx += 2;
                }
            } else {
                // 最後の余った1ページ（裏表紙）は中央単独表示
                spreads.push(PageSpread::Single { page_index: idx });
                idx += 1;
            }
        }

        spreads
    }

    /// 指定されたページ番号が属するスプレッドのインデックスを探す
    pub fn find_spread_index(spreads: &[PageSpread], page_index: usize) -> Option<usize> {
        spreads.iter().position(|s| s.contains_page(page_index))
    }
}

/// 見開き右ページが左ページに比べて極端に細い場合に右寄せ白地埋めを行う比率しきい値
pub const NARROW_RIGHT_PAGE_RATIO_THRESHOLD: f32 = 0.85;

/// 見開き構成時の表示先頭ページからシークバー上の到達ページ番号（`0..total_pages`）を返す
pub fn get_scrubber_page_index(spread: &PageSpread) -> usize {
    match spread {
        PageSpread::Single { page_index } => *page_index,
        PageSpread::Spread {
            right_page,
            left_page,
        } => {
            if *right_page == Some(0) || *left_page == Some(0) {
                return 0;
            }
            match (*right_page, *left_page) {
                (Some(r), Some(l)) => r.max(l),
                (Some(r), None) => r,
                (None, Some(l)) => l,
                (None, None) => 0,
            }
        }
    }
}

/// シークバーで指定されたページ番号に対応するスプレッド配列内のインデックスを解決する
pub fn resolve_target_spread_from_scrubber(target_page: usize, spreads: &[PageSpread]) -> usize {
    if spreads.is_empty() {
        return 0;
    }
    if let Some(idx) = LayoutEngine::find_spread_index(spreads, target_page) {
        return idx;
    }
    spreads.len() - 1
}

/// 右ページが左ページ幅の 85% 以下の細幅である場合、左ページ基準の縦横比（`width / height`）を返す
pub fn compute_narrow_right_page_ratio(
    right: ImageDimension,
    left: ImageDimension,
) -> Option<f32> {
    if right.width == 0 || right.height == 0 || left.width == 0 || left.height == 0 {
        return None;
    }
    let left_aspect = left.width as f32 / left.height as f32;
    let right_aspect = right.width as f32 / right.height as f32;
    if right_aspect <= left_aspect * NARROW_RIGHT_PAGE_RATIO_THRESHOLD {
        Some(left_aspect)
    } else {
        None
    }
}
