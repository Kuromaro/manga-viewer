//! 並列・プログレッシブ・キャンセル対応のバッチサムネイル生成パイプライン

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::UNIX_EPOCH;

use crate::archive::MangaArchive;
use crate::error::{CoreError, CoreResult};
use crate::store::{
    get_existing_redb_store, get_or_create_redb_store, insert_pending_thumbnail_bytes,
    remove_pending_thumbnail_bytes,
};

use super::{BatchCancelState, BatchThumbnailItem, BatchThumbnailTarget, LibraryManager};

pub(super) type PendingDbEntry = (String, String, String, u64, u64, u32, u8, Vec<u8>, Option<u64>);

struct UncachedTarget {
    path: PathBuf,
    path_str: String,
    db_path: PathBuf,
    thumb_key: String,
    token_str: String,
    file_size: u64,
    modified_time: u64,
}

enum WorkPayload {
    ZipPrefetched(crate::archive::zip::ZipPrefetchedCover),
    FallbackPath,
    PrefetchErr(CoreError),
}

struct WorkItem {
    target: UncachedTarget,
    payload: WorkPayload,
}

struct BoundedWorkQueue {
    state: Mutex<(VecDeque<WorkItem>, bool)>,
    not_empty: Condvar,
    not_full: Condvar,
    capacity: usize,
}

impl BoundedWorkQueue {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new((VecDeque::with_capacity(capacity), false)),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
            capacity: capacity.max(1),
        }
    }

    fn push(&self, item: WorkItem, cancel_flag: &AtomicU8) -> bool {
        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        while guard.0.len() >= self.capacity
            && !guard.1
            && cancel_flag.load(Ordering::Relaxed) == 0
        {
            guard = match self.not_full.wait(guard) {
                Ok(g) => g,
                Err(_) => return false,
            };
        }
        if guard.1 || cancel_flag.load(Ordering::Relaxed) != 0 {
            return false;
        }
        guard.0.push_back(item);
        self.not_empty.notify_one();
        true
    }

    fn pop(&self, cancel_flag: &AtomicU8) -> Option<WorkItem> {
        let mut guard = self.state.lock().ok()?;
        loop {
            if cancel_flag.load(Ordering::Relaxed) != 0 {
                return None;
            }
            if let Some(item) = guard.0.pop_front() {
                self.not_full.notify_one();
                return Some(item);
            }
            if guard.1 {
                return None;
            }
            guard = self.not_empty.wait(guard).ok()?;
        }
    }

    fn close(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.1 = true;
            self.not_empty.notify_all();
            self.not_full.notify_all();
        }
    }
}

struct IoSemaphore {
    active: Mutex<usize>,
    cond: Condvar,
    limit: usize,
}

struct IoPermit<'a> {
    sem: &'a IoSemaphore,
}

impl<'a> Drop for IoPermit<'a> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.sem.active.lock() {
            *guard = guard.saturating_sub(1);
            self.sem.cond.notify_one();
        }
    }
}

impl IoSemaphore {
    fn new(limit: usize) -> Self {
        Self {
            active: Mutex::new(0),
            cond: Condvar::new(),
            limit: limit.max(1),
        }
    }

    fn acquire(&self) -> Option<IoPermit<'_>> {
        let mut guard = self.active.lock().ok()?;
        while *guard >= self.limit {
            guard = self.cond.wait(guard).ok()?;
        }
        *guard += 1;
        Some(IoPermit { sem: self })
    }
}

impl LibraryManager {
    /// 複数冊の書籍ZIPからサムネイルを直列I/Oで生成し、1件完成ごとに on_item_ready を呼び出しつつ、
    /// 最後に単一トランザクション（バッチコミット）で redb に一括保存する
    /// 戻り値: (成功した book_path -> BatchThumbnailItem のマップ, 動画キャプチャが必要な book_path のリスト)
    pub fn generate_thumbnails_batch_progressive<F>(
        paths: &[PathBuf],
        cache_dir: &Path,
        on_item_ready: F,
    ) -> (HashMap<String, BatchThumbnailItem>, Vec<String>)
    where
        F: FnMut(&str, &BatchThumbnailItem),
    {
        Self::generate_thumbnails_batch_progressive_cancellable(
            paths,
            cache_dir,
            on_item_ready,
            || BatchCancelState::Continue,
        )
    }

