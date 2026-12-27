use std::ffi::{c_void, OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use manga_core::{normalize_folder_path, ConfigManager, LibraryManager, WindowState};
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT,
    WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetDC, GetDeviceCaps, GetMonitorInfoW, ReleaseDC, ScreenToClient, HDC,
    HMONITOR, LOGPIXELSX, MONITORINFO,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, EnumWindows, GetClientRect, GetCursorPos, GetPropW,
    GetSystemMetrics, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, PostMessageW,
    GetWindowLongPtrW, RemovePropW, SendMessageTimeoutW, SetCursor, SetForegroundWindow, SetPropW, SetWindowLongPtrW,
    ShowWindow, GWLP_WNDPROC, SMTO_ABORTIFHUNG, SMTO_NORMAL, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE, WM_CLOSE, WM_COPYDATA, WM_NCDESTROY, WNDPROC,
};

pub const MAIN_WINDOW_TITLE: &str = "Manga Viewer";
const MUTEX_NAME: &str = "Local\\MangaViewerGpuiSingleInstance";
const INSTANCE_PROP_NAME: &str = "MangaViewerGpuiInstance";
const COPYDATA_MAGIC_PATH: usize = 0x4D56_4750;

static IPC_TX: OnceLock<flume::Sender<PathBuf>> = OnceLock::new();
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Windows の単一インスタンス制御ガード。
/// 既に起動中のインスタンスがある場合は既存ウィンドウを最前面へ復帰し、`None` を返す。
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    pub fn try_acquire(initial_arg: Option<&PathBuf>) -> Option<Self> {
        let wide_name = to_wide_null(MUTEX_NAME);
        // SAFETY: wide_name は NUL 終端された有効な UTF-16 スライス。
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide_name.as_ptr())) }.ok()?;
        // SAFETY: CreateMutexW 直後のエラーコードを確認するのみ。
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            notify_existing_instance(initial_arg);
            // SAFETY: 取得した重複ハンドルを閉じる。
            unsafe {
                let _ = CloseHandle(handle);
            }
            return None;
        }
        Some(Self { handle })
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: 所有しているミューテックスハンドルを解放する。
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

struct EnumSearchCtx {
    target_pid: u32,
    found: HWND,
}

unsafe extern "system" fn enum_own_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumSearchCtx) };
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid != ctx.target_pid {
        return BOOL(1);
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len > 0 {
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if title == MAIN_WINDOW_TITLE {
            ctx.found = hwnd;
            return BOOL(0);
        }
    }
    BOOL(1)
}

unsafe extern "system" fn enum_gpui_instance_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumSearchCtx) };
    let prop_w = to_wide_null(INSTANCE_PROP_NAME);
    let prop = unsafe { GetPropW(hwnd, PCWSTR(prop_w.as_ptr())) };
    if !prop.is_invalid() && !prop.0.is_null() {
        ctx.found = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

fn find_own_main_window() -> Option<HWND> {
    // SAFETY: GetCurrentProcessId / EnumWindows は自プロセス内ウィンドウ列挙のみ行う。
    let pid = unsafe { GetCurrentProcessId() };
    let mut ctx = EnumSearchCtx {
        target_pid: pid,
        found: HWND::default(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_own_window_proc),
            LPARAM(&mut ctx as *mut EnumSearchCtx as isize),
        );
    }
    if ctx.found == HWND::default() {
        None
    } else {
        Some(ctx.found)
    }
}

fn find_existing_gpui_window() -> Option<HWND> {
    let mut ctx = EnumSearchCtx {
        target_pid: 0,
        found: HWND::default(),
    };
    // SAFETY: EnumWindows で GPUI プロパティを持つ既存ウィンドウのみを検索する。
    unsafe {
        let _ = EnumWindows(
            Some(enum_gpui_instance_proc),
            LPARAM(&mut ctx as *mut EnumSearchCtx as isize),
        );
    }
    if ctx.found == HWND::default() {
        None
    } else {
        Some(ctx.found)
    }
}

