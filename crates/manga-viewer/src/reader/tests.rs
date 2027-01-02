use std::collections::HashMap;

use super::retain_page_cache_by_distance;
use crate::image_util::{bgra_buffer_to_render_image, VisualFrame};
use crate::ui::image_cache::TextureGcQueue;

fn dummy_visual(w: u32, h: u32) -> VisualFrame {
    let len = (w as usize) * (h as usize) * 4;
    VisualFrame::CpuImage(bgra_buffer_to_render_image(w, h, vec![0u8; len]).unwrap())
}

#[test]
fn retain_page_cache_enforces_byte_budget_and_protects_current_pages() {
    let gc = TextureGcQueue::new();
    let mut cache = HashMap::new();
    // 100x100 RGBA8 = 40,000 bytes / 枚。予算 90,000 bytes なら保護外含め最大 2 枚まで残る
    cache.insert(0, dummy_visual(100, 100));
    cache.insert(5, dummy_visual(100, 100));
    cache.insert(6, dummy_visual(100, 100));
    cache.insert(10, dummy_visual(100, 100));

    retain_page_cache_by_distance(&mut cache, &gc, 24, 90_000, 5, &[5, 6]);
    assert!(cache.contains_key(&5));
    assert!(cache.contains_key(&6));
    assert!(!cache.contains_key(&0));
    assert!(!cache.contains_key(&10));
    assert_eq!(gc.pending_len(), 2);

    // 保護対象だけで予算を超えていても、表示中ページは退避しない
    let gc2 = TextureGcQueue::new();
    let mut cache2 = HashMap::new();
    cache2.insert(2, dummy_visual(100, 100));
    cache2.insert(3, dummy_visual(100, 100));
    cache2.insert(4, dummy_visual(100, 100));
    retain_page_cache_by_distance(&mut cache2, &gc2, 24, 50_000, 2, &[2, 3]);
    assert!(cache2.contains_key(&2));
    assert!(cache2.contains_key(&3));
    assert!(!cache2.contains_key(&4));
    assert_eq!(gc2.pending_len(), 1);
}

#[test]
fn retain_page_cache_prefers_forward_prefetch_over_old_history() {
    let gc = TextureGcQueue::new();
    let mut cache = HashMap::new();
    // 0..=12 の 13 枚、現在スプレッド [5, 6]、上限 12 枚なら最古の 0 を退避して前方先読み末尾 12 を残す
    for p in 0..=12 {
        cache.insert(p, dummy_visual(100, 100));
    }

    retain_page_cache_by_distance(&mut cache, &gc, 12, u64::MAX, 5, &[5, 6]);
    assert_eq!(cache.len(), 12);
    assert!(!cache.contains_key(&0));
    assert!(cache.contains_key(&12));
    assert!(cache.contains_key(&4));
    assert!(cache.contains_key(&3));
    assert_eq!(gc.pending_len(), 1);

    // バイト予算超過時も、範囲外履歴(2, 3)より前方先読み(7, 12)と後方保持(4)を優先する
    let gc2 = TextureGcQueue::new();
    let mut cache2 = HashMap::new();
    for p in [2, 3, 4, 5, 6, 7, 12] {
        cache2.insert(p, dummy_visual(100, 100));
    }
    // 40,000 bytes/枚 × 5 枚 = 200,000 bytes
    retain_page_cache_by_distance(&mut cache2, &gc2, 12, 200_000, 5, &[5, 6]);
    assert_eq!(cache2.len(), 5);
    for kept in [4, 5, 6, 7, 12] {
        assert!(cache2.contains_key(&kept), "page {kept} should be kept");
    }
    assert!(!cache2.contains_key(&2));
    assert!(!cache2.contains_key(&3));
    assert_eq!(gc2.pending_len(), 2);
}

#[test]
fn prefetch_queue_prioritizes_current_promotes_waiting_and_purges_stale_jobs() {
    use std::collections::HashSet;
    use std::sync::Arc;

    let queue = super::PrefetchQueue::new();
    let tmp_dir = tempfile::tempdir().unwrap();
    let zip_path = tmp_dir.path().join("book.zip");
    {
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        zw.start_file("001.png", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zw, b"dummy").unwrap();
        zw.finish().unwrap();
    }
    let archive = Arc::new(manga_core::MangaArchive::open(&zip_path).unwrap());

    let make_job = |gen_id, page_idx, is_current| super::PrefetchJob {
        gen_id,
        archive: Arc::clone(&archive),
        page_idx,
        is_current,
        target_box: None,
    };

    // 待機中の先読み (page 2, 3) のうち page 2 に到達して is_current=true へ昇格
    let initial_targets: HashSet<usize> = [1, 2, 3].into_iter().collect();
    let dropped = queue.replace_jobs(
        1,
        initial_targets,
        vec![
            make_job(1, 3, false),
            make_job(1, 1, false),
            make_job(1, 2, false),
        ],
    );
    assert!(dropped.is_empty());

    let promoted_targets: HashSet<usize> = [2, 3, 4].into_iter().collect();
    let dropped2 = queue.replace_jobs(
        1,
        promoted_targets.clone(),
        vec![
            make_job(1, 3, false),
            make_job(1, 4, false),
            make_job(1, 2, true),
        ],
    );
    assert!(dropped2.contains(&1));

    // 昇格された現在ページ (page 2) が先読みより先に pop されること
    let first = queue.pop().expect("promoted job should be popped");
    assert_eq!(first.page_idx, 2);
    assert!(queue.is_in_flight(1, 2));

    // in_flight の page 2 が新 active_targets に含まれていれば Skipped にならないこと
    let next_targets: HashSet<usize> = [2, 3].into_iter().collect();
    let _ = queue.replace_jobs(1, next_targets, vec![make_job(1, 3, false)]);
    assert!(queue.is_job_relevant(1, 2));

    queue.finish_job(1, 2);
    drop(first);

    // 世代更新時に待機中の古いジョブが即クリアされ、archive 参照が 0 になること
    let weak = Arc::downgrade(&archive);
    drop(archive);
    assert_eq!(weak.strong_count(), 1); // 待機中の page 3 のみ
    queue.clear_for_generation(2);
    assert_eq!(weak.strong_count(), 0);
}

