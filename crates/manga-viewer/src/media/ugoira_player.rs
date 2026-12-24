use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use manga_core::{MangaArchive, UgoiraMetadata};
use parking_lot::Mutex;

use crate::image_util::{decode_bytes_to_visual_frame, probe_image_dimensions, VisualFrame};
use crate::ui::image_cache::TextureGcQueue;

const MAX_UGOIRA_FRAMES: usize = 2_000;
const MAX_UGOIRA_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const UGOIRA_DOWNSCALE_SIDE: u32 = 1920;

/// うごイラローダーから UI へ逐次通知されるイベント
pub enum UgoiraEvent {
    FrameReady {
        generation: u64,
        index: usize,
        image: VisualFrame,
    },
    Completed {
        generation: u64,
    },
    Error {
        generation: u64,
        message: String,
    },
}

/// 次フレーム遷移の判定結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvanceOutcome {
    /// 次フレームへ遷移成功。指定された Duration 待機後に次の遷移を行う
    Advanced(Duration),
    /// 次フレームがまだデコード未完了のため一時待機（ループを停止し、フレーム到着で自動再開）
    Buffering,
    /// 再生可能なフレームが無い・または単一フレーム等でループ終了
    Stopped,
}

/// バックグラウンドで第1フレームを最優先デコードし、後続フレームを並列デコードして逐次供給するローダー
pub struct UgoiraLoader {
    cancelled: Arc<AtomicBool>,
}

impl UgoiraLoader {
    pub fn start(
        generation: u64,
        archive: Arc<MangaArchive>,
        meta: UgoiraMetadata,
        target_box: Option<(u32, u32)>,
        tx: flume::Sender<UgoiraEvent>,
    ) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::clone(&cancelled);

