//! モニタ列挙・DPI スケール・ウィンドウ座標クランプ

use manga_core::WindowState;
use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetDC, GetDeviceCaps, GetMonitorInfoW, ReleaseDC, HDC, HMONITOR,
    LOGPIXELSX, MONITORINFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// プライマリモニタの DPI スケール倍率（例: 100%=1.0, 150%=1.5）を取得する
pub fn primary_display_scale_factor() -> f32 {
    // SAFETY: デスクトップ DC の LOGPIXELSX を読み取り直後に解放する。
    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return 1.0;
        }
        let dpi = GetDeviceCaps(Some(hdc), LOGPIXELSX);
        let _ = ReleaseDC(None, hdc);
        if dpi <= 0 {
            1.0
        } else {
            (dpi as f32 / 96.0).clamp(0.5, 4.0)
        }
    }
}

/// 指定した物理座標が属するモニタの DPI スケール倍率（例: 100%=1.0, 150%=1.5）を取得する
pub fn display_scale_factor_for_point(x: i32, y: i32) -> f32 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    // SAFETY: 物理座標から最寄りモニタハンドルを取得し、有効モニタの DPI を照会する。
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut dpi_x: u32 = 0;
        let mut dpi_y: u32 = 0;
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
        {
            return (dpi_x as f32 / 96.0).clamp(0.5, 4.0);
        }
    }
    primary_display_scale_factor()
}

/// 物理ピクセルの `WindowState` を GPUI 論理ピクセルへ変換する
pub fn physical_to_logical_window_state(ws: &WindowState, scale: f32) -> (f32, f32, f32, f32) {
    let s = scale.clamp(0.5, 4.0);
    (
        (ws.x as f32) / s,
        (ws.y as f32) / s,
        ((ws.width as f32) / s).max(640.0 / s),
        ((ws.height as f32) / s).max(480.0 / s),
    )
}

/// GPUI 論理ピクセルを物理ピクセルの `WindowState` へ変換する
pub fn logical_to_physical_window_state(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale: f32,
    is_maximized: bool,
) -> WindowState {
    let s = scale.clamp(0.5, 4.0);
    WindowState {
        x: (x * s).round() as i32,
        y: (y * s).round() as i32,
        width: ((width * s).round() as u32).max(640),
        height: ((height * s).round() as u32).max(480),
        is_maximized,
    }
}

/// モニタ作業領域の矩形情報（物理ピクセル）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub is_primary: bool,
}

unsafe extern "system" fn enum_monitor_work_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = unsafe { &mut *(lparam.0 as *mut Vec<MonitorRect>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmonitor, &mut info).as_bool() } {
        let rc = info.rcWork;
        list.push(MonitorRect {
            left: rc.left,
            top: rc.top,
            right: rc.right,
            bottom: rc.bottom,
            is_primary: (info.dwFlags & 1) != 0,
        });
    }
    BOOL(1)
}

/// 接続中全モニタの作業領域（物理ピクセル）を列挙する
pub fn enumerate_monitor_work_areas() -> Vec<MonitorRect> {
    let mut list = Vec::new();
    // SAFETY: GetMonitorInfoW 用 MONITORINFO を正しく初期化し、ローカル Vec へのポインタを渡す。
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_work_proc),
            LPARAM(&mut list as *mut Vec<MonitorRect> as isize),
        );
    }
    list
}

/// モニタ配置一覧に基づいて保存済み `WindowState` を安全な画面内位置へ補正する
pub fn clamp_window_state_for_monitors(
    state: &WindowState,
    monitors: &[MonitorRect],
) -> WindowState {
    let min_intersect = 64i64;
    let raw_w = state.width.max(640) as i64;
    let raw_h = state.height.max(480) as i64;
    let wx1 = state.x as i64;
    let wy1 = state.y as i64;
    let wx2 = wx1 + raw_w;
    let wy2 = wy1 + raw_h;

    if let Some(matched) = monitors.iter().find(|m| {
        let ix = wx2.min(m.right as i64) - wx1.max(m.left as i64);
        let iy = wy2.min(m.bottom as i64) - wy1.max(m.top as i64);
        ix >= min_intersect && iy >= min_intersect
    }) {
        let mw = (matched.right - matched.left).max(640) as u32;
        let mh = (matched.bottom - matched.top).max(480) as u32;
        return WindowState {
            x: state.x,
            y: state.y.max(matched.top),
            width: state.width.clamp(640, mw),
            height: state.height.clamp(480, mh),
            is_maximized: state.is_maximized,
        };
    }

    if let Some(fallback) = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
    {
        let mw = (fallback.right - fallback.left).max(640) as u32;
        let mh = (fallback.bottom - fallback.top).max(480) as u32;
        let width = state.width.clamp(640, mw);
        let height = state.height.clamp(480, mh);
        let max_x = fallback.right - (width as i32);
        let max_y = fallback.bottom - (height as i32);
        return WindowState {
            x: state.x.clamp(fallback.left, max_x.max(fallback.left)),
            y: state.y.clamp(fallback.top, max_y.max(fallback.top)),
            width,
            height,
            is_maximized: state.is_maximized,
        };
    }

    state.clone()
}

/// 保存済み `WindowState` を接続モニタ一覧および仮想スクリーン範囲へ安全にクランプする
pub fn clamp_window_state(state: &WindowState) -> WindowState {
    let monitors = enumerate_monitor_work_areas();
    if !monitors.is_empty() {
        return clamp_window_state_for_monitors(state, &monitors);
    }

    // SAFETY: GetSystemMetrics は副作用のないスレッド安全な画面メトリクス取得 API。
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(800),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(600),
        )
    };

    let width = state.width.clamp(640, vw as u32);
    let height = state.height.clamp(480, vh as u32);
    let max_x = vx + vw - 120;
    let max_y = vy + vh - 80;
    let x = state.x.clamp(vx, max_x.max(vx));
    let y = state.y.clamp(vy, max_y.max(vy));

    WindowState {
        x,
        y,
        width,
        height,
        is_maximized: state.is_maximized,
    }
}
