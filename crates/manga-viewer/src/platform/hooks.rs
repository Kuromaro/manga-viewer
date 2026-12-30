use std::sync::Arc;

/// アプリ実行時のプラットフォーム依存処理とバックグラウンド機能を切り替えるフック集。
///
/// 本番では [`PlatformHooks::windows_default`] を使用し、ヘッドレス E2E テストでは
/// [`PlatformHooks::headless_test`] で Win32 API 呼び出しや無限タイマーループを安全に抑止する。
#[derive(Clone)]
pub struct PlatformHooks {
    pub enable_second_instance_listener: bool,
    pub enable_system_theme_polling: bool,
    pub enable_startup_recent_cleanup: bool,
    pub enable_startup_update_check: bool,
    pub enable_shelf_watcher: bool,
    pub is_mica_supported: Arc<dyn Fn() -> bool + Send + Sync>,
    pub set_window_dark_mode: Arc<dyn Fn(bool) + Send + Sync>,
    pub is_own_window_minimized: Arc<dyn Fn() -> bool + Send + Sync>,
    pub is_cursor_inside_own_window: Arc<dyn Fn() -> bool + Send + Sync>,
    pub hide_cursor_now: Arc<dyn Fn() + Send + Sync>,
    pub close_own_window: Arc<dyn Fn() + Send + Sync>,
}

impl PlatformHooks {
    /// 本番 Windows 動作向けの標準フックを返す。
    pub fn windows_default() -> Self {
        Self {
            enable_second_instance_listener: true,
            enable_system_theme_polling: true,
            enable_startup_recent_cleanup: true,
            enable_startup_update_check: true,
            enable_shelf_watcher: true,
            is_mica_supported: Arc::new(super::windows::is_mica_supported),
            set_window_dark_mode: Arc::new(super::windows::set_window_dark_mode),
            is_own_window_minimized: Arc::new(super::windows::is_own_window_minimized),
            is_cursor_inside_own_window: Arc::new(super::windows::is_cursor_inside_own_window),
            hide_cursor_now: Arc::new(super::windows::hide_cursor_now),
            close_own_window: Arc::new(super::windows::close_own_window),
        }
    }

    /// ヘッドレス GPUI E2E テスト向けの安全な no-op フックを返す。
    ///
    /// WNDPROC フック、2秒間隔のレジストリポーリング、起動時履歴自動掃除、
    /// OS ファイル監視スレッド、実 Win32 ウィンドウ/カーソル操作をすべて無効化する。
    pub fn headless_test() -> Self {
        Self {
            enable_second_instance_listener: false,
            enable_system_theme_polling: false,
            enable_startup_recent_cleanup: false,
            enable_startup_update_check: false,
            enable_shelf_watcher: false,
            is_mica_supported: Arc::new(|| false),
            set_window_dark_mode: Arc::new(|_| {}),
            is_own_window_minimized: Arc::new(|| false),
            is_cursor_inside_own_window: Arc::new(|| false),
            hide_cursor_now: Arc::new(|| {}),
            close_own_window: Arc::new(|| {}),
        }
    }
}

impl Default for PlatformHooks {
    fn default() -> Self {
        Self::windows_default()
    }
}
