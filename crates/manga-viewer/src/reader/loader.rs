use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use gpui::*;
use manga_core::archive::is_video_entry;
use manga_core::{
    classify_front_matter_with_video, FrontMatterSpec, LibraryManager, MangaArchive,
    SupportedFormat,
};

use super::{PrefetchJob, ReaderEvent, ReaderView, PREFETCH_AHEAD, PREFETCH_BEHIND};
use crate::i18n;
use crate::media::wmf_player::{WmfVideoPlayer, WmfVideoSource};

impl ReaderView {
    pub(super) fn spawn_dimension_scan(
        &mut self,
        gen_id: u64,
        #[cfg_attr(not(feature = "perf-log"), allow(unused_variables))] req_id: u64,
        archive: Arc<MangaArchive>,
        cx: &mut Context<Self>,
    ) {
        let pending_indices: Vec<usize> = self
            .dimensions
            .iter()
            .enumerate()
            .filter_map(|(i, d)| d.is_none().then_some(i))
            .collect();
        if pending_indices.is_empty() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.dimension_scan_cancel = Some(Arc::clone(&cancel));
        let gen_ref = Arc::clone(&self.generation);
        #[cfg(feature = "perf-log")]
        let ext_for_log = self
            .book_path
            .as_deref()
            .map(crate::platform::perf_log::safe_ext)
            .unwrap_or_else(|| "unknown".to_string());
        cx.spawn(async move |this, cx| {
            let mut cursor = 0usize;
            let mut is_first_chunk = true;
            while cursor < pending_indices.len() {
                if cancel.load(Ordering::Relaxed) || gen_ref.load(Ordering::SeqCst) != gen_id {
                    break;
                }
                let chunk_len = if is_first_chunk { 16 } else { 48 };
                is_first_chunk = false;
                let end = (cursor + chunk_len).min(pending_indices.len());
                let indices: Vec<usize> = pending_indices[cursor..end].to_vec();
                cursor = end;

                let archive_chunk = Arc::clone(&archive);
                let cancel_chunk = Arc::clone(&cancel);
                #[cfg(feature = "perf-log")]
                let gen_ref_chunk = Arc::clone(&gen_ref);
                #[cfg(feature = "perf-log")]
                let ext_chunk = ext_for_log.clone();
                let dims = cx
                    .background_executor()
                    .spawn(async move {
                        #[cfg(feature = "perf-log")]
                        let _perf_dim_t0 = std::time::Instant::now();
                        let res = archive_chunk
                            .get_dimensions_batch_with_cancel(&indices, Some(&cancel_chunk));
                        #[cfg(feature = "perf-log")]
                        if let Ok(ref v) = res {
                            let canceled = cancel_chunk.load(Ordering::Relaxed)
                                || gen_ref_chunk.load(Ordering::SeqCst) != gen_id;
                            crate::platform::perf_log::record_span(
                                "dim_batch",
                                _perf_dim_t0.elapsed(),
                                &format!(
                                    "{{\"count\":{},\"req_id\":{req_id},\"ext\":\"{ext_chunk}\",\"canceled\":{canceled}}}",
                                    v.len()
                                ),
                            );
                        }
                        res
                    })
                    .await;

                if let Ok(dims) = dims {
                    if dims.is_empty() {
                        continue;
                    }
                    let alive = this
                        .update(cx, |view, cx| {
                            if cancel.load(Ordering::Relaxed)
                                || gen_ref.load(Ordering::SeqCst) != gen_id
                            {
                                return;
                            }
                            let prev_spreads = view.spreads.clone();
                            let prev_idx = view.current_spread_idx;
                            let prev_cur_dims: Vec<Option<manga_core::ImageDimension>> = prev_spreads
                                .get(prev_idx)
                                .map(|s| {
                                    s.page_indices()
                                        .into_iter()
                                        .map(|p| view.dimensions.get(p).copied().flatten())
                                        .collect()
                                })
                                .unwrap_or_default();

                            for (idx, dim) in dims {
                                view.record_fallback_dimension(dim);
                                if let Some(slot) = view.dimensions.get_mut(idx) {
                                    *slot = Some(dim);
                                }
                            }
                            view.recompute_spreads();
                            let new_cur_dims: Vec<Option<manga_core::ImageDimension>> = view
                                .spreads
                                .get(view.current_spread_idx)
                                .map(|s| {
                                    s.page_indices()
                                        .into_iter()
                                        .map(|p| view.dimensions.get(p).copied().flatten())
                                        .collect()
                                })
                                .unwrap_or_default();
                            if view.spreads != prev_spreads
                                || view.current_spread_idx != prev_idx
                                || new_cur_dims != prev_cur_dims
                            {
                                view.sync_media_or_prefetch();
                                cx.notify();
                            }
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }
            }
        })
        .detach();
    }

    pub(super) fn spawn_front_matter_detection(
        &mut self,
        gen_id: u64,
        archive: Arc<MangaArchive>,
        cx: &mut Context<Self>,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        self.front_matter_cancel = Some(Arc::clone(&cancel));
        let gen_ref = Arc::clone(&self.generation);
        let video_pages = self.video_pages.clone();
        let total = self.total_pages;
        let book_path = self.book_path.clone();
        let cache_dir = self.config_manager.lock().effective_cache_dir();

        cx.spawn(async move |this, cx| {
            let detected = cx
                .background_executor()
                .spawn(async move {
                    if cancel_bg.load(Ordering::Relaxed) {
                        return None;
                    }
                    let res = classify_front_matter_with_video(total, &video_pages, |idx| {
                        if cancel_bg.load(Ordering::Relaxed) {
                            return None;
                        }
                        archive.extract_page_bytes(idx).ok()
                    })?;
                    if !cancel_bg.load(Ordering::Relaxed) {
                        if let Some(ref p) = book_path {
                            let _cache_guard = crate::shelf::thumbnail_worker::read_cache_op_guard();
                            if let Ok((store, key)) = resolve_book_store_and_key(&cache_dir, p) {
                                let _ = store.set_book_front_matter(&key, res.spec);
                            }
                        }
                    }
                    Some(res)
                })
                .await;

            if let Some(res) = detected {
                let _ = this.update(cx, |view, cx| {
                    if cancel.load(Ordering::Relaxed)
                        || gen_ref.load(Ordering::SeqCst) != gen_id
                    {
                        return;
                    }
                    for (idx, dim) in &res.scanned_dimensions {
                        view.record_fallback_dimension(*dim);
                        if let Some(slot) = view.dimensions.get_mut(*idx) {
                            if slot.is_none() {
                                *slot = Some(*dim);
                            }
                        }
                    }
                    if view.front_matter.is_none() {
                        view.front_matter = Some(res.spec);
                        view.recompute_spreads();
                        view.sync_media_or_prefetch();
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn sync_media_or_prefetch(&mut self) {
        if self.is_opening_book || self.ugoira_state.is_some() {
            return;
        }
        let Some(archive) = self.archive.clone() else {
            return;
        };
        let Some(spread) = self.spreads.get(self.current_spread_idx).cloned() else {
            return;
        };

        // 動画ページが現在スプレッドにある場合は WMF プレイヤーを起動
        let active_video_page = spread
            .page_indices()
            .into_iter()
            .find(|&p| archive.entries().get(p).is_some_and(|e| is_video_entry(&e.name)));

        if let Some(vp) = active_video_page {
            if self.video_page_idx != Some(vp) {
                self.stop_video();
                self.video_page_idx = Some(vp);
                let is_single = self
                    .book_path
                    .as_ref()
                    .and_then(SupportedFormat::from_path)
                    .is_some_and(SupportedFormat::is_single_video);

                self.video_gen = self.video_gen.wrapping_add(1);
                let v_gen = self.video_gen;
                if is_single {
                    if let Some(path) = self.book_path.clone() {
                        self.video_player = Some(WmfVideoPlayer::start(
                            v_gen,
                            WmfVideoSource::File(path),
                            Arc::clone(&self.video_target_box),
                            self.video_tx.clone(),
                        ));
                    }
                } else {
                    self.video_player = Some(WmfVideoPlayer::start(
                        v_gen,
                        WmfVideoSource::ArchivePage {
                            archive: Arc::clone(&archive),
                            page_index: vp,
                        },
                        Arc::clone(&self.video_target_box),
                        self.video_tx.clone(),
                    ));
                }
            }
        } else {
            self.stop_video();
        }

        // 静止画ページの有界プール先読みデコード（バイト予算超過によるスラッシングを防止）
        let current_pages = spread.page_indices();
        let current_set: HashSet<usize> = current_pages.iter().copied().collect();
        let min_p = current_pages.iter().copied().min().unwrap_or(0);
        let max_p = current_pages.iter().copied().max().unwrap_or(0);

        let mut planned_bytes: u64 = 0;
        let estimate_page_bytes = |page_idx: usize, desired_box: Option<(u32, u32)>| -> u64 {
            if let Some(frame) = self.page_cache.get(&page_idx) {
                return frame.estimated_bytes();
            }
            if let Some(Some(dim)) = self.dimensions.get(page_idx) {
                let (w, h) = super::expected_fitted_dimensions(*dim, desired_box);
                return (w as u64).saturating_mul(h as u64).saturating_mul(4);
            }
            0
        };

        let mut targets: Vec<(usize, Option<(u32, u32)>)> = Vec::new();
        for p in current_pages {
            let desired_box = self.target_box_for_page(p);
            planned_bytes = planned_bytes.saturating_add(estimate_page_bytes(p, desired_box));
            targets.push((p, desired_box));
        }
        for offset in 1..=PREFETCH_AHEAD {
            let p = max_p + offset;
            if p < self.total_pages {
                let desired_box = self.target_box_for_page(p);
                let est = estimate_page_bytes(p, desired_box);
                if planned_bytes.saturating_add(est) > super::PAGE_CACHE_MAX_BYTES {
                    break;
                }
                planned_bytes = planned_bytes.saturating_add(est);
                targets.push((p, desired_box));
            }
        }
        for offset in 1..=PREFETCH_BEHIND {
            if let Some(p) = min_p.checked_sub(offset) {
                let desired_box = self.target_box_for_page(p);
                let est = estimate_page_bytes(p, desired_box);
                if planned_bytes.saturating_add(est) > super::PAGE_CACHE_MAX_BYTES {
                    break;
                }
                planned_bytes = planned_bytes.saturating_add(est);
                targets.push((p, desired_box));
            }
        }

        let active_targets: HashSet<usize> = targets.iter().map(|&(p, _)| p).collect();
        let gen_id = self.generation.load(Ordering::SeqCst);
        let mut jobs = Vec::new();
        for (page_idx, desired_box) in targets {
            let is_cached_fresh = if let Some(cached) = self.page_cache.get(&page_idx) {
                super::is_cached_frame_fresh_for_box(
                    cached,
                    self.page_cache_phys_size.get(&page_idx).copied().flatten(),
                    self.dimensions.get(page_idx).copied().flatten(),
                    desired_box,
                )
            } else {
                false
            };
            if is_cached_fresh || self.prefetch_queue.is_in_flight(gen_id, page_idx) {
                continue;
            }
            if archive
                .entries()
                .get(page_idx)
                .is_some_and(|e| is_video_entry(&e.name))
            {
                continue;
            }
            self.loading_pages.insert(page_idx);
            jobs.push(PrefetchJob {
                gen_id,
                archive: Arc::clone(&archive),
                page_idx,
                is_current: current_set.contains(&page_idx),
                target_box: desired_box,
            });
        }
        let queued_pages: HashSet<usize> = jobs.iter().map(|j| j.page_idx).collect();
        for dropped in self
            .prefetch_queue
            .replace_jobs(gen_id, active_targets, jobs)
        {
            if !queued_pages.contains(&dropped) && !self.prefetch_queue.is_in_flight(gen_id, dropped)
            {
                self.loading_pages.remove(&dropped);
            }
        }
    }

    pub(super) fn spawn_book_store_update(
        &self,
        f: impl FnOnce(&manga_core::store::FolderRedbStore, &str) + Send + 'static,
    ) {
        let Some(path) = self.book_path.clone() else {
            return;
        };
        let cache_dir = self.config_manager.lock().effective_cache_dir();
        let tx = BOOK_STORE_TX.get_or_init(|| {
            let (tx, rx) = flume::unbounded::<Box<dyn FnOnce() + Send + 'static>>();
            std::thread::spawn(move || {
                while let Ok(task) = rx.recv() {
                    task();
                }
            });
            tx
        });
        let _ = tx.send(Box::new(move || {
            let _cache_guard = crate::shelf::thumbnail_worker::read_cache_op_guard();
            if let Ok((store, key)) = resolve_book_store_and_key(&cache_dir, &path) {
                f(&store, &key);
                if let Ok(meta) = std::fs::metadata(&path) {
                    let file_size = meta.len();
                    let modified_time = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let _ = store.update_book_settings(&key, |s| {
                        s.file_size = Some(file_size);
                        s.modified_time = Some(modified_time);
                    });
                }
            }
        }));
    }

    pub(super) fn persist_front_matter(&self, spec: FrontMatterSpec) {
        self.spawn_book_store_update(move |store, key| {
            let _ = store.set_book_front_matter(key, spec);
        });
    }

    pub(super) fn persist_view_mode(&self) {
        let mode = self.view_mode;
        self.spawn_book_store_update(move |store, key| {
            let _ = store.set_book_view_mode(key, mode);
        });
    }

    pub(super) fn set_page_as_cover(&mut self, page_idx: usize, cx: &mut Context<Self>) {
        let Some(path) = self.book_path.clone() else {
            return;
        };
        let Some(archive) = self.archive.clone() else {
            return;
        };
        let cache_dir = self.config_manager.lock().effective_cache_dir();

        if archive
            .entries()
            .get(page_idx)
            .is_some_and(|e| is_video_entry(&e.name))
        {
            self.emit_event(
                ReaderEvent::ShowToast {
                    message: i18n::t().reader_video_no_cover.to_string(),
                    is_error: true,
                },
                cx,
            );
            return;
        }

        let total = archive.entries().len();
        let is_ugoira = archive.ugoira_metadata().is_some();
        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let res = archive
                .generate_page_thumbnail(page_idx, 240, 340)
                .map_err(|e| e.to_string())
                .and_then(|jpeg| {
                    let mt = if is_ugoira { 2 } else { 0 };
                    let _cache_guard = crate::shelf::thumbnail_worker::read_cache_op_guard();
                    let tok = LibraryManager::save_thumbnail_bytes_with_options(
                        &path,
                        &cache_dir,
                        &jpeg,
                        Some(total as u32),
                        Some(mt),
                    )
                    .map_err(|e| e.to_string())?;
                    Ok((path, jpeg, tok))
                });
            let _ = tx.send(res);
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |view, cx| match res {
                    Ok((book_path, jpeg_bytes, token_path)) => {
                        view.emit_event(
                            ReaderEvent::CoverUpdated {
                                book_path,
                                jpeg_bytes,
                                token_path,
                            },
                            cx,
                        );
                        view.emit_event(
                            ReaderEvent::ShowToast {
                                message: i18n::fmt_cover_set_toast(page_idx + 1),
                                is_error: false,
                            },
                            cx,
                        );
                        cx.notify();
                    }
                    Err(e) => {
                        view.emit_event(
                            ReaderEvent::ShowToast {
                                message: format!("{}: {}", i18n::t().reader_set_cover_failed_prefix, e),
                                is_error: true,
                            },
                            cx,
                        );
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

static BOOK_STORE_TX: std::sync::OnceLock<flume::Sender<Box<dyn FnOnce() + Send + 'static>>> =
    std::sync::OnceLock::new();

/// 常駐 `BOOK_STORE_TX` スレッドに投入済みの `.redb` 更新タスクがすべて完了するまで待機する。
/// キャッシュ削除・保存先変更前に呼び出し、非同期保持による共有違反・`DatabaseAlreadyOpen` を防ぐ。
pub(crate) fn flush_book_store_updates() {
    let Some(tx) = BOOK_STORE_TX.get() else {
        return;
    };
    let (done_tx, done_rx) = flume::bounded::<()>(1);
    if tx
        .send(Box::new(move || {
            let _ = done_tx.send(());
        }))
        .is_ok()
    {
        let _ = done_rx.recv_timeout(std::time::Duration::from_secs(5));
    }
}

fn compute_book_db_and_key(cache_dir: &Path, path: &Path) -> Result<(PathBuf, String), String> {
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy())
        .ok_or_else(|| "Invalid path".to_string())?;
    let parent = path.parent().ok_or_else(|| "No parent dir".to_string())?;
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let file_size = meta.len();
    let modified_time = meta
        .modified()
        .map_err(|e| e.to_string())?
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let thumb_key = LibraryManager::compute_thumbnail_key(&file_name, file_size, modified_time);
    let folder_hash = LibraryManager::get_folder_hash(parent);
    let db_path = LibraryManager::get_cache_file_by_hash(cache_dir, &folder_hash);
    Ok((db_path, thumb_key))
}

pub(super) fn resolve_book_store_and_key(
    cache_dir: &Path,
    path: &Path,
) -> Result<(Arc<manga_core::store::FolderRedbStore>, String), String> {
    let (db_path, thumb_key) = compute_book_db_and_key(cache_dir, path)?;
    let store =
        manga_core::store::get_or_create_redb_store(&db_path).map_err(|e| e.to_string())?;
    Ok((store, thumb_key))
}

pub(super) fn load_book_settings_from_store(
    cache_dir: &Path,
    path: &Path,
) -> Option<manga_core::store::BookSettings> {
    let (db_path, thumb_key) = compute_book_db_and_key(cache_dir, path).ok()?;
    let _cache_guard = crate::shelf::thumbnail_worker::read_cache_op_guard();
    let store = manga_core::store::get_existing_redb_store(&db_path)?;
    store.get_book_settings(&thumb_key)
}
