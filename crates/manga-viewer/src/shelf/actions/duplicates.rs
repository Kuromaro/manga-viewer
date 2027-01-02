use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui::*;
use manga_core::detect_duplicate_books;

use super::super::ShelfView;
use crate::shelf::dialogs::{
    DuplicatePreGenAction, DuplicatePreGenFocus, DuplicatePreGenModalState,
};
use crate::shelf::thumbnail_worker::{
    spawn_cached_thumbnails_loader, spawn_duplicate_pregen_worker, PreGenProgressEvent,
};

impl ShelfView {
    pub(in crate::shelf) fn toggle_duplicate_mode(&mut self, cx: &mut Context<Self>) {
        if self.is_checking_duplicates {
            return;
        }
        if self.duplicate_mode {
            self.duplicate_mode = false;
            self.duplicate_result = None;
            self.rebuild_filtered_indices(cx);
            cx.notify();
            return;
        }

        let uncached_count = self
            .all_books
            .iter()
            .filter(|b| b.thumbnail_path.is_none() && !self.failed_thumbs.contains(&b.path))
            .count();

        if uncached_count > 0 {
            self.pregen_modal = Some(DuplicatePreGenModalState {
                total_books: self.all_books.len(),
                pending_count: uncached_count,
                processed_count: 0,
                failed_count: 0,
                is_generating: false,
                is_cancelling: false,
                focused_button: DuplicatePreGenFocus::Start,
            });
            cx.notify();
            return;
        }

        self.run_duplicate_detection(cx);
    }

    pub(in crate::shelf) fn handle_pregen_action(
        &mut self,
        action: DuplicatePreGenAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            DuplicatePreGenAction::Close => {
                if self
                    .pregen_modal
                    .as_ref()
                    .is_some_and(|m| m.is_generating)
                {
                    return;
                }
                self.pregen_modal = None;
                self.focus(window, cx);
                cx.notify();
            }
            DuplicatePreGenAction::CancelGeneration => {
                if let Some(flag) = &self.pregen_cancel_flag {
                    flag.store(true, Ordering::SeqCst);
                }
                if let Some(m) = &mut self.pregen_modal {
                    m.is_cancelling = true;
                }
                cx.notify();
            }
            DuplicatePreGenAction::StartGeneration => {
                let targets: Vec<manga_core::BatchThumbnailTarget> = self
                    .all_books
                    .iter()
                    .filter(|b| b.thumbnail_path.is_none() && !self.failed_thumbs.contains(&b.path))
                    .map(|b| manga_core::BatchThumbnailTarget {
                        path: b.path.clone(),
                        file_size: b.file_size,
                        modified_time: b.modified_time,
                    })
                    .collect();

                if targets.is_empty() {
                    self.pregen_modal = None;
                    self.run_duplicate_detection(cx);
                    return;
                }

                // 通常表示のバックグラウンドバッチを一旦打ち切り、専用進捗モードへ切り替え
                self.batch_gen.fetch_add(1, Ordering::SeqCst);
                self.queued_thumbs.clear();
                self.queued_uncached.clear();

                let cancel_flag = Arc::new(AtomicBool::new(false));
                self.pregen_cancel_flag = Some(Arc::clone(&cancel_flag));
                self.pregen_modal = Some(DuplicatePreGenModalState {
                    total_books: self.all_books.len(),
                    pending_count: targets.len(),
                    processed_count: 0,
                    failed_count: 0,
                    is_generating: true,
                    is_cancelling: false,
                    focused_button: DuplicatePreGenFocus::Cancel,
                });
                cx.notify();

                let f_gen = self.folder_gen.load(Ordering::SeqCst);
                let cache_dir = self.effective_cache_dir();
                spawn_duplicate_pregen_worker(
                    f_gen,
                    Arc::clone(&self.folder_gen),
                    cancel_flag,
                    cache_dir,
                    targets,
                    self.pregen_tx.clone(),
                );
            }
        }
    }

    pub(in crate::shelf) fn handle_pregen_progress(&mut self, ev: PreGenProgressEvent, cx: &mut Context<Self>) {
        let cur_gen = self.folder_gen.load(Ordering::SeqCst);
        match ev {
            PreGenProgressEvent::ItemReady {
                folder_gen,
                book_path,
                item,
                render_image,
            } => {
                if folder_gen != cur_gen {
                    if let Some(img) = render_image {
                        self.gc.push(img);
                    }
                    return;
                }
                self.apply_batch_item_to_book(&book_path, &item);
                if let Some(img) = render_image {
                    self.thumbnails.insert(book_path, img);
                    self.report_thumb_cache_perf();
                } else if self.is_book_near_visible(&book_path)
                    && !self.thumbnails.contains_key(&book_path)
                    && !item.thumbnail_path.is_empty()
                    && self.queued_thumbs.insert(book_path.clone())
                {
                    spawn_cached_thumbnails_loader(
                        cur_gen,
                        Arc::clone(&self.folder_gen),
                        self.effective_cache_dir(),
                        vec![(book_path, item.thumbnail_path)],
                        self.thumb_tx.clone(),
                    );
                }
                if let Some(m) = &mut self.pregen_modal {
                    m.processed_count += 1;
                }
                cx.notify();
            }
            PreGenProgressEvent::ItemFailed {
                folder_gen,
                book_path,
            } => {
                if folder_gen != cur_gen {
                    return;
                }
                self.failed_thumbs.insert(book_path);
                if let Some(m) = &mut self.pregen_modal {
                    m.processed_count += 1;
                    m.failed_count += 1;
                }
                cx.notify();
            }
            PreGenProgressEvent::Completed {
                folder_gen,
                cancelled,
            } => {
                if folder_gen != cur_gen {
                    return;
                }
                self.pregen_cancel_flag = None;
                self.pregen_modal = None;
                self.refresh_thumbnail_progress_cache();
                if !cancelled {
                    self.run_duplicate_detection(cx);
                } else {
                    self.resume_thumbnail_batch_if_needed();
                    cx.notify();
                }
            }
        }
    }

    pub(in crate::shelf) fn run_duplicate_detection(&mut self, cx: &mut Context<Self>) {
        let books = self.all_books.clone();
        let books_snapshot: Vec<PathBuf> = books.iter().map(|b| b.path.clone()).collect();
        let f_gen = self.folder_gen.load(Ordering::SeqCst);
        let folder_gen_ref = Arc::clone(&self.folder_gen);
        self.is_checking_duplicates = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { detect_duplicate_books(&books, 5) })
                .await;

            let _ = this.update(cx, |view, cx| {
                if folder_gen_ref.load(Ordering::SeqCst) != f_gen {
                    return;
                }
                let unchanged = view.all_books.len() == books_snapshot.len()
                    && view
                        .all_books
                        .iter()
                        .zip(&books_snapshot)
                        .all(|(b, p)| b.path == *p);
                if !unchanged {
                    // 解析中に同一フォルダ内でソート・追加・削除・リネームが発生した場合は最新状態で再実行
                    if view.is_checking_duplicates {
                        view.run_duplicate_detection(cx);
                    }
                    return;
                }
                view.is_checking_duplicates = false;
                view.duplicate_mode = true;
                view.duplicate_result = Some(Arc::new(result));
                view.rebuild_filtered_indices(cx);
                cx.notify();
            });
        })
        .detach();
    }

}