use std::collections::HashMap;

use manga_core::{FrontMatterSpec, ImageDimension, PageSpread, ViewMode};

use super::{PREFETCH_AHEAD, PREFETCH_BEHIND};
use crate::i18n;
use crate::image_util::VisualFrame;
use crate::ui::image_cache::TextureGcQueue;

/// 見開き 2 枚表示時に右ページを細幅とみなす比率しきい値（`layoutUtils.ts` 準拠）
pub const NARROW_RIGHT_PAGE_RATIO_THRESHOLD: f32 = 0.85;

/// 設定フライアウト内の表紙設定オプション
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverMenuOption {
    pub label: &'static str,
    pub page_index: usize,
    pub key_hint: Option<String>,
}

/// ステージ全体 (`stage_w × stage_h`) にアスペクト比維持で収まる描画サイズ `(width, height)` を算出する
pub fn fit_size_in_stage(
    nat_w: f32,
    nat_h: f32,
    stage_w: f32,
    stage_h: f32,
) -> Option<(f32, f32)> {
    if nat_w <= 0.0 || nat_h <= 0.0 || stage_w <= 0.0 || stage_h <= 0.0 {
        return None;
    }
    let scale = (stage_w / nat_w).min(stage_h / nat_h);
    Some(((nat_w * scale).round(), (nat_h * scale).round()))
}

/// 見開き半面 (`stage_w / 2.0 × stage_h`) にアスペクト比維持で収まる描画サイズ `(width, height)` を算出する
pub fn fit_size_in_half_stage(
    nat_w: f32,
    nat_h: f32,
    stage_w: f32,
    stage_h: f32,
) -> Option<(f32, f32)> {
    if nat_w <= 0.0 || nat_h <= 0.0 || stage_w <= 0.0 || stage_h <= 0.0 {
        return None;
    }
    let half_w = stage_w / 2.0;
    let scale = (half_w / nat_w).min(stage_h / nat_h);
    Some(((nat_w * scale).round(), (nat_h * scale).round()))
}

/// 片側単独表示時の白紙ダミーページサイズを算出する（`layoutUtils.ts` `computeDummyBlankSize` 準拠）
pub fn compute_dummy_blank_size(
    spread: &PageSpread,
    nat_w: f32,
    nat_h: f32,
    stage_w: f32,
    stage_h: f32,
    fallback_portrait: Option<ImageDimension>,
) -> Option<(f32, f32)> {
    let PageSpread::Spread {
        right_page,
        left_page,
    } = spread
    else {
        return None;
    };
    let is_left_only = left_page.is_some() && right_page.is_none();
    let is_right_only = right_page.is_some() && left_page.is_none();
    if !is_left_only && !is_right_only {
        return None;
    }

    let (mut eff_w, mut eff_h) = (nat_w, nat_h);
    if eff_w <= 0.0 || eff_h <= 0.0 {
        if let Some(fb) = fallback_portrait {
            if fb.width > 0 && fb.height > 0 {
                let mut fb_w = fb.width as f32;
                let fb_h = fb.height as f32;
                if fb_w > fb_h {
                    fb_w /= 2.0;
                }
                eff_w = fb_w;
                eff_h = fb_h;
            }
        }
    }

    fit_size_in_half_stage(eff_w, eff_h, stage_w, stage_h)
}