unsafe extern "system" fn copydata_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA && lparam.0 != 0 {
        // SAFETY: WM_COPYDATA の lparam は同期送信された有効な COPYDATASTRUCT ポインタ。
        let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
        if cds.dwData == COPYDATA_MAGIC_PATH
            && !cds.lpData.is_null()
            && cds.cbData > 0
            && cds.cbData <= 65536
            && cds.cbData % 2 == 0
        {
            let word_len = (cds.cbData as usize) / 2;
            let raw_bytes =
                unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) };
            let mut wide = Vec::with_capacity(word_len);
            for chunk in raw_bytes.as_chunks::<2>().0 {
                wide.push(u16::from_ne_bytes(*chunk));
            }
            while wide.last() == Some(&0) {
                wide.pop();
            }
            if !wide.is_empty() {
                let os = OsString::from_wide(&wide);
                if let Some(tx) = IPC_TX.get() {
                    let _ = tx.try_send(PathBuf::from(os));
                }
            }
            return LRESULT(1);
        }
    }
    if msg == WM_NCDESTROY {
        let prop_w = to_wide_null(INSTANCE_PROP_NAME);
        // SAFETY: ウィンドウ破棄時に設定済みプロパティを確実に解放する。
        unsafe {
            let _ = RemovePropW(hwnd, PCWSTR(prop_w.as_ptr()));
        }
    }
    let orig = ORIG_WNDPROC.load(Ordering::SeqCst);
    if orig != 0 {
        // SAFETY: 退避済みの元ウィンドウプロシージャ関数ポインタへ委譲する。
        let proc_fn: WNDPROC = unsafe { std::mem::transmute::<isize, WNDPROC>(orig) };
        unsafe { CallWindowProcW(proc_fn, hwnd, msg, wparam, lparam) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

/// 2 重起動インスタンスからの `WM_COPYDATA` 引数転送を受け取るウィンドウフックを登録する
pub fn install_second_instance_listener(tx: flume::Sender<PathBuf>) -> bool {
    let _ = IPC_TX.set(tx);
    let Some(hwnd) = find_own_main_window() else {
        return false;
    };
    let prop_w = to_wide_null(INSTANCE_PROP_NAME);
    // SAFETY: 自プロセス所有のメインウィンドウへ識別プロパティを設定する。
    unsafe {
        let _ = SetPropW(
            hwnd,
            PCWSTR(prop_w.as_ptr()),
            Some(HANDLE(std::ptr::dangling_mut::<c_void>())),
        );
    }
    if ORIG_WNDPROC.load(Ordering::SeqCst) == 0 {
        // SAFETY: サブクラス化前に現在の WNDPROC を退避し、再入メッセージでの委譲先を保証する。
        let current_proc = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
        if current_proc != 0 && current_proc != copydata_wndproc as *const () as isize {
            let _ = ORIG_WNDPROC.compare_exchange(
                0,
                current_proc,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            let prev = unsafe {
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_WNDPROC,
                    copydata_wndproc as *const () as isize,
                )
            };
            if prev == 0 {
                ORIG_WNDPROC.store(0, Ordering::SeqCst);
            }
        }
    }
    true
}

fn cached_own_main_window() -> Option<HWND> {
    static CACHED_OWN_HWND: std::sync::atomic::AtomicIsize =
        std::sync::atomic::AtomicIsize::new(0);
    let cached = CACHED_OWN_HWND.load(Ordering::Relaxed);
    if cached != 0 {
        let candidate = HWND(cached as *mut _);
        // SAFETY: キャッシュ済み HWND がまだ有効なウィンドウかを IsWindow で確認する。
        if unsafe { IsWindow(Some(candidate)).as_bool() } {
            return Some(candidate);
        }
        CACHED_OWN_HWND.store(0, Ordering::Relaxed);
    }
    let found = find_own_main_window()?;
    CACHED_OWN_HWND.store(found.0 as isize, Ordering::Relaxed);
    Some(found)
}

pub fn is_own_window_minimized() -> bool {
    let Some(hwnd) = cached_own_main_window() else {
        return false;
    };
    // SAFETY: 自プロセス所有の有効 HWND に対して最小化状態を参照する。
    unsafe { IsIconic(hwnd).as_bool() }
}

/// 自メインウィンドウへ `WM_CLOSE` を送信し、通常の閉じるボタンと同じ終了経路（`on_window_should_close`）を実行する。
///
/// 全画面表示中は GPUI Windows バックエンドが `WM_NCHITTEST` で `None` を返すため、
/// `WindowControlArea::Close` の代わりに `on_click` から呼び出す用途で使用する。
pub fn close_own_window() {
    let Some(hwnd) = cached_own_main_window() else {
        return;
    };
    // SAFETY: 自プロセス所有の有効 HWND に対して WM_CLOSE を非同期ポストするのみ。
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// 現在のマウスカーソルが自メインウィンドウのクライアント領域内にあるかを判定する。
///
/// タイトルバーの `WindowControlArea`（Drag / Min / Max / Close）上に移動した際、
/// Windows は非クライアント領域とみなして `WM_MOUSELEAVE` を送信するため、
/// `on_hover(false)` で上部 HUD が誤って消えるのを防ぐ判定に利用する。
pub fn is_cursor_inside_own_window() -> bool {
    let Some(hwnd) = cached_own_main_window() else {
        return false;
    };
    let mut pt = POINT::default();
    let mut rect = RECT::default();
    // SAFETY: 自プロセス所有の有効 HWND とスタック上の有効な POINT / RECT を参照するのみ。
    unsafe {
        if GetCursorPos(&mut pt).is_err() || GetClientRect(hwnd, &mut rect).is_err() {
            return false;
        }
        if !ScreenToClient(hwnd, &mut pt).as_bool() {
            return false;
        }
    }
    pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom
}

fn notify_existing_instance(initial_arg: Option<&PathBuf>) {
    // 同時起動直後に第1インスタンスの SetPropW 登録が完了するまで最大 1 秒待機する
    let mut hwnd_opt = find_existing_gpui_window();
    if hwnd_opt.is_none() {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(50));
            hwnd_opt = find_existing_gpui_window();
            if hwnd_opt.is_some() {
                break;
            }
        }
    }
    let Some(hwnd) = hwnd_opt else {
        return;
    };

    // SAFETY: 最小化中の既存ウィンドウを復元し、最前面へフォーカスを戻す。
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }

    if let Some(arg) = initial_arg {
        let abs = std::path::absolute(arg).unwrap_or_else(|_| arg.clone());
        let wide: Vec<u16> = abs.as_os_str().encode_wide().collect();
        let byte_len = wide.len().saturating_mul(2);
        if byte_len == 0 || byte_len > 65536 {
            return;
        }
        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_MAGIC_PATH,
            cbData: byte_len as u32,
            lpData: wide.as_ptr() as *mut c_void,
        };
        let mut _result: usize = 0;
        // SAFETY: SendMessageTimeoutW は同期呼び出し＋3秒タイムアウト付きのため、
        // 応答停止中の第1インスタンスによるゾンビハングを防止し、バッファ生存を保証する。
        unsafe {
            let _ = SendMessageTimeoutW(
                hwnd,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const COPYDATASTRUCT as isize),
                SMTO_ABORTIFHUNG | SMTO_NORMAL,
                3000,
                Some(&mut _result),
            );
        }
    }
}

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

