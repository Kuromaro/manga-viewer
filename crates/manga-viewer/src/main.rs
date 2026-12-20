#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod image_util;
mod input_bindings;
mod media;
mod platform;
mod reader;
mod settings;
mod shelf;
mod ui;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::*;
use gpui_platform::application;
use manga_core::{ConfigManager, StoragePaths};
use parking_lot::Mutex;

use crate::app::MangaApp;
use crate::platform::windows::{
    clamp_window_state, physical_to_logical_window_state, primary_display_scale_factor,
    SingleInstanceGuard, MAIN_WINDOW_TITLE,
};

/// 最小ウィンドウ幅（論理px: スリム化後のヘッダー最長表示＋カード幅170px×5列が収まる幅）
const MIN_WINDOW_WIDTH_PX: f32 = 1024.0;
/// 最小ウィンドウ高さ（論理px: ヘッダー＋カード2行が収まる高さ）
const MIN_WINDOW_HEIGHT_PX: f32 = 684.0;

fn main() {
    let initial_arg = std::env::args_os().nth(1).map(PathBuf::from);
    let _single_instance = match SingleInstanceGuard::try_acquire(initial_arg.as_ref()) {
        Some(guard) => Some(guard),
        None => return,
    };

    let paths = StoragePaths::resolve();
    let mut config_mgr = ConfigManager::new(paths);
    config_mgr.update_effective_cache_dir();

    let saved_window_state = config_mgr
        .config()
        .window_state
        .as_ref()
        .map(clamp_window_state);
    let config_manager = Arc::new(Mutex::new(config_mgr));

    application()
        .with_assets(crate::ui::assets::EmbeddedAssets)
        .run(move |cx: &mut App| {
            // GPUI の DPI 初期化後にモニタ情報を取得し、対象 display_id と scale_factor で復元する
            let (display_id, bounds) = if let Some(ws) = saved_window_state.as_ref() {
                let fallback_scale = primary_display_scale_factor();
                let displays = cx.displays();
                let matched_display = displays.iter().find(|d| {
                    let b = d.bounds();
                    let sx = f32::from(b.origin.x) * fallback_scale;
                    let sy = f32::from(b.origin.y) * fallback_scale;
                    let sw = f32::from(b.size.width) * fallback_scale;
                    let sh = f32::from(b.size.height) * fallback_scale;
                    let cx_p = (ws.x as f32) + (ws.width as f32) * 0.5;
                    let cy_p = (ws.y as f32) + (ws.height as f32) * 0.5;
                    cx_p >= sx && cx_p < sx + sw && cy_p >= sy && cy_p < sy + sh
                });
                let (did, scale) = match matched_display {
                    Some(d) => (Some(d.id()), fallback_scale),
                    None => (None, fallback_scale),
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
                        titlebar: Some(TitlebarOptions {
                            title: Some(MAIN_WINDOW_TITLE.into()),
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
