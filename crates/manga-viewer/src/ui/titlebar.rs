use gpui::*;

use crate::ui::theme::ThemeTokens;

/// Windows 11 標準サイズのキャプションボタン幅（論理px）
pub const CONTROL_BTN_WIDTH: f32 = 46.0;
/// タイトルバー統合ヘッダーの高さに合わせたキャプションボタン高さ（論理px）
pub const CONTROL_BTN_HEIGHT: f32 = 46.0;

/// Windows 11 風の最小化・最大化/復元・閉じるボタン群を描画する。
///
/// 各ボタンに `WindowControlArea` を付与しているため、GPUI の `WM_NCHITTEST` 連携により
/// OS ネイティブのクリック・ドラッグ・Windows 11 スナップレイアウトがそのまま動作する。
pub fn render_window_controls(is_maximized: bool, theme: ThemeTokens) -> AnyElement {
    let icon_color = theme.text_secondary;
    let icon_hover_color = theme.text;
    let hover_bg = if theme.is_dark {
        hsla(0., 0., 1., 0.09)
    } else {
        hsla(0., 0., 0., 0.06)
    };

    div()
        .flex()
        .flex_row()
        .items_stretch()
        .flex_shrink_0()
        // 最小化
        .child(
            div()
                .id("win-ctrl-min")
                .group("win-ctrl-min")
                .window_control_area(WindowControlArea::Min)
                .w(px(CONTROL_BTN_WIDTH))
                .h(px(CONTROL_BTN_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(hover_bg))
                .child(
                    div()
                        .w(px(10.))
                        .h(px(1.))
                        .bg(icon_color)
                        .group_hover("win-ctrl-min", move |s| s.bg(icon_hover_color)),
                ),
        )
        // 最大化 / 復元
        .child(
            div()
                .id("win-ctrl-max")
                .group("win-ctrl-max")
                .window_control_area(WindowControlArea::Max)
                .w(px(CONTROL_BTN_WIDTH))
                .h(px(CONTROL_BTN_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(hover_bg))
                .child(if is_maximized {
                    // 復元アイコン（重なった2つの枠）
                    div()
                        .relative()
                        .w(px(10.))
                        .h(px(10.))
                        .child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .right(px(0.))
                                .w(px(8.))
                                .h(px(8.))
                                .border_t_1()
                                .border_r_1()
                                .border_color(icon_color)
                                .group_hover("win-ctrl-max", move |s| {
                                    s.border_color(icon_hover_color)
                                }),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom(px(0.))
                                .left(px(0.))
                                .w(px(8.))
                                .h(px(8.))
                                .border_1()
                                .border_color(icon_color)
                                .group_hover("win-ctrl-max", move |s| {
                                    s.border_color(icon_hover_color)
                                }),
                        )
                        .into_any_element()
                } else {
                    // 最大化アイコン（四角枠）
                    div()
                        .w(px(10.))
                        .h(px(10.))
                        .border_1()
                        .border_color(icon_color)
                        .group_hover("win-ctrl-max", move |s| s.border_color(icon_hover_color))
                        .into_any_element()
                }),
        )
        // 閉じる
        .child(render_close_window_control(theme))
        .into_any_element()
}

/// ウィンドウを閉じるキャプションボタン単体を描画する（通常ウィンドウ用 `WindowControlArea::Close`）。
pub fn render_close_window_control(theme: ThemeTokens) -> AnyElement {
    let icon_color = theme.text_secondary;
    let close_hover_bg = rgb(0xc42b1c);
    let close_hover_fg = rgb(0xffffff);

    div()
        .id("win-ctrl-close")
        .group("win-ctrl-close")
        .window_control_area(WindowControlArea::Close)
        .w(px(CONTROL_BTN_WIDTH))
        .h(px(CONTROL_BTN_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(close_hover_bg))
        .child(
            svg()
                .path("icons/x.svg")
                .size(px(13.))
                .text_color(icon_color)
                .group_hover("win-ctrl-close", move |s| s.text_color(close_hover_fg)),
        )
        .into_any_element()
}

/// 全画面表示用の閉じるボタン単体を描画する。
///
/// GPUI の Windows バックエンドは全画面中に `WM_NCHITTEST` を処理しないため、
/// `WindowControlArea::Close` ではなく `on_click` で明示的に終了経路を呼び出す。
pub fn render_fullscreen_close_control(
    theme: ThemeTokens,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let icon_color = theme.text_secondary;
    let close_hover_bg = rgb(0xc42b1c);
    let close_hover_fg = rgb(0xffffff);

    div()
        .id("win-ctrl-close-fullscreen")
        .debug_selector(|| "win-ctrl-close-fullscreen".to_string())
        .group("win-ctrl-close-fullscreen")
        .w(px(CONTROL_BTN_WIDTH))
        .h(px(CONTROL_BTN_HEIGHT))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(close_hover_bg))
        .on_click(move |_, w, cx| on_close(w, cx))
        .child(
            svg()
                .path("icons/x.svg")
                .size(px(13.))
                .text_color(icon_color)
                .group_hover("win-ctrl-close-fullscreen", move |s| {
                    s.text_color(close_hover_fg)
                }),
        )
        .into_any_element()
}
