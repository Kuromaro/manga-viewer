use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui::*;

use crate::ui::icon::{icon, IconName};
use crate::ui::theme::ThemeTokens;

static NEXT_TOAST_ID: AtomicU64 = AtomicU64::new(1);

/// 画面右上に一時表示するトースト通知状態
#[derive(Clone)]
pub struct ToastState {
    pub id: u64,
    pub message: String,
    pub is_error: bool,
    pub expires_at: Instant,
}

impl ToastState {
    pub fn info(message: impl Into<String>) -> Self {
        Self {
            id: NEXT_TOAST_ID.fetch_add(1, Ordering::Relaxed),
            message: message.into(),
            is_error: false,
            expires_at: Instant::now() + Duration::from_secs(2),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            id: NEXT_TOAST_ID.fetch_add(1, Ordering::Relaxed),
            message: message.into(),
            is_error: true,
            expires_at: Instant::now() + Duration::from_secs(4),
        }
    }

    pub fn is_active(&self) -> bool {
        Instant::now() < self.expires_at
    }
}

pub fn render_toast(toast: &ToastState, theme: ThemeTokens) -> AnyElement {
    let (bg, border, fg, ic) = if toast.is_error {
        (
            Hsla::from(theme.danger),
            Hsla::from(theme.danger_hover),
            Hsla::from(theme.accent_text),
            IconName::AlertTriangle,
        )
    } else {
        (
            Hsla::from(theme.surface_elevated),
            Hsla::from(theme.border_hover),
            Hsla::from(theme.text),
            IconName::Check,
        )
    };

    let icon_color = if toast.is_error {
        Hsla::from(theme.accent_text)
    } else {
        Hsla::from(theme.accent)
    };

    div()
        .absolute()
        .top(px(62.))
        .right(px(20.))
        .max_w(px(480.))
        .px(px(14.))
        .py(px(9.))
        .rounded(px(8.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .shadow_lg()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(icon(ic, px(15.), icon_color))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(toast.message.clone()),
        )
        .into_any_element()
}
