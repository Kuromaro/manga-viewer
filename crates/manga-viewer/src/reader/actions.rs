use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use manga_core::{resolve_target_spread_from_scrubber, LayoutEngine, ViewMode};

use super::{
    should_throttle_held_nav, ReaderEvent, ReaderView, CURSOR_HIDE_DELAY_MS,
    KEY_REPEAT_THROTTLE_MS, SCRUB_PREFETCH_THROTTLE_MS,
};
use crate::i18n;
use crate::input_bindings::{resolve_reader_key_action, ReaderAction};
use crate::reader::hud::{resolve_step_next_page_state, rtl_scrubber_target_page, HudAction};

impl ReaderView {
    pub(super) fn execute_action(&mut self, action: ReaderAction, window: &mut Window, cx: &mut Context<Self>) {
        let is_nav_or_mode = matches!(
            action,
            ReaderAction::NextPage
                | ReaderAction::PrevPage
                | ReaderAction::StepNextPage
                | ReaderAction::FirstSpread
                | ReaderAction::LastSpread
                | ReaderAction::CycleViewMode
                | ReaderAction::SetCoverPage
        );
        if self.is_opening_book && is_nav_or_mode {
            return;
        }
        if self.ugoira_state.is_some()
            && matches!(
                action,
                ReaderAction::NextPage
                    | ReaderAction::PrevPage
                    | ReaderAction::StepNextPage
                    | ReaderAction::FirstSpread
                    | ReaderAction::LastSpread
                    | ReaderAction::CycleViewMode
            )
        {
            return;
        }
        match action {
            ReaderAction::NextPage => {
                self.is_settings_open = false;
                if self.current_spread_idx + 1 < self.spreads.len() {
                    self.current_spread_idx += 1;
                    self.sync_media_or_prefetch();
                    cx.notify();
                } else {
                    self.emit_event(
                        ReaderEvent::ShowToast {
                            message: i18n::t().reader_last_page.to_string(),
                            is_error: false,
                        },
                        cx,
                    );
                }
            }
            ReaderAction::PrevPage => {
                self.is_settings_open = false;
                if self.current_spread_idx > 0 {
                    self.current_spread_idx -= 1;
                    self.sync_media_or_prefetch();
                    cx.notify();
                } else {
                    self.emit_event(
                        ReaderEvent::ShowToast {
                            message: i18n::t().reader_first_page.to_string(),
                            is_error: false,
                        },
                        cx,
                    );
                }
            }
            ReaderAction::StepNextPage => {
                self.is_settings_open = false;
                if let Some(tok) = self.front_matter_cancel.take() {
                    tok.store(true, Ordering::Relaxed);
                }
                let current_spread = self.spreads.get(self.current_spread_idx);
                let Some((next_page_idx, next_fm, changed)) = resolve_step_next_page_state(
                    current_spread,
                    self.total_pages,
                    self.view_mode,
                    self.front_matter,
                ) else {
                    self.emit_event(
                        ReaderEvent::ShowToast {
                            message: i18n::t().reader_last_page.to_string(),
                            is_error: false,
                        },
                        cx,
                    );
                    return;
                };

                self.anchor_page = None;
                self.is_manual_offset_adjusted = true;
                self.front_matter = Some(next_fm);
                if changed {
                    self.persist_front_matter(next_fm);
                }
                self.recompute_spreads();
                self.current_spread_idx =
                    LayoutEngine::find_spread_index(&self.spreads, next_page_idx)
                        .unwrap_or(self.current_spread_idx);
                self.sync_media_or_prefetch();
                cx.notify();
            }
            ReaderAction::FirstSpread => {
                self.is_settings_open = false;
                if !self.spreads.is_empty() {
                    self.current_spread_idx = 0;
                    self.sync_media_or_prefetch();
                    cx.notify();
                }
            }
            ReaderAction::LastSpread => {
                self.is_settings_open = false;
                if !self.spreads.is_empty() {
                    self.current_spread_idx = self.spreads.len() - 1;
                    self.sync_media_or_prefetch();
                    cx.notify();
                }
            }
            ReaderAction::CycleViewMode => {
                self.view_mode = match self.view_mode {
                    ViewMode::Spread => ViewMode::Single,
                    ViewMode::Single => ViewMode::Spread,
                };
                self.persist_view_mode();
                self.recompute_spreads();
                self.sync_media_or_prefetch();
                let label = match self.view_mode {
                    ViewMode::Spread => i18n::t().reader_view_mode_spread_toast,
                    ViewMode::Single => i18n::t().reader_view_mode_single_toast,
                };
                self.emit_event(
                    ReaderEvent::ShowToast {
                        message: label.to_string(),
                        is_error: false,
                    },
                    cx,
                );
                cx.notify();
            }
            ReaderAction::SetCoverPage => {
                let page_idx = self.current_first_page();
                self.set_page_as_cover(page_idx, cx);
            }
            ReaderAction::ToggleFullscreen => {
                window.toggle_fullscreen();
            }
            ReaderAction::BackToShelf => {
                if window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                self.close_book();
                self.emit_event(ReaderEvent::BackToShelf, cx);
            }
            ReaderAction::NextBook => {
                self.is_settings_open = false;
                self.emit_event(ReaderEvent::OpenAdjacentBook(1), cx);
            }
            ReaderAction::PrevBook => {
                self.is_settings_open = false;
                self.emit_event(ReaderEvent::OpenAdjacentBook(-1), cx);
            }
        }
    }