/// 見開き 2 枚表示時に、左右ページの高さ（上端・下端）を揃えてステージに収める描画サイズを算出する。
/// 戻り値は `((left_w, common_h), (right_w, common_h))`。
pub fn compute_paired_spread_sizes(
    left_dim: ImageDimension,
    right_dim: ImageDimension,
    stage_w: f32,
    stage_h: f32,
) -> Option<((f32, f32), (f32, f32))> {
    if left_dim.width == 0
        || left_dim.height == 0
        || right_dim.width == 0
        || right_dim.height == 0
        || stage_w <= 0.0
        || stage_h <= 0.0
    {
        return None;
    }
    let a_l = left_dim.width as f32 / left_dim.height as f32;
    let a_r = right_dim.width as f32 / right_dim.height as f32;
    let aspect_sum = a_l + a_r;
    if !aspect_sum.is_finite() || aspect_sum <= 0.0 {
        return None;
    }
    let mut h = stage_h.min(stage_w / aspect_sum).floor().max(1.0);
    let mut lw = (h * a_l).floor().max(1.0);
    let mut rw = (h * a_r).floor().max(1.0);
    while lw + rw > stage_w && h > 1.0 {
        let next_h = (h - 1.0).max(1.0);
        if next_h == h {
            break;
        }
        h = next_h;
        lw = (h * a_l).floor().max(1.0);
        rw = (h * a_r).floor().max(1.0);
    }
    Some(((lw, h), (rw, h)))
}

/// 見開き 2 枚表示時に右ページが左ページ幅の 85% 以下の細幅である場合、
/// 左ページの描画サイズに合わせた白地枠サイズを算出する（`layoutUtils.ts` `computeNarrowRightPageFrame` 準拠）
pub fn compute_narrow_right_page_frame(
    spread: &PageSpread,
    left_dim: Option<ImageDimension>,
    right_dim: Option<ImageDimension>,
    stage_w: f32,
    stage_h: f32,
) -> Option<(f32, f32)> {
    let PageSpread::Spread {
        right_page: Some(_),
        left_page: Some(_),
    } = spread
    else {
        return None;
    };
    let (l, r) = (left_dim?, right_dim?);
    if l.width == 0 || l.height == 0 || r.width == 0 || r.height == 0 {
        return None;
    }
    let left_aspect = l.width as f32 / l.height as f32;
    let right_aspect = r.width as f32 / r.height as f32;
    if right_aspect > left_aspect * NARROW_RIGHT_PAGE_RATIO_THRESHOLD {
        return None;
    }
    fit_size_in_half_stage(l.width as f32, l.height as f32, stage_w, stage_h)
}

/// 現在のスプレッド状態に応じた表紙設定メニュー項目を解決する（`layoutUtils.ts` `resolveCoverMenuOptions` 準拠）
pub fn resolve_cover_menu_options(
    spread: Option<&PageSpread>,
    fallback_page_index: usize,
    cover_key_hint: Option<String>,
) -> Vec<CoverMenuOption> {
    let s = i18n::t();
    let Some(spread) = spread else {
        return vec![CoverMenuOption {
            label: s.reader_set_cover_current,
            page_index: fallback_page_index,
            key_hint: cover_key_hint,
        }];
    };

    match *spread {
        PageSpread::Spread {
            right_page: Some(rp),
            left_page: Some(lp),
        } => vec![
            CoverMenuOption {
                label: s.reader_set_cover_right,
                page_index: rp,
                key_hint: cover_key_hint,
            },
            CoverMenuOption {
                label: s.reader_set_cover_left,
                page_index: lp,
                key_hint: None,
            },
        ],
        PageSpread::Spread {
            right_page: Some(rp),
            left_page: None,
        } => vec![CoverMenuOption {
            label: s.reader_set_cover_current,
            page_index: rp,
            key_hint: cover_key_hint,
        }],
        PageSpread::Spread {
            right_page: None,
            left_page: Some(lp),
        } => vec![CoverMenuOption {
            label: s.reader_set_cover_current,
            page_index: lp,
            key_hint: cover_key_hint,
        }],
        PageSpread::Single { page_index } => vec![CoverMenuOption {
            label: s.reader_set_cover_current,
            page_index,
            key_hint: cover_key_hint,
        }],
        PageSpread::Spread {
            right_page: None,
            left_page: None,
        } => vec![CoverMenuOption {
            label: s.reader_set_cover_current,
            page_index: fallback_page_index,
            key_hint: cover_key_hint,
        }],
    }
}

