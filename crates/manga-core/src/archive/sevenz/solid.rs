//! 7z ソリッド圧縮ブロックの段階展開ワーカー・キャンセル対応 I/O・キャッシュ退避制御

use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sevenz_rust2::{Archive, BlockDecoder, Password};

use crate::error::{CoreError, CoreResult};

use super::super::zip::read_entry_limited;
use super::super::{
    SharedArchiveData, MAX_ENTRY_UNCOMPRESSED_SIZE, MAX_METADATA_UNCOMPRESSED_SIZE,
};
use super::{map_sevenz_error, CANCELLED_ERR_MSG, MAX_SOLID_CACHE_BYTES, SEVENZ_MEMORY_LIMIT_KB};

/// キャンセルフラグを確認するチャンクサイズ（64 KB）
const CANCEL_CHECK_CHUNK_BYTES: usize = 64 * 1024;

/// 64KB チャンクごとに `cancel_flag` を検査する中断対応 `Cursor<SharedArchiveData>` ラッパー
pub(super) struct CancellableSharedMmapCursor {
    inner: Cursor<SharedArchiveData>,
    cancel_flag: Arc<AtomicBool>,
}

impl CancellableSharedMmapCursor {
    #[inline]
    pub(super) fn new(data: SharedArchiveData, cancel_flag: Arc<AtomicBool>) -> Self {
        Self {
            inner: Cursor::new(data),
            cancel_flag,
        }
    }
}

impl Read for CancellableSharedMmapCursor {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel_flag.load(Ordering::Acquire) {
            return Err(std::io::Error::other(CANCELLED_ERR_MSG));
        }
        let max_len = buf.len().min(CANCEL_CHECK_CHUNK_BYTES);
        self.inner.read(&mut buf[..max_len])
    }
}

impl Seek for CancellableSharedMmapCursor {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        if self.cancel_flag.load(Ordering::Acquire) {
            return Err(std::io::Error::other(CANCELLED_ERR_MSG));
        }
        self.inner.seek(pos)
    }
}

/// 展開出力を 64KB ごとにキャンセル判定しつつ物理上限（`max_size`）付きで読み出す
pub(super) fn read_entry_limited_cancellable<R: Read + ?Sized>(
    reader: &mut R,
    entry_name: &str,
    capacity_hint: u64,
    max_size: u64,
    cancel_flag: &AtomicBool,
) -> CoreResult<Vec<u8>> {
    let initial_cap = capacity_hint.min(max_size).min(4 * 1024 * 1024) as usize;
    let mut buffer = Vec::with_capacity(initial_cap);
    let limit = (max_size as usize).saturating_add(1);
    let mut chunk = [0u8; 16 * 1024];
    let mut bytes_since_check = 0usize;

    while buffer.len() < limit {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)));
        }
        let to_read = chunk.len().min(limit - buffer.len());
        let n = reader.read(&mut chunk[..to_read])?;
        if n == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..n]);
        bytes_since_check += n;
        if bytes_since_check >= CANCEL_CHECK_CHUNK_BYTES {
            bytes_since_check = 0;
            if cancel_flag.load(Ordering::Acquire) {
                return Err(CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)));
            }
        }
    }

    if buffer.len() > max_size as usize {
        return Err(CoreError::ZipBombDetected {
            entry_name: entry_name.to_string(),
            max_size,
        });
    }

    Ok(buffer)
}