fn join_with_timeout<T: Send + 'static>(
    handle: std::thread::JoinHandle<T>,
    timeout: std::time::Duration,
    label: &str,
) -> T {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(handle.join());
    });
    match done_rx.recv_timeout(timeout) {
        Ok(Ok(val)) => val,
        Ok(Err(panic_payload)) => std::panic::resume_unwind(panic_payload),
        Err(_) => panic!("timed out waiting for thread `{label}`"),
    }
}

#[test]
fn prefetch_queue_close_unblocks_waiting_worker_and_stops_accepting_jobs() {
    let queue = super::PrefetchQueue::new();
    let worker_queue = queue.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = started_tx.send(());
        worker_queue.pop().is_none()
    });
    started_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    queue.close();
    assert!(join_with_timeout(
        handle,
        std::time::Duration::from_secs(2),
        "prefetch_queue_close"
    ));
    assert!(queue.pop().is_none());
}

#[test]
fn prefetch_queue_request_resizer_reset_wakes_worker_and_runs_callback() {
    let queue = super::PrefetchQueue::new();
    let worker_queue = queue.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (reset_tx, reset_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = started_tx.send(());
        let mut seen = 0u64;
        let res = worker_queue.pop_with_reset(&mut seen, || {
            let _ = reset_tx.send(());
        });
        (res.is_none(), seen)
    });
    started_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    queue.request_resizer_reset();
    reset_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("waiting worker should invoke reset callback");
    queue.close();
    let (closed_none, seen) = join_with_timeout(
        handle,
        std::time::Duration::from_secs(2),
        "prefetch_queue_resizer_reset",
    );
    assert!(closed_none);
    assert_eq!(seen, 1);
}

#[test]
fn expected_fitted_dimensions_and_freshness_use_downscaled_target() {
    let orig = manga_core::ImageDimension::new(4000, 6000);
    // WQHD 見開き半面 (1280, 1440) -> (960, 1440) ≒ 5.27 MiB（元解像度 91.55 MiB より大幅に小さい）
    let (w, h) = super::expected_fitted_dimensions(orig, Some((1280, 1440)));
    assert_eq!((w, h), (960, 1440));
    let est_bytes = (w as u64) * (h as u64) * 4;
    assert!(est_bytes < 6 * 1024 * 1024);

    // 縦長ページは (2560, 1440) でも (1280, 1440) でも同じ (960, 1440) に収まるため再デコード不要
    let fitted = dummy_visual(960, 1440);
    assert!(super::is_cached_frame_fresh_for_box(
        &fitted,
        Some((2560, 1440)),
        Some(orig),
        Some((1280, 1440)),
    ));
    // ウィンドウ拡大で期待寸法が大きくなったら再デコード対象になること
    assert!(!super::is_cached_frame_fresh_for_box(
        &fitted,
        Some((1280, 1440)),
        Some(orig),
        Some((1920, 2160)),
    ));

    // フル幅や元解像度で保持済みのフレームも、縮小方向の desired_box では
    // Mitchell 縮小をやり直してモアレを防ぐため再デコード対象になること
    let full_orig = dummy_visual(4000, 6000);
    assert!(!super::is_cached_frame_fresh_for_box(
        &full_orig,
        None,
        Some(orig),
        Some((1280, 1440)),
    ));
    let wide_fitted = dummy_visual(1440, 2160);
    assert!(!super::is_cached_frame_fresh_for_box(
        &wide_fitted,
        Some((2560, 2160)),
        Some(orig),
        Some((1280, 1440)),
    ));
}

#[test]
fn page_in_paired_spread_lookup_matches_target_box() {
    use manga_core::{ImageDimension, LayoutEngine, ViewMode};

    let dims = vec![
        Some(ImageDimension::new(1000, 1400)),
        Some(ImageDimension::new(1000, 1400)),
        Some(ImageDimension::new(1000, 1400)),
        Some(ImageDimension::new(2000, 1400)),
    ];
    // 表紙(0)単独、1-2見開き(縦長)、3単独(横長)
    let spreads = LayoutEngine::new().calculate_spreads(4, &dims, ViewMode::Spread, true);
    let flags = super::build_paired_spread_flags(4, &spreads);
    assert_eq!(flags, vec![false, true, true, false]);

    assert_eq!(
        super::compute_target_box_for_page((2000, 1400), ViewMode::Spread, flags[0], dims[0]),
        Some((2000, 1400))
    );
    assert_eq!(
        super::compute_target_box_for_page((2000, 1400), ViewMode::Spread, flags[1], dims[1]),
        Some((1000, 1400))
    );
    assert_eq!(
        super::compute_target_box_for_page((2000, 1400), ViewMode::Spread, flags[2], dims[2]),
        Some((1000, 1400))
    );
    assert_eq!(
        super::compute_target_box_for_page((2000, 1400), ViewMode::Spread, flags[3], dims[3]),
        Some((2000, 1400))
    );
    assert_eq!(
        super::compute_target_box_for_page((2000, 1400), ViewMode::Single, flags[1], dims[1]),
        Some((2000, 1400))
    );
    assert_eq!(
        super::compute_target_box_for_page((0, 1400), ViewMode::Spread, flags[1], dims[1]),
        None
    );
}

