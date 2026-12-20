use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::ui::theme::ThemeTokens;

pub const DEFAULT_MIN_THUMB_HEIGHT_PX: f32 = 36.0;
pub const COMPACT_MIN_THUMB_HEIGHT_PX: f32 = 24.0;
pub const DEFAULT_TRACK_PAD_Y_PX: f32 = 6.0;
pub const COMPACT_TRACK_PAD_Y_PX: f32 = 4.0;
const SCROLLBAR_HIT_WIDTH_PX: f32 = 16.0;
const SCROLLBAR_RIGHT_INSET_PX: f32 = 3.0;
const THUMB_WIDTH_IDLE_PX: f32 = 6.0;
const THUMB_WIDTH_ACTIVE_PX: f32 = 8.0;

/// 縦スクロールバーのレイアウト計算結果（論理 px）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarMetrics {
    pub track_height: f32,
    pub thumb_height: f32,
    pub thumb_top: f32,
    pub max_scroll: f32,
    pub current_scroll: f32,
}

/// 縦スクロールバーのドラッグ／ホバー状態
#[derive(Clone, Debug, Default)]
pub struct VerticalScrollbarState {
    is_dragging: bool,
    is_hovered: bool,
    drag_grab_offset_y: f32,
    track_origin_y: f32,
    last_metrics: Option<ScrollbarMetrics>,
}

/// 通常の ScrollHandle とオーバーレイスクロールバー状態をまとめて管理するコントローラ
#[derive(Clone, Default)]
pub struct ScrollbarController {
    pub handle: ScrollHandle,
    pub state: VerticalScrollbarState,
}

impl ScrollbarController {
    pub fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            state: VerticalScrollbarState::new(),
        }
    }

    pub fn metrics(
        &mut self,
        track_pad_y: f32,
        min_thumb_height: f32,
    ) -> (Option<ScrollbarMetrics>, f32) {
        let (metrics, origin_y) =
            compute_scroll_handle_metrics(&self.handle, track_pad_y, min_thumb_height);
        self.state.sync_metrics(metrics);
        (metrics, origin_y)
    }

    pub fn set_offset_y(&self, offset_y: f32) {
        set_scroll_handle_offset_y(&self.handle, offset_y);
    }

    pub fn reset_to_top(&mut self) {
        self.state.end_drag();
        self.handle.set_offset(point(px(0.), px(0.)));
    }

    pub fn handle_drag_move(&mut self, pointer_y: f32, left_pressed: bool) -> bool {
        if !self.state.is_dragging() {
            return false;
        }
        if !left_pressed {
            return self.state.end_drag();
        }
        if let Some(new_offset_y) = self.state.update_drag(pointer_y) {
            self.set_offset_y(new_offset_y);
            return true;
        }
        false
    }
}

/// 通常の ScrollHandle からスクロールバーメトリクスとトラック上端座標（ウィンドウ論理 px）を算出する
pub fn compute_scroll_handle_metrics(
    handle: &ScrollHandle,
    track_pad_y: f32,
    min_thumb_height: f32,
) -> (Option<ScrollbarMetrics>, f32) {
    let bounds = handle.bounds();
    let viewport_h = f32::from(bounds.size.height);
    let max_offset_y = f32::from(handle.max_offset().y);
    let content_h = viewport_h + max_offset_y;
    let offset_y = f32::from(handle.offset().y);
    let origin_y = f32::from(bounds.origin.y) + track_pad_y;
    (
        compute_scrollbar_metrics(
            viewport_h,
            content_h,
            offset_y,
            track_pad_y,
            min_thumb_height,
        ),
        origin_y,
    )
}

/// ScrollHandle の縦スクロール位置を x を維持したまま更新する
pub fn set_scroll_handle_offset_y(handle: &ScrollHandle, offset_y: f32) {
    let current = handle.offset();
    handle.set_offset(point(current.x, px(offset_y)));
}

