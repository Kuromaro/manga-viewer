mod monitor;
mod recent_cleanup;
mod single_instance;

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetCursorPos, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, PostMessageW, SetCursor, WM_CLOSE,
};

pub use monitor::{
    clamp_window_state, clamp_window_state_for_monitors, display_scale_factor_for_point,
    enumerate_monitor_work_areas, logical_to_physical_window_state,
    physical_to_logical_window_state, primary_display_scale_factor, MonitorRect,
};
pub use recent_cleanup::{
    apply_missing_recent_folders_cleanup_memory, find_missing_recent_folders, is_drive_available,
};
pub use single_instance::{install_second_instance_listener, SingleInstanceGuard};

pub const MAIN_WINDOW_TITLE: &str = "Manga Viewer";

pub(crate) fn to_wide_null(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

pub(super) struct EnumSearchCtx {
    pub(super) target_pid: u32,
    pub(super) found: HWND,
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

pub(super) fn find_own_main_window() -> Option<HWND> {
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

fn cached_own_main_window() -> Option<HWND> {
    static CACHED_OWN_HWND: std::sync::atomic::AtomicIsize =
        std::sync::atomic::AtomicIsize::new(0);
    let cached = CACHED_OWN_HWND.load(std::sync::atomic::Ordering::Relaxed);
    if cached != 0 {
        let candidate = HWND(cached as *mut _);
        // SAFETY: キャッシュ済み HWND がまだ有効なウィンドウかを IsWindow で確認する。
        if unsafe { IsWindow(Some(candidate)).as_bool() } {
            return Some(candidate);
        }
        CACHED_OWN_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
    }
    let found = find_own_main_window()?;
    CACHED_OWN_HWND.store(found.0 as isize, std::sync::atomic::Ordering::Relaxed);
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

/// 現在のマウスカーソルを即時非表示にする（次にマウスが移動すると WM_SETCURSOR で自動復帰する）
pub fn hide_cursor_now() {
    // SAFETY: NULL カーソルを設定すると次の WM_SETCURSOR までカーソルが非表示になる。
    unsafe {
        let _ = SetCursor(None);
    }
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