fn make_open_job(req_id: u64, path: &str) -> super::OpenBookJob {
    super::OpenBookJob {
        req_id,
        path: std::path::PathBuf::from(path),
        cache_dir: std::path::PathBuf::new(),
        default_view_mode: manga_core::ViewMode::Spread,
        auto_left_second: true,
        target_box: None,
        enqueued_at: std::time::Instant::now(),
    }
}

#[test]
fn open_book_queue_serializes_and_keeps_only_latest_pending() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let executed = Arc::new(Mutex::new(Vec::<(u64, std::path::PathBuf)>::new()));
    let (a_started_tx, a_started_rx) = mpsc::channel();
    let (release_a_tx, release_a_rx) = mpsc::channel();
    let release_a_rx = Arc::new(Mutex::new(release_a_rx));
    let (d_done_tx, d_done_rx) = mpsc::channel();

    let active_w = Arc::clone(&active);
    let max_active_w = Arc::clone(&max_active);
    let executed_w = Arc::clone(&executed);
    let mut queue = super::OpenBookQueue::spawn_with_executor(move |job, _wait_ms| {
        let cur = active_w.fetch_add(1, Ordering::SeqCst) + 1;
        max_active_w.fetch_max(cur, Ordering::SeqCst);
        executed_w.lock().unwrap().push((job.req_id, job.path.clone()));
        if job.req_id == 1 {
            let _ = a_started_tx.send(());
            let _ = release_a_rx.lock().unwrap().recv();
        } else if job.req_id == 4 {
            let _ = d_done_tx.send(());
        }
        active_w.fetch_sub(1, Ordering::SeqCst);
    });

    queue.enqueue(make_open_job(1, "A.zip"));
    a_started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    // A 実行中に B -> C -> D を連続投入すると、B・C は上書き破棄され D だけが残る
    queue.enqueue(make_open_job(2, "B.zip"));
    queue.enqueue(make_open_job(3, "C.zip"));
    queue.enqueue(make_open_job(4, "D.zip"));
    assert_eq!(
        queue.latest_target_path(),
        Some(std::path::PathBuf::from("D.zip"))
    );

    let _ = release_a_tx.send(());
    d_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    queue.close();
    queue.take_worker().unwrap().join().unwrap();

    assert_eq!(max_active.load(Ordering::SeqCst), 1);
    assert_eq!(
        *executed.lock().unwrap(),
        vec![
            (1, std::path::PathBuf::from("A.zip")),
            (4, std::path::PathBuf::from("D.zip")),
        ]
    );
}

#[test]
fn open_book_queue_latest_target_and_duplicate_guard() {
    use std::path::Path;
    use std::sync::atomic::Ordering;
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    // is_opening_book == false のときは同一パスでも抑止しない
    assert!(!super::should_suppress_duplicate_open(
        false,
        Some(Path::new("A.zip")),
        Path::new("A.zip")
    ));
    assert!(!super::should_suppress_duplicate_open(
        false,
        None,
        Path::new("A.zip")
    ));

    // B が実行中 (in_flight) に A が来た場合 (A -> B -> A) は抑止しない
    let (b_started_tx, b_started_rx) = mpsc::channel();
    let (release_b_tx, release_b_rx) = mpsc::channel();
    let release_b_rx = Arc::new(Mutex::new(release_b_rx));
    let (a_done_tx, a_done_rx) = mpsc::channel();
    let executed = Arc::new(Mutex::new(Vec::<u64>::new()));
    let executed_w = Arc::clone(&executed);
    let worker_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_count_w = Arc::clone(&worker_count);

    let mut queue = super::OpenBookQueue::spawn_with_executor(move |job, _wait_ms| {
        worker_count_w.fetch_add(1, Ordering::SeqCst);
        executed_w.lock().unwrap().push(job.req_id);
        if job.req_id == 1 {
            let _ = b_started_tx.send(());
            let _ = release_b_rx.lock().unwrap().recv();
        } else if job.req_id == 2 {
            let _ = a_done_tx.send(());
        }
    });

    queue.enqueue(make_open_job(1, "B.zip"));
    b_started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    // in_flight=B に対して B は抑止、A は許可される
    assert!(super::should_suppress_duplicate_open(
        true,
        queue.latest_target_path().as_deref(),
        Path::new("B.zip")
    ));
    assert!(!super::should_suppress_duplicate_open(
        true,
        queue.latest_target_path().as_deref(),
        Path::new("A.zip")
    ));

    // A を積んだ後は pending=A が優先され、A は抑止・B は許可される
    queue.enqueue(make_open_job(2, "A.zip"));
    assert_eq!(
        queue.latest_target_path(),
        Some(std::path::PathBuf::from("A.zip"))
    );
    assert!(super::should_suppress_duplicate_open(
        true,
        queue.latest_target_path().as_deref(),
        Path::new("A.zip")
    ));
    assert!(!super::should_suppress_duplicate_open(
        true,
        queue.latest_target_path().as_deref(),
        Path::new("B.zip")
    ));

    let _ = release_b_tx.send(());
    a_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    queue.close();
    queue.take_worker().unwrap().join().unwrap();

    assert_eq!(*executed.lock().unwrap(), vec![1, 2]);
    assert_eq!(worker_count.load(Ordering::SeqCst), 2);
}

