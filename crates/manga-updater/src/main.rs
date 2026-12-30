#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod http;
mod worker;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_platform::application;
use manga_core::UpdateManifest;

use crate::http::open_url_in_browser;
use crate::worker::{relaunch_main_app, run_update_sequence, WorkerEvent};

const WINDOW_WIDTH_PX: f32 = 460.0;
const WINDOW_HEIGHT_PX: f32 = 200.0;

#[derive(Clone, Copy)]
struct Palette {
    bg: Rgba,
    surface: Rgba,
    border: Rgba,
    border_hover: Rgba,
    text: Rgba,
    text_secondary: Rgba,
    accent: Rgba,
    accent_hover: Rgba,
    accent_subtle: Hsla,
    accent_text: Rgba,
    danger: Rgba,
    track: Rgba,
}

impl Palette {
    fn from_dark(is_dark: bool) -> Self {
        if is_dark {
            Self {
                bg: rgb(0x0f1013),
                surface: rgb(0x1b1d23),
                border: rgb(0x2b2e36),
                border_hover: rgb(0x3f4451),
                text: rgb(0xf4f4f7),
                text_secondary: rgb(0x9ba1ad),
                accent: rgb(0x3b82f6),
                accent_hover: rgb(0x60a5fa),
                accent_subtle: rgba(0x3b82f626).into(),
                accent_text: rgb(0xffffff),
                danger: rgb(0xef4444),
                track: rgb(0x23262e),
            }
        } else {
            Self {
                bg: rgb(0xf8fafc),
                surface: rgb(0xffffff),
                border: rgb(0xcbd5e1),
                border_hover: rgb(0x94a3b8),
                text: rgb(0x0f172a),
                text_secondary: rgb(0x475569),
                accent: rgb(0x2563eb),
                accent_hover: rgb(0x3b82f6),
                accent_subtle: rgba(0x2563eb1f).into(),
                accent_text: rgb(0xffffff),
                danger: rgb(0xdc2626),
                track: rgb(0xe2e8f0),
            }
        }
    }
}

#[derive(Clone)]
enum Phase {
    WaitingForExit,
    Downloading {
        downloaded: u64,
        total: Option<u64>,
        speed_bps: f64,
    },
    Verifying,
    Applying,
    Succeeded,
    Cancelled,
    Failed(String),
}

struct UpdaterApp {
    manifest: UpdateManifest,
    palette: Palette,
    phase: Phase,
    // on_window_should_close と再試行時のワーカースレッドで同一の Arc を共有し、再試行後も確実にキャンセルできるようにする
    cancel_flag: Arc<AtomicBool>,
    indeterminate_tick: f32,
    indeterminate_timer_running: bool,
}

impl UpdaterApp {
    fn new(manifest: UpdateManifest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let palette = Palette::from_dark(manifest.is_dark);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let close_flag = Arc::clone(&cancel_flag);
        window.on_window_should_close(cx, move |_, _| {
            close_flag.store(true, Ordering::SeqCst);
            true
        });

        let mut app = Self {
            manifest,
            palette,
            phase: Phase::WaitingForExit,
            cancel_flag,
            indeterminate_tick: 0.0,
            indeterminate_timer_running: false,
        };
        app.start_worker(window, cx);
        app
    }

