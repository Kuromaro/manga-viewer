use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use gpui::RenderImage;
use manga_core::library::BatchCancelState;
use manga_core::{
    BatchThumbnailItem, BatchThumbnailTarget, LibraryManager, MangaArchive, SupportedFormat,
};

use crate::image_util::decode_thumbnail_to_render_image;
use crate::media::wmf_player::{extract_first_frame_jpeg, WmfVideoSource};
use crate::shelf::{THUMB_MAX_HEIGHT, THUMB_MAX_WIDTH};

/// サムネイル生成のディスク I/O 競合を防ぐ直列化ロック
static THUMBNAIL_IO_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// キャッシュ削除・保存先変更と非同期 `.redb` 読書き保持者の競合を防ぐゲート（複数読込並列／削除排他）
static CACHE_OP_GATE: parking_lot::RwLock<()> = parking_lot::RwLock::new(());

/// サムネイル生成・キャッシュ削除等のディスク I/O を直列化するロックを取得する
pub fn lock_thumbnail_io() -> parking_lot::MutexGuard<'static, ()> {
    THUMBNAIL_IO_LOCK.lock()
}

/// 非同期 `.redb` アクセス（読込・設定保存等）中に保持する共有ガードを取得する
pub fn read_cache_op_guard() -> parking_lot::RwLockReadGuard<'static, ()> {
    CACHE_OP_GATE.read()
}

/// キャッシュ削除・移動時に非同期 `.redb` 保持者の完了を待機する排他ガードを取得する
pub fn write_cache_op_guard() -> parking_lot::RwLockWriteGuard<'static, ()> {
    CACHE_OP_GATE.write()
}

/// UI へ返すサムネイル準備完了通知（`failed == true` は生成/読込失敗）
pub struct ThumbnailReadyEvent {
    pub folder_gen: u64,
    pub batch_gen: Option<u64>,
    pub book_path: PathBuf,
    pub item: Option<BatchThumbnailItem>,
    pub render_image: Option<Arc<RenderImage>>,
    pub failed: bool,
}

/// 重複チェック事前一括生成の進捗イベント
pub enum PreGenProgressEvent {
    ItemReady {
        folder_gen: u64,
        book_path: PathBuf,
        item: BatchThumbnailItem,
        render_image: Option<Arc<RenderImage>>,
    },
    ItemFailed {
        folder_gen: u64,
        book_path: PathBuf,
    },
    Completed {
        folder_gen: u64,
        cancelled: bool,
    },
}

struct CachedThumbLoadJob {
    folder_gen: u64,
    folder_gen_ref: Arc<AtomicU64>,
    cache_dir: PathBuf,
    book_path: PathBuf,
    token: String,
    tx: flume::Sender<ThumbnailReadyEvent>,
}

const CACHED_THUMB_WORKER_COUNT: usize = 3;

fn cached_thumb_worker_tx() -> &'static flume::Sender<CachedThumbLoadJob> {
    static POOL_TX: std::sync::OnceLock<flume::Sender<CachedThumbLoadJob>> =
        std::sync::OnceLock::new();
    POOL_TX.get_or_init(|| {
        let (job_tx, job_rx) = flume::unbounded::<CachedThumbLoadJob>();
        for idx in 0..CACHED_THUMB_WORKER_COUNT {
            let rx = job_rx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("cached-thumb-{idx}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        if job.folder_gen_ref.load(Ordering::SeqCst) != job.folder_gen {
                            continue;
                        }
                        #[cfg(feature = "perf-log")]
                        let _perf_cr_t0 = std::time::Instant::now();
                        let bytes_opt = {
                            let _cache_guard = read_cache_op_guard();
                            LibraryManager::read_thumbnail_by_token(&job.cache_dir, &job.token).ok()
                        };
                        if job.folder_gen_ref.load(Ordering::SeqCst) != job.folder_gen {
                            continue;
                        }
                        let decoded = bytes_opt.and_then(|bytes| {
                            decode_thumbnail_to_render_image(
                                &bytes,
                                THUMB_MAX_WIDTH,
                                THUMB_MAX_HEIGHT,
                            )
                            .ok()
                        });
                        #[cfg(feature = "perf-log")]
                        crate::platform::perf_log::record_agg(
                            "thumb_cache_read",
                            _perf_cr_t0.elapsed(),
                        );
                        let failed = decoded.is_none();
                        let _ = job.tx.send(ThumbnailReadyEvent {
                            folder_gen: job.folder_gen,
                            batch_gen: None,
                            book_path: job.book_path,
                            item: None,
                            render_image: decoded,
                            failed,
                        });
                    }
                });
        }
        job_tx
    })
}