#[test]
fn execute_open_steps_skips_remaining_steps_when_req_id_is_stale() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    // 1. open 前に陳腐化 -> open / settings / decode / build のいずれも呼ばれない
    let gen1 = AtomicU64::new(2);
    let called = AtomicBool::new(false);
    let res1 = super::execute_open_steps(
        1,
        &gen1,
        || {
            called.store(true, Ordering::SeqCst);
            Ok::<_, &str>("archive")
        },
        |_| {
            called.store(true, Ordering::SeqCst);
            "settings"
        },
        |_| {
            called.store(true, Ordering::SeqCst);
            Some("img")
        },
        |_| {
            called.store(true, Ordering::SeqCst);
            Some("frame")
        },
    );
    assert!(res1.is_none());
    assert!(!called.load(Ordering::SeqCst));

    // 2. open 完了直後に陳腐化 -> settings / decode / build は呼ばれない
    let gen2 = AtomicU64::new(1);
    let after_open = AtomicBool::new(false);
    let res2 = super::execute_open_steps(
        1,
        &gen2,
        || {
            gen2.store(2, Ordering::SeqCst);
            Ok::<_, &str>("archive")
        },
        |_| {
            after_open.store(true, Ordering::SeqCst);
            "settings"
        },
        |_| {
            after_open.store(true, Ordering::SeqCst);
            Some("img")
        },
        |_| {
            after_open.store(true, Ordering::SeqCst);
            Some("frame")
        },
    );
    assert!(res2.is_none());
    assert!(!after_open.load(Ordering::SeqCst));

    // 3. settings 読込中に陳腐化 -> decode_page(0) 相当 / build_frame は呼ばれない
    let gen3 = AtomicU64::new(1);
    let decode_called = AtomicBool::new(false);
    let res3 = super::execute_open_steps(
        1,
        &gen3,
        || Ok::<_, &str>("archive"),
        |_| {
            gen3.store(2, Ordering::SeqCst);
            "settings"
        },
        |_| {
            decode_called.store(true, Ordering::SeqCst);
            Some("img")
        },
        |_| {
            decode_called.store(true, Ordering::SeqCst);
            Some("frame")
        },
    );
    assert!(res3.is_none());
    assert!(!decode_called.load(Ordering::SeqCst));

    // 4. decode 中に陳腐化 -> build_frame は呼ばれない
    let gen4 = AtomicU64::new(1);
    let build_called = AtomicBool::new(false);
    let res4 = super::execute_open_steps(
        1,
        &gen4,
        || Ok::<_, &str>("archive"),
        |_| "settings",
        |_| {
            gen4.store(2, Ordering::SeqCst);
            Some("img")
        },
        |_| {
            build_called.store(true, Ordering::SeqCst);
            Some("frame")
        },
    );
    assert!(res4.is_none());
    assert!(!build_called.load(Ordering::SeqCst));

    // 5. build_frame 中に陳腐化 -> 結果は送信されない (None)
    let gen5 = AtomicU64::new(1);
    let res5 = super::execute_open_steps(
        1,
        &gen5,
        || Ok::<_, &str>("archive"),
        |_| "settings",
        |_| Some("img"),
        |_| {
            gen5.store(2, Ordering::SeqCst);
            Some("frame")
        },
    );
    assert!(res5.is_none());

    // 6. open が Err でも既に陳腐化していれば送信しない (None)
    let gen6 = AtomicU64::new(1);
    let res6 = super::execute_open_steps(
        1,
        &gen6,
        || {
            gen6.store(2, Ordering::SeqCst);
            Err::<&str, _>("io error")
        },
        |_| "settings",
        |_| Some("img"),
        |_| Some("frame"),
    );
    assert!(res6.is_none());

    // 7. 正常完了時は結果が返る
    let gen7 = AtomicU64::new(7);
    let res7 = super::execute_open_steps(
        7,
        &gen7,
        || Ok::<_, &str>("archive"),
        |_| "settings",
        |_| Some("img"),
        |_| Some("frame"),
    );
    assert_eq!(res7, Some(Ok(("archive", "settings", Some("frame")))));
}