    fn ensure_indeterminate_timer(&mut self, cx: &mut Context<Self>) {
        if self.indeterminate_timer_running {
            return;
        }
        self.indeterminate_timer_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let keep_going = this
                    .update(cx, |app, cx| {
                        let is_indeterminate = matches!(
                            app.phase,
                            Phase::WaitingForExit
                                | Phase::Downloading { total: None, .. }
                        );
                        if is_indeterminate {
                            app.indeterminate_tick = (app.indeterminate_tick + 0.025) % 1.0;
                            cx.notify();
                            true
                        } else {
                            app.indeterminate_timer_running = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_worker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_flag.store(false, Ordering::SeqCst);
        let cancel_flag = Arc::clone(&self.cancel_flag);
        self.phase = Phase::WaitingForExit;
        self.ensure_indeterminate_timer(cx);
        let manifest = self.manifest.clone();
        let (tx, rx) = flume::unbounded::<WorkerEvent>();

        std::thread::spawn(move || {
            run_update_sequence(&manifest, &cancel_flag, &tx);
        });

        cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = rx.recv_async().await {
                let is_done = matches!(ev, WorkerEvent::Succeeded);
                let ok = this
                    .update_in(cx, |app, window, cx| {
                        let needs_indeterminate = matches!(
                            ev,
                            WorkerEvent::WaitingForExit
                                | WorkerEvent::Downloading { total: None, .. }
                        );
                        app.phase = match ev {
                            WorkerEvent::WaitingForExit => Phase::WaitingForExit,
                            WorkerEvent::Downloading {
                                downloaded,
                                total,
                                speed_bps,
                            } => Phase::Downloading {
                                downloaded,
                                total,
                                speed_bps,
                            },
                            WorkerEvent::Verifying => Phase::Verifying,
                            WorkerEvent::Applying => Phase::Applying,
                            WorkerEvent::Succeeded => Phase::Succeeded,
                            WorkerEvent::Cancelled => Phase::Cancelled,
                            WorkerEvent::Failed(msg) => Phase::Failed(msg),
                        };
                        if needs_indeterminate {
                            app.ensure_indeterminate_timer(cx);
                        }
                        cx.notify();
                        if is_done {
                            window.remove_window();
                            cx.quit();
                        }
                    })
                    .is_ok();
                if !ok || is_done {
                    break;
                }
            }
        })
        .detach();
    }

    fn t<'a>(&self, ja: &'a str, en: &'a str) -> &'a str {
        if self.manifest.locale_ja {
            ja
        } else {
            en
        }
    }

    fn format_progress_meta(&self, downloaded: u64, total: Option<u64>, speed_bps: f64) -> (String, String) {
        let dl_mb = downloaded as f64 / (1024.0 * 1024.0);
        let left = match total.filter(|&t| t > 0) {
            Some(t) => format!("{dl_mb:.1} / {:.1} MB", t as f64 / (1024.0 * 1024.0)),
            None => format!("{dl_mb:.1} MB"),
        };

        let mut parts = Vec::new();
        if let Some(t) = total.filter(|&t| t > 0) {
            let pct = ((downloaded.saturating_mul(100)) / t).min(100);
            parts.push(format!("{pct}%"));
        }
        if speed_bps >= 1024.0 {
            let speed_mb = speed_bps / (1024.0 * 1024.0);
            parts.push(format!("{speed_mb:.1} MB/s"));
        }
        if let Some(t) = total.filter(|&t| t > downloaded) {
            if speed_bps >= 1024.0 {
                let secs = ((t - downloaded) as f64 / speed_bps).ceil() as u64;
                if self.manifest.locale_ja {
                    parts.push(format!("残り約 {secs} 秒"));
                } else {
                    parts.push(format!("~{secs}s left"));
                }
            }
        }
        (left, parts.join(" ・ "))
    }
}

fn button(
    id: &'static str,
    label: String,
    primary: bool,
    ghost: bool,
    palette: Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, bg_hover, border, fg) = if primary {
        (
            palette.accent,
            palette.accent_hover,
            palette.accent,
            palette.accent_text,
        )
    } else if ghost {
        (
            rgb(0x000000),
            palette.surface,
            rgb(0x000000),
            palette.text_secondary,
        )
    } else {
        (
            palette.surface,
            palette.border,
            palette.border,
            palette.text,
        )
    };
    let bg_hsla: Hsla = if ghost { hsla(0., 0., 0., 0.) } else { bg.into() };
    let border_hsla: Hsla = if ghost {
        hsla(0., 0., 0., 0.)
    } else {
        border.into()
    };

    div()
        .id(id)
        .px(px(12.))
        .py(px(6.))
        .rounded(px(6.))
        .bg(bg_hsla)
        .border_1()
        .border_color(border_hsla)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(bg_hover).border_color(palette.border_hover))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