/// Windows の表示言語（UI language）が日本語かどうかを判定する
pub fn detect_system_language_is_japanese() -> bool {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    const LANG_JAPANESE: u16 = 0x11;
    // SAFETY: GetUserDefaultUILanguage は引数なしで現在のユーザーの表示言語 ID を返す。
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    (lang_id & 0x03ff) == LANG_JAPANESE
}

/// レジストリ `AppsUseLightTheme` から Windows のダークモード設定を判定する
pub fn detect_system_dark_mode() -> bool {
    let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = to_wide_null("AppsUseLightTheme");
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: 有効な HKEY_CURRENT_USER と出力バッファポインタを渡す。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        data == 0
    } else {
        true
    }
}

/// Windows の OS ビルド番号を取得する（例: Windows 11 22H2 = 22621）
pub fn windows_build_number() -> u32 {
    static CACHED_BUILD: OnceLock<u32> = OnceLock::new();
    *CACHED_BUILD.get_or_init(|| {
        let subkey = to_wide_null(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        let value = to_wide_null("CurrentBuildNumber");
        let mut buf = [0u16; 32];
        let mut size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: HKEY_LOCAL_MACHINE の CurrentBuildNumber (REG_SZ) をローカルバッファへ読み取る。
        let status = unsafe {
            RegGetValueW(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(value.as_ptr()),
                windows::Win32::System::Registry::RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if status.is_ok() {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..len])
                .trim()
                .parse::<u32>()
                .unwrap_or(0)
        } else {
            0
        }
    })
}

/// Mica / Mica Alt（`DWMWA_SYSTEMBACKDROP_TYPE`）がサポートされる Windows 11 22H2 以降か判定する
pub fn is_mica_supported() -> bool {
    windows_build_number() >= 22621
}

/// アプリのテーマ設定に合わせて DWM ウィンドウ枠のダークモード属性を同期する
pub fn set_window_dark_mode(is_dark: bool) {
    let Some(hwnd) = cached_own_main_window() else {
        return;
    };
    let dark_mode_enabled: BOOL = is_dark.into();
    // SAFETY: 自プロセス所有の有効 HWND に対して DWMWA_USE_IMMERSIVE_DARK_MODE を設定する。
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_mode_enabled as *const _ as *const c_void,
            std::mem::size_of::<BOOL>() as u32,
        );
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

/// 指定パスのドライブまたは UNC 共有がマウントされているか判定する
pub fn is_drive_available(path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::path::{Component, Prefix};
        for c in path.components() {
            if let Component::Prefix(prefix_comp) = c {
                match prefix_comp.kind() {
                    Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                        let root = format!("{}:\\", letter as char);
                        return Path::new(&root).exists();
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        let root = format!(
                            r"\\{}\{}",
                            server.to_string_lossy(),
                            share.to_string_lossy()
                        );
                        return Path::new(&root).exists();
                    }
                    _ => {}
                }
            }
        }
    }
    true
}

