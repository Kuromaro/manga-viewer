use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_platform::application;
use manga_core::UpdateManifest;

use super::updater::UPDATER_CLI_FLAG;
use super::updater_worker::{relaunch_main_app, run_update_sequence, WorkerEvent};
use super::winhttp::open_url_in_browser;
use crate::ui::theme::ThemeTokens;

const WINDOW_WIDTH_PX: f32 = 460.0;
const WINDOW_HEIGHT_PX: f32 = 200.0;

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
    theme: ThemeTokens,
    phase: Phase,
    // on_window_should_close と再試行時のワーカースレッドで同一の Arc を共有し、再試行後も確実にキャンセルできるようにする
    cancel_flag: Arc<AtomicBool>,
    // 適用中（ファイル差し替え・インストーラー実行中）はウィンドウ終了による中断を防ぐ
    is_applying: Arc<AtomicBool>,
    worker_running: bool,
    indeterminate_tick: f32,
    indeterminate_timer_running: bool,
}

impl UpdaterApp {
    fn new(manifest: UpdateManifest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let theme = if manifest.is_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let is_applying = Arc::new(AtomicBool::new(false));
        let close_flag = Arc::clone(&cancel_flag);
        let close_applying = Arc::clone(&is_applying);
        window.on_window_should_close(cx, move |_, _| {
            if close_applying.load(Ordering::SeqCst) {
                return false;
            }
            close_flag.store(true, Ordering::SeqCst);
            true
        });

        let mut app = Self {
            manifest,
            theme,
            phase: Phase::WaitingForExit,
            cancel_flag,
            is_applying,
            worker_running: false,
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
                            Phase::WaitingForExit | Phase::Downloading { total: None, .. }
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
        // 旧ワーカー終了後（Cancelled / Failed 後）のみ呼び出すことで cancel_flag の再利用競合を防ぐ
        if self.worker_running {
            return;
        }
        self.worker_running = true;
        self.is_applying.store(false, Ordering::SeqCst);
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
                let is_terminal = matches!(
                    ev,
                    WorkerEvent::Succeeded | WorkerEvent::Cancelled | WorkerEvent::Failed(_)
                );
                let ok = this
                    .update_in(cx, |app, window, cx| {
                        let needs_indeterminate = matches!(
                            ev,
                            WorkerEvent::WaitingForExit
                                | WorkerEvent::Downloading { total: None, .. }
                        );
                        app.is_applying
                            .store(matches!(ev, WorkerEvent::Applying), Ordering::SeqCst);
                        if is_terminal {
                            app.worker_running = false;
                        }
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

    fn format_progress_meta(
        &self,
        downloaded: u64,
        total: Option<u64>,
        speed_bps: f64,
    ) -> (String, String) {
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

fn updater_button(
    id: &'static str,
    label: String,
    primary: bool,
    ghost: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, bg_hover, border, fg) = if primary {
        (
            Hsla::from(theme.accent),
            Hsla::from(theme.accent_hover),
            Hsla::from(theme.accent),
            Hsla::from(theme.accent_text),
        )
    } else if ghost {
        (
            hsla(0., 0., 0., 0.),
            Hsla::from(theme.surface_hover),
            hsla(0., 0., 0., 0.),
            Hsla::from(theme.text_secondary),
        )
    } else {
        (
            Hsla::from(theme.surface),
            Hsla::from(theme.surface_hover),
            Hsla::from(theme.border),
            Hsla::from(theme.text),
        )
    };

    div()
        .id(id)
        .px(px(12.))
        .py(px(6.))
        .rounded(px(6.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(bg_hover).border_color(theme.border_hover))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

impl Render for UpdaterApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let th = self.theme;
        let (status_text, status_color, left_meta, right_meta, bar_state) = match &self.phase {
            Phase::WaitingForExit => (
                self.t(
                    "Manga Viewer の終了を待機しています...",
                    "Waiting for Manga Viewer to close...",
                )
                .to_string(),
                th.text,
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
                    self.t(
                        "アップデートをダウンロードしています...",
                        "Downloading update...",
                    )
                    .to_string(),
                    th.text,
                    left,
                    right,
                    Some(ratio),
                )
            }
            Phase::Verifying => (
                self.t(
                    "SHA-256 チェックサムを検証しています...",
                    "Verifying SHA-256 checksum...",
                )
                .to_string(),
                th.text,
                String::new(),
                "100%".to_string(),
                Some(Some(1.0)),
            ),
            Phase::Applying => (
                self.t(
                    "更新を適用して再起動しています...",
                    "Applying update and restarting...",
                )
                .to_string(),
                th.accent,
                String::new(),
                String::new(),
                Some(Some(1.0)),
            ),
            Phase::Succeeded => (
                self.t("更新が完了しました", "Update complete").to_string(),
                th.accent,
                String::new(),
                String::new(),
                Some(Some(1.0)),
            ),
            Phase::Cancelled => (
                self.t("更新がキャンセルされました", "Update cancelled")
                    .to_string(),
                th.text,
                String::new(),
                String::new(),
                None,
            ),
            Phase::Failed(err) => (
                format!("{}: {err}", self.t("更新に失敗しました", "Update failed")),
                th.danger,
                String::new(),
                String::new(),
                None,
            ),
        };

        let is_cancellable =
            matches!(self.phase, Phase::WaitingForExit | Phase::Downloading { .. });
        let is_error_or_cancelled = matches!(self.phase, Phase::Cancelled | Phase::Failed(_));

        let bar_element = bar_state.map(|ratio_opt| {
            let inner = match ratio_opt {
                Some(r) => div().h_full().w(relative(r)).rounded_full().bg(th.accent),
                None => {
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
                        .bg(th.accent)
                }
            };
            div()
                .relative()
                .w_full()
                .h(px(6.))
                .rounded_full()
                .bg(th.bg_tertiary)
                .overflow_hidden()
                .child(inner)
        });

        let ent_cancel = cx.entity().clone();
        let ent_retry = cx.entity().clone();
        let html_url = self.manifest.html_url.clone();
        let target_exe = self.manifest.target_exe.clone();

        let actions = if is_cancellable {
            div().flex().justify_end().child(updater_button(
                "btn-cancel",
                self.t("キャンセル", "Cancel").to_string(),
                false,
                false,
                th,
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
                .child(updater_button(
                    "btn-relaunch",
                    self.t("Manga Viewer を起動", "Launch Manga Viewer")
                        .to_string(),
                    false,
                    true,
                    th,
                    move |_, window, cx| {
                        let _ = relaunch_main_app(&target_exe);
                        window.remove_window();
                        cx.quit();
                    },
                ))
                .child(updater_button(
                    "btn-open-release",
                    self.t("リリースページを開く", "Open Release Page")
                        .to_string(),
                    false,
                    false,
                    th,
                    move |_, _, _| {
                        let _ = open_url_in_browser(&html_url);
                    },
                ))
                .child(updater_button(
                    "btn-retry",
                    self.t("再試行", "Retry").to_string(),
                    true,
                    false,
                    th,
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
            .bg(th.bg)
            .text_color(th.text)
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
                                    .bg(th.accent_subtle)
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(th.accent)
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
                                .text_color(th.text_secondary)
                                .child(left_meta)
                                .child(right_meta),
                        )
                    }),
            )
            .child(actions)
    }
}

/// 起動引数からアップデーター実行モード（第1引数 `--manga-viewer-run-updater` + 第2引数 `<manifest.json>`）を検出する。
pub fn parse_updater_manifest_arg() -> Option<PathBuf> {
    parse_updater_manifest_from_args(std::env::args_os().skip(1))
}

fn parse_updater_manifest_from_args<I>(mut args: I) -> Option<PathBuf>
where
    I: Iterator<Item = std::ffi::OsString>,
{
    let flag = args.next()?;
    if flag != UPDATER_CLI_FLAG {
        return None;
    }
    args.next().map(PathBuf::from)
}

fn load_manifest(path: &Path) -> Result<UpdateManifest, String> {
    let temp_root = super::updater::update_temp_root();
    if !manga_core::is_path_strictly_within_root(path, &temp_root) {
        return Err(format!(
            "Manifest path is outside the allowed update temp directory: {}",
            path.display()
        ));
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read manifest {}: {e}", path.display()))?;
    let manifest: UpdateManifest =
        serde_json::from_str(&raw).map_err(|e| format!("Failed to parse manifest JSON: {e}"))?;
    manifest.validate_with_temp_root(&temp_root)?;
    Ok(manifest)
}

fn show_error_dialog(message: &str) {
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
        let body: Vec<u16> = OsStr::new(message)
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
    eprintln!("{message}");
}

/// 自己マルチコール起動時のアップデーター専用 GPUI ミニウィンドウを実行する。
pub fn run_updater_app(manifest_path: PathBuf) {
    let manifest = match load_manifest(&manifest_path) {
        Ok(m) => m,
        Err(err) => {
            show_error_dialog(&err);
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

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::{parse_updater_manifest_from_args, UPDATER_CLI_FLAG};

    #[test]
    fn parses_updater_flag_only_when_first_arg() {
        let valid = vec![
            OsString::from(UPDATER_CLI_FLAG),
            OsString::from(r"C:\Temp\manifest.json"),
        ];
        assert_eq!(
            parse_updater_manifest_from_args(valid.into_iter()),
            Some(PathBuf::from(r"C:\Temp\manifest.json"))
        );

        let missing_path = vec![OsString::from(UPDATER_CLI_FLAG)];
        assert_eq!(
            parse_updater_manifest_from_args(missing_path.into_iter()),
            None
        );

        let second_arg_ignored = vec![
            OsString::from(r"C:\Manga\Book.zip"),
            OsString::from(UPDATER_CLI_FLAG),
            OsString::from(r"C:\Temp\manifest.json"),
        ];
        assert_eq!(
            parse_updater_manifest_from_args(second_arg_ignored.into_iter()),
            None
        );
    }
}