/// 非対象エントリの未読ストリームを 64KB ごとにキャンセル判定しながら読み捨てる
pub(super) fn drain_entry_cancellable<R: Read + ?Sized>(
    reader: &mut R,
    cancel_flag: &AtomicBool,
) -> std::io::Result<()> {
    let mut chunk = [0u8; 16 * 1024];
    let mut bytes_since_check = 0usize;
    loop {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(std::io::Error::other(CANCELLED_ERR_MSG));
        }
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        bytes_since_check += n;
        if bytes_since_check >= CANCEL_CHECK_CHUNK_BYTES {
            bytes_since_check = 0;
            if cancel_flag.load(Ordering::Acquire) {
                return Err(std::io::Error::other(CANCELLED_ERR_MSG));
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum SolidBlockFailure {
    ZipBomb { entry_name: String, max_size: u64 },
    Cancelled,
    SevenZ(String),
    Io(String),
}

impl SolidBlockFailure {
    fn from_core_error(err: CoreError) -> Self {
        match err {
            CoreError::ZipBombDetected {
                entry_name,
                max_size,
            } => Self::ZipBomb {
                entry_name,
                max_size,
            },
            CoreError::Io(ref e) if e.to_string().contains(CANCELLED_ERR_MSG) => Self::Cancelled,
            CoreError::Io(e) => Self::Io(e.to_string()),
            CoreError::SevenZ(msg) => {
                if msg.contains(CANCELLED_ERR_MSG) {
                    Self::Cancelled
                } else {
                    Self::SevenZ(msg)
                }
            }
            other => Self::SevenZ(other.to_string()),
        }
    }

    pub(super) fn to_core_error(&self) -> CoreError {
        match self {
            Self::ZipBomb {
                entry_name,
                max_size,
            } => CoreError::ZipBombDetected {
                entry_name: entry_name.clone(),
                max_size: *max_size,
            },
            Self::Cancelled => CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)),
            Self::SevenZ(msg) => CoreError::SevenZ(msg.clone()),
            Self::Io(msg) => CoreError::Io(std::io::Error::other(msg.clone())),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum SolidBlockStatus {
    Idle,
    Decoding,
    Completed,
    Failed(SolidBlockFailure),
}

pub(super) struct SolidBlockProgress {
    pub(super) status: SolidBlockStatus,
    pub(super) pages: HashMap<usize, Arc<Vec<u8>>>,
    pub(super) awaited_pages: HashMap<usize, usize>,
    pub(super) initial_target_page: Option<usize>,
    pub(super) resume_requested: bool,
    pub(super) is_paused_after_initial: bool,
    pub(super) active_workers: usize,
}

impl SolidBlockProgress {
    fn new() -> Self {
        Self {
            status: SolidBlockStatus::Idle,
            pages: HashMap::new(),
            awaited_pages: HashMap::new(),
            initial_target_page: None,
            resume_requested: false,
            is_paused_after_initial: false,
            active_workers: 0,
        }
    }
}

/// 待機中ページがスレッド起床前にキャッシュ退避されるのを防ぐ RAII ガード
pub(super) struct AwaitedPageGuard {
    pub(super) slot: Arc<SolidBlockSlot>,
    pub(super) page_index: usize,
}

impl Drop for AwaitedPageGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.state.lock() {
            if let Some(count) = guard.awaited_pages.get_mut(&self.page_index) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.awaited_pages.remove(&self.page_index);
                }
            }
        }
    }
}

pub(crate) struct SolidBlockSlot {
    pub(super) state: Mutex<SolidBlockProgress>,
    pub(super) condvar: Condvar,
}

impl SolidBlockSlot {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(SolidBlockProgress::new()),
            condvar: Condvar::new(),
        }
    }
}

/// ワーカースレッド終了時に必ず `active_workers` をデクリメントして `Condvar` を通知する RAII ガード
struct WorkerExitGuard {
    slot: Arc<SolidBlockSlot>,
}

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        let mut guard = self
            .slot
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.active_workers = guard.active_workers.saturating_sub(1);
        guard.is_paused_after_initial = false;
        if guard.active_workers == 0
            && matches!(
                guard.status,
                SolidBlockStatus::Idle | SolidBlockStatus::Decoding
            )
        {
            guard.status = SolidBlockStatus::Failed(SolidBlockFailure::SevenZ(
                "Solid block worker exited abnormally or panicked".to_string(),
            ));
        }
        self.slot.condvar.notify_all();
    }
}

