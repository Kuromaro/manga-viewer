pub mod hooks;
pub mod perf_log;
pub mod updater;
pub mod updater_window;
mod updater_worker;
mod winhttp;

#[cfg(windows)]
pub mod windows;

#[cfg(not(windows))]
pub mod windows {
    use manga_core::{ConfigManager, WindowState};
    use std::path::{Path, PathBuf};

    pub const MAIN_WINDOW_TITLE: &str = "Manga Viewer";

    pub struct SingleInstanceGuard;

    impl SingleInstanceGuard {
        pub fn try_acquire(_initial_arg: Option<&PathBuf>) -> Option<Self> {
            Some(Self)
        }
    }

    pub fn detect_system_dark_mode() -> bool {
        true
    }

    pub fn clamp_window_state(state: &WindowState) -> WindowState {
        WindowState {
            x: state.x,
            y: state.y,
            width: state.width.max(640),
            height: state.height.max(480),
            is_maximized: state.is_maximized,
        }
    }

    pub fn primary_display_scale_factor() -> f32 {
        1.0
    }

    pub fn physical_to_logical_window_state(ws: &WindowState, scale: f32) -> (f32, f32, f32, f32) {
        let s = scale.clamp(0.5, 4.0);
        (
            ws.x as f32 / s,
            ws.y as f32 / s,
            ws.width as f32 / s,
            ws.height as f32 / s,
        )
    }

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

    pub fn install_second_instance_listener(_tx: flume::Sender<PathBuf>) -> bool {
        false
    }

    pub fn is_own_window_minimized() -> bool {
        false
    }

    pub fn is_drive_available(_path: &Path) -> bool {
        true
    }

    pub fn find_missing_recent_folders(_paths: &[PathBuf]) -> Vec<PathBuf> {
        Vec::new()
    }

    pub fn apply_missing_recent_folders_cleanup(
        _config_manager: &mut ConfigManager,
        _missing: &[PathBuf],
    ) -> bool {
        false
    }

    pub fn hide_cursor_now() {}
}