#[test]
fn open_book_queue_close_terminates_worker_and_drops_pending() {
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let executed = Arc::new(Mutex::new(Vec::<u64>::new()));
    let executed_w = Arc::clone(&executed);

    let mut queue = super::OpenBookQueue::spawn_with_executor(move |job, _wait_ms| {
        executed_w.lock().unwrap().push(job.req_id);
        let _ = started_tx.send(());
        let _ = release_rx.lock().unwrap().recv();
    });

    queue.enqueue(make_open_job(1, "A.zip"));
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    queue.enqueue(make_open_job(2, "B.zip"));

    // close で待機中の B を破棄し、A 解放後にワーカーが正常終了すること
    queue.close();
    assert_eq!(queue.latest_target_path(), Some(std::path::PathBuf::from("A.zip")));
    let _ = release_tx.send(());
    queue.take_worker().unwrap().join().unwrap();

    assert_eq!(*executed.lock().unwrap(), vec![1]);
    assert_eq!(queue.latest_target_path(), None);
    // close 後の enqueue は無視される
    queue.enqueue(make_open_job(3, "C.zip"));
    assert_eq!(queue.latest_target_path(), None);
}

#[test]
fn open_book_queue_drop_terminates_worker_without_explicit_close() {
    use std::time::Duration;

    let mut queue = super::OpenBookQueue::spawn_with_executor(|_job, _wait_ms| {});
    let handle = queue.take_worker().unwrap();
    drop(queue);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = handle.join();
        let _ = done_tx.send(());
    });
    assert!(
        done_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
        "OpenBookQueue の Drop 時にワーカースレッドが終了するべき"
    );
}

#[test]
fn open_book_queue_request_resizer_reset_wakes_worker_and_runs_callback() {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    let state = Arc::new((
        Mutex::new(super::OpenBookQueueState {
            pending: None,
            in_flight_path: None,
            resizer_epoch: 0,
            closed: false,
        }),
        Condvar::new(),
    ));
    let worker_state = Arc::clone(&state);
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (reset_tx, reset_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = started_tx.send(());
        let mut seen = 0u64;
        let res = super::OpenBookQueue::pop_from(&worker_state, &mut seen, || {
            let _ = reset_tx.send(());
        });
        (res.is_none(), seen)
    });
    started_rx.recv().unwrap();
    std::thread::sleep(Duration::from_millis(10));
    let queue = super::OpenBookQueue {
        state,
        worker: None,
    };
    queue.request_resizer_reset();
    reset_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("waiting open-book worker should invoke reset callback");
    queue.close();
    let (closed_none, seen) = handle.join().unwrap();
    assert!(closed_none);
    assert_eq!(seen, 1);
}

#[test]
fn run_open_book_job_respects_stale_req_and_reports_active_error() {
    use std::sync::atomic::AtomicU64;

    let (tx, rx) = flume::unbounded();
    let req_gen = AtomicU64::new(2);

    // 1. 開始前に既に陳腐化しているジョブは送信されない
    super::run_open_book_job(
        make_open_job(1, "nonexistent_stale.zip"),
        0.0,
        &req_gen,
        &tx,
    );
    assert!(rx.try_recv().is_err());

    // 2. 最新 req_id のジョブで存在しないパスを開くと Err が送信される
    super::run_open_book_job(
        make_open_job(2, "nonexistent_active.zip"),
        0.5,
        &req_gen,
        &tx,
    );
    let outcome = rx.try_recv().expect("active error outcome should be sent");
    assert_eq!(outcome.req_id, 2);
    assert!(outcome.result.is_err());
}

#[test]
fn duplicate_open_guard_suppresses_same_path_during_finish_to_rx_gap() {
    use std::path::{Path, PathBuf};

    // ワーカーの finish_in 後・open_rx 受信前で queue.latest_target_path() が None でも、
    // opening_path が Some(A) なら同一パス A の重複投入は抑止される
    let effective = super::effective_latest_target_path(None, Some(Path::new("A.zip")));
    assert_eq!(effective.as_deref(), Some(Path::new("A.zip")));
    assert!(super::should_suppress_duplicate_open(
        true,
        effective.as_deref(),
        Path::new("A.zip")
    ));
    assert!(!super::should_suppress_duplicate_open(
        true,
        effective.as_deref(),
        Path::new("B.zip")
    ));
    // queue 側に新しいターゲットがある場合は opening_path より優先されること
    let overridden = super::effective_latest_target_path(
        Some(PathBuf::from("B.zip")),
        Some(Path::new("A.zip")),
    );
    assert_eq!(overridden.as_deref(), Some(Path::new("B.zip")));
    assert!(!super::should_suppress_duplicate_open(
        true,
        overridden.as_deref(),
        Path::new("A.zip")
    ));
}

#[test]
fn resume_scans_after_open_failure_plan() {
    let base = super::ResumeScansInput {
        is_reader_active: true,
        has_archive: true,
        has_ugoira: false,
        has_unresolved_dims: true,
        dim_scan_running: false,
        auto_left_second: true,
        has_front_matter: false,
        front_matter_running: false,
        total_pages: 10,
    };
    // 旧本表示中でキャンセル済みスキャン（running=false）なら再開する
    assert_eq!(super::plan_resume_scans_after_open_failure(base), (true, true, true));
    // 既に全寸法解決済み・前付け確定済みなら先読みのみ再開
    assert_eq!(
        super::plan_resume_scans_after_open_failure(super::ResumeScansInput {
            has_unresolved_dims: false,
            has_front_matter: true,
            ..base
        }),
        (true, false, false)
    );
    // 非アクティブ・アーカイブなし・うごイラ中は再開しない
    assert_eq!(
        super::plan_resume_scans_after_open_failure(super::ResumeScansInput {
            is_reader_active: false,
            ..base
        }),
        (false, false, false)
    );
    assert_eq!(
        super::plan_resume_scans_after_open_failure(super::ResumeScansInput {
            has_archive: false,
            ..base
        }),
        (false, false, false)
    );
    assert_eq!(
        super::plan_resume_scans_after_open_failure(super::ResumeScansInput {
            has_ugoira: true,
            ..base
        }),
        (false, false, false)
    );
    // 既に動作中（running=true）なら二重起動しない
    assert_eq!(
        super::plan_resume_scans_after_open_failure(super::ResumeScansInput {
            dim_scan_running: true,
            front_matter_running: true,
            ..base
        }),
        (true, false, false)
    );
    // 単一ページ本や auto_left_second=false では前付け判定を再開しない
    assert_eq!(
        super::plan_resume_scans_after_open_failure(super::ResumeScansInput {
            auto_left_second: false,
            ..base
        }),
        (true, true, false)
    );
    assert_eq!(
        super::plan_resume_scans_after_open_failure(super::ResumeScansInput {
            total_pages: 1,
            ..base
        }),
        (true, true, false)
    );
}