pub(super) struct SolidBlockWorkerArgs {
    pub(super) block_index: usize,
    pub(super) initial_target_page: usize,
    pub(super) pause_window: Duration,
    pub(super) path: PathBuf,
    pub(super) mmap: SharedArchiveData,
    pub(super) archive: Arc<Archive>,
    pub(super) target_map: Arc<HashMap<usize, usize>>,
    pub(super) slot: Arc<SolidBlockSlot>,
    pub(super) all_slots: Vec<Arc<SolidBlockSlot>>,
    pub(super) cached_bytes_total: Arc<AtomicUsize>,
    pub(super) max_solid_cache_bytes: Arc<AtomicUsize>,
    pub(super) cancel_flag: Arc<AtomicBool>,
}

/// バックグラウンドスレッドでソリッドブロックを1パス段階展開し、1ページ完了ごとに通知する
pub(super) fn run_solid_block_worker(args: SolidBlockWorkerArgs) {
    let SolidBlockWorkerArgs {
        block_index,
        initial_target_page,
        pause_window,
        path,
        mmap,
        archive,
        target_map,
        slot,
        all_slots,
        cached_bytes_total,
        max_solid_cache_bytes,
        cancel_flag,
    } = args;
    let _exit_guard = WorkerExitGuard {
        slot: Arc::clone(&slot),
    };

    let Some(&start_file_index) = archive.stream_map.block_first_file_index.get(block_index) else {
        if let Ok(mut g) = slot.state.lock() {
            g.status = SolidBlockStatus::Failed(SolidBlockFailure::SevenZ(format!(
                "Missing block_first_file_index: {}",
                block_index
            )));
            slot.condvar.notify_all();
        }
        return;
    };

    let mut cursor = CancellableSharedMmapCursor::new(mmap, Arc::clone(&cancel_flag));
    let password = Password::empty();
    // 調査結果に基づき、Lzma2ReaderMt による辞書メモリ N 倍化とデタッチスレッドを防ぐため threads = 1 固定
    let decoder = BlockDecoder::new_with_memory_limit(
        1,
        SEVENZ_MEMORY_LIMIT_KB,
        block_index,
        &archive,
        &password,
        &mut cursor,
    );

    let mut remaining_targets = target_map.len();
    let mut local_idx: usize = 0;
    let mut pause_done = false;
    let mut captured_failure: Option<SolidBlockFailure> = None;

    let decode_res = decoder.for_each_entries(&mut |entry, mut reader| {
        if cancel_flag.load(Ordering::Acquire) {
            captured_failure = Some(SolidBlockFailure::Cancelled);
            return Ok(false);
        }

        let file_index = start_file_index + local_idx;
        local_idx += 1;

        if let Some(&page_index) = target_map.get(&file_index) {
            let declared_size = entry.size();
            if declared_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
                captured_failure = Some(SolidBlockFailure::ZipBomb {
                    entry_name: entry.name().to_string(),
                    max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
                });
                return Ok(false);
            }

            // 単一エントリの展開上限チェック（ZipBomb 防止）
            let bytes = match read_entry_limited_cancellable(
                &mut reader,
                entry.name(),
                declared_size,
                MAX_ENTRY_UNCOMPRESSED_SIZE,
                &cancel_flag,
            ) {
                Ok(b) => b,
                Err(e) => {
                    captured_failure = Some(SolidBlockFailure::from_core_error(e));
                    return Ok(false);
                }
            };

            // オンメモリキャッシュ合計上限を超過する場合は、全ソリッドブロックから非待機ページを退避してスペースを確保する
            let byte_len = bytes.len();
            let max_allowed = max_solid_cache_bytes.load(Ordering::Relaxed);
            let existing_len = slot
                .state
                .lock()
                .ok()
                .and_then(|g| g.pages.get(&page_index).map(|p| p.len()))
                .unwrap_or(0);
            let delta_need = byte_len.saturating_sub(existing_len);
            if delta_need > 0
                && cached_bytes_total.load(Ordering::Relaxed).saturating_add(delta_need)
                    > max_allowed
            {
                for (other_idx, other_slot) in all_slots.iter().enumerate() {
                    if other_idx == block_index {
                        continue;
                    }
                    if cached_bytes_total.load(Ordering::Relaxed).saturating_add(delta_need)
                        <= max_allowed
                    {
                        break;
                    }
                    if let Ok(mut other_guard) = other_slot.state.lock() {
                        while cached_bytes_total
                            .load(Ordering::Relaxed)
                            .saturating_add(delta_need)
                            > max_allowed
                        {
                            let evict_key = other_guard
                                .pages
                                .keys()
                                .copied()
                                .filter(|&k| !other_guard.awaited_pages.contains_key(&k))
                                .min();
                            if let Some(k) = evict_key {
                                if let Some(removed) = other_guard.pages.remove(&k) {
                                    cached_bytes_total.fetch_sub(removed.len(), Ordering::SeqCst);
                                    continue;
                                }
                            }
                            break;
                        }
                    }
                }
            }
            if let Ok(mut guard) = slot.state.lock() {
                let current_len = guard.pages.get(&page_index).map(|p| p.len()).unwrap_or(0);
                let needed = byte_len.saturating_sub(current_len);
                while needed > 0
                    && cached_bytes_total.load(Ordering::Relaxed).saturating_add(needed)
                        > max_allowed
                {
                    let evict_key = guard
                        .pages
                        .keys()
                        .copied()
                        .filter(|&k| {
                            k != page_index && !guard.awaited_pages.contains_key(&k)
                        })
                        .min();
                    if let Some(k) = evict_key {
                        if let Some(removed) = guard.pages.remove(&k) {
                            cached_bytes_total.fetch_sub(removed.len(), Ordering::SeqCst);
                            continue;
                        }
                    }
                    break;
                }
                let old_len = guard
                    .pages
                    .insert(page_index, Arc::new(bytes))
                    .map(|old| old.len())
                    .unwrap_or(0);
                if byte_len >= old_len {
                    cached_bytes_total.fetch_add(byte_len - old_len, Ordering::SeqCst);
                } else {
                    cached_bytes_total.fetch_sub(old_len - byte_len, Ordering::SeqCst);
                }
                slot.condvar.notify_all();
            }

            remaining_targets = remaining_targets.saturating_sub(1);
            if remaining_targets == 0 {
                return Ok(false);
            }

            // 初回要求ページ（表紙等）を展開・通知した直後、150ms 一時停止ウィンドウでザッピング様子見
            if !pause_done && page_index == initial_target_page && !pause_window.is_zero() {
                pause_done = true;
                if let Ok(mut guard) = slot.state.lock() {
                    if !guard.resume_requested && !cancel_flag.load(Ordering::Acquire) {
                        guard.is_paused_after_initial = true;
                        slot.condvar.notify_all();
                        let deadline = Instant::now() + pause_window;
                        while !guard.resume_requested && !cancel_flag.load(Ordering::Acquire) {
                            let now = Instant::now();
                            if now >= deadline {
                                break;
                            }
                            let remain = deadline.saturating_duration_since(now);
                            match slot.condvar.wait_timeout(guard, remain) {
                                Ok((g, res)) => {
                                    guard = g;
                                    if res.timed_out() {
                                        break;
                                    }
                                }
                                Err(poisoned) => {
                                    guard = poisoned.into_inner().0;
                                    break;
                                }
                            }
                        }
                        guard.is_paused_after_initial = false;
                    }
                }
                if cancel_flag.load(Ordering::Acquire) {
                    captured_failure = Some(SolidBlockFailure::Cancelled);
                    return Ok(false);
                }
            }
        } else if entry.has_stream() {
            // 非対象エントリも sevenz-rust2 内部の無条件 io::sink() ドレインに任せず、64KB 単位でキャンセル判定しながら読み捨てる
            // （偽装 size == 0 のエントリも確実にキャンセル判定を通す）
            if let Err(e) = drain_entry_cancellable(&mut reader, &cancel_flag) {
                if cancel_flag.load(Ordering::Acquire) {
                    captured_failure = Some(SolidBlockFailure::Cancelled);
                } else {
                    captured_failure = Some(SolidBlockFailure::Io(e.to_string()));
                }
                return Ok(false);
            }
        }

        Ok(true)
    });

    if let Ok(mut guard) = slot.state.lock() {
        if let Some(fail) = captured_failure {
            guard.status = SolidBlockStatus::Failed(fail);
        } else if cancel_flag.load(Ordering::Acquire) {
            guard.status = SolidBlockStatus::Failed(SolidBlockFailure::Cancelled);
        } else if let Err(e) = decode_res {
            let mapped = map_sevenz_error(e, &path);
            guard.status = SolidBlockStatus::Failed(SolidBlockFailure::from_core_error(mapped));
        } else {
            guard.status = SolidBlockStatus::Completed;
        }
        slot.condvar.notify_all();
    };
}