impl Render for UpdaterApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let (status_text, status_color, left_meta, right_meta, bar_state) = match &self.phase {
            Phase::WaitingForExit => (
                self.t("Manga Viewer の終了を待機しています...", "Waiting for Manga Viewer to close...")
                    .to_string(),
                p.text,
                String::new(),
                String::new(),
                Some(None::<f32>),
            ),
            Phase::Downloading {
                downloaded,
                total,
                speed_bps,
            } => {
                let (left, right) = self.format_progress_meta(*downloaded, *total, *speed_bps);
                let ratio = total
                    .filter(|&t| t > 0)
                    .map(|t| (*downloaded as f32 / t as f32).clamp(0.0, 1.0));
                (
                    self.t("アップデートをダウンロードしています...", "Downloading update...")
                        .to_string(),
                    p.text,
                    left,
                    right,
                    Some(ratio),
                )
            }
            Phase::Verifying => (
                self.t("SHA-256 チェックサムを検証しています...", "Verifying SHA-256 checksum...")
                    .to_string(),
                p.text,
                String::new(),
                "100%".to_string(),
                Some(Some(1.0)),
            ),
            Phase::Applying => (
                self.t("更新を適用して再起動しています...", "Applying update and restarting...")
                    .to_string(),
                p.accent,
                String::new(),
                String::new(),
                Some(Some(1.0)),
            ),
            Phase::Succeeded => (
                self.t("更新が完了しました", "Update complete").to_string(),
                p.accent,
                String::new(),
                String::new(),
                Some(Some(1.0)),
            ),
            Phase::Cancelled => (
                self.t("更新がキャンセルされました", "Update cancelled").to_string(),
                p.text,
                String::new(),
                String::new(),
                None,
            ),
            Phase::Failed(err) => (
                format!("{}: {err}", self.t("更新に失敗しました", "Update failed")),
                p.danger,
                String::new(),
                String::new(),
                None,
            ),
        };

        let is_cancellable = matches!(self.phase, Phase::WaitingForExit | Phase::Downloading { .. });
        let is_error_or_cancelled = matches!(self.phase, Phase::Cancelled | Phase::Failed(_));

        let bar_element = bar_state.map(|ratio_opt| {
            let inner = match ratio_opt {
                Some(r) => div()
                    .h_full()
                    .w(relative(r))
                    .rounded_full()
                    .bg(p.accent),
                None => {
                    // 不確定バー: 滑らかに往復移動させる
                    let pos = if self.indeterminate_tick <= 0.5 {
                        self.indeterminate_tick * 2.0
                    } else {
                        (1.0 - self.indeterminate_tick) * 2.0
                    };
                    let offset_px = pos * (WINDOW_WIDTH_PX - 40.0 - 110.0);
                    div()
                        .absolute()
                        .left(px(offset_px))
                        .top(px(0.))
                        .h_full()
                        .w(px(110.))
                        .rounded_full()
                        .bg(p.accent)
                }
            };
            div()
                .relative()
                .w_full()
                .h(px(6.))
                .rounded_full()
                .bg(p.track)
                .overflow_hidden()
                .child(inner)
        });

        let ent_cancel = cx.entity().clone();
        let ent_retry = cx.entity().clone();
        let html_url = self.manifest.html_url.clone();
        let target_exe = self.manifest.target_exe.clone();

        let actions = if is_cancellable {
            div().flex().justify_end().child(button(
                "btn-cancel",
                self.t("キャンセル", "Cancel").to_string(),
                false,
                false,
                p,
                move |_, _, cx| {
                    ent_cancel.update(cx, |app, cx| {
                        app.cancel_flag.store(true, Ordering::SeqCst);
                        cx.notify();
                    });
                },
            ))
        } else if is_error_or_cancelled {
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .child(button(
                    "btn-relaunch",
                    self.t("Manga Viewer を起動", "Launch Manga Viewer").to_string(),
                    false,
                    true,
                    p,
                    move |_, window, cx| {
                        let _ = relaunch_main_app(&target_exe);
                        window.remove_window();
                        cx.quit();
                    },
                ))
                .child(button(
                    "btn-open-release",
                    self.t("リリースページを開く", "Open Release Page").to_string(),
                    false,
                    false,
                    p,
                    move |_, _, _| {
                        let _ = open_url_in_browser(&html_url);
                    },
                ))
                .child(button(
                    "btn-retry",
                    self.t("再試行", "Retry").to_string(),
                    true,
                    false,
                    p,
                    move |_, window, cx| {
                        ent_retry.update(cx, |app, cx| {
                            app.start_worker(window, cx);
                            cx.notify();
                        });
                    },
                ))
        } else {
            div()
        };

        div()
            .id("updater-root")
            .size_full()
            .p(px(20.))
            .bg(p.bg)
            .text_color(p.text)
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Manga Viewer"),
                            )
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(p.accent_subtle)
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.accent)
                                    .child(format!("v{}", self.manifest.version)),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status_color)
                            .line_height(px(18.))
                            .child(status_text),
                    )
                    .when_some(bar_element, |col, bar| col.child(bar))
                    .when(!left_meta.is_empty() || !right_meta.is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child(left_meta)
                                .child(right_meta),
                        )
                    }),
            )
            .child(actions)
    }
}

fn parse_manifest_arg() -> Result<PathBuf, String> {
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--manifest" {
            let path = args
                .next()
                .ok_or_else(|| "Missing path after --manifest".to_string())?;
            return Ok(PathBuf::from(path));
        }
    }
    Err("Usage: manga-updater.exe --manifest <path-to-manifest.json>".to_string())
}

fn load_manifest() -> Result<UpdateManifest, String> {
    let path = parse_manifest_arg()?;
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read manifest {}: {e}", path.display()))?;
    let manifest: UpdateManifest = serde_json::from_str(&raw)
        .map_err(|e| format!("Failed to parse manifest JSON: {e}"))?;
    manifest.validate()?;
    Ok(manifest)
}

fn main() {
    let manifest = match load_manifest() {
        Ok(m) => m,
        Err(err) => {
            #[cfg(windows)]
            {
                use std::ffi::OsStr;
                use std::os::windows::ffi::OsStrExt;
                use windows::core::PCWSTR;
                use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

                let title: Vec<u16> = OsStr::new("Manga Viewer Updater")
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let body: Vec<u16> = OsStr::new(&err)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                unsafe {
                    MessageBoxW(
                        None,
                        PCWSTR(body.as_ptr()),
                        PCWSTR(title.as_ptr()),
                        MB_OK | MB_ICONERROR,
                    );
                }
            }
            eprintln!("{err}");
            return;
        }
    };

    let title = if manifest.locale_ja {
        "Manga Viewer アップデート"
    } else {
        "Manga Viewer Updater"
    };

    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH_PX), px(WINDOW_HEIGHT_PX)), cx);
        cx.spawn(async move |cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    is_resizable: false,
                    is_minimizable: true,
                    titlebar: Some(TitlebarOptions {
                        title: Some(title.into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| cx.new(|cx| UpdaterApp::new(manifest, window, cx)),
            )
            .await
            .expect("failed to open updater window");
        })
        .detach();
    });
}