#[test]
fn held_nav_throttle_waits_for_open_book_and_spread_ready() {
    // ページ送り: 現在見開きが未準備なら抑止、準備済みならオープン中でも許可（既存挙動維持）
    assert!(super::should_throttle_held_nav(true, false, false));
    assert!(super::should_throttle_held_nav(true, false, true));
    assert!(!super::should_throttle_held_nav(true, true, false));
    assert!(!super::should_throttle_held_nav(true, true, true));

    // 本送り（NextBook / PrevBook）: オープン進行中は抑止し、完了後は見開き準備状態に関わらず許可
    assert!(super::should_throttle_held_nav(false, true, true));
    assert!(super::should_throttle_held_nav(false, false, true));
    assert!(!super::should_throttle_held_nav(false, true, false));
    assert!(!super::should_throttle_held_nav(false, false, false));
}

#[gpui::test]
async fn static_decode_clears_probed_animated_page_stops_player_and_recomputes_spreads(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::AppContext;
    cx.executor().allow_parking();
    use std::io::Write;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use manga_core::{
        ConfigManager, ImageDimension, MangaArchive, PageSpread, StoragePaths, ThemeMode,
        ViewMode, WindowMaterial,
    };
    use parking_lot::Mutex;

    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let zip_path = temp.path().join("static_large_probe.zip");
    let mut png_bytes = Vec::new();
    image::RgbaImage::from_pixel(40, 60, image::Rgba([180, 180, 180, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    {
        let f = std::fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 1..=5 {
            zw.start_file(format!("{i:03}.png"), opts).unwrap();
            zw.write_all(&png_bytes).unwrap();
        }
        zw.finish().unwrap();
    }
    let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());

    let paths = StoragePaths::from_custom_base(temp.path(), true);
    let mut cfg = ConfigManager::new(paths);
    cfg.config_mut().auto_left_second_page = false;
    let config_manager = Arc::new(Mutex::new(cfg));
    let is_reader_active = Arc::new(AtomicBool::new(true));
    let gc = crate::ui::image_cache::TextureGcQueue::new();
    let theme = crate::ui::theme::ThemeTokens::resolve_with_material_support(
        ThemeMode::Dark,
        WindowMaterial::Solid,
        false,
    );

    let reader = cx.new(|cx| {
        super::ReaderView::new_with_hooks(
            config_manager,
            is_reader_active,
            gc,
            theme,
            crate::platform::hooks::PlatformHooks::headless_test(),
            cx,
        )
    });

    let dummy_img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        40,
        60,
        image::Rgba([100, 150, 200, 255]),
    ));
    let loaded_frame = crate::image_util::dynamic_image_to_visual_frame(dummy_img, None);

    reader.update(cx, |view, _cx| {
        let gen_id = view.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        view.is_opening_book = false;
        view.archive = Some(Arc::clone(&archive));
        view.total_pages = 5;
        view.dimensions = vec![Some(ImageDimension::new(40, 60)); 5];
        view.view_mode = ViewMode::Spread;
        view.front_matter = None;
        view.is_manual_offset_adjusted = false;
        // >32 MiB のプローブ保留により page 2 がアニメ仮判定されている状態を模擬
        view.animated_pages.insert(2);
        view.recompute_spreads();
        assert_eq!(
            view.spreads,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Single { page_index: 1 },
                PageSpread::Single { page_index: 2 },
                PageSpread::Spread {
                    right_page: Some(3),
                    left_page: Some(4),
                },
            ]
        );

        // page 2 を表示し、アニメーションプレイヤー起動済みの状態を作る
        view.current_spread_idx = 2;
        view.sync_media_or_prefetch();
        let gen_before_stop = view.animated_gen;
        assert_eq!(view.animated_page_idx, Some(2));
        assert!(view.animated_player.is_some());

        // 本デコードが静止画（is_animated = false）と判明したバッチを反映
        let needs_notify = view.apply_page_load_batch(vec![(
            gen_id,
            2,
            super::PageLoadOutcome::Loaded(
                loaded_frame,
                Some(ImageDimension::new(40, 60)),
                None,
                false,
            ),
        )]);
        assert!(needs_notify);
        assert!(!view.animated_pages.contains(&2));
        assert!(view.animated_player.is_none());
        assert_eq!(view.animated_page_idx, None);
        assert!(view.animated_frame.is_none());
        assert!(view.animated_gen > gen_before_stop);
        assert!(view.page_cache.contains_key(&2));
        assert_eq!(
            view.spreads,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Spread {
                    right_page: Some(1),
                    left_page: Some(2),
                },
                PageSpread::Spread {
                    right_page: Some(3),
                    left_page: Some(4),
                },
            ]
        );
        assert_eq!(view.current_spread_idx, 1);

        // 再訪問・再同期してもアニメーションプレイヤーは再起動されない
        view.sync_media_or_prefetch();
        assert!(view.animated_player.is_none());
        assert_eq!(view.animated_page_idx, None);

        // page_cache から退避された後に遅延プローブ（>32 MiB 仮判定）が到着しても再登録されない
        view.page_cache.clear();
        let probe_changed = view.apply_dimension_probe_results(vec![
            manga_core::PageProbeResult {
                page_index: 2,
                dimension: Some(ImageDimension::new(40, 60)),
                is_animated: true,
            },
        ]);
        assert!(!probe_changed);
        assert!(!view.animated_pages.contains(&2));
        assert!(view.animated_player.is_none());
        assert_eq!(view.animated_page_idx, None);
        assert_eq!(view.spreads.len(), 3);
    });
}