/// 履歴フォルダ群から削除済み（かつドライブ接続中）のパスを抽出する（UNC・リモートドライブはタイムアウト回避のため先行除外）
pub fn find_missing_recent_folders(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    for path in paths {
        if manga_core::is_network_path(path) {
            continue;
        }
        if !is_drive_available(path) {
            continue;
        }
        if !path.is_dir() {
            missing.push(path.clone());
        }
    }
    missing
}

/// 検出された欠落フォルダを履歴から除外し、削除すべきキャッシュ DB パス一覧を返す（ディスク I/O なし）
pub fn apply_missing_recent_folders_cleanup_memory(
    config_manager: &mut ConfigManager,
    missing: &[PathBuf],
) -> Option<Vec<PathBuf>> {
    if missing.is_empty() {
        return None;
    }
    let cache_dir = config_manager.effective_cache_dir();
    let missing_keys: Vec<String> = missing.iter().map(|p| normalize_folder_path(p)).collect();

    let cfg = config_manager.config_mut();
    let before = cfg.recent_folders.len();
    cfg.recent_folders.retain(|entry| {
        let key = normalize_folder_path(&entry.path);
        !missing_keys.contains(&key)
    });
    if cfg.recent_folders.len() == before {
        return None;
    }

    if let Some(ref last) = cfg.last_opened_folder {
        let last_key = normalize_folder_path(last);
        if missing_keys.contains(&last_key) {
            cfg.last_opened_folder = cfg.recent_folders.first().map(|e| e.path.clone());
        }
    }

    let db_paths = missing
        .iter()
        .map(|path| LibraryManager::get_folder_cache_file(&cache_dir, path))
        .collect();
    Some(db_paths)
}

/// 現在のマウスカーソルを即時非表示にする（次にマウスが移動すると WM_SETCURSOR で自動復帰する）
pub fn hide_cursor_now() {
    // SAFETY: NULL カーソルを設定すると次の WM_SETCURSOR までカーソルが非表示になる。
    unsafe {
        let _ = SetCursor(None);
    }
}