/// 可視範囲のキャッシュ済みサムネイルを常駐ワーカープールで redb から即座にオンデマンド読込・デコードする。
/// 全冊一括読込による LRU 追い出しとスクロール時のスレッド乱立を防ぐ。
pub fn spawn_cached_thumbnails_loader(
    folder_gen: u64,
    folder_gen_ref: Arc<AtomicU64>,
    cache_dir: PathBuf,
    cached_targets: Vec<(PathBuf, String)>,
    tx: flume::Sender<ThumbnailReadyEvent>,
) {
    if cached_targets.is_empty() {
        return;
    }
    let pool_tx = cached_thumb_worker_tx();
    for (book_path, token) in cached_targets {
        if folder_gen_ref.load(Ordering::SeqCst) != folder_gen {
            return;
        }
        let _ = pool_tx.send(CachedThumbLoadJob {
            folder_gen,
            folder_gen_ref: Arc::clone(&folder_gen_ref),
            cache_dir: cache_dir.clone(),
            book_path,
            token,
            tx: tx.clone(),
        });
    }
}

/// 未キャッシュサムネイル生成ジョブのパラメータ。
pub struct UncachedThumbnailJob {
    pub folder_gen: u64,
    pub batch_gen: u64,
    pub folder_gen_ref: Arc<AtomicU64>,
    pub batch_gen_ref: Arc<AtomicU64>,
    pub is_reader_active: Arc<AtomicBool>,
    pub cache_dir: PathBuf,
    pub uncached_targets: Vec<BatchThumbnailTarget>,
    pub tx: flume::Sender<ThumbnailReadyEvent>,
}