#[gpui::test]
async fn static_decode_of_prefetched_page_clears_probed_flag_and_merges_current_spread(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::AppContext;
    cx.executor().allow_parking();
    use std::io::Write;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use manga_core::{
        ConfigManager, ImageDimension, MangaArchive, PageSpread, StoragePaths, ThemeMode,
        ViewMode, WindowMaterial,
    };
    use parking_lot::Mutex;

    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let zip_path = temp.path().join("static_prefetch_probe.zip");
    let mut png_bytes = Vec::new();
    image::RgbaImage::from_pixel(40, 60, image::Rgba([180, 180, 180, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    {
        let f = std::fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 1..=5 {
            zw.start_file(format!("{i:03}.png"), opts).unwrap();
            zw.write_all(&png_bytes).unwrap();
        }
        zw.finish().unwrap();
    }
    let archive = Arc::new(MangaArchive::open(&zip_path).unwrap());

    let paths = StoragePaths::from_custom_base(temp.path(), true);
    let mut cfg = ConfigManager::new(paths);
    cfg.config_mut().auto_left_second_page = false;
    let config_manager = Arc::new(Mutex::new(cfg));
    let is_reader_active = Arc::new(AtomicBool::new(true));
    let gc = crate::ui::image_cache::TextureGcQueue::new();
    let theme = crate::ui::theme::ThemeTokens::resolve_with_material_support(
        ThemeMode::Dark,
        WindowMaterial::Solid,
        false,
    );

    let reader = cx.new(|cx| {
        super::ReaderView::new_with_hooks(
            config_manager,
            is_reader_active,
            gc,
            theme,
            crate::platform::hooks::PlatformHooks::headless_test(),
            cx,
        )
    });

    let dummy_img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        40,
        60,
        image::Rgba([100, 150, 200, 255]),
    ));
    let loaded_frame = crate::image_util::dynamic_image_to_visual_frame(dummy_img, None);

    reader.update(cx, |view, _cx| {
        let gen_id = view.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        view.is_opening_book = false;
        view.archive = Some(Arc::clone(&archive));
        view.total_pages = 5;
        view.dimensions = vec![Some(ImageDimension::new(40, 60)); 5];
        view.view_mode = ViewMode::Spread;
        view.front_matter = None;
        view.is_manual_offset_adjusted = false;
        view.animated_pages.insert(2);
        view.recompute_spreads();
        // 現在表示中はスプレッド1（page 1 単独）。page 2 は先読み対象（非再生中）
        view.current_spread_idx = 1;
        assert_eq!(view.spreads[1], PageSpread::Single { page_index: 1 });

        let needs_notify = view.apply_page_load_batch(vec![(
            gen_id,
            2,
            super::PageLoadOutcome::Loaded(
                loaded_frame,
                Some(ImageDimension::new(40, 60)),
                None,
                false,
            ),
        )]);
        assert!(needs_notify);
        assert!(!view.animated_pages.contains(&2));
        assert!(view.decoded_static_pages.contains(&2));
        assert_eq!(
            view.spreads[1],
            PageSpread::Spread {
                right_page: Some(1),
                left_page: Some(2),
            }
        );
        assert_eq!(view.current_spread_idx, 1);
        assert!(view.animated_player.is_none());

        // 既に静止画確定済みのページ 0 に対しても遅延プローブが仮判定を入れないこと
        view.decoded_static_pages.insert(0);
        let probe_changed = view.apply_dimension_probe_results(vec![
            manga_core::PageProbeResult {
                page_index: 0,
                dimension: Some(ImageDimension::new(40, 60)),
                is_animated: true,
            },
        ]);
        assert!(!probe_changed);
        assert!(!view.animated_pages.contains(&0));
    });
}

#[test]
fn queues_clear_pending_and_generation_checks() {
    let pq = super::PrefetchQueue::new();
    pq.clear_for_generation(5);
    assert!(pq.is_gen_current(5));
    assert!(!pq.is_gen_current(6));

    assert!(pq.clear_pending_only().is_empty());
    pq.close();
    assert!(pq.pop().is_none());

    let mut oq = super::OpenBookQueue::spawn_with_executor(|_, _| {});
    oq.enqueue(make_open_job(1, "A.zip"));
    oq.clear_pending();
    oq.close();
    let _ = oq.take_worker();
}

#[test]
fn layout_math_boundaries_cover_zero_and_single_cases() {
    use manga_core::{ImageDimension, PageSpread, ViewMode};

    use super::layout_math::{
        compute_dummy_blank_size, compute_narrow_right_page_frame, is_cached_frame_fresh_for_box,
    };
    use crate::reader::hud::{resolve_step_next_page_state, rtl_scrubber_target_page};

    let spread = PageSpread::Spread {
        right_page: Some(1),
        left_page: Some(2),
    };
    let left = ImageDimension::new(1000, 1400);
    // narrow right page frame: 0 寸法時は None、細幅時は Some
    assert!(compute_narrow_right_page_frame(
        &spread,
        Some(left),
        Some(ImageDimension::new(0, 1400)),
        1000.0,
        1400.0
    )
    .is_none());
    assert!(compute_narrow_right_page_frame(
        &spread,
        Some(left),
        Some(ImageDimension::new(500, 1400)),
        1000.0,
        1400.0
    )
    .is_some());

    // dummy blank size: Single 時は None、片側見開き時は Some
    assert!(compute_dummy_blank_size(
        &PageSpread::Single { page_index: 0 },
        800.0,
        1200.0,
        1600.0,
        1200.0,
        None
    )
    .is_none());
    assert!(compute_dummy_blank_size(
        &PageSpread::Spread {
            right_page: None,
            left_page: Some(1),
        },
        800.0,
        1200.0,
        1600.0,
        1200.0,
        Some(ImageDimension::new(800, 1200))
    )
    .is_some());

    // step_next_page_state: Single モードは front_matter を変更せず(changed=false)次ページへ、最終ページは None
    let (next_p, _fm, changed) = resolve_step_next_page_state(
        Some(&PageSpread::Single { page_index: 0 }),
        5,
        ViewMode::Single,
        None,
    )
    .unwrap();
    assert_eq!(next_p, 1);
    assert!(!changed);
    assert!(resolve_step_next_page_state(
        Some(&PageSpread::Single { page_index: 4 }),
        5,
        ViewMode::Spread,
        None
    )
    .is_none());

    // rtl_scrubber_target_page: total <= 1 は 0、範囲外クランプ
    assert_eq!(rtl_scrubber_target_page(0.5, 0), 0);
    assert_eq!(rtl_scrubber_target_page(0.5, 1), 0);
    assert_eq!(rtl_scrubber_target_page(-1.0, 10), 9);
    assert_eq!(rtl_scrubber_target_page(2.0, 10), 0);

    // is_cached_frame_fresh_for_box: orig_dim None は false
    let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        10,
        10,
        image::Rgba([0, 0, 0, 255]),
    ));
    let frame = crate::image_util::dynamic_image_to_visual_frame(img, None);
    assert!(!is_cached_frame_fresh_for_box(&frame, None, None, Some((10, 10))));
}

