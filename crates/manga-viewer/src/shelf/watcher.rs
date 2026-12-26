use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::*;
use manga_core::{BookNameParser, LibraryManager, MangaBookItem, ShelfChangeEvent, ShelfWatcher};

use crate::i18n;
use super::ShelfView;

enum WatcherMessage {
    WatchFailed,
    Batch {
        needs_rescan: bool,
        removed: Vec<PathBuf>,
        upserted: Vec<ResolvedUpsert>,
    },
}

struct ResolvedUpsert {
    path: PathBuf,
    file_size: u64,
    modified_time: u64,
}

fn resolve_watcher_events(events: Vec<ShelfChangeEvent>) -> WatcherMessage {
    let mut needs_rescan = false;
    let mut removed = Vec::new();
    let mut upserted = Vec::new();

    for ev in events {
        match ev {
            ShelfChangeEvent::RescanRequired => {
                needs_rescan = true;
                break;
            }
            ShelfChangeEvent::Removed(p) => {
                removed.push(p);
            }
            ShelfChangeEvent::Upserted(p) => {
                if let Ok(meta) = std::fs::metadata(&p) {
                    if !meta.is_file() {
                        continue;
                    }
                    let modified_time = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    upserted.push(ResolvedUpsert {
                        path: p,
                        file_size: meta.len(),
                        modified_time,
                    });
                }
            }
        }
    }

    WatcherMessage::Batch {
        needs_rescan,
        removed,
        upserted,
    }
}

impl ShelfView {
    pub(super) fn restart_watcher(&mut self, folder: PathBuf, f_gen: u64, cx: &mut Context<Self>) {
        if !self.enable_watcher {
            if let Some(stop) = self.watcher_stop.take() {
                stop.store(true, Ordering::Relaxed);
            }
            return;
        }
        if let Some(stop) = self.watcher_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.watcher_stop = Some(Arc::clone(&stop));
        let folder_gen_ref = Arc::clone(&self.folder_gen);

        let (tx, rx) = flume::unbounded::<WatcherMessage>();
        std::thread::spawn(move || {
            let Ok(watcher) = ShelfWatcher::watch(&folder) else {
                let _ = tx.send(WatcherMessage::WatchFailed);
                return;
            };
            while !stop.load(Ordering::Relaxed) && folder_gen_ref.load(Ordering::SeqCst) == f_gen {
                if let Ok(events) = watcher
                    .receiver()
                    .recv_timeout(std::time::Duration::from_millis(300))
                {
                    if !events.is_empty() {
                        let msg = resolve_watcher_events(events);
                        if tx.send(msg).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv_async().await {
                let ok = this
                    .update(cx, |view, cx| {
                        if view.folder_gen.load(Ordering::SeqCst) != f_gen {
                            return;
                        }
                        match msg {
                            WatcherMessage::WatchFailed => {
                                view.pending_toast = Some((
                                    i18n::t().shelf_watcher_disabled.to_string(),
                                    false,
                                ));
                                cx.notify();
                            }
                            WatcherMessage::Batch {
                                needs_rescan,
                                removed,
                                upserted,
                            } => {
                                view.apply_resolved_watcher_batch(
                                    needs_rescan,
                                    removed,
                                    upserted,
                                    cx,
                                );
                            }
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_resolved_watcher_batch(
        &mut self,
        needs_rescan: bool,
        removed: Vec<PathBuf>,
        upserted: Vec<ResolvedUpsert>,
        cx: &mut Context<Self>,
    ) {
        if self.is_importing_drop || self.is_running_batch_op {
            return;
        }
        if let Some(at) = self.last_internal_fs_action_at {
            if at.elapsed() < Duration::from_millis(1200) {
                return;
            }
        }
        if self.is_reader_active.load(Ordering::Relaxed) {
            self.pending_watcher_rescan = true;
            return;
        }

        if needs_rescan {
            self.reload_current_folder(cx);
            return;
        }

        let mut changed = false;
        for p in removed {
            let before = self.all_books.len();
            self.all_books.retain(|b| b.path != p);
            if self.all_books.len() != before {
                self.thumbnails.remove(&p);
                self.failed_thumbs.remove(&p);
                self.queued_thumbs.remove(&p);
                self.queued_uncached.remove(&p);
                changed = true;
            }
        }
        if changed {
            self.report_thumb_cache_perf();
        }

        let prev_selected_path = self
            .selected_index
            .and_then(|sel| self.filtered_indices.get(sel).copied())
            .and_then(|idx| self.all_books.get(idx))
            .map(|b| b.path.clone());

        for upsert in upserted {
            let p = upsert.path;
            let file_name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let unchanged = self.all_books.iter().any(|b| {
                b.path == p
                    && b.file_size == upsert.file_size
                    && b.modified_time == upsert.modified_time
            });
            if unchanged {
                continue;
            }
            self.thumbnails.remove(&p);
            self.report_thumb_cache_perf();
            self.failed_thumbs.remove(&p);
            self.queued_thumbs.remove(&p);
            self.queued_uncached.remove(&p);
            let is_video = manga_core::SupportedFormat::from_path(&p)
                .is_some_and(manga_core::SupportedFormat::is_single_video);
            let item = MangaBookItem {
                path: p.clone(),
                file_name: file_name.clone(),
                metadata: BookNameParser::parse_fast(&file_name),
                file_size: upsert.file_size,
                modified_time: upsert.modified_time,
                page_count: if is_video { Some(1) } else { None },
                media_type: if is_video {
                    manga_core::MediaType::Video as u8
                } else {
                    0
                },
                thumbnail_path: None,
                cover_dhash: None,
            };
            if let Some(slot) = self.all_books.iter_mut().find(|b| b.path == p) {
                *slot = item;
            } else {
                self.all_books.push(item);
            }
            changed = true;
        }

        if changed {
            let sort_order = self.current_sort_order();
            LibraryManager::sort_books(&mut self.all_books, sort_order);
            self.refresh_duplicates_if_active();
            self.rebuild_filtered_indices(cx);
            if let Some(sel_path) = prev_selected_path {
                self.selected_index = self.filtered_indices.iter().position(|&idx| {
                    self.all_books
                        .get(idx)
                        .is_some_and(|b| b.path == sel_path)
                });
            }
            if self.pregen_modal.is_none() {
                self.resume_thumbnail_batch_if_needed();
            }
            cx.notify();
        }
    }
}