/// 未キャッシュ書籍のサムネイルをバックグラウンドで順次プログレッシブ生成する。
pub fn spawn_uncached_thumbnail_generator(job: UncachedThumbnailJob) {
    let UncachedThumbnailJob {
        folder_gen,
        batch_gen,
        folder_gen_ref,
        batch_gen_ref,
        is_reader_active,
        cache_dir,
        uncached_targets,
        tx,
    } = job;
    if uncached_targets.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let is_cancelled = || {
            if folder_gen_ref.load(Ordering::SeqCst) != folder_gen {
                return BatchCancelState::CancelledFolderChanged;
            }
            if batch_gen_ref.load(Ordering::SeqCst) != batch_gen
                || is_reader_active.load(Ordering::SeqCst)
            {
                return BatchCancelState::CancelledSameFolder;
            }
            BatchCancelState::Continue
        };

        if is_cancelled() != BatchCancelState::Continue {
            return;
        }

        let _io_guard = THUMBNAIL_IO_LOCK.lock();
        if is_cancelled() != BatchCancelState::Continue {
            return;
        }

        let mut succeeded: HashSet<PathBuf> = HashSet::new();

        #[cfg(feature = "perf-log")]
        let _perf_tb_t0 = std::time::Instant::now();
        // 未キャッシュ書籍のプログレッシブ生成（既知メタデータ再利用で fs::metadata を排除）
        let (_, video_fallbacks) = LibraryManager::generate_thumbnails_batch_with_meta_cancellable(
            &uncached_targets,
            &cache_dir,
            |path_str, batch_item| {
                // 中間イベント（サムネイル未確定）は無視して不要な読込・二重カウントを防ぐ
                if batch_item.thumbnail_path.is_empty() {
                    return;
                }
                let bp = PathBuf::from(path_str);
                succeeded.insert(bp.clone());
                // 画面外全冊分の無駄な JPEG 読込・デコード・GC 投入を避け、UI 側で可視範囲のみオンデマンド読込する
                let _ = tx.send(ThumbnailReadyEvent {
                    folder_gen,
                    batch_gen: Some(batch_gen),
                    book_path: bp,
                    item: Some(batch_item.clone()),
                    render_image: None,
                    failed: false,
                });
            },
            is_cancelled,
        );
        #[cfg(feature = "perf-log")]
        crate::platform::perf_log::record_span(
            "thumb_batch",
            _perf_tb_t0.elapsed(),
            &format!(
                "{{\"targets\":{},\"succeeded\":{}}}",
                uncached_targets.len(),
                succeeded.len()
            ),
        );

        let mut video_fallback_set: HashSet<PathBuf> = HashSet::new();
        // Pure Rust 動画サムネイル非対応コーデック向けの Media Foundation フォールバック
        for video_path_str in video_fallbacks {
            if is_cancelled() != BatchCancelState::Continue {
                return;
            }
            let path = PathBuf::from(&video_path_str);
            video_fallback_set.insert(path.clone());
            if let Some((item, render_image)) = generate_wmf_fallback_thumb(&path, &cache_dir, false)
            {
                succeeded.insert(path.clone());
                let _ = tx.send(ThumbnailReadyEvent {
                    folder_gen,
                    batch_gen: Some(batch_gen),
                    book_path: path,
                    item: Some(item),
                    render_image,
                    failed: false,
                });
            } else {
                let _ = tx.send(ThumbnailReadyEvent {
                    folder_gen,
                    batch_gen: Some(batch_gen),
                    book_path: path,
                    item: None,
                    render_image: None,
                    failed: true,
                });
            }
        }

        // キャンセルされていないのに成功しなかった本（破損書庫・非対応等）を失敗通知し無限リトライを防止
        if is_cancelled() == BatchCancelState::Continue {
            for target in uncached_targets {
                if !succeeded.contains(&target.path) && !video_fallback_set.contains(&target.path) {
                    let _ = tx.send(ThumbnailReadyEvent {
                        folder_gen,
                        batch_gen: Some(batch_gen),
                        book_path: target.path,
                        item: None,
                        render_image: None,
                        failed: true,
                    });
                }
            }
        }
    });
}