#[gpui::test]
async fn reader_actions_guard_opening_and_emit_boundary_toasts(cx: &mut gpui::TestAppContext) {
    use manga_core::PageSpread;

    use crate::input_bindings::ReaderAction;
    use crate::reader::{ReaderEvent, ReaderView};

    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let cfg_paths = manga_core::StoragePaths::from_custom_base(temp.path(), true);
    let cfg = std::sync::Arc::new(parking_lot::Mutex::new(manga_core::ConfigManager::new(cfg_paths)));
    let gc = crate::ui::image_cache::TextureGcQueue::new();
    let is_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let theme = crate::ui::theme::ThemeTokens::dark();
    let window = cx.add_window(|_window, cx| ReaderView::new(cfg, is_active, gc, theme, cx));
    let reader = window.root(cx).unwrap();
    let toasts = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let toasts_cb = std::sync::Arc::clone(&toasts);
    let back_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let back_cb = std::sync::Arc::clone(&back_called);

    let _sub = window
        .update(cx, |_r, _w, cx| {
            cx.subscribe(&reader, move |_this, _view, event, _cx| match event {
                ReaderEvent::ShowToast { message, .. } => toasts_cb.lock().push(message.clone()),
                ReaderEvent::BackToShelf => {
                    back_cb.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                _ => {}
            })
        })
        .unwrap();

    // is_opening_book 中は NextPage が抑止されトーストも出ない
    window
        .update(cx, |view, window, cx| {
            view.is_opening_book = true;
            view.spreads = vec![PageSpread::Single { page_index: 0 }];
            view.current_spread_idx = 0;
            view.execute_action(ReaderAction::NextPage, window, cx);
        })
        .unwrap();
    assert!(toasts.lock().is_empty());

    // オープン完了後は先頭で PrevPage・末尾で NextPage が境界トーストを出し、BackToShelf でイベント発火
    window
        .update(cx, |view, window, cx| {
            view.is_opening_book = false;
            view.execute_action(ReaderAction::PrevPage, window, cx);
            view.execute_action(ReaderAction::NextPage, window, cx);
            view.execute_action(ReaderAction::BackToShelf, window, cx);
        })
        .unwrap();
    assert_eq!(toasts.lock().len(), 2);
    assert!(back_called.load(std::sync::atomic::Ordering::SeqCst));
}
