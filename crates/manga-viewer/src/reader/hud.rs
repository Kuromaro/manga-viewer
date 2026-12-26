use gpui::prelude::FluentBuilder;
use gpui::*;
use manga_core::{FrontMatterSpec, ImageDimension, PageSpread, ViewMode};

use crate::i18n;
use crate::ui::components::{kbd_hint, tooltip_view};
use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;
use crate::ui::titlebar::{
    render_fullscreen_close_control, render_window_controls, CONTROL_BTN_HEIGHT,
};

const TOP_BAR_PAD_LEFT_PX: f32 = 14.0;
const TOP_BAR_GAP_PX: f32 = 8.0;
const TOP_BAR_BTN_HEIGHT_PX: f32 = 32.0;

/// 見開き 2 枚表示時に右ページを細幅とみなす比率しきい値（`layoutUtils.ts` 準拠）
pub const NARROW_RIGHT_PAGE_RATIO_THRESHOLD: f32 = 0.85;

/// 下部アイランド HUD のボタン識別子（上向きツールチップ管理用）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudButtonId {
    StepNext,
    Settings,
}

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

/// 上部ガラス調バーの表示パラメータ
pub struct TopBarProps {
    pub book_title: SharedString,
    pub back_key_hint: Option<String>,
    pub fullscreen_key: Option<String>,
    pub is_fullscreen: bool,
    pub is_maximized: bool,
    pub close_own_window: std::sync::Arc<dyn Fn() + Send + Sync>,
}

/// 上部ガラス調バー（左: 本棚へ戻る、中央: 書籍タイトル、右: 全画面切替・ウィンドウ制御）を描画する。
///
/// 高さ・余白・ボタンスタイルを本棚画面ヘッダー（`shelf/header.rs`）と統一している。
pub fn render_top_bar(
    props: TopBarProps,
    theme: ThemeTokens,
    on_back: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_fullscreen: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let TopBarProps {
        book_title,
        back_key_hint,
        fullscreen_key,
        is_fullscreen,
        is_maximized,
        close_own_window,
    } = props;

    let fs_icon = if is_fullscreen {
        IconName::Minimize
    } else {
        IconName::Maximize
    };
    let s = i18n::t();
    let fs_label = if is_fullscreen {
        s.reader_exit_fullscreen
    } else {
        s.reader_enter_fullscreen
    };
    let back_tooltip: SharedString = match back_key_hint {
        Some(k) => i18n::fmt_back_to_shelf_with_key(&k).into(),
        None => s.reader_back_to_shelf.into(),
    };

    let fs_tooltip: SharedString = match fullscreen_key {
        Some(k) => format!("{} ({})", fs_label, k).into(),
        None => fs_label.into(),
    };

    div()
        .id("reader-top-bar")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(CONTROL_BTN_HEIGHT))
        .pl(px(TOP_BAR_PAD_LEFT_PX))
        .bg(theme.glass_bg)
        .border_b_1()
        .border_color(theme.border)
        .shadow_lg()
        .flex()
        .items_center()
        .gap(px(TOP_BAR_GAP_PX))
        // 左: 戻るボタン
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .child(
                    div()
                        .id("hud-back-btn")
                        .debug_selector(|| "hud-back-btn".to_string())
                        .w(px(TOP_BAR_BTN_HEIGHT_PX))
                        .h(px(TOP_BAR_BTN_HEIGHT_PX))
                        .flex_shrink_0()
                        .rounded(px(6.))
                        .bg(theme.bg_tertiary)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(theme.surface_hover).border_color(theme.border_hover)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .tooltip(move |_, cx| tooltip_view(back_tooltip.clone(), theme, cx))
                        .on_click(move |_, w, cx| on_back(w, cx))
                        .child(icon(IconName::ChevronLeft, px(15.), theme.text)),
                ),
        )
        // 中央: 書籍タイトル（通常ウィンドウ時はドラッグ可能領域を兼ねる）
        .child(
            div()
                .id("reader-titlebar-drag-center")
                .flex_1()
                .min_w_0()
                .h(px(CONTROL_BTN_HEIGHT))
                .px(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .when(!is_fullscreen, |el| {
                    el.window_control_area(WindowControlArea::Drag)
                })
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(book_title),
                ),
        )
        // 右: 全画面切替ボタン │ ウィンドウコントロール
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(TOP_BAR_GAP_PX))
                .child(
                    div()
                        .id("hud-btn-fullscreen")
                        .w(px(TOP_BAR_BTN_HEIGHT_PX))
                        .h(px(TOP_BAR_BTN_HEIGHT_PX))
                        .flex_shrink_0()
                        .rounded(px(6.))
                        .bg(theme.bg_tertiary)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(theme.surface_hover).border_color(theme.border_hover)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .tooltip(move |_, cx| tooltip_view(fs_tooltip.clone(), theme, cx))
                        .on_click(move |_, w, cx| on_toggle_fullscreen(w, cx))
                        .child(icon(fs_icon, px(15.), theme.text)),
                )
                .child(div().w(px(1.)).h(px(18.)).flex_shrink_0().bg(theme.border))
                .child(if is_fullscreen {
                    render_fullscreen_close_control(theme, move |_, _| {
                        (close_own_window)();
                    })
                } else {
                    render_window_controls(is_maximized, theme)
                }),
        )
        .into_any_element()
}