/// 重複チェック前の全未生成サムネイル一括生成ワーカーを起動する
/// （全ターゲットを単一パイプラインで処理し、チャンク境界のスレッド再生成・ドレインを排除）
pub fn spawn_duplicate_pregen_worker(
    folder_gen: u64,
    folder_gen_ref: Arc<AtomicU64>,
    cancel_flag: Arc<AtomicBool>,
    cache_dir: PathBuf,
    targets: Vec<BatchThumbnailTarget>,
    tx: flume::Sender<PreGenProgressEvent>,
) {
    std::thread::spawn(move || {
        let check_cancel = || {
            if folder_gen_ref.load(Ordering::SeqCst) != folder_gen {
                BatchCancelState::CancelledFolderChanged
            } else if cancel_flag.load(Ordering::SeqCst) {
                BatchCancelState::CancelledSameFolder
            } else {
                BatchCancelState::Continue
            }
        };

        if check_cancel() != BatchCancelState::Continue {
            let _ = tx.send(PreGenProgressEvent::Completed {
                folder_gen,
                cancelled: true,
            });
            return;
        }

        let _io_guard = THUMBNAIL_IO_LOCK.lock();
        if check_cancel() != BatchCancelState::Continue {
            let _ = tx.send(PreGenProgressEvent::Completed {
                folder_gen,
                cancelled: true,
            });
            return;
        }

        let mut succeeded = HashSet::<PathBuf>::new();
        let mut notified_ready = HashSet::<PathBuf>::new();
        let (generated, video_fallbacks) =
            LibraryManager::generate_thumbnails_batch_with_meta_cancellable(
                &targets,
                &cache_dir,
                |path_str, batch_item| {
                    // 中間イベント（サムネイル未確定）は無視して二重カウントを防ぐ
                    if batch_item.thumbnail_path.is_empty() {
                        return;
                    }
                    let p = PathBuf::from(path_str);
                    notified_ready.insert(p.clone());
                    let _ = tx.send(PreGenProgressEvent::ItemReady {
                        folder_gen,
                        book_path: p,
                        item: batch_item.clone(),
                        render_image: None,
                    });
                },
                check_cancel,
            );

        for p in generated.keys() {
            succeeded.insert(PathBuf::from(p));
        }
        let video_set: HashSet<PathBuf> = video_fallbacks.iter().map(PathBuf::from).collect();

        if check_cancel() != BatchCancelState::Continue {
            let _ = tx.send(PreGenProgressEvent::Completed {
                folder_gen,
                cancelled: true,
            });
            return;
        }

        for target in &targets {
            let p = &target.path;
            if !succeeded.contains(p) && !notified_ready.contains(p) && !video_set.contains(p) {
                let _ = tx.send(PreGenProgressEvent::ItemFailed {
                    folder_gen,
                    book_path: p.clone(),
                });
            }
        }

        for vp in video_fallbacks {
            if check_cancel() != BatchCancelState::Continue {
                let _ = tx.send(PreGenProgressEvent::Completed {
                    folder_gen,
                    cancelled: true,
                });
                return;
            }
            let path = PathBuf::from(&vp);
            if let Some((item, render_image)) =
                generate_wmf_fallback_thumb(&path, &cache_dir, false)
            {
                let _ = tx.send(PreGenProgressEvent::ItemReady {
                    folder_gen,
                    book_path: path,
                    item,
                    render_image,
                });
            } else {
                let _ = tx.send(PreGenProgressEvent::ItemFailed {
                    folder_gen,
                    book_path: path,
                });
            }
        }

        let cancelled = check_cancel() != BatchCancelState::Continue;
        let _ = tx.send(PreGenProgressEvent::Completed {
            folder_gen,
            cancelled,
        });
    });
}

fn generate_wmf_fallback_thumb(
    path: &PathBuf,
    cache_dir: &Path,
    decode_render_image: bool,
) -> Option<(BatchThumbnailItem, Option<Arc<RenderImage>>)> {
    let source = if SupportedFormat::from_path(path).is_some_and(SupportedFormat::is_single_video) {
        Some(WmfVideoSource::File(path.clone()))
    } else if let Ok(bytes) = MangaArchive::extract_first_video_fast(path) {
        bytes.map(WmfVideoSource::Bytes)
    } else {
        None
    };
    let src = source?;
    let raw_jpeg = extract_first_frame_jpeg(src, 240, 340).ok()?;
    let (normalized_jpeg, dhash_opt) =
        MangaArchive::encode_raw_bytes_to_jpeg_with_dhash(raw_jpeg, 240, 340).ok()?;
    let token_path = LibraryManager::save_thumbnail_bytes_with_options(
        path,
        cache_dir,
        &normalized_jpeg,
        None,
        Some(1),
    )
    .ok()?;
    let token_str = token_path.to_string_lossy().to_string();
    let render_image = if decode_render_image {
        decode_thumbnail_to_render_image(&normalized_jpeg, THUMB_MAX_WIDTH, THUMB_MAX_HEIGHT).ok()
    } else {
        None
    };
    Some((
        BatchThumbnailItem {
            thumbnail_path: token_str,
            page_count: Some(1),
            media_type: 1,
            cover_dhash: dhash_opt.map(|h| format!("{:016x}", h)),
        },
        render_image,
    ))
}