/// スプレッドの現在ページ表記を生成する（日本の漫画見開きは `左-右` 順：`ReaderView.svelte` L535 準拠）
pub fn format_spread_current_page_text(spread: Option<&PageSpread>) -> String {
    match spread {
        Some(PageSpread::Single { page_index }) => format!("{}", page_index + 1),
        Some(PageSpread::Spread {
            right_page: Some(rp),
            left_page: Some(lp),
        }) => format!("{}-{}", lp + 1, rp + 1),
        Some(PageSpread::Spread {
            left_page: Some(lp),
            right_page: None,
        }) => format!("{}", lp + 1),
        Some(PageSpread::Spread {
            right_page: Some(rp),
            left_page: None,
        }) => format!("{}", rp + 1),
        _ => "1".to_string(),
    }
}

/// RTL シークバー（右端＝先頭 0、左端＝末尾 total-1）のクリック比率から対象ページインデックスを算出する
pub fn rtl_scrubber_target_page(rel_x_0_to_1: f32, total_pages: usize) -> usize {
    if total_pages <= 1 {
        return 0;
    }
    let rtl_progress = (1.0 - rel_x_0_to_1).clamp(0.0, 1.0);
    let max_idx = total_pages - 1;
    ((rtl_progress * max_idx as f32).round() as usize).min(max_idx)
}

/// 「1ページ進む」実行時の次基準ページと `FrontMatterSpec` を算出する（`layoutUtils.ts` `resolveStepNextPageState` 準拠）
pub fn resolve_step_next_page_state(
    current_spread: Option<&PageSpread>,
    total_pages: usize,
    view_mode: ViewMode,
    front_matter: Option<FrontMatterSpec>,
) -> Option<(usize, FrontMatterSpec, bool)> {
    let spread = current_spread?;
    if total_pages == 0 {
        return None;
    }
    let fm = front_matter.unwrap_or(FrontMatterSpec {
        body_start: 2,
        pair_prev_with_body: true,
    });
    let current_first = match *spread {
        PageSpread::Single { page_index } => page_index,
        PageSpread::Spread {
            right_page,
            left_page,
        } => right_page.or(left_page).unwrap_or(0),
    };
    if current_first + 1 >= total_pages {
        return None;
    }

    if view_mode == ViewMode::Single || matches!(spread, PageSpread::Single { .. }) {
        return Some((current_first + 1, fm, false));
    }

    if let PageSpread::Spread {
        right_page: None,
        left_page: Some(lp),
    } = *spread
    {
        if lp == fm.body_start && !fm.pair_prev_with_body {
            let next_fm = FrontMatterSpec {
                body_start: fm.body_start + 1,
                pair_prev_with_body: true,
            };
            return Some((fm.body_start, next_fm, true));
        }
    }

    let next_fm = if fm.pair_prev_with_body {
        FrontMatterSpec {
            body_start: fm.body_start.saturating_sub(1).max(1),
            pair_prev_with_body: false,
        }
    } else {
        FrontMatterSpec {
            body_start: fm.body_start + 1,
            pair_prev_with_body: true,
        }
    };
    let changed = next_fm.body_start != fm.body_start
        || next_fm.pair_prev_with_body != fm.pair_prev_with_body;
    Some((current_first + 1, next_fm, changed))
}

pub(super) fn build_paired_spread_flags(total_pages: usize, spreads: &[PageSpread]) -> Vec<bool> {
    let mut flags = vec![false; total_pages];
    for spread in spreads {
        if let PageSpread::Spread {
            right_page,
            left_page,
        } = spread
        {
            if let Some(rp) = right_page {
                if let Some(slot) = flags.get_mut(*rp) {
                    *slot = true;
                }
            }
            if let Some(lp) = left_page {
                if let Some(slot) = flags.get_mut(*lp) {
                    *slot = true;
                }
            }
        }
    }
    flags
}

pub(super) fn compute_target_box_for_page(
    stage_box: (u32, u32),
    view_mode: ViewMode,
    in_paired_spread: bool,
    page_dim: Option<ImageDimension>,
) -> Option<(u32, u32)> {
    let (w, h) = stage_box;
    if w == 0 || h == 0 {
        return None;
    }
    if view_mode == ViewMode::Spread && in_paired_spread {
        if let Some(dim) = page_dim {
            if dim.width > 0 && dim.height > 0 && dim.width <= dim.height {
                return Some((w.div_ceil(2), h));
            }
        }
    }
    Some((w, h))
}