    pub(super) fn handle_hud_action(&mut self, action: HudAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            HudAction::StepNextPage => {
                self.execute_action(ReaderAction::StepNextPage, window, cx);
            }
            HudAction::ToggleSettingsMenu => {
                self.is_settings_open = !self.is_settings_open;
                cx.notify();
            }
            HudAction::CycleViewMode => {
                self.execute_action(ReaderAction::CycleViewMode, window, cx);
            }
            HudAction::SetCoverPage(page_idx) => {
                if self.is_opening_book {
                    return;
                }
                self.is_settings_open = false;
                self.set_page_as_cover(page_idx, cx);
                cx.notify();
            }
            HudAction::HoverButton(btn) => {
                if self.hovered_hud_btn != btn {
                    self.hovered_hud_btn = btn;
                    cx.notify();
                }
            }
            HudAction::HoverScrubber(hovered) => {
                if self.scrubber_hovered != hovered {
                    self.scrubber_hovered = hovered;
                    cx.notify();
                }
            }
            HudAction::ScrubStart(x) => {
                if self.is_opening_book || self.ugoira_state.is_some() {
                    return;
                }
                self.is_settings_open = false;
                self.is_scrubbing = true;
                self.seek_from_scrubber_x(x, cx);
            }
            HudAction::UpdateScrubberBounds(bounds) => {
                self.scrubber_bounds = Some(bounds);
            }
        }
    }

    pub(super) fn should_pin_hud(&self) -> bool {
        self.is_settings_open || self.is_scrubbing
    }

    pub(super) fn schedule_cursor_hide(&self, cx: &mut Context<Self>) {
        if self.show_top_hud || self.show_bottom_hud || self.should_pin_hud() {
            *self.cursor_hide_deadline.lock() = None;
            return;
        }
        *self.cursor_hide_deadline.lock() =
            Some(Instant::now() + Duration::from_millis(CURSOR_HIDE_DELAY_MS));
        if self
            .cursor_hide_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let deadline_ref = Arc::clone(&self.cursor_hide_deadline);
        let running_ref = Arc::clone(&self.cursor_hide_running);
        cx.spawn(async move |this, cx| {
            loop {
                let wait_dur = {
                    let mut guard = deadline_ref.lock();
                    let Some(dl) = *guard else {
                        running_ref.store(false, Ordering::SeqCst);
                        return;
                    };
                    let now = Instant::now();
                    if now >= dl {
                        *guard = None;
                        running_ref.store(false, Ordering::SeqCst);
                        break;
                    }
                    dl.duration_since(now)
                };
                cx.background_executor().timer(wait_dur).await;
            }
            let _ = this.update(cx, |view, _| {
                if !view.show_top_hud
                    && !view.show_bottom_hud
                    && !view.should_pin_hud()
                    && view.archive.is_some()
                {
                    (view.hooks.hide_cursor_now)();
                }
            });
        })
        .detach();
    }

    pub(super) fn seek_from_scrubber_x(&mut self, pointer_x: Pixels, cx: &mut Context<Self>) {
        let Some(bounds) = self.scrubber_bounds else {
            return;
        };
        if self.total_pages == 0 || self.spreads.is_empty() {
            return;
        }
        let w = f32::from(bounds.size.width).max(1.0);
        let rel = (f32::from(pointer_x - bounds.left()) / w).clamp(0.0, 1.0);
        let target_page = rtl_scrubber_target_page(rel, self.total_pages);
        let next_idx = resolve_target_spread_from_scrubber(target_page, &self.spreads);
        if next_idx != self.current_spread_idx {
            self.current_spread_idx = next_idx;
            if self.last_scrub_sync_at.elapsed()
                >= Duration::from_millis(SCRUB_PREFETCH_THROTTLE_MS)
            {
                self.last_scrub_sync_at = Instant::now();
                self.sync_media_or_prefetch();
            }
            cx.notify();
        }
    }

    fn is_current_spread_ready(&self) -> bool {
        if self.ugoira_state.is_some() {
            return true;
        }
        if self.video_page_idx.is_some() {
            return self.video_frame.is_some() || self.video_error.is_some();
        }
        if let Some(ap) = self.animated_page_idx {
            return self.animated_frame.is_some()
                || self.animated_error.is_some()
                || self.page_cache.contains_key(&ap);
        }
        let Some(spread) = self.spreads.get(self.current_spread_idx) else {
            return true;
        };
        spread.page_indices().into_iter().all(|p| {
            self.page_cache.contains_key(&p) || self.page_errors.contains_key(&p)
        })
    }

    pub(super) fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_settings_open && event.keystroke.key.as_str() == "escape" {
            cx.stop_propagation();
            self.is_settings_open = false;
            cx.notify();
            return;
        }

        let kb = self.config_manager.lock().config().key_bindings.clone();
        let Some(action) = resolve_reader_key_action(&event.keystroke, &kb) else {
            return;
        };
        cx.stop_propagation();

        let is_page_move = matches!(
            action,
            ReaderAction::NextPage | ReaderAction::PrevPage | ReaderAction::StepNextPage
        );
        let is_nav = is_page_move
            || matches!(action, ReaderAction::NextBook | ReaderAction::PrevBook);
        if is_nav && event.is_held {
            let now = Instant::now();
            if now.duration_since(self.last_key_nav_at)
                < Duration::from_millis(KEY_REPEAT_THROTTLE_MS)
            {
                return;
            }
            if should_throttle_held_nav(
                is_page_move,
                self.is_current_spread_ready(),
                self.is_opening_book,
            ) {
                return;
            }
            self.last_key_nav_at = now;
        } else if is_nav {
            self.last_key_nav_at = Instant::now();
        }

        if !self.show_top_hud && !self.show_bottom_hud && !self.should_pin_hud() {
            (self.hooks.hide_cursor_now)();
        }
        self.execute_action(action, window, cx);
    }
}