impl VerticalScrollbarState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_dragging(&self) -> bool {
        self.is_dragging
    }

    pub fn is_hovered(&self) -> bool {
        self.is_hovered
    }

    /// ホバー状態を更新し、変化があった場合のみ true を返す
    pub fn set_hovered(&mut self, hovered: bool) -> bool {
        if self.is_hovered == hovered {
            return false;
        }
        self.is_hovered = hovered;
        true
    }

    /// トラックまたはつまみの押下でドラッグを開始する。
    /// トラック上の空き領域をクリックした場合は即座にシーク先の offset.y を返す。
    pub fn begin_drag(
        &mut self,
        pointer_y: f32,
        track_origin_y: f32,
        metrics: ScrollbarMetrics,
    ) -> Option<f32> {
        self.is_dragging = true;
        self.track_origin_y = track_origin_y;
        self.last_metrics = Some(metrics);

        let local_y = pointer_y - track_origin_y;
        let on_thumb = local_y >= metrics.thumb_top
            && local_y <= metrics.thumb_top + metrics.thumb_height;

        if on_thumb {
            self.drag_grab_offset_y = local_y - metrics.thumb_top;
            None
        } else {
            self.drag_grab_offset_y = metrics.thumb_height / 2.0;
            let new_thumb_top = compute_click_thumb_top(local_y, &metrics);
            Some(compute_scroll_offset_from_thumb_top(new_thumb_top, &metrics))
        }
    }

    /// ドラッグ中のポインタ位置から新しい scroll_offset.y（負値）を算出する
    pub fn update_drag(&self, pointer_y: f32) -> Option<f32> {
        if !self.is_dragging {
            return None;
        }
        let metrics = self.last_metrics?;
        let local_y = pointer_y - self.track_origin_y;
        let new_thumb_top = local_y - self.drag_grab_offset_y;
        Some(compute_scroll_offset_from_thumb_top(new_thumb_top, &metrics))
    }

    /// ドラッグを終了し、実際にドラッグ中だった場合のみ true を返す
    pub fn end_drag(&mut self) -> bool {
        if !self.is_dragging {
            return false;
        }
        self.is_dragging = false;
        true
    }

    /// ドラッグ中以外でスクロール不要になった場合の安全リセット
    pub fn sync_metrics(&mut self, metrics: Option<ScrollbarMetrics>) {
        if !self.is_dragging {
            self.last_metrics = metrics;
        }
    }
}

/// ビューポート高さ・コンテンツ全体高さ・現在の offset.y からつまみの位置と高さを算出する。
/// スクロール不要な場合（max_scroll <= 0.5 または無効なサイズ）は None を返す。
pub fn compute_scrollbar_metrics(
    viewport_height: f32,
    content_height: f32,
    offset_y: f32,
    track_pad_y: f32,
    min_thumb_height: f32,
) -> Option<ScrollbarMetrics> {
    if viewport_height <= 1.0 || content_height <= 1.0 {
        return None;
    }
    let max_scroll = content_height - viewport_height;
    if max_scroll <= 0.5 {
        return None;
    }

    let track_height = (viewport_height - track_pad_y * 2.0).max(1.0);
    let visible_ratio = (viewport_height / content_height).clamp(0.0, 1.0);
    let raw_thumb = track_height * visible_ratio;
    let clamped_min = min_thumb_height.min(track_height);
    let thumb_height = raw_thumb.clamp(clamped_min, track_height);

    let current_scroll = (-offset_y).clamp(0.0, max_scroll);
    let scrollable_track = (track_height - thumb_height).max(0.0);
    let scroll_ratio = current_scroll / max_scroll;
    let thumb_top = scrollable_track * scroll_ratio;

    Some(ScrollbarMetrics {
        track_height,
        thumb_height,
        thumb_top,
        max_scroll,
        current_scroll,
    })
}

/// トラッククリック時のローカル y 座標からつまみの上端位置を算出する
pub fn compute_click_thumb_top(click_local_y: f32, metrics: &ScrollbarMetrics) -> f32 {
    let scrollable_track = (metrics.track_height - metrics.thumb_height).max(0.0);
    (click_local_y - metrics.thumb_height / 2.0).clamp(0.0, scrollable_track)
}

/// つまみの上端位置から GPUI の ScrollHandle::set_offset に渡す y 座標（0..-max_scroll）を算出する
pub fn compute_scroll_offset_from_thumb_top(thumb_top: f32, metrics: &ScrollbarMetrics) -> f32 {
    let scrollable_track = (metrics.track_height - metrics.thumb_height).max(0.0);
    if scrollable_track <= 0.0 {
        return 0.0;
    }
    let ratio = (thumb_top / scrollable_track).clamp(0.0, 1.0);
    -(metrics.max_scroll * ratio)
}

/// 縦オーバーレイスクロールバーの描画パラメータ
pub struct ScrollbarProps {
    pub metrics: ScrollbarMetrics,
    pub track_pad_y: f32,
    pub is_hovered: bool,
    pub is_dragging: bool,
    pub theme: ThemeTokens,
}

