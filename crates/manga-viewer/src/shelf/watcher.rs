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
            ShelfChangeEvent::Upserted { path, metadata } => {
                let resolved_meta = match metadata {
                    Some((sz, mtime)) => Some((sz, mtime)),
                    None => std::fs::metadata(&path).ok().and_then(|meta| {
                        if !meta.is_file() {
                            return None;
                        }
                        let mtime = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        Some((meta.len(), mtime))
                    }),
                };
                if let Some((file_size, modified_time)) = resolved_meta {
                    upserted.push(ResolvedUpsert {
                        path,
                        file_size,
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
        // 内部 FS 操作中・直後の 1.2 秒間はイベントを単一キューへ集約して遅延再検証する。
        // 発火順序逆転による現存ファイル誤削除・幽霊復活・タイマー乱立を防ぎつつ外部変更を取りこぼさない。
        let defer_delay = if self.is_importing_drop || self.is_running_batch_op {
            Some(Duration::from_millis(300))
        } else if let Some(at) = self.last_internal_fs_action_at {
            let window = Duration::from_millis(1200);
            at.elapsed()
                .lt(&window)
                .then(|| window.saturating_sub(at.elapsed()) + Duration::from_millis(50))
        } else {
            None
        };
        if let Some(delay) = defer_delay {
            enqueue_deferred_watcher_events(
                &mut self.deferred_watcher_rescan,
                &mut self.deferred_watcher_paths,
                needs_rescan,
                removed,
                upserted,
            );
            if !self.deferred_watcher_scheduled {
                self.deferred_watcher_scheduled = true;
                let f_gen = self.folder_gen.load(Ordering::SeqCst);
                let folder_gen_ref = Arc::clone(&self.folder_gen);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    if folder_gen_ref.load(Ordering::SeqCst) != f_gen {
                        return;
                    }
                    let pending = this
                        .update(cx, |view, _| {
                            if view.folder_gen.load(Ordering::SeqCst) != f_gen {
                                return None;
                            }
                            view.deferred_watcher_scheduled = false;
                            let rescan = std::mem::take(&mut view.deferred_watcher_rescan);
                            let paths = std::mem::take(&mut view.deferred_watcher_paths);
                            Some((rescan, paths))
                        })
                        .ok()
                        .flatten();
                    let Some((rescan, paths)) = pending else {
                        return;
                    };
                    if rescan {
                        let _ = this.update(cx, |view, cx| {
                            if view.folder_gen.load(Ordering::SeqCst) == f_gen {
                                view.apply_resolved_watcher_batch(true, Vec::new(), Vec::new(), cx);
                            }
                        });
                        return;
                    }
                    if paths.is_empty() {
                        return;
                    }
                    // 再生時はディスク上の現在状態を再確認し、古い Removed/Upserted の誤反映を防ぐ
                    let (re_removed, re_upserted) = cx
                        .background_executor()
                        .spawn(async move { re_stat_deferred_paths(paths) })
                        .await;
                    if folder_gen_ref.load(Ordering::SeqCst) != f_gen {
                        return;
                    }
                    let _ = this.update(cx, |view, cx| {
                        if view.folder_gen.load(Ordering::SeqCst) == f_gen {
                            view.apply_resolved_watcher_batch(false, re_removed, re_upserted, cx);
                        }
                    });
                })
                .detach();
            }
            return;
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
                self.active_priority_uncached.remove(&p);
                self.selected_paths.remove(&p);
                if self.selection_anchor.as_deref() == Some(p.as_path()) {
                    self.selection_anchor = None;
                }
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
            self.active_priority_uncached.remove(&p);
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
            self.status_text = i18n::fmt_book_count(
                self.all_books.len(),
                &super::format_thousands(self.all_books.len()),
            );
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

fn enqueue_deferred_watcher_events(
    deferred_rescan: &mut bool,
    deferred_paths: &mut std::collections::HashSet<PathBuf>,
    needs_rescan: bool,
    removed: Vec<PathBuf>,
    upserted: Vec<ResolvedUpsert>,
) {
    if needs_rescan {
        *deferred_rescan = true;
        deferred_paths.clear();
    } else if !*deferred_rescan {
        for p in removed {
            deferred_paths.insert(p);
        }
        for u in upserted {
            deferred_paths.insert(u.path);
        }
    }
}

fn re_stat_deferred_paths(
    paths: std::collections::HashSet<PathBuf>,
) -> (Vec<PathBuf>, Vec<ResolvedUpsert>) {
    let mut rem = Vec::new();
    let mut ups = Vec::new();
    for p in paths {
        match std::fs::metadata(&p) {
            Ok(meta) if meta.is_file() => {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                ups.push(ResolvedUpsert {
                    path: p,
                    file_size: meta.len(),
                    modified_time: mtime,
                });
            }
            Ok(_) => rem.push(p),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                rem.push(p);
            }
            Err(_) => {}
        }
    }
    (rem, ups)
}

#[cfg(test)]
mod tests {
    use super::{enqueue_deferred_watcher_events, re_stat_deferred_paths, ResolvedUpsert};
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    #[test]
    fn deferred_watcher_queue_coalesces_and_prefers_rescan() {
        let mut rescan = false;
        let mut paths = HashSet::new();

        enqueue_deferred_watcher_events(
            &mut rescan,
            &mut paths,
            false,
            vec![PathBuf::from("a.zip")],
            vec![
                ResolvedUpsert {
                    path: PathBuf::from("a.zip"),
                    file_size: 10,
                    modified_time: 1,
                },
                ResolvedUpsert {
                    path: PathBuf::from("b.zip"),
                    file_size: 20,
                    modified_time: 2,
                },
            ],
        );
        assert!(!rescan);
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(Path::new("a.zip")));
        assert!(paths.contains(Path::new("b.zip")));

        enqueue_deferred_watcher_events(&mut rescan, &mut paths, true, Vec::new(), Vec::new());
        assert!(rescan);
        assert!(paths.is_empty());

        enqueue_deferred_watcher_events(
            &mut rescan,
            &mut paths,
            false,
            vec![PathBuf::from("c.zip")],
            Vec::new(),
        );
        assert!(rescan);
        assert!(paths.is_empty());
    }

    #[test]
    fn re_stat_deferred_paths_reflects_current_disk_state() {
        let dir = tempfile::tempdir().unwrap();
        let existing_file = dir.path().join("present.zip");
        let missing_file = dir.path().join("missing.zip");
        let sub_dir = dir.path().join("folder.zip");
        std::fs::write(&existing_file, b"hello world").unwrap();
        std::fs::create_dir_all(&sub_dir).unwrap();

        let paths: HashSet<PathBuf> = [
            existing_file.clone(),
            missing_file.clone(),
            sub_dir.clone(),
        ]
        .into_iter()
        .collect();
        let (removed, upserted) = re_stat_deferred_paths(paths);

        assert_eq!(upserted.len(), 1);
        assert_eq!(upserted[0].path, existing_file);
        assert_eq!(upserted[0].file_size, 11);
        assert_eq!(removed.len(), 2);
        assert!(removed.contains(&missing_file));
        assert!(removed.contains(&sub_dir));
    }
}