/// 元の画像寸法とターゲット物理ボックスから、期待されるキャッシュ済み描画寸法を返す。
pub(super) fn expected_fitted_dimensions(
    orig: ImageDimension,
    target_box: Option<(u32, u32)>,
) -> (u32, u32) {
    if let Some((max_w, max_h)) = target_box {
        if let Some((dst_w, dst_h)) =
            crate::image_util::compute_downscale_target(orig.width, orig.height, max_w, max_h)
        {
            return (dst_w, dst_h);
        }
    }
    (orig.width, orig.height)
}

/// キャッシュ済みフレームが現在の `desired_box` に対して再デコード不要か判定する。
pub(super) fn is_cached_frame_fresh_for_box(
    cached: &VisualFrame,
    cached_box: Option<(u32, u32)>,
    orig_dim: Option<ImageDimension>,
    desired_box: Option<(u32, u32)>,
) -> bool {
    if !cached.is_valid_for_current_device() {
        return false;
    }
    if cached.is_gpu() || cached_box == desired_box {
        return true;
    }
    if let (Some(orig), Some(actual)) = (orig_dim, cached.dimensions()) {
        if orig.width > 0 && orig.height > 0 {
            let expected = expected_fitted_dimensions(orig, desired_box);
            // 縮小方向でも GPUI 側でのバイリニア縮小によるモアレを防ぐため、
            // 期待寸法と一致する場合のみキャッシュを再利用する
            return actual == expected;
        }
    }
    false
}

/// ページキャッシュ退避時の優先順位キー（小さいほど優先保持）。
/// `loader.rs` の先読み順序と一致させることで、先読み完了直後のページが範囲外の古い履歴より先に追い出されるのを防ぐ。
/// 0: 現在表示中ページ（保護）
/// 1: 前方先読み範囲（`max_p + 1 ..= max_p + PREFETCH_AHEAD`）
/// 2: 後方保持範囲（`min_p - PREFETCH_BEHIND .. min_p`）
/// 3: 上記以外の過去/遠方履歴
fn cache_retention_key(p: usize, protected: &[usize], min_p: usize, max_p: usize) -> (u8, usize) {
    if protected.contains(&p) {
        (0, 0)
    } else if p > max_p && p - max_p <= PREFETCH_AHEAD {
        (1, p - max_p)
    } else if p < min_p && min_p - p <= PREFETCH_BEHIND {
        (2, min_p - p)
    } else {
        (3, p.abs_diff(min_p).min(p.abs_diff(max_p)))
    }
}

pub(super) fn retain_page_cache_by_distance(
    cache: &mut HashMap<usize, VisualFrame>,
    gc: &TextureGcQueue,
    max_keep: usize,
    max_bytes: u64,
    anchor: usize,
    protected: &[usize],
) {
    let min_p = protected.iter().copied().min().unwrap_or(anchor);
    let max_p = protected.iter().copied().max().unwrap_or(anchor);
    let mut keys: Vec<usize> = cache.keys().copied().collect();
    keys.sort_by_key(|&p| cache_retention_key(p, protected, min_p, max_p));

    let mut kept_count = 0usize;
    let mut kept_bytes = 0u64;
    let mut evict = Vec::new();
    for k in keys {
        let is_protected = protected.contains(&k);
        let bytes = cache.get(&k).map_or(0, VisualFrame::estimated_bytes);
        if is_protected || (kept_count < max_keep && kept_bytes.saturating_add(bytes) <= max_bytes)
        {
            kept_count += 1;
            kept_bytes = kept_bytes.saturating_add(bytes);
        } else {
            evict.push(k);
        }
    }
    for k in evict {
        if let Some(frame) = cache.remove(&k) {
            frame.retire(gc);
        }
    }
}
