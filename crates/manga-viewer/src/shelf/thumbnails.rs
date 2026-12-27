use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use manga_core::{detect_duplicate_books, MangaBookItem};

use super::ShelfView;
use crate::shelf::thumbnail_worker::{
    spawn_cached_thumbnails_loader, spawn_uncached_thumbnail_generator, ThumbnailReadyEvent,
    UncachedThumbnailJob,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbnailProgressSnapshot {
    pub ready: usize,
    pub total: usize,
}

impl ThumbnailProgressSnapshot {
    pub fn ratio(self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.ready as f32 / self.total as f32).clamp(0.0, 1.0)
        }
    }
}

pub(super) fn compute_thumbnail_progress(
    books: &[MangaBookItem],
    filtered_indices: &[usize],
    failed_thumbs: &std::collections::HashSet<PathBuf>,
    is_active: bool,
) -> Option<ThumbnailProgressSnapshot> {
    if !is_active || filtered_indices.is_empty() {
        return None;
    }
    let mut total = 0usize;
    let mut unresolved = 0usize;
    for &idx in filtered_indices {
        let Some(book) = books.get(idx) else {
            continue;
        };
        total += 1;
        if non_empty_thumbnail_token(book).is_none() && !failed_thumbs.contains(&book.path) {
            unresolved += 1;
        }
    }
    if total == 0 || unresolved == 0 {
        return None;
    }
    Some(ThumbnailProgressSnapshot {
        ready: total.saturating_sub(unresolved),
        total,
    })
}

#[inline]
pub(super) fn non_empty_thumbnail_token(book: &MangaBookItem) -> Option<&str> {
    book.thumbnail_path
        .as_ref()
        .and_then(|p| p.to_str())
        .filter(|s| !s.is_empty())
}

/// 選択中の書籍がリスト内に含まれていれば先頭へ移動する
pub(super) fn prioritize_selected_path(targets: &mut [PathBuf], selected: Option<&Path>) {
    let Some(sel) = selected else {
        return;
    };
    if let Some(pos) = targets.iter().position(|p| p.as_path() == sel) {
        if pos > 0 {
            targets[..=pos].rotate_right(1);
        }
    }
}

impl ShelfView {
    pub(super) fn refresh_thumbnail_progress_cache(&mut self) {
        let is_active =
            !self.is_scanning && self.pregen_modal.is_none() && !self.queued_uncached.is_empty();
        self.cached_thumb_progress = compute_thumbnail_progress(
            &self.all_books,
            &self.filtered_indices,
            &self.failed_thumbs,
            is_active,
        );
    }

    pub fn thumbnail_progress(&self) -> Option<ThumbnailProgressSnapshot> {
        self.cached_thumb_progress
    }

    pub(super) fn is_book_near_visible(&self, book_path: &Path) -> bool {
        let range = self.visible_pos_range.clone();
        let end = range.end.min(self.filtered_indices.len());
        let start = range.start.min(end);
        self.filtered_indices[start..end].iter().any(|&idx| {
            self.all_books
                .get(idx)
                .is_some_and(|b| b.path == book_path)
        })
    }