pub(super) type SolidBlockUgoiraResult = (Option<Vec<u8>>, HashMap<usize, Arc<Vec<u8>>>, usize);

/// ソリッドブロックからうごイラ JSON を抽出しつつ、同ブロック内の全画像フレームを1パスでオンメモリキャッシュする（二重展開の完全排除）
pub(super) fn extract_ugoira_json_and_cache_solid_block<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    block_index: usize,
    json_file_index: usize,
    target_map: &HashMap<usize, usize>,
    path: &Path,
) -> CoreResult<SolidBlockUgoiraResult> {
    let start_file_index = *archive
        .stream_map
        .block_first_file_index
        .get(block_index)
        .ok_or_else(|| {
            CoreError::SevenZ(format!("Missing block_first_file_index: {}", block_index))
        })?;

    let password = Password::empty();
    let decoder = BlockDecoder::new_with_memory_limit(
        1,
        SEVENZ_MEMORY_LIMIT_KB,
        block_index,
        archive,
        &password,
        source,
    );

    let mut local_idx: usize = 0;
    let mut json_bytes: Option<Vec<u8>> = None;
    let mut cached_pages: HashMap<usize, Arc<Vec<u8>>> = HashMap::with_capacity(target_map.len());
    let mut block_bytes_accum: usize = 0;
    let mut remaining_images = target_map.len();
    let mut captured_err: Option<CoreError> = None;

    let decode_res = decoder.for_each_entries(&mut |entry, mut reader| {
        let file_index = start_file_index + local_idx;
        local_idx += 1;

        if file_index == json_file_index {
            let declared_size = entry.size();
            if declared_size <= MAX_METADATA_UNCOMPRESSED_SIZE {
                if let Ok(bytes) = read_entry_limited(
                    &mut reader,
                    entry.name(),
                    declared_size,
                    MAX_METADATA_UNCOMPRESSED_SIZE,
                ) {
                    json_bytes = Some(bytes);
                }
            }
            if json_bytes.is_some() && remaining_images == 0 {
                return Ok(false);
            }
            return Ok(true);
        }

        if let Some(&page_index) = target_map.get(&file_index) {
            let declared_size = entry.size();
            if declared_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
                captured_err = Some(CoreError::ZipBombDetected {
                    entry_name: entry.name().to_string(),
                    max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
                });
                return Ok(false);
            }

            match read_entry_limited(
                &mut reader,
                entry.name(),
                declared_size,
                MAX_ENTRY_UNCOMPRESSED_SIZE,
            ) {
                Ok(bytes) => {
                    if block_bytes_accum.saturating_add(bytes.len()) <= MAX_SOLID_CACHE_BYTES {
                        block_bytes_accum = block_bytes_accum.saturating_add(bytes.len());
                        cached_pages.insert(page_index, Arc::new(bytes));
                    }
                    remaining_images = remaining_images.saturating_sub(1);
                    if json_bytes.is_some() && remaining_images == 0 {
                        return Ok(false);
                    }
                }
                Err(e) => {
                    captured_err = Some(e);
                    return Ok(false);
                }
            }
        }

        Ok(true)
    });

    if let Some(err) = captured_err {
        return Err(err);
    }
    decode_res.map_err(|e| map_sevenz_error(e, path))?;

    Ok((json_bytes, cached_pages, block_bytes_accum))
}
