use gpui::*;
use manga_core::ImageDimension;

use super::hud::{fit_size_in_half_stage, fit_size_in_stage};
use super::ReaderView;
use crate::i18n;
use crate::image_util::VisualFrame;

impl ReaderView {
    pub(super) fn resolve_page_dimension(
        &self,
        page_idx: usize,
        frame: &VisualFrame,
    ) -> Option<ImageDimension> {
        if let Some(dim) = self.dimensions.get(page_idx).copied().flatten() {
            if dim.width > 0 && dim.height > 0 {
                return Some(dim);
            }
        }
        frame
            .dimensions()
            .map(|(w, h)| ImageDimension::new(w, h))
    }

    pub(super) fn render_single_page_slot(
        &mut self,
        page_idx: usize,
        stage_w: f32,
        stage_h: f32,
    ) -> AnyElement {
        if self.video_page_idx == Some(page_idx) {
            if let Some(frame) = self.video_frame.clone() {
                let fitted = frame
                    .dimensions()
                    .and_then(|(w, h)| fit_size_in_stage(w as f32, h as f32, stage_w, stage_h));
                return match fitted {
                    Some((w, h)) => frame.render_sized(w, h, ObjectFit::Fill),
                    None => frame.render_full(ObjectFit::Contain),
                };
            }
            return self.render_loading_or_video_msg(page_idx, true);
        }

        if self.animated_page_idx == Some(page_idx) {
            if let Some(frame) = self.animated_frame.clone() {
                let fitted = self
                    .resolve_page_dimension(page_idx, &frame)
                    .and_then(|d| {
                        fit_size_in_stage(d.width as f32, d.height as f32, stage_w, stage_h)
                    });
                return match fitted {
                    Some((w, h)) => frame.render_sized(w, h, ObjectFit::Contain),
                    None => frame.render_full(ObjectFit::Contain),
                };
            }
        }

        if let Some(frame) = self.page_cache.get(&page_idx).cloned() {
            let fitted = self
                .resolve_page_dimension(page_idx, &frame)
                .and_then(|d| fit_size_in_stage(d.width as f32, d.height as f32, stage_w, stage_h));
            match fitted {
                Some((w, h)) => frame.render_sized(w, h, ObjectFit::Contain),
                None => frame.render_full(ObjectFit::Contain),
            }
        } else if self.animated_page_idx == Some(page_idx) {
            if let Some(err) = self.animated_error.clone() {
                div()
                    .flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(self.reader_status_text_color(true))
                    .child(err)
                    .into_any_element()
            } else {
                self.render_loading_or_video_msg(page_idx, false)
            }
        } else {
            self.render_loading_or_video_msg(page_idx, false)
        }
    }

    pub(super) fn render_spread_exact_media(
        &mut self,
        page_idx: usize,
        w: f32,
        h: f32,
    ) -> AnyElement {
        if self.video_page_idx == Some(page_idx) {
            if let Some(frame) = self.video_frame.clone() {
                return frame.render_sized(w, h, ObjectFit::Fill);
            }
            return self.render_loading_or_video_msg(page_idx, true);
        }

        if self.animated_page_idx == Some(page_idx) {
            if let Some(frame) = self.animated_frame.clone() {
                return frame.render_sized(w, h, ObjectFit::Fill);
            }
        }

        if let Some(frame) = self.page_cache.get(&page_idx).cloned() {
            frame.render_sized(w, h, ObjectFit::Fill)
        } else {
            self.render_loading_or_video_msg(page_idx, false)
        }
    }

    pub(super) fn render_spread_half_media(
        &mut self,
        page_idx: usize,
        stage_w: f32,
        stage_h: f32,
        target_frame: Option<(f32, f32)>,
    ) -> AnyElement {
        if self.video_page_idx == Some(page_idx) {
            if let Some(frame) = self.video_frame.clone() {
                let fitted = target_frame.or_else(|| {
                    let dim = self.resolve_page_dimension(page_idx, &frame)?;
                    fit_size_in_half_stage(dim.width as f32, dim.height as f32, stage_w, stage_h)
                });
                return match fitted {
                    Some((w, h)) => frame.render_sized(w, h, ObjectFit::Contain),
                    None => frame.render_full(ObjectFit::Contain),
                };
            }
            return self.render_loading_or_video_msg(page_idx, true);
        }

        if self.animated_page_idx == Some(page_idx) {
            if let Some(frame) = self.animated_frame.clone() {
                let fitted = target_frame.or_else(|| {
                    let dim = self.resolve_page_dimension(page_idx, &frame)?;
                    fit_size_in_half_stage(dim.width as f32, dim.height as f32, stage_w, stage_h)
                });
                return match fitted {
                    Some((w, h)) => frame.render_sized(w, h, ObjectFit::Contain),
                    None => frame.render_full(ObjectFit::Contain),
                };
            }
        }

        if let Some(frame) = self.page_cache.get(&page_idx).cloned() {
            let dim_opt = self.resolve_page_dimension(page_idx, &frame);
            if let Some((fw, fh)) = target_frame {
                // 細幅右ページフレーム内：高さ合わせで右（ページ右端・左開き反対側）寄せ描画
                let scaled_w = dim_opt
                    .map(|d| ((d.width as f32 / d.height.max(1) as f32) * fh).round().min(fw))
                    .unwrap_or(fw);
                return div()
                    .w(px(fw))
                    .h(px(fh))
                    .bg(rgb(0xffffff))
                    .flex()
                    .items_center()
                    .justify_end()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .child(frame.render_sized(scaled_w, fh, ObjectFit::Contain))
                    .into_any_element();
            }

            if let Some(dim) = dim_opt {
                if let Some((w, h)) =
                    fit_size_in_half_stage(dim.width as f32, dim.height as f32, stage_w, stage_h)
                {
                    return frame.render_sized(w, h, ObjectFit::Contain);
                }
            }
            frame.render_full(ObjectFit::Contain)
        } else {
            self.render_loading_or_video_msg(page_idx, false)
        }
    }

    pub(super) fn render_loading_or_video_msg(&self, page_idx: usize, is_video: bool) -> AnyElement {
        let page_err = if !is_video {
            self.page_errors.get(&page_idx).cloned()
        } else {
            None
        };
        let is_err = (is_video && self.video_error.is_some()) || page_err.is_some();
        div()
            .flex()
            .size_full()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(self.reader_status_text_color(is_err))
            .child(if is_video {
                self.video_error
                    .clone()
                    .unwrap_or_else(|| i18n::t().reader_video_loading.to_string())
            } else if let Some(err) = page_err {
                err
            } else {
                i18n::fmt_loading_page(page_idx + 1)
            })
            .into_any_element()
    }
}