    /// 現在の可視範囲（＋上下バッファ）に含まれるキャッシュ済みサムネイルを即座にオンデマンド読込する
    pub(super) fn load_visible_range_thumbnails(
        &mut self,
        buf_start_pos: usize,
        buf_end_pos: usize,
        cx: &mut Context<Self>,
    ) {
        let len = self.filtered_indices.len();
        if len == 0 {
            return;
        }
        let start = buf_start_pos.min(len);
        let end = buf_end_pos.min(len);
        self.visible_pos_range = start..end;

        let f_gen = self.folder_gen.load(Ordering::SeqCst);
        let cache_dir = self.effective_cache_dir();
        let selected_path = self.selected_book().map(|b| b.path.clone());
        let mut cached_targets = Vec::new();
        let mut uncached_visible = Vec::new();
        let mut has_new_priority_uncached = false;

        // 可視範囲の未サムネイル化本を優先投入する上限
        const MAX_VISIBLE_UNCACHED_BATCH: usize = 64;

        for &idx in &self.filtered_indices[start..end] {
            let Some(book) = self.all_books.get(idx) else {
                continue;
            };
            if self.thumbnails.contains_key(&book.path) {
                continue;
            }
            if let Some(tok) = non_empty_thumbnail_token(book) {
                if self.queued_thumbs.insert(book.path.clone()) {
                    cached_targets.push((book.path.clone(), tok.to_string()));
                }
            } else if !self.failed_thumbs.contains(&book.path)
                && uncached_visible.len() < MAX_VISIBLE_UNCACHED_BATCH
            {
                if !self.active_priority_uncached.contains(&book.path) {
                    has_new_priority_uncached = true;
                }
                uncached_visible.push(book.path.clone());
            }
        }

        if !cached_targets.is_empty() {
            spawn_cached_thumbnails_loader(
                f_gen,
                Arc::clone(&self.folder_gen),
                cache_dir.clone(),
                cached_targets,
                self.thumb_tx.clone(),
            );
        }

        if has_new_priority_uncached && self.pregen_modal.is_none() {
            let next_pending_set: std::collections::HashSet<PathBuf> =
                uncached_visible.iter().cloned().collect();
            if next_pending_set == self.pending_visible_uncached {
                return;
            }
            self.pending_visible_uncached = next_pending_set;

            // 選択中の書籍があれば先頭へ配置して最優先生成する
            prioritize_selected_path(&mut uncached_visible, selected_path.as_deref());

            // 高速スクロール・連続リサイズ中のスレッド乱立を防ぐため 120ms デバウンス後に投入
            let vis_gen = self.visible_uncached_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let vis_gen_ref = Arc::clone(&self.visible_uncached_gen);
            let folder_gen_ref = Arc::clone(&self.folder_gen);
            let batch_gen_ref = Arc::clone(&self.batch_gen);
            let reader_active = Arc::clone(&self.is_reader_active);
            let thumb_tx = self.thumb_tx.clone();

            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                if vis_gen_ref.load(Ordering::SeqCst) != vis_gen
                    || folder_gen_ref.load(Ordering::SeqCst) != f_gen
                    || reader_active.load(Ordering::Relaxed)
                {
                    return;
                }
                let _ = this.update(cx, |view, _| {
                    view.pending_visible_uncached.clear();
                    if view.pregen_modal.is_some() {
                        return;
                    }
                    let priority_targets: Vec<PathBuf> = uncached_visible
                        .into_iter()
                        .filter(|p| {
                            !view.thumbnails.contains_key(p) && !view.failed_thumbs.contains(p)
                        })
                        .collect();
                    let needs_restart = priority_targets
                        .iter()
                        .any(|p| !view.active_priority_uncached.contains(p));
                    if !needs_restart {
                        return;
                    }

                    let b_gen = batch_gen_ref.fetch_add(1, Ordering::SeqCst) + 1;
                    view.queued_uncached.clear();
                    view.active_priority_uncached.clear();
                    let mut targets: Vec<manga_core::BatchThumbnailTarget> =
                        Vec::with_capacity(priority_targets.len());
                    let book_meta_map: std::collections::HashMap<&Path, (u64, u64)> = view
                        .all_books
                        .iter()
                        .map(|b| (b.path.as_path(), (b.file_size, b.modified_time)))
                        .collect();
                    for p in priority_targets {
                        if view.queued_uncached.insert(p.clone()) {
                            view.active_priority_uncached.insert(p.clone());
                            let (file_size, modified_time) = book_meta_map
                                .get(p.as_path())
                                .copied()
                                .unwrap_or((0, 0));
                            targets.push(manga_core::BatchThumbnailTarget {
                                path: p,
                                file_size,
                                modified_time,
                            });
                        }
                    }
                    // 表示優先ターゲットに続けて残りの未生成本もバックグラウンド継続させる
                    for &idx in &view.filtered_indices {
                        let Some(book) = view.all_books.get(idx) else {
                            continue;
                        };
                        let has_tok = non_empty_thumbnail_token(book).is_some();
                        if !has_tok
                            && !view.thumbnails.contains_key(&book.path)
                            && !view.failed_thumbs.contains(&book.path)
                            && view.queued_uncached.insert(book.path.clone())
                        {
                            targets.push(manga_core::BatchThumbnailTarget {
                                path: book.path.clone(),
                                file_size: book.file_size,
                                modified_time: book.modified_time,
                            });
                        }
                    }
                    if !targets.is_empty() {
                        spawn_uncached_thumbnail_generator(UncachedThumbnailJob {
                            folder_gen: f_gen,
                            batch_gen: b_gen,
                            folder_gen_ref,
                            batch_gen_ref,
                            is_reader_active: reader_active,
                            cache_dir,
                            uncached_targets: targets,
                            tx: thumb_tx,
                        });
                    }
                    view.refresh_thumbnail_progress_cache();
                });
            })
            .detach();
        }
    }

    pub fn resume_thumbnail_batch_if_needed(&mut self) {
        self.queued_uncached.clear();
        self.active_priority_uncached.clear();
        let f_gen = self.folder_gen.load(Ordering::SeqCst);
        let b_gen = self.batch_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let folder_gen_ref = Arc::clone(&self.folder_gen);
        let batch_gen_ref = Arc::clone(&self.batch_gen);
        let reader_active = Arc::clone(&self.is_reader_active);
        let thumb_tx = self.thumb_tx.clone();
        self.start_batch_thumbnails(
            f_gen,
            b_gen,
            folder_gen_ref,
            batch_gen_ref,
            reader_active,
            thumb_tx,
        );
    }

    pub fn cancel_thumbnail_work(&mut self) {
        self.folder_gen.fetch_add(1, Ordering::SeqCst);
        self.batch_gen.fetch_add(1, Ordering::SeqCst);
        self.visible_uncached_gen.fetch_add(1, Ordering::SeqCst);
        if let Some(flag) = self.pregen_cancel_flag.take() {
            flag.store(true, Ordering::SeqCst);
        }
        self.queued_thumbs.clear();
        self.queued_uncached.clear();
        self.active_priority_uncached.clear();
        self.pending_visible_uncached.clear();
        self.is_checking_duplicates = false;
        manga_core::store::clear_all_pending_thumbnails();
    }

    pub fn shutdown_background_work(&mut self) {
        self.cancel_thumbnail_work();
        if let Some(stop) = self.watcher_stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        #[cfg(feature = "perf-log")]
        self.record_mem_diag("shelf_shutdown");
    }

    #[cfg(feature = "perf-log")]
    pub(super) fn record_mem_diag(&self, stage: &str) {
        let (thumb_len, thumb_cap, thumb_order_len) = self.thumbnails.diag_stats();
        let (strong_stores, alive_weak, pending_cnt, pending_bytes, pending_cap) =
            manga_core::store::store_registry_stats();
        #[cfg(windows)]
        let gpu_init = crate::media::gpu_context::GpuMediaContext::is_initialized();
        #[cfg(not(windows))]
        let gpu_init = false;
        let detail = format!(
            "{{\"stage\":\"{stage}\",\"books_len\":{},\"books_cap\":{},\"idx_cap\":{},\"filtered_cap\":{},\"thumb_len\":{thumb_len},\"thumb_cap\":{thumb_cap},\"thumb_order_len\":{thumb_order_len},\"stores\":{strong_stores},\"weak_stores\":{alive_weak},\"pending_thumbs\":{pending_cnt},\"pending_bytes\":{pending_bytes},\"pending_cap\":{pending_cap},\"gpu_ctx\":{gpu_init}}}",
            self.all_books.len(),
            self.all_books.capacity(),
            self.book_index_by_path.capacity(),
            self.filtered_indices.capacity(),
        );
        crate::platform::perf_log::record_event("mem_diag", &detail);
    }

    pub(super) fn mark_internal_fs_action(&mut self) {
        self.last_internal_fs_action_at = Some(Instant::now());
    }

    pub(super) fn refresh_duplicates_if_active(&mut self) {
        if self.duplicate_mode {
            #[cfg(feature = "perf-log")]
            let _perf_dup_t0 = Instant::now();
            let res = detect_duplicate_books(&self.all_books, 5);
            #[cfg(feature = "perf-log")]
            crate::platform::perf_log::record_span(
                "dup_detect",
                _perf_dup_t0.elapsed(),
                &format!(
                    "{{\"books\":{},\"groups\":{}}}",
                    self.all_books.len(),
                    res.group_count
                ),
            );
            self.duplicate_result = Some(Arc::new(res));
        }
    }

    pub(super) fn start_batch_thumbnails(
        &mut self,
        f_gen: u64,
        b_gen: u64,
        folder_gen_ref: Arc<AtomicU64>,
        batch_gen_ref: Arc<AtomicU64>,
        reader_active: Arc<AtomicBool>,
        thumb_tx: flume::Sender<ThumbnailReadyEvent>,
    ) {
        let cache_dir = self.effective_cache_dir();
        let mut initial_cached = Vec::new();
        let mut uncached_targets = Vec::new();

        // 初期表示の高速化のため、先頭64冊のみキャッシュ済みサムネイルを即ロードし、
        // それ以降のキャッシュ済み本はスクロール時のオンデマンドロードに委ねる
        const INITIAL_CACHED_PRELOAD: usize = 64;

        for (pos, &idx) in self.filtered_indices.iter().enumerate() {
            let Some(book) = self.all_books.get(idx) else {
                continue;
            };
            if self.thumbnails.contains_key(&book.path) {
                continue;
            }
            if let Some(tok) = non_empty_thumbnail_token(book) {
                if pos < INITIAL_CACHED_PRELOAD && self.queued_thumbs.insert(book.path.clone()) {
                    initial_cached.push((book.path.clone(), tok.to_string()));
                }
            } else if !self.failed_thumbs.contains(&book.path)
                && self.queued_uncached.insert(book.path.clone())
            {
                uncached_targets.push(manga_core::BatchThumbnailTarget {
                    path: book.path.clone(),
                    file_size: book.file_size,
                    modified_time: book.modified_time,
                });
            }
        }

        if !initial_cached.is_empty() {
            spawn_cached_thumbnails_loader(
                f_gen,
                Arc::clone(&folder_gen_ref),
                cache_dir.clone(),
                initial_cached,
                thumb_tx.clone(),
            );
        }

        if !uncached_targets.is_empty() {
            self.active_priority_uncached.clear();
            for t in uncached_targets.iter().take(INITIAL_CACHED_PRELOAD) {
                self.active_priority_uncached.insert(t.path.clone());
            }
            spawn_uncached_thumbnail_generator(UncachedThumbnailJob {
                folder_gen: f_gen,
                batch_gen: b_gen,
                folder_gen_ref,
                batch_gen_ref,
                is_reader_active: reader_active,
                cache_dir,
                uncached_targets,
                tx: thumb_tx,
            });
            self.refresh_thumbnail_progress_cache();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    use super::{
        compute_thumbnail_progress, non_empty_thumbnail_token, prioritize_selected_path,
        ThumbnailProgressSnapshot,
    };
    use manga_core::{MangaBookItem, ParsedBookName};

    fn dummy_book(token: Option<&str>) -> MangaBookItem {
        MangaBookItem {
            path: PathBuf::from("book.zip"),
            file_name: "book.zip".to_string(),
            metadata: ParsedBookName {
                title: "book".to_string(),
                keywords: Vec::new(),
            },
            file_size: 100,
            modified_time: 0,
            page_count: Some(10),
            media_type: 0,
            thumbnail_path: token.map(PathBuf::from),
            cover_dhash: None,
        }
    }

    #[test]
    fn non_empty_thumbnail_token_filters_empty_and_none() {
        assert_eq!(non_empty_thumbnail_token(&dummy_book(None)), None);
        assert_eq!(non_empty_thumbnail_token(&dummy_book(Some(""))), None);
        assert_eq!(
            non_empty_thumbnail_token(&dummy_book(Some("abc123"))),
            Some("abc123")
        );
    }

    #[test]
    fn prioritize_selected_path_moves_target_to_front_preserving_order() {
        let mut list = vec![
            PathBuf::from("a.zip"),
            PathBuf::from("b.zip"),
            PathBuf::from("c.zip"),
            PathBuf::from("d.zip"),
        ];
        prioritize_selected_path(&mut list, Some(Path::new("c.zip")));
        assert_eq!(
            list,
            vec![
                PathBuf::from("c.zip"),
                PathBuf::from("a.zip"),
                PathBuf::from("b.zip"),
                PathBuf::from("d.zip"),
            ]
        );

        // 先頭指定・未存在・None は変化なし
        prioritize_selected_path(&mut list, Some(Path::new("c.zip")));
        prioritize_selected_path(&mut list, Some(Path::new("missing.zip")));
        prioritize_selected_path(&mut list, None);
        assert_eq!(list[0], PathBuf::from("c.zip"));
    }

    #[test]
    fn compute_thumbnail_progress_tracks_unresolved_books_and_hides_when_idle_or_done() {
        let mut b1 = dummy_book(Some("tok1"));
        b1.path = PathBuf::from("1.zip");
        let mut b2 = dummy_book(None);
        b2.path = PathBuf::from("2.zip");
        let mut b3 = dummy_book(None);
        b3.path = PathBuf::from("3.zip");
        let mut b4 = dummy_book(None);
        b4.path = PathBuf::from("4.zip");
        let books = vec![b1, b2, b3, b4];
        let indices = vec![0, 1, 2, 3];
        let mut failed = HashSet::new();
        failed.insert(PathBuf::from("3.zip"));

        // 非アクティブ時は非表示
        assert_eq!(
            compute_thumbnail_progress(&books, &indices, &failed, false),
            None
        );

        // 生成中: tok1(済) + 3.zip(失敗) = 2/4、残り2冊
        assert_eq!(
            compute_thumbnail_progress(&books, &indices, &failed, true),
            Some(ThumbnailProgressSnapshot { ready: 2, total: 4 })
        );

        // すべて確定済みなら非表示
        failed.insert(PathBuf::from("2.zip"));
        failed.insert(PathBuf::from("4.zip"));
        assert_eq!(
            compute_thumbnail_progress(&books, &indices, &failed, true),
            None
        );

        // ratio() の境界値
        assert_eq!(
            ThumbnailProgressSnapshot { ready: 1, total: 4 }.ratio(),
            0.25
        );
        assert_eq!(
            ThumbnailProgressSnapshot { ready: 0, total: 0 }.ratio(),
            0.0
        );
    }
}