/// 指定ウィンドウ座標を安全に計算するための仮想矩形補助（テスト等用）
#[allow(dead_code)]
fn _rect_contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use manga_core::{ConfigManager, RecentFolderEntry, StoragePaths, ViewMode, WindowState};

    use super::{
        clamp_window_state_for_monitors, find_missing_recent_folders, is_drive_available,
        logical_to_physical_window_state, physical_to_logical_window_state, MonitorRect,
    };

    #[test]
    fn converts_between_physical_and_logical_window_coordinates() {
        let physical = WindowState {
            x: 150,
            y: 300,
            width: 1920,
            height: 1080,
            is_maximized: false,
        };
        let (lx, ly, lw, lh) = physical_to_logical_window_state(&physical, 1.5);
        assert!((lx - 100.0).abs() < 0.01);
        assert!((ly - 200.0).abs() < 0.01);
        assert!((lw - 1280.0).abs() < 0.01);
        assert!((lh - 720.0).abs() < 0.01);

        let roundtrip = logical_to_physical_window_state(lx, ly, lw, lh, 1.5, false);
        assert_eq!(roundtrip.x, 150);
        assert_eq!(roundtrip.y, 300);
        assert_eq!(roundtrip.width, 1920);
        assert_eq!(roundtrip.height, 1080);

        let clamped_min = logical_to_physical_window_state(0.0, 0.0, 100.0, 100.0, 1.0, false);
        assert_eq!(clamped_min.width, 640);
        assert_eq!(clamped_min.height, 480);
    }

    #[test]
    fn clamps_window_state_across_l_shaped_monitors() {
        let monitors = vec![
            MonitorRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
                is_primary: true,
            },
            MonitorRect {
                left: 1920,
                top: 300,
                right: 3200,
                bottom: 1020,
                is_primary: false,
            },
        ];

        // 右モニタ上の有効座標（64x64以上交差）は維持される
        let on_second = WindowState {
            x: 2000,
            y: 350,
            width: 1000,
            height: 600,
            is_maximized: false,
        };
        let kept = clamp_window_state_for_monitors(&on_second, &monitors);
        assert_eq!(kept.x, 2000);
        assert_eq!(kept.y, 350);

        // L字配置の右上空き領域（y < 300 の空白）に浮いている場合はプライマリモニタへ補正される
        let dead_zone = WindowState {
            x: 2100,
            y: -400,
            width: 900,
            height: 500,
            is_maximized: false,
        };
        let recovered = clamp_window_state_for_monitors(&dead_zone, &monitors);
        assert!(recovered.x >= 0 && recovered.x + (recovered.width as i32) <= 1920);
        assert!(recovered.y >= 0 && recovered.y + (recovered.height as i32) <= 1080);
    }

    #[test]
    fn cleanup_missing_recent_folders_removes_deleted_and_protects_missing_drive() {
        let temp = tempfile::tempdir().unwrap();
        let temp_dir = temp.path();

        let paths = StoragePaths::from_custom_base(temp_dir, true);
        let mut config_manager = ConfigManager::new(paths);

        let valid_folder = temp_dir.join("Valid");
        let deleted_folder = temp_dir.join("Deleted");
        // 未マウントドライブを動的に選定し、万一 Z: が実在してもサイレントスキップにならないようにする
        let disconnected_drive = ['Z', 'Y', 'X', 'W', 'V', 'Q']
            .into_iter()
            .map(|ch| PathBuf::from(format!("{ch}:\\Unmounted\\Books")))
            .find(|p| !is_drive_available(p));
        fs::create_dir_all(&valid_folder).unwrap();
        fs::create_dir_all(&deleted_folder).unwrap();

        {
            let cfg = config_manager.config_mut();
            cfg.recent_folders = vec![
                RecentFolderEntry::new(deleted_folder.clone(), ViewMode::Spread),
                RecentFolderEntry::new(valid_folder.clone(), ViewMode::Single),
            ];
            if let Some(ref drv) = disconnected_drive {
                cfg.recent_folders
                    .push(RecentFolderEntry::new(drv.clone(), ViewMode::Spread));
            }
            cfg.last_opened_folder = Some(deleted_folder.clone());
            config_manager.save().unwrap();
        }
        fs::remove_dir_all(&deleted_folder).unwrap();

        let paths_to_check: Vec<PathBuf> = config_manager
            .config()
            .recent_folders
            .iter()
            .map(|e| e.path.clone())
            .collect();
        let missing = find_missing_recent_folders(&paths_to_check);
        assert!(missing.contains(&deleted_folder));
        assert!(!missing.contains(&valid_folder));
        if let Some(ref drv) = disconnected_drive {
            assert!(!missing.contains(drv));
        }

        // 本番経路 apply_missing_recent_folders_cleanup_memory を直接検証
        let db_paths = super::apply_missing_recent_folders_cleanup_memory(
            &mut config_manager,
            &missing,
        )
        .expect("削除対象があるため Some(db_paths) を返すこと");
        assert!(!db_paths.is_empty());
        for db_path in db_paths {
            manga_core::store::remove_redb_file(&db_path);
        }
        config_manager.save().unwrap();

        assert_eq!(
            config_manager.config().last_opened_folder,
            Some(valid_folder.clone())
        );
        assert!(!config_manager
            .config()
            .recent_folders
            .iter()
            .any(|e| e.path == deleted_folder));
        if let Some(ref drv) = disconnected_drive {
            assert!(config_manager
                .config()
                .recent_folders
                .iter()
                .any(|e| e.path == *drv));
        }

        // 対象が空のときは None を返すこと
        assert!(super::apply_missing_recent_folders_cleanup_memory(
            &mut config_manager,
            &missing
        )
        .is_none());
    }
}
