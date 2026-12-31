#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use gpui::*;
use gpui_platform::application;
use manga_core::{ConfigManager, StoragePaths};
use manga_viewer::app::MangaApp;
use manga_viewer::i18n;
use manga_viewer::platform::windows::{
    clamp_window_state, display_scale_factor_for_point, is_mica_supported,
    physical_to_logical_window_state, SingleInstanceGuard, MAIN_WINDOW_TITLE,
};
use manga_viewer::ui;
use parking_lot::Mutex;

/// 最小ウィンドウ幅（論理px: スリム化後のヘッダー最長表示＋カード幅170px×5列が収まる幅）
const MIN_WINDOW_WIDTH_PX: f32 = 1024.0;
/// 最小ウィンドウ高さ（論理px: ヘッダー＋カード2行が収まる高さ）
const MIN_WINDOW_HEIGHT_PX: f32 = 684.0;

#[cfg(feature = "perf-log")]
#[global_allocator]
static GLOBAL_ALLOC: manga_viewer::platform::perf_log::TrackingAllocator =
    manga_viewer::platform::perf_log::TrackingAllocator;

fn main() {
    // 自己マルチコール起動時は SingleInstanceGuard・設定・perf-log を一切初期化せずアップデーター UI のみ実行する
    if let Some(manifest_path) =
        manga_viewer::platform::updater_window::parse_updater_manifest_arg()
    {
        manga_viewer::platform::updater_window::run_updater_app(manifest_path);
        return;
    }

    let _perf_log = manga_viewer::platform::perf_log::init();
    let initial_arg = std::env::args_os().nth(1).map(PathBuf::from);
    let _single_instance = match SingleInstanceGuard::try_acquire(initial_arg.as_ref()) {
        Some(guard) => Some(guard),
        None => return,
    };

    let paths = StoragePaths::resolve();
    let mut config_mgr = ConfigManager::new(paths);
    config_mgr.update_effective_cache_dir();
    i18n::apply_language(config_mgr.config().language);

    let saved_window_state = config_mgr
        .config()
        .window_state
        .as_ref()
        .map(clamp_window_state);
    let initial_background = ui::theme::to_gpui_background(
        config_mgr.config().window_material,
        is_mica_supported(),
    );
    let config_manager = Arc::new(Mutex::new(config_mgr));

    application()
        .with_assets(ui::assets::EmbeddedAssets)
        .run(move |cx: &mut App| {
            // GPUI の DPI 初期化後にモニタ情報を取得し、対象 display_id と個別モニタ DPI で復元する
            let (display_id, bounds) = if let Some(ws) = saved_window_state.as_ref() {
                let cx_p = ws.x.saturating_add((ws.width as i32) / 2);
                let cy_p = ws.y.saturating_add((ws.height as i32) / 2);
                let target_scale = display_scale_factor_for_point(cx_p, cy_p);
                let displays = cx.displays();
                let matched_display = displays.iter().find(|d| {
                    let b = d.bounds();
                    let sx = f32::from(b.origin.x) * target_scale;
                    let sy = f32::from(b.origin.y) * target_scale;
                    let sw = f32::from(b.size.width) * target_scale;
                    let sh = f32::from(b.size.height) * target_scale;
                    let cx_f = cx_p as f32;
                    let cy_f = cy_p as f32;
                    cx_f >= sx && cx_f < sx + sw && cy_f >= sy && cy_f < sy + sh
                });
                let (did, scale) = match matched_display {
                    Some(d) => (Some(d.id()), target_scale),
                    None => (None, target_scale),
                };
                let (lx, ly, lw, lh) = physical_to_logical_window_state(ws, scale);
                let b = Bounds::new(
                    point(px(lx), px(ly)),
                    size(
                        px(lw.max(MIN_WINDOW_WIDTH_PX)),
                        px(lh.max(MIN_WINDOW_HEIGHT_PX)),
                    ),
                );
                let wb = if ws.is_maximized {
                    WindowBounds::Maximized(b)
                } else {
                    WindowBounds::Windowed(b)
                };
                (did, wb)
            } else {
                (
                    None,
                    WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(820.)), cx)),
                )
            };

            cx.spawn(async move |cx| {
                cx.open_window(
                    WindowOptions {
                        display_id,
                        window_bounds: Some(bounds),
                        window_min_size: Some(size(
                            px(MIN_WINDOW_WIDTH_PX),
                            px(MIN_WINDOW_HEIGHT_PX),
                        )),
                        window_background: initial_background,
                        titlebar: Some(TitlebarOptions {
                            title: Some(MAIN_WINDOW_TITLE.into()),
                            appears_transparent: true,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    move |window, cx| {
                        cx.new(|cx| MangaApp::new(config_manager, initial_arg, window, cx))
                    },
                )
                .await
                .expect("failed to open Manga Viewer window");
            })
            .detach();
        });
}