    /// キャンセル判定クロージャ付きのバッチサムネイル生成（`fs::metadata` を内部で取得する後方互換ラッパー）
    /// - 1冊の書庫解凍に入る前に check_cancel() を確認し、中断時は残りの書庫解凍を即座に打ち切る
    /// - 別フォルダ移動による中断（CancelledFolderChanged）時は、旧フォルダの redb 再オープンを行わず一時バッファをクリーンアップする
    pub fn generate_thumbnails_batch_progressive_cancellable<F, C>(
        paths: &[PathBuf],
        cache_dir: &Path,
        on_item_ready: F,
        mut check_cancel: C,
    ) -> (HashMap<String, BatchThumbnailItem>, Vec<String>)
    where
        F: FnMut(&str, &BatchThumbnailItem),
        C: FnMut() -> BatchCancelState,
    {
        let mut targets = Vec::with_capacity(paths.len());
        for path in paths {
            if check_cancel() != BatchCancelState::Continue {
                return (HashMap::new(), Vec::new());
            }
            let metadata_fs = match fs::metadata(path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let file_size = metadata_fs.len();
            let modified_time = metadata_fs
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            targets.push(BatchThumbnailTarget {
                path: path.clone(),
                file_size,
                modified_time,
            });
        }
        Self::generate_thumbnails_batch_with_meta_cancellable(
            &targets,
            cache_dir,
            on_item_ready,
            check_cancel,
        )
    }

    /// 事前取得済みメタデータ（`file_size` / `modified_time`）を使用するキャンセル対応バッチサムネイル生成。
    ///
    /// 前処理で `fs::metadata` を再発行しないため、NAS 上の大量書籍や重複チェック前の一括生成で
    /// SMB `stat` 往復を大幅に削減します。
    pub fn generate_thumbnails_batch_with_meta_cancellable<F, C>(
        targets: &[BatchThumbnailTarget],
        cache_dir: &Path,
        mut on_item_ready: F,
        mut check_cancel: C,
    ) -> (HashMap<String, BatchThumbnailItem>, Vec<String>)
    where
        F: FnMut(&str, &BatchThumbnailItem),
        C: FnMut() -> BatchCancelState,
    {
        let mut results = HashMap::new();
        let mut video_fallbacks = Vec::new();
        let mut pending_by_db: HashMap<PathBuf, Vec<PendingDbEntry>> = HashMap::new();
        let mut failed_pending_by_db: HashMap<PathBuf, Vec<PendingDbEntry>> = HashMap::new();
        let mut created_tokens = Vec::new();
        let mut created_meta_keys = Vec::new();

        // folder_hash / db_path をフォルダ単位でキャッシュし、1,000冊分の SHA-256 重複計算を排除
        let mut folder_cache: HashMap<PathBuf, (String, PathBuf)> = HashMap::new();
        let mut uncached: Vec<UncachedTarget> = Vec::new();

        for target in targets {
            if check_cancel() != BatchCancelState::Continue {
                break;
            }
            let path = &target.path;
            let path_str = path.to_string_lossy().to_string();
            let file_size = target.file_size;
            let modified_time = target.modified_time;

            let folder = path.parent().unwrap_or(path).to_path_buf();
            let (folder_hash, db_path) = folder_cache
                .entry(folder)
                .or_insert_with_key(|f| {
                    let h = Self::get_folder_hash(f);
                    let db = Self::get_cache_file_by_hash(cache_dir, &h);
                    (h, db)
                })
                .clone();

            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let thumb_key = Self::compute_thumbnail_key(&file_name, file_size, modified_time);
            let token_str = Self::make_thumbnail_token(&folder_hash, &thumb_key)
                .to_string_lossy()
                .to_string();

            // 既存DBがある場合のみキャッシュヒット確認（まだDBが無ければ空ファイルを作らない）
            if let Some(store) = get_existing_redb_store(&db_path) {
                if let Some(m) = store.get_meta(&thumb_key) {
                    let item = BatchThumbnailItem {
                        thumbnail_path: token_str,
                        page_count: if m.page_count > 0 {
                            Some(m.page_count as usize)
                        } else {
                            None
                        },
                        media_type: m.media_type,
                        cover_dhash: m.cover_dhash.map(MangaArchive::format_dhash_hex),
                    };
                    on_item_ready(&path_str, &item);
                    results.insert(path_str, item);
                    continue;
                }
            }

            uncached.push(UncachedTarget {
                path: path.clone(),
                path_str,
                db_path,
                thumb_key,
                token_str,
                file_size,
                modified_time,
            });
        }

        // 未キャッシュ書籍を「I/O プロデューサー（HDD:1 / ネットワーク:2）→ Condvar 有界キュー → 複数ワーカー並列デコード・リサイズ・直接 dHash」で処理
        if !uncached.is_empty() && check_cancel() == BatchCancelState::Continue {
            run_batch_pipeline(
                uncached,
                &mut on_item_ready,
                &mut check_cancel,
                &mut pending_by_db,
                &mut failed_pending_by_db,
                &mut results,
                &mut video_fallbacks,
                &mut created_tokens,
                &mut created_meta_keys,
            );
        }

        // 別フォルダへ遷移済みの場合は、旧フォルダの redb 再オープンを避け、一時バッファをすべて破棄して即終了
        if check_cancel() == BatchCancelState::CancelledFolderChanged {
            remove_pending_thumbnail_bytes(&created_tokens);
            if !created_meta_keys.is_empty() {
                let meta_refs: Vec<&str> = created_meta_keys.iter().map(|s| s.as_str()).collect();
                crate::store::remove_pending_book_meta(&meta_refs);
            }
            return (HashMap::new(), Vec::new());
        }

        for (db_path, items) in failed_pending_by_db {
            pending_by_db.entry(db_path).or_default().extend(items);
        }

        let mut committed_tokens = Vec::new();
        let mut failed_tokens = Vec::new();
        // 実際に有効なサムネイルが1件以上生成された DB に対してのみ get_or_create_redb_store で書き込む
        for (db_path, items) in pending_by_db {
            if items.is_empty() {
                continue;
            }
            let item_tokens: Vec<String> = items.iter().map(|it| it.1.clone()).collect();
            let committed = match get_or_create_redb_store(&db_path) {
                Ok(store) => {
                    // items をムーブして put_items を構築（サムネイルバイト列の無駄なクローンおよび dHash 二重計算を完全排除）
                    let mut db_results = Vec::with_capacity(items.len());
                    let mut put_items = Vec::with_capacity(items.len());
                    for (path_str, token_str, k, sz, mt, pc, media_type, bytes, dhash_opt) in items {
                        db_results.push((path_str, token_str, pc, media_type, dhash_opt));
                        put_items.push(crate::store::ThumbnailBatchEntry {
                            key: k,
                            file_size: sz,
                            modified_time: mt,
                            page_count: pc,
                            media_type,
                            data: bytes,
                            dhash: dhash_opt,
                        });
                    }

                    if store.put_many_with_dhashes(&put_items).is_ok() {
                        for (path_str, token_str, pc, media_type, dhash_opt) in db_results {
                            committed_tokens.push(token_str.clone());
                            let cover_dhash = dhash_opt
                                .filter(|&h| h != crate::store::DHASH_SOLID_SENTINEL)
                                .map(MangaArchive::format_dhash_hex);
                            results.insert(
                                path_str,
                                BatchThumbnailItem {
                                    thumbnail_path: token_str,
                                    page_count: if pc > 0 { Some(pc as usize) } else { None },
                                    media_type,
                                    cover_dhash,
                                },
                            );
                        }
                        true
                    } else {
                        false
                    }
                }
                Err(_) => false,
            };
            if !committed {
                failed_tokens.extend(item_tokens);
            }
        }

        // redb へのコミット完了分および最終リトライでも保存不能だったトークンを解放して残留を防ぐ
        remove_pending_thumbnail_bytes(&committed_tokens);
        if !failed_tokens.is_empty() {
            remove_pending_thumbnail_bytes(&failed_tokens);
        }

        (results, video_fallbacks)
    }

    /// 従来互換のバッチサムネイル生成ラッパー
    pub fn generate_thumbnails_batch(
        paths: &[PathBuf],
        cache_dir: &Path,
    ) -> (HashMap<String, BatchThumbnailItem>, Vec<String>) {
        Self::generate_thumbnails_batch_progressive(paths, cache_dir, |_, _| {})
    }
}

#[allow(clippy::too_many_arguments)]
fn run_batch_pipeline<F, C>(
    uncached: Vec<UncachedTarget>,
    on_item_ready: &mut F,
    check_cancel: &mut C,
    pending_by_db: &mut HashMap<PathBuf, Vec<PendingDbEntry>>,
    failed_pending_by_db: &mut HashMap<PathBuf, Vec<PendingDbEntry>>,
    results: &mut HashMap<String, BatchThumbnailItem>,
    video_fallbacks: &mut Vec<String>,
    created_tokens: &mut Vec<String>,
    created_meta_keys: &mut Vec<String>,
) where
    F: FnMut(&str, &BatchThumbnailItem),
    C: FnMut() -> BatchCancelState,
{
    let max_workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    let worker_count = max_workers.min(uncached.len());
    let is_network = uncached
        .first()
        .is_some_and(|t| crate::is_network_path(&t.path));
    let producer_count = if is_network {
        2.min(uncached.len())
    } else {
        1
    };

    let cancel_flag = AtomicU8::new(0);
    let work_queue = BoundedWorkQueue::new(worker_count * 2);
    let fallback_io_sem = IoSemaphore::new(2);
    let next_producer_idx = AtomicUsize::new(0);
    let active_producers = AtomicUsize::new(producer_count);
    let uncached_slots: Vec<Mutex<Option<UncachedTarget>>> = uncached
        .into_iter()
        .map(|t| Mutex::new(Some(t)))
        .collect();
    let (result_tx, result_rx) =
        std::sync::mpsc::channel::<(UncachedTarget, CoreResult<crate::FastInspectResult>)>();

    std::thread::scope(|scope| {
        // 1. I/O プロデューサー（ローカル HDD: 1スレッド逐次読込 / ネットワーク: 2スレッドでレイテンシ隠蔽）
        for _ in 0..producer_count {
            let cancel_ref = &cancel_flag;
            let queue_ref = &work_queue;
            let next_idx_ref = &next_producer_idx;
            let active_ref = &active_producers;
            let slots_ref = &uncached_slots;
            scope.spawn(move || {
                loop {
                    if cancel_ref.load(Ordering::Relaxed) != 0 {
                        break;
                    }
                    let idx = next_idx_ref.fetch_add(1, Ordering::Relaxed);
                    let Some(slot) = slots_ref.get(idx) else {
                        break;
                    };
                    let Some(target) = slot.lock().ok().and_then(|mut g| g.take()) else {
                        continue;
                    };
                    let format = crate::SupportedFormat::from_path(&target.path);
                    let payload = match format {
                        Some(crate::SupportedFormat::Pdf)
                        | Some(crate::SupportedFormat::Mp4)
                        | Some(crate::SupportedFormat::M4v)
                        | Some(crate::SupportedFormat::Webm)
                        | Some(crate::SupportedFormat::SevenZ)
                        | Some(crate::SupportedFormat::Cb7) => WorkPayload::FallbackPath,
                        _ => match crate::archive::zip::prefetch_zip_cover_bytes(&target.path) {
                            Ok(prefetched) => WorkPayload::ZipPrefetched(prefetched),
                            Err(e) => WorkPayload::PrefetchErr(e),
                        },
                    };
                    if !queue_ref.push(WorkItem { target, payload }, cancel_ref) {
                        break;
                    }
                }
                if active_ref.fetch_sub(1, Ordering::AcqRel) == 1 {
                    queue_ref.close();
                }
            });
        }

        // 2. CPU ワーカー群（Condvar ブロック待機・並列デコード・リサイズ・JPEG エンコード・RGB8 直接 dHash）
        for _ in 0..worker_count {
            let queue_ref = &work_queue;
            let sem_ref = &fallback_io_sem;
            let tx = result_tx.clone();
            let cancel_ref = &cancel_flag;
            scope.spawn(move || {
                while let Some(work) = queue_ref.pop(cancel_ref) {
                    if cancel_ref.load(Ordering::Relaxed) != 0 {
                        break;
                    }
                    let res = match work.payload {
                        WorkPayload::ZipPrefetched(prefetched) => {
                            crate::archive::zip::decode_prefetched_zip_cover(
                                prefetched, 240, 340,
                            )
                        }
                        WorkPayload::FallbackPath => {
                            let _permit = sem_ref.acquire();
                            if cancel_ref.load(Ordering::Relaxed) != 0 {
                                break;
                            }
                            MangaArchive::inspect_and_generate_fast_thumbnail(
                                &work.target.path,
                                240,
                                340,
                            )
                        }
                        WorkPayload::PrefetchErr(e) => Err(e),
                    };
                    if tx.send((work.target, res)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(result_tx);

        // 3. コレクター（メインスレッドで on_item_ready 通知・キャンセル監視・バッチ集約）
        loop {
            let cancel_state = check_cancel();
            if cancel_state != BatchCancelState::Continue {
                let code = match cancel_state {
                    BatchCancelState::CancelledFolderChanged => 2,
                    BatchCancelState::CancelledSameFolder => 1,
                    BatchCancelState::Continue => 0,
                };
                cancel_flag.store(code, Ordering::Relaxed);
                work_queue.close();
                break;
            }

            match result_rx.recv_timeout(std::time::Duration::from_millis(15)) {
                Ok((target, inspect_result)) => {
                    if check_cancel() == BatchCancelState::CancelledFolderChanged {
                        cancel_flag.store(2, Ordering::Relaxed);
                        work_queue.close();
                        break;
                    }
                    match inspect_result {
                        Ok(inspect_res) => {
                            if let Some(thumb_bytes) = inspect_res.thumbnail_bytes {
                                insert_pending_thumbnail_bytes(
                                    target.token_str.clone(),
                                    thumb_bytes.clone(),
                                );
                                created_tokens.push(target.token_str.clone());
                                let dhash_opt = inspect_res.cover_dhash;
                                let dhash_hex = dhash_opt.map(MangaArchive::format_dhash_hex);

                                let item = BatchThumbnailItem {
                                    thumbnail_path: target.token_str.clone(),
                                    page_count: if inspect_res.page_count > 0 {
                                        Some(inspect_res.page_count as usize)
                                    } else {
                                        None
                                    },
                                    media_type: inspect_res.media_type.to_u8(),
                                    cover_dhash: dhash_hex,
                                };

                                on_item_ready(&target.path_str, &item);

                                pending_by_db
                                    .entry(target.db_path)
                                    .or_default()
                                    .push((
                                        target.path_str,
                                        target.token_str,
                                        target.thumb_key,
                                        target.file_size,
                                        target.modified_time,
                                        inspect_res.page_count,
                                        inspect_res.media_type.to_u8(),
                                        thumb_bytes,
                                        dhash_opt,
                                    ));

                                // 64 件ごとに中間コミットして FifoCache 追い出しによる 404 を防止（MV-042）
                                let total_pending: usize =
                                    pending_by_db.values().map(|v| v.len()).sum();
                                if total_pending >= 64 {
                                    let chunk_map = std::mem::take(pending_by_db);
                                    let chunk_committed = commit_pending_thumbnail_chunk(
                                        chunk_map,
                                        results,
                                        failed_pending_by_db,
                                    );
                                    remove_pending_thumbnail_bytes(&chunk_committed);
                                }
                            } else if inspect_res.media_type == crate::archive::MediaType::Video
                                || inspect_res.page_count > 0
                            {
                                crate::store::insert_pending_book_meta(
                                    target.thumb_key.clone(),
                                    inspect_res.page_count,
                                    inspect_res.media_type.to_u8(),
                                );
                                created_meta_keys.push(target.thumb_key.clone());
                                let item = BatchThumbnailItem {
                                    thumbnail_path: String::new(),
                                    page_count: if inspect_res.page_count > 0 {
                                        Some(inspect_res.page_count as usize)
                                    } else {
                                        None
                                    },
                                    media_type: inspect_res.media_type.to_u8(),
                                    cover_dhash: None,
                                };
                                on_item_ready(&target.path_str, &item);
                                video_fallbacks.push(target.path_str);
                            }
                        }
                        Err(CoreError::NoValidImages(_)) => {
                            video_fallbacks.push(target.path_str);
                        }
                        Err(_) => {}
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

pub(super) fn commit_pending_thumbnail_chunk(
    chunk_map: HashMap<PathBuf, Vec<PendingDbEntry>>,
    results: &mut HashMap<String, BatchThumbnailItem>,
    failed_pending_by_db: &mut HashMap<PathBuf, Vec<PendingDbEntry>>,
) -> Vec<String> {
    let mut chunk_committed = Vec::new();
    for (db_path, items) in chunk_map {
        if items.is_empty() {
            continue;
        }
        let mut db_results = Vec::with_capacity(items.len());
        let mut put_items = Vec::with_capacity(items.len());
        for (path_str, token_str, k, sz, mt, pc, media_type, bytes, dhash_opt) in items {
            db_results.push((path_str, token_str, pc, media_type, dhash_opt));
            put_items.push(crate::store::ThumbnailBatchEntry {
                key: k,
                file_size: sz,
                modified_time: mt,
                page_count: pc,
                media_type,
                data: bytes,
                dhash: dhash_opt,
            });
        }
        let committed = match get_or_create_redb_store(&db_path) {
            Ok(store) => {
                if store.put_many_with_dhashes(&put_items).is_ok() {
                    for (path_str, token_str, pc, media_type, dhash_opt) in &db_results {
                        chunk_committed.push(token_str.clone());
                        let cover_dhash = dhash_opt
                            .filter(|&h| h != crate::store::DHASH_SOLID_SENTINEL)
                            .map(MangaArchive::format_dhash_hex);
                        results.insert(
                            path_str.clone(),
                            BatchThumbnailItem {
                                thumbnail_path: token_str.clone(),
                                page_count: if *pc > 0 { Some(*pc as usize) } else { None },
                                media_type: *media_type,
                                cover_dhash,
                            },
                        );
                    }
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if !committed {
            // 失敗分は次回64件ごとの中間コミットへ再投入せず、末尾の最終コミットで1回だけ再試行する
            let retry_bucket = failed_pending_by_db.entry(db_path).or_default();
            for ((path_str, token_str, pc, media_type, dhash_opt), put_item) in
                db_results.into_iter().zip(put_items)
            {
                retry_bucket.push((
                    path_str,
                    token_str,
                    put_item.key,
                    put_item.file_size,
                    put_item.modified_time,
                    pc,
                    media_type,
                    put_item.data,
                    dhash_opt,
                ));
            }
        }
    }
    chunk_committed
}