/// 縦オーバーレイスクロールバーを描画する
pub fn render_vertical_scrollbar(
    id: impl Into<ElementId>,
    props: ScrollbarProps,
    on_hover: impl Fn(bool, &mut Window, &mut App) + 'static,
    on_mouse_down: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let ScrollbarProps {
        metrics,
        track_pad_y,
        is_hovered,
        is_dragging,
        theme,
    } = props;
    let is_active = is_hovered || is_dragging;
    let thumb_width = if is_active {
        THUMB_WIDTH_ACTIVE_PX
    } else {
        THUMB_WIDTH_IDLE_PX
    };
    let thumb_radius = thumb_width / 2.0;

    let thumb_color = if is_dragging {
        Hsla::from(theme.text_secondary).opacity(0.85)
    } else if is_hovered {
        Hsla::from(theme.text_secondary).opacity(0.65)
    } else {
        Hsla::from(theme.text_muted).opacity(0.42)
    };

    let track_bg = if is_active {
        if theme.is_dark {
            hsla(0., 0., 1., 0.06)
        } else {
            hsla(0., 0., 0., 0.06)
        }
    } else {
        hsla(0., 0., 0., 0.0)
    };

    div()
        .id(id)
        .absolute()
        .top(px(track_pad_y))
        .bottom(px(track_pad_y))
        .right(px(SCROLLBAR_RIGHT_INSET_PX))
        .w(px(SCROLLBAR_HIT_WIDTH_PX))
        .flex()
        .justify_end()
        .cursor_pointer()
        .rounded(px(thumb_radius))
        .bg(track_bg)
        .on_hover(move |hovered, window, cx| {
            on_hover(*hovered, window, cx);
        })
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            cx.stop_propagation();
            on_mouse_down(ev, window, cx);
        })
        .when(metrics.thumb_height > 0.0, |el| {
            el.child(
                div()
                    .w(px(thumb_width))
                    .h(px(metrics.thumb_height))
                    .mt(px(metrics.thumb_top))
                    .mr(px((SCROLLBAR_HIT_WIDTH_PX - thumb_width).max(0.0) / 2.0 - 2.0).max(px(0.0)))
                    .rounded(px(thumb_radius))
                    .bg(thumb_color),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{compute_scrollbar_metrics, VerticalScrollbarState};

    #[test]
    fn compute_metrics_returns_none_when_not_scrollable() {
        assert!(compute_scrollbar_metrics(600.0, 600.0, 0.0, 6.0, 36.0).is_none());
        assert!(compute_scrollbar_metrics(600.0, 400.0, 0.0, 6.0, 36.0).is_none());
        assert!(compute_scrollbar_metrics(0.0, 1200.0, 0.0, 6.0, 36.0).is_none());
    }

    #[test]
    fn compute_metrics_enforces_min_thumb_height_for_huge_lists() {
        // 13,000冊相当（例: 1,300行 × 314px = 408,200px）
        let metrics = compute_scrollbar_metrics(800.0, 408_200.0, 0.0, 6.0, 36.0)
            .expect("should be scrollable");
        assert!((metrics.track_height - 788.0).abs() < 0.01);
        assert!((metrics.thumb_height - 36.0).abs() < 0.01);
        assert!((metrics.thumb_top - 0.0).abs() < 0.01);
        assert!((metrics.max_scroll - 407_400.0).abs() < 0.01);
    }

    #[test]
    fn compute_metrics_positions_thumb_at_middle_and_bottom() {
        let mid = compute_scrollbar_metrics(500.0, 1000.0, -250.0, 0.0, 36.0)
            .expect("should be scrollable");
        assert!((mid.thumb_height - 250.0).abs() < 0.01);
        assert!((mid.thumb_top - 125.0).abs() < 0.01);

        let bottom = compute_scrollbar_metrics(500.0, 1000.0, -9999.0, 0.0, 36.0)
            .expect("should clamp scroll offset");
        assert!((bottom.thumb_top - 250.0).abs() < 0.01);
    }

    #[test]
    fn drag_and_track_click_round_trip_scroll_offset() {
        let metrics = compute_scrollbar_metrics(500.0, 1500.0, 0.0, 10.0, 36.0)
            .expect("should be scrollable");
        let mut state = VerticalScrollbarState::new();

        // つまみ先頭付近を掴んだ場合は即ジャンプしない
        let jump = state.begin_drag(10.0 + 10.0, 10.0, metrics);
        assert!(jump.is_none());
        assert!(state.is_dragging());

        // 下端までドラッグすると -max_scroll 付近に到達
        let max_offset = state.update_drag(10.0 + metrics.track_height).unwrap();
        assert!((max_offset + metrics.max_scroll).abs() < 0.01);

        // 終了後は None
        assert!(state.end_drag());
        assert!(state.update_drag(100.0).is_none());

        // 空き領域をクリックすると即座にシーク先を返す
        let click_offset = state
            .begin_drag(10.0 + metrics.track_height * 0.5, 10.0, metrics)
            .expect("clicking track should seek immediately");
        assert!((click_offset + metrics.max_scroll * 0.5).abs() < 0.01);
    }
}