/// 下部アイランド型フローティングピル HUD のアクション
pub enum HudAction {
    StepNextPage,
    ToggleSettingsMenu,
    CycleViewMode,
    SetCoverPage(usize),
    HoverButton(Option<HudButtonId>),
    HoverScrubber(bool),
    ScrubStart(Pixels),
    UpdateScrubberBounds(Bounds<Pixels>),
}

/// 下部アイランド型フローティングピル HUD の表示パラメータ
pub struct BottomHudProps {
    pub current_page_text: String,
    pub total_pages: usize,
    pub is_ugoira: bool,
    pub ugoira_status_text: Option<String>,
    pub progress_ratio: f32,
    pub view_mode: ViewMode,
    pub is_settings_open: bool,
    pub hovered_btn: Option<HudButtonId>,
    pub scrubber_hovered: bool,
    pub step_next_key: Option<String>,
    pub view_mode_key: Option<String>,
    pub cover_options: Vec<CoverMenuOption>,
}

/// 下部アイランド型フローティングピル HUD（`ReaderView.svelte` 準拠）を描画する
pub fn render_bottom_island_hud(
    props: BottomHudProps,
    viewport_w: Pixels,
    theme: ThemeTokens,
    on_action: impl Fn(HudAction, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let island_w = px((f32::from(viewport_w) * 0.92).clamp(340.0, 760.0));
    let total_digits = props.total_pages.max(1).to_string().len().max(2);
    let cur_min_w = px((total_digits * 2 + 1) as f32 * 7.5);
    let tot_min_w = px(total_digits as f32 * 7.5);

    let cb_scrub_start = on_action.clone();
    let cb_scrub_bounds = on_action.clone();
    let cb_scrub_hover = on_action.clone();
    let cb_step = on_action.clone();
    let cb_step_hover = on_action.clone();
    let cb_settings = on_action.clone();
    let cb_settings_hover = on_action.clone();
    let cb_mode = on_action.clone();

    let track_h_px = if props.scrubber_hovered { 8.0 } else { 6.0 };
    let progress_ratio = props.progress_ratio.clamp(0.0, 1.0);
    let mode_short = match props.view_mode {
        ViewMode::Spread => i18n::t().shelf_view_spread_short,
        ViewMode::Single => i18n::t().shelf_view_single_short,
    };

    div()
        .id("floating-hud-wrapper")
        .absolute()
        .bottom(px(24.))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .id("floating-hud-island")
                .relative()
                .w(island_w)
                .px(px(14.))
                .py(px(6.))
                .rounded_full()
                .bg(theme.glass_bg)
                .border_1()
                .border_color(theme.glass_border)
                .shadow(vec![BoxShadow {
                    color: hsla(0., 0., 0., 0.42),
                    offset: point(px(0.), px(12.)),
                    blur_radius: px(28.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .flex()
                .items_center()
                .gap(px(12.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                // 1. ページ番号ピルバッジ
                .child(
                    div()
                        .px(px(12.))
                        .py(px(4.))
                        .rounded_full()
                        .bg(theme.surface_elevated)
                        .border_1()
                        .border_color(theme.border)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(4.))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(
                            div()
                                .min_w(cur_min_w)
                                .flex()
                                .justify_end()
                                .child(props.current_page_text),
                        )
                        .child(div().text_color(theme.text_muted).child("/"))
                        .child(
                            div()
                                .min_w(tot_min_w)
                                .flex()
                                .justify_start()
                                .child(if props.is_ugoira {
                                    format!("{}F", props.total_pages)
                                } else {
                                    props.total_pages.to_string()
                                }),
                        ),
                )
                // 2. RTL シークバー（右端＝先頭、左端＝末尾）
                .child(if props.is_ugoira {
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child(
                            props
                                .ugoira_status_text
                                .unwrap_or_else(|| i18n::t().reader_ugoira_looping.to_string()),
                        )
                        .into_any_element()
                } else {
                    div()
                        .id("reader-rtl-scrubber")
                        .flex_1()
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .on_hover(move |&hovered, w, cx| {
                            cb_scrub_hover(HudAction::HoverScrubber(hovered), w, cx);
                        })
                        .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                            cx.stop_propagation();
                            cb_scrub_start(HudAction::ScrubStart(ev.position.x), w, cx);
                        })
                        .child(
                            canvas(
                                move |bounds, window, cx| {
                                    cb_scrub_bounds(
                                        HudAction::UpdateScrubberBounds(bounds),
                                        window,
                                        cx,
                                    );
                                    bounds
                                },
                                move |bounds, _, window, _| {
                                    let track_h = px(track_h_px);
                                    let track_y =
                                        bounds.top() + (bounds.size.height - track_h) / 2.0;
                                    let radius = track_h / 2.0;

                                    // ベース溝トラック
                                    window.paint_quad(quad(
                                        Bounds::new(
                                            point(bounds.left(), track_y),
                                            size(bounds.size.width, track_h),
                                        ),
                                        Corners::all(radius),
                                        Hsla::from(theme.border_hover).opacity(0.6),
                                        Edges::default(),
                                        hsla(0., 0., 0., 0.),
                                        BorderStyle::Solid,
                                    ));

                                    // RTL 進捗バー（右端から左方向へ伸長）
                                    let fill_w = bounds.size.width * progress_ratio;
                                    let knob_center_x = bounds.right() - fill_w;
                                    if fill_w > px(0.5) {
                                        window.paint_quad(quad(
                                            Bounds::new(
                                                point(knob_center_x, track_y),
                                                size(fill_w, track_h),
                                            ),
                                            Corners::all(radius),
                                            theme.accent,
                                            Edges::default(),
                                            hsla(0., 0., 0., 0.),
                                            BorderStyle::Solid,
                                        ));
                                    }

                                    // 丸型スクラブノブ
                                    let knob_d = if track_h_px > 6.5 { px(16.) } else { px(14.) };
                                    let max_x = (bounds.right() - knob_d).max(bounds.left());
                                    let knob_x = (knob_center_x - knob_d / 2.0)
                                        .clamp(bounds.left(), max_x);
                                    let knob_y =
                                        bounds.top() + (bounds.size.height - knob_d) / 2.0;
                                    window.paint_quad(quad(
                                        Bounds::new(
                                            point(knob_x, knob_y),
                                            size(knob_d, knob_d),
                                        ),
                                        Corners::all(knob_d / 2.0),
                                        theme.accent,
                                        Edges::all(px(2.)),
                                        theme.accent_text,
                                        BorderStyle::Solid,
                                    ));
                                },
                            )
                            .size_full(),
                        )
                        .into_any_element()
                })
                // 3. 丸型アイコンボタングループ
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .flex_shrink_0()
                        // 1ページ進むボタン
                        .when(!props.is_ugoira, |el| {
                            el.child(render_hud_icon_button(
                                HudIconButtonProps {
                                    id: "hud-btn-step".into(),
                                    ic: IconName::File,
                                    active: false,
                                    show_tooltip: props.hovered_btn == Some(HudButtonId::StepNext),
                                    tooltip_label: i18n::t().reader_step_one_page,
                                    tooltip_key: props.step_next_key.clone(),
                                    theme,
                                },
                                move |hovered, w, cx| {
                                    cb_step_hover(
                                        HudAction::HoverButton(if hovered {
                                            Some(HudButtonId::StepNext)
                                        } else {
                                            None
                                        }),
                                        w,
                                        cx,
                                    );
                                },
                                move |w, cx| cb_step(HudAction::StepNextPage, w, cx),
                            ))
                        })
                        // 設定フライアウトボタン
                        .child(render_hud_icon_button(
                            HudIconButtonProps {
                                id: "hud-btn-settings".into(),
                                ic: IconName::Settings,
                                active: props.is_settings_open,
                                show_tooltip: !props.is_settings_open
                                    && props.hovered_btn == Some(HudButtonId::Settings),
                                tooltip_label: i18n::t().shelf_settings,
                                tooltip_key: None,
                                theme,
                            },
                            move |hovered, w, cx| {
                                cb_settings_hover(
                                    HudAction::HoverButton(if hovered {
                                        Some(HudButtonId::Settings)
                                    } else {
                                        None
                                    }),
                                    w,
                                    cx,
                                );
                            },
                            move |w, cx| cb_settings(HudAction::ToggleSettingsMenu, w, cx),
                        )),
                )
                // 4. 設定フライアウトメニュー（アイランド直上に右寄せ展開）
                .when(props.is_settings_open, |el| {
                    el.child(
                        div()
                            .id("reader-settings-flyout")
                            .absolute()
                            .bottom(px(52.))
                            .right(px(8.))
                            .w(px(230.))
                            .p(px(6.))
                            .rounded(px(8.))
                            .bg(theme.surface_elevated)
                            .border_1()
                            .border_color(theme.border)
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .when(!props.is_ugoira, |el| {
                                el.child(
                                    div()
                                        .id("flyout-view-mode")
                                        .px(px(10.))
                                        .py(px(7.))
                                        .rounded(px(6.))
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .on_click(move |_, w, cx| {
                                            cb_mode(HudAction::CycleViewMode, w, cx);
                                        })
                                        .child(icon(
                                            IconName::Sliders,
                                            px(14.),
                                            theme.text_secondary,
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_xs()
                                                .text_color(theme.text)
                                                .child(i18n::t().reader_view_mode_label),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.text_secondary)
                                                .child(mode_short),
                                        )
                                        .when_some(props.view_mode_key.clone(), |el2, k| {
                                            el2.child(kbd_hint(k, theme))
                                        }),
                                )
                            })
                            .when(!props.cover_options.is_empty(), |el2| {
                                el2.when(!props.is_ugoira, |el3| {
                                    el3.child(div().h(px(1.)).my(px(4.)).bg(theme.border_subtle))
                                })
                                .children(props.cover_options.into_iter().enumerate().map(
                                        |(idx, opt)| {
                                            let cb_cov = on_action.clone();
                                            let page_idx = opt.page_index;
                                            div()
                                                .id(("flyout-cover", idx))
                                                .px(px(10.))
                                                .py(px(7.))
                                                .rounded(px(6.))
                                                .hover(|s| s.bg(theme.surface_hover))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .on_click(move |_, w, cx| {
                                                    cb_cov(HudAction::SetCoverPage(page_idx), w, cx);
                                                })
                                                .child(icon(
                                                    IconName::Tag,
                                                    px(13.),
                                                    theme.text_secondary,
                                                ))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .text_xs()
                                                        .text_color(theme.text)
                                                        .child(opt.label),
                                                )
                                                .when_some(opt.key_hint, |el3, k| {
                                                    el3.child(kbd_hint(k, theme))
                                                })
                                        },
                                    ))
                            }),
                    )
                }),
        )
        .into_any_element()
}

struct HudIconButtonProps {
    id: ElementId,
    ic: IconName,
    active: bool,
    show_tooltip: bool,
    tooltip_label: &'static str,
    tooltip_key: Option<String>,
    theme: ThemeTokens,
}

fn render_hud_icon_button(
    props: HudIconButtonProps,
    on_hover: impl Fn(bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let HudIconButtonProps {
        id,
        ic,
        active,
        show_tooltip,
        tooltip_label,
        tooltip_key,
        theme,
    } = props;
    let fg = if active {
        theme.accent
    } else {
        theme.text_secondary
    };

    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id(id)
                .w(px(30.))
                .h(px(30.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(if active {
                    Hsla::from(theme.surface_elevated)
                } else {
                    hsla(0., 0., 0., 0.)
                })
                .border_1()
                .border_color(if active {
                    Hsla::from(theme.accent)
                } else {
                    hsla(0., 0., 0., 0.)
                })
                .hover(|s| {
                    s.bg(theme.surface_hover)
                        .border_color(if active { theme.accent } else { theme.border })
                })
                .on_hover(move |&hovered, w, cx| on_hover(hovered, w, cx))
                .on_click(move |_, w, cx| on_click(w, cx))
                .child(icon(ic, px(15.), fg)),
        )
        // 上向きホバーツールチップ
        .when(show_tooltip, |el| {
            el.child(
                div()
                    .absolute()
                    .bottom(px(40.))
                    .right(px(-20.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(theme.surface_elevated)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .whitespace_nowrap()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(tooltip_label),
                    )
                    .when_some(tooltip_key, |el2, k| el2.child(kbd_hint(k, theme))),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        compute_dummy_blank_size, compute_narrow_right_page_frame, compute_paired_spread_sizes,
        fit_size_in_half_stage,
        fit_size_in_stage, format_spread_current_page_text, resolve_cover_menu_options,
        resolve_step_next_page_state, rtl_scrubber_target_page,
    };
    use manga_core::{FrontMatterSpec, ImageDimension, PageSpread, ViewMode};

    #[test]
    fn fits_size_in_stage_and_half_stage() {
        assert_eq!(
            fit_size_in_stage(800.0, 1200.0, 1600.0, 900.0),
            Some((600.0, 900.0))
        );
        let half = fit_size_in_half_stage(800.0, 1200.0, 1600.0, 900.0).unwrap();
        assert_eq!(half, (600.0, 900.0));
    }

    #[test]
    fn computes_dummy_blank_size_for_landscape_fallback() {
        let left_only = PageSpread::Spread {
            right_page: None,
            left_page: Some(1),
        };
        let blank = compute_dummy_blank_size(
            &left_only,
            0.0,
            0.0,
            1600.0,
            900.0,
            Some(ImageDimension::new(1600, 1200)),
        )
        .unwrap();
        // 横長フォールバック(1600x1200)は幅を半分(800x1200)にして 600x900 を返すこと
        assert_eq!(blank, (600.0, 900.0));
    }

    #[test]
    fn computes_narrow_right_page_frame_only_when_narrow() {
        let both = PageSpread::Spread {
            right_page: Some(2),
            left_page: Some(3),
        };
        let narrow = compute_narrow_right_page_frame(
            &both,
            Some(ImageDimension::new(800, 1200)),
            Some(ImageDimension::new(500, 1200)),
            1600.0,
            900.0,
        );
        assert_eq!(narrow, Some((600.0, 900.0)));

        let normal = compute_narrow_right_page_frame(
            &both,
            Some(ImageDimension::new(800, 1200)),
            Some(ImageDimension::new(780, 1200)),
            1600.0,
            900.0,
        );
        assert_eq!(normal, None);
    }

    #[test]
    fn computes_paired_spread_sizes_with_matching_height() {
        // 横ピッタリ・縦に隙間が出るサイズでも、アスペクト比が微妙に異なる左右ページの上下を揃える
        let ((lw, lh), (rw, rh)) = compute_paired_spread_sizes(
            ImageDimension::new(2400, 3685),
            ImageDimension::new(2400, 3493),
            1200.0,
            1000.0,
        )
        .unwrap();
        assert_eq!(lh, rh);
        assert!(lh < 1000.0);
        assert!(lw + rw <= 1200.0);
        // 元の横幅差(3685 vs 3493)に応じて左がやや細く、右がやや広くなること
        assert!(lw < rw);

        // 縦律速時は高さがステージいっぱいに揃うこと
        let ((lw2, lh2), (rw2, rh2)) = compute_paired_spread_sizes(
            ImageDimension::new(2080, 3026),
            ImageDimension::new(2067, 3033),
            1600.0,
            900.0,
        )
        .unwrap();
        assert_eq!(lh2, 900.0);
        assert_eq!(rh2, 900.0);
        assert!(lw2 + rw2 <= 1600.0);

        // 無効サイズでは None
        assert_eq!(
            compute_paired_spread_sizes(
                ImageDimension::new(0, 1000),
                ImageDimension::new(800, 1000),
                1200.0,
                900.0,
            ),
            None
        );

        // 極端な縦長ペア・小数ステージ幅でも lw + rw が stage_w を超えないこと
        let ((lw3, lh3), (rw3, rh3)) = compute_paired_spread_sizes(
            ImageDimension::new(51, 1000),
            ImageDimension::new(51, 1000),
            9.5,
            200.0,
        )
        .unwrap();
        assert_eq!(lh3, rh3);
        assert!(lw3 + rw3 <= 9.5);
        assert!(lw3 >= 1.0 && rw3 >= 1.0 && lh3 >= 1.0);
    }

    #[test]
    fn rtl_scrubber_maps_right_to_start_and_left_to_end() {
        assert_eq!(rtl_scrubber_target_page(1.0, 100), 0);
        assert_eq!(rtl_scrubber_target_page(0.0, 100), 99);
        assert_eq!(rtl_scrubber_target_page(0.5, 101), 50);
    }

    #[test]
    fn formats_spread_page_text_and_cover_options() {
        let _locale = crate::i18n::LocaleGuard::set(crate::i18n::Locale::Ja);
        let spread = PageSpread::Spread {
            right_page: Some(1),
            left_page: Some(2),
        };
        assert_eq!(format_spread_current_page_text(Some(&spread)), "3-2");
        let opts = resolve_cover_menu_options(Some(&spread), 0, Some("T".to_string()));
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0].label, "右ページを表紙に設定");
        assert_eq!(opts[0].page_index, 1);
        assert_eq!(opts[1].label, "左ページを表紙に設定");
        assert_eq!(opts[1].page_index, 2);
    }

    #[test]
    fn step_next_page_updates_front_matter_parity() {
        let left_only_body = PageSpread::Spread {
            right_page: None,
            left_page: Some(1),
        };
        let fm = FrontMatterSpec {
            body_start: 1,
            pair_prev_with_body: false,
        };
        let (next_idx, next_fm, changed) =
            resolve_step_next_page_state(Some(&left_only_body), 20, ViewMode::Spread, Some(fm))
                .unwrap();
        assert_eq!(next_idx, 1);
        assert_eq!(
            next_fm,
            FrontMatterSpec {
                body_start: 2,
                pair_prev_with_body: true,
            }
        );
        assert!(changed);
    }
}