        std::thread::spawn(move || {
            if meta.frames.is_empty() {
                if !cancel_flag.load(Ordering::Relaxed) {
                    let _ = tx.send(UgoiraEvent::Error {
                        generation,
                        message: "うごイラフレームが空です".to_string(),
                    });
                }
                return;
            }
            if meta.frames.len() > MAX_UGOIRA_FRAMES {
                if !cancel_flag.load(Ordering::Relaxed) {
                    let _ = tx.send(UgoiraEvent::Error {
                        generation,
                        message: format!(
                            "うごイラフレーム数が上限（{}）を超えています: {}",
                            MAX_UGOIRA_FRAMES,
                            meta.frames.len()
                        ),
                    });
                }
                return;
            }

            // 第1フレームを最優先で抽出・デコードし、表示までの待ち時間を最小化する
            if cancel_flag.load(Ordering::Relaxed) {
                return;
            }
            let first_bytes = match archive.extract_page_bytes(meta.frames[0].page_index) {
                Ok(b) => b,
                Err(e) => {
                    if !cancel_flag.load(Ordering::Relaxed) {
                        let _ = tx.send(UgoiraEvent::Error {
                            generation,
                            message: format!("うごイラ抽出エラー: {}", e),
                        });
                    }
                    return;
                }
            };
            if cancel_flag.load(Ordering::Relaxed) {
                return;
            }
            let first_page_index = meta.frames[0].page_index;
            // ヘッダ寸法から先に予算縮小サイズを算出し、第1フレームの二重デコード・二重 GPU 転送を防ぐ
            let (first_w_u32, first_h_u32) = match probe_image_dimensions(&first_bytes) {
                Ok(dim) => dim,
                Err(e) => {
                    if !cancel_flag.load(Ordering::Relaxed) {
                        let _ = tx.send(UgoiraEvent::Error {
                            generation,
                            message: format!("うごイラデコードエラー: {}", e),
                        });
                    }
                    return;
                }
            };
            let unique_pages = {
                let mut seen = std::collections::HashSet::with_capacity(meta.frames.len());
                for f in &meta.frames {
                    seen.insert(f.page_index);
                }
                seen.len() as u64
            };
            let first_w = first_w_u32.max(1) as u64;
            let first_h = first_h_u32.max(1) as u64;
            let est_bytes = first_w
                .saturating_mul(first_h)
                .saturating_mul(4)
                .saturating_mul(unique_pages.max(1));
            let (effective_box, gpu_cap_box) = if est_bytes > MAX_UGOIRA_TOTAL_BYTES {
                let scale = (MAX_UGOIRA_TOTAL_BYTES as f64 / est_bytes as f64).sqrt();
                let budget_w = ((first_w as f64) * scale)
                    .floor()
                    .max(1.0)
                    .min(UGOIRA_DOWNSCALE_SIDE as f64) as u32;
                let budget_h = ((first_h as f64) * scale)
                    .floor()
                    .max(1.0)
                    .min(UGOIRA_DOWNSCALE_SIDE as f64) as u32;
                let cpu_box = Some(match target_box {
                    Some((tw, th)) => (tw.min(budget_w), th.min(budget_h)),
                    None => (budget_w, budget_h),
                });
                (cpu_box, Some((budget_w, budget_h)))
            } else {
                (target_box, None)
            };
            let first_image =
                match decode_bytes_to_visual_frame(&first_bytes, effective_box, gpu_cap_box) {
                    Ok(img) => img,
                    Err(e) => {
                        if !cancel_flag.load(Ordering::Relaxed) {
                            let _ = tx.send(UgoiraEvent::Error {
                                generation,
                                message: format!("うごイラデコードエラー: {}", e),
                            });
                        }
                        return;
                    }
                };
            if cancel_flag.load(Ordering::Relaxed) {
                return;
            }
            let shared_cache: Mutex<HashMap<usize, VisualFrame>> = Mutex::new(HashMap::new());
            shared_cache
                .lock()
                .insert(first_page_index, first_image.clone());
            if tx
                .send(UgoiraEvent::FrameReady {
                    generation,
                    index: 0,
                    image: first_image,
                })
                .is_err()
            {
                return;
            }

            // 残りのフレームをマルチスレッドで並列抽出・デコードする（同一 page_index は共有）
            let total = meta.frames.len();
            let remaining = total.saturating_sub(1);
            let has_error = AtomicBool::new(false);

            if remaining > 0 {
                let worker_count = std::thread::available_parallelism()
                    .map(|n| n.get().clamp(2, 6))
                    .unwrap_or(4)
                    .min(remaining);
                let next_idx = AtomicUsize::new(1);

                std::thread::scope(|scope| {
                    for _ in 0..worker_count {
                        let archive_ref = &archive;
                        let frames_ref = &meta.frames;
                        let tx_ref = &tx;
                        let cancel_ref = &cancel_flag;
                        let next_idx_ref = &next_idx;
                        let has_error_ref = &has_error;
                        let cache_ref = &shared_cache;

                        scope.spawn(move || loop {
                            if cancel_ref.load(Ordering::Relaxed)
                                || has_error_ref.load(Ordering::Relaxed)
                            {
                                break;
                            }
                            let idx = next_idx_ref.fetch_add(1, Ordering::Relaxed);
                            if idx >= total {
                                break;
                            }
                            let page_idx = frames_ref[idx].page_index;
                            if let Some(cached) = cache_ref.lock().get(&page_idx).cloned() {
                                if tx_ref
                                    .send(UgoiraEvent::FrameReady {
                                        generation,
                                        index: idx,
                                        image: cached,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                                continue;
                            }

                            let bytes = match archive_ref.extract_page_bytes(page_idx) {
                                Ok(b) => b,
                                Err(e) => {
                                    if !cancel_ref.load(Ordering::Relaxed)
                                        && !has_error_ref.swap(true, Ordering::SeqCst)
                                    {
                                        let _ = tx_ref.send(UgoiraEvent::Error {
                                            generation,
                                            message: format!("うごイラ抽出エラー: {}", e),
                                        });
                                    }
                                    break;
                                }
                            };
                            if cancel_ref.load(Ordering::Relaxed)
                                || has_error_ref.load(Ordering::Relaxed)
                            {
                                break;
                            }

                            let image = match decode_bytes_to_visual_frame(
                                &bytes,
                                effective_box,
                                gpu_cap_box,
                            ) {
                                Ok(img) => img,
                                Err(e) => {
                                    if !cancel_ref.load(Ordering::Relaxed)
                                        && !has_error_ref.swap(true, Ordering::SeqCst)
                                    {
                                        let _ = tx_ref.send(UgoiraEvent::Error {
                                            generation,
                                            message: format!("うごイラデコードエラー: {}", e),
                                        });
                                    }
                                    break;
                                }
                            };
                            if cancel_ref.load(Ordering::Relaxed)
                                || has_error_ref.load(Ordering::Relaxed)
                            {
                                break;
                            }
                            cache_ref.lock().insert(page_idx, image.clone());

                            if tx_ref
                                .send(UgoiraEvent::FrameReady {
                                    generation,
                                    index: idx,
                                    image,
                                })
                                .is_err()
                            {
                                break;
                            }
                        });
                    }
                });
            }

            if !cancel_flag.load(Ordering::Relaxed) && !has_error.load(Ordering::Relaxed) {
                let _ = tx.send(UgoiraEvent::Completed { generation });
            }
        });

        Self { cancelled }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for UgoiraLoader {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// 逐次デコードされるうごイラフレーム列とストリーミング再生位置を管理するステート
pub struct UgoiraPlayerState {
    pub generation: u64,
    delays: Vec<Duration>,
    frames: Vec<Option<VisualFrame>>,
    decoded_count: usize,
    pub current_idx: usize,
    pub is_complete: bool,
    pub is_buffering: bool,
    pub loop_running: bool,
    pub error: Option<String>,
    loader: Option<UgoiraLoader>,
}

impl UgoiraPlayerState {
    pub fn new_loading(
        generation: u64,
        archive: Arc<MangaArchive>,
        meta: UgoiraMetadata,
        target_box: Option<(u32, u32)>,
        tx: flume::Sender<UgoiraEvent>,
    ) -> Self {
        let delays: Vec<Duration> = meta
            .frames
            .iter()
            .map(|f| Duration::from_millis(f.delay.max(10)))
            .collect();
        let frame_count = delays.len();
        let loader = UgoiraLoader::start(generation, archive, meta, target_box, tx);
        Self {
            generation,
            delays,
            frames: vec![None; frame_count],
            decoded_count: 0,
            current_idx: 0,
            is_complete: false,
            is_buffering: false,
            loop_running: false,
            error: None,
            loader: Some(loader),
        }
    }

    #[cfg(test)]
    fn new_for_test(generation: u64, delays_ms: &[u64]) -> Self {
        let delays: Vec<Duration> = delays_ms
            .iter()
            .map(|&ms| Duration::from_millis(ms.max(10)))
            .collect();
        let frame_count = delays.len();
        Self {
            generation,
            delays,
            frames: vec![None; frame_count],
            decoded_count: 0,
            current_idx: 0,
            is_complete: false,
            is_buffering: false,
            loop_running: false,
            error: None,
            loader: None,
        }
    }

    pub fn total_frames(&self) -> usize {
        self.frames.len()
    }

    pub fn decoded_count(&self) -> usize {
        self.decoded_count
    }

    pub fn current_image(&self) -> Option<VisualFrame> {
        self.frames.get(self.current_idx).and_then(|o| o.clone())
    }

    /// 保持している GPU サーフェスの中にデバイスロスト等で無効化されたフレームがあるか判定する
    pub fn has_stale_gpu_frame(&self) -> bool {
        self.frames
            .iter()
            .flatten()
            .any(|f| !f.is_valid_for_current_device())
    }

    pub fn current_delay(&self) -> Option<Duration> {
        self.delays.get(self.current_idx).copied()
    }

    /// 到着したフレームをスロットへ格納する。範囲外の場合は回収キューへ流して `false` を返す。
    pub fn insert_frame(
        &mut self,
        index: usize,
        image: VisualFrame,
        gc: &TextureGcQueue,
    ) -> bool {
        let Some(slot) = self.frames.get_mut(index) else {
            image.retire(gc);
            return false;
        };
        if let Some(prev) = slot.replace(image) {
            prev.retire(gc);
        } else {
            self.decoded_count += 1;
        }
        true
    }

    pub fn mark_completed(&mut self) {
        self.is_complete = true;
        self.loader = None;
    }

    pub fn should_start_initial_loop(&self) -> bool {
        !self.loop_running
            && !self.is_buffering
            && self.frames.len() > 1
            && self.frames.first().and_then(|o| o.as_ref()).is_some()
            && self.error.is_none()
    }

    pub fn can_resume_from_buffering(&self) -> bool {
        if !self.is_buffering || self.frames.len() <= 1 {
            return false;
        }
        let next_idx = (self.current_idx + 1) % self.frames.len();
        self.frames.get(next_idx).and_then(|o| o.as_ref()).is_some()
    }

    /// 次フレームが到着済みであれば進み、未到着であればバッファリング状態へ遷移する。
    pub fn advance_if_ready(&mut self) -> AdvanceOutcome {
        let len = self.frames.len();
        if len <= 1 {
            self.loop_running = false;
            self.is_buffering = false;
            return AdvanceOutcome::Stopped;
        }

        let next_idx = (self.current_idx + 1) % len;
        if self.frames[next_idx].is_some() {
            self.current_idx = next_idx;
            self.is_buffering = false;
            return AdvanceOutcome::Advanced(self.delays[next_idx]);
        }

        if !self.is_complete && self.error.is_none() {
            self.is_buffering = true;
            self.loop_running = false;
            return AdvanceOutcome::Buffering;
        }

        // 完了後に欠損がある場合は次の利用可能なフレームへフォールバックする
        for offset in 1..len {
            let candidate = (self.current_idx + offset) % len;
            if self.frames[candidate].is_some() {
                self.current_idx = candidate;
                self.is_buffering = false;
                return AdvanceOutcome::Advanced(self.delays[candidate]);
            }
        }

        self.loop_running = false;
        self.is_buffering = false;
        AdvanceOutcome::Stopped
    }

    pub fn stop(&mut self, gc: &TextureGcQueue) {
        if let Some(loader) = self.loader.take() {
            loader.cancel();
        }
        for frame in self.frames.drain(..).flatten() {
            frame.retire(gc);
        }
        self.delays.clear();
        self.decoded_count = 0;
        self.current_idx = 0;
        self.is_complete = false;
        self.is_buffering = false;
        self.loop_running = false;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::image_util::{bgra_buffer_to_render_image, VisualFrame};
    use crate::ui::image_cache::TextureGcQueue;

    use super::{AdvanceOutcome, UgoiraPlayerState};

    fn dummy_frame() -> VisualFrame {
        VisualFrame::CpuImage(bgra_buffer_to_render_image(1, 1, vec![0, 0, 0, 255]).unwrap())
    }

    #[test]
    fn progressive_streaming_buffers_and_resumes_then_loops() {
        let gc = TextureGcQueue::new();
        let mut st = UgoiraPlayerState::new_for_test(1, &[40, 50, 60]);

        assert!(st.current_image().is_none());
        assert_eq!(st.decoded_count(), 0);
        assert_eq!(st.total_frames(), 3);
        assert!(!st.should_start_initial_loop());

        assert!(st.insert_frame(0, dummy_frame(), &gc));
        assert!(st.current_image().is_some());
        assert_eq!(st.decoded_count(), 1);
        assert!(st.should_start_initial_loop());
        assert_eq!(st.current_delay(), Some(Duration::from_millis(40)));

        st.loop_running = true;
        // フレーム1が未到着ならバッファリングに入る
        assert_eq!(st.advance_if_ready(), AdvanceOutcome::Buffering);
        assert!(st.is_buffering);
        assert!(!st.loop_running);
        assert_eq!(st.current_idx, 0);
        assert!(!st.can_resume_from_buffering());

        // フレーム1の到着で自動再開可能になる
        assert!(st.insert_frame(1, dummy_frame(), &gc));
        assert!(st.can_resume_from_buffering());
        assert_eq!(
            st.advance_if_ready(),
            AdvanceOutcome::Advanced(Duration::from_millis(50))
        );
        assert_eq!(st.current_idx, 1);
        assert!(!st.is_buffering);

        // フレーム2到着・完了後に 1 -> 2 -> 0 と循環する
        assert!(st.insert_frame(2, dummy_frame(), &gc));
        st.mark_completed();
        assert!(st.is_complete);
        assert_eq!(
            st.advance_if_ready(),
            AdvanceOutcome::Advanced(Duration::from_millis(60))
        );
        assert_eq!(st.current_idx, 2);
        assert_eq!(
            st.advance_if_ready(),
            AdvanceOutcome::Advanced(Duration::from_millis(40))
        );
        assert_eq!(st.current_idx, 0);
        assert_eq!(gc.pending_len(), 0);
    }

    #[test]
    fn stop_flushes_all_decoded_frames_to_gc_queue() {
        let gc = TextureGcQueue::new();
        let mut st = UgoiraPlayerState::new_for_test(1, &[40, 50, 60]);

        assert!(st.insert_frame(0, dummy_frame(), &gc));
        assert!(st.insert_frame(2, dummy_frame(), &gc));
        assert_eq!(st.decoded_count(), 2);

        st.stop(&gc);
        assert_eq!(gc.pending_len(), 2);
        assert_eq!(st.decoded_count(), 0);
        assert!(st.current_image().is_none());
    }
}
