//! 7zip（`.7z` / `.cb7`）アーカイブバックエンド（Pure Rust `sevenz-rust2` ベース）
//!
//! - 非ソリッドブロック: 対象ブロックのみオンデマンド展開してメモリ消費を最小化
//! - ソリッド圧縮ブロック: 専用バックグラウンドスレッドで1パス段階展開＆ページ単位 `Condvar` 通知
//!   - 初回要求ページ（表紙等）が展開された瞬間に即座に返却
//!   - 表紙展開直後に 150ms 一時停止ウィンドウを設け、高速ザッピング時の2ページ目以降の無駄な展開を抑止
//!   - 64KB チャンク単位の中断対応リーダーにより、対象エントリ・非対象エントリ（ドレイン中）を問わず即時キャンセル可能
//! - パスワード保護（ヘッダー暗号化・データ暗号化）: 非対応として [`CoreError::PasswordProtectedSevenZ`] を返却

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sevenz_rust2::{Archive, BlockDecoder, EncoderMethod, Error as SevenZError, Password};

use crate::error::{CoreError, CoreResult};
use crate::layout::ImageDimension;
use crate::naming::natural_compare;

use super::zip::{parse_ugoira_metadata, read_entry_limited};
use super::{
    animated, get_image_dimension_from_bytes, is_macos_system_entry, is_valid_image_entry,
    is_valid_static_image_entry, is_video_entry, ArchiveImageEntry, ByteRangeSpec,
    FastInspectResult, MangaArchive, MediaRangeResult, MediaType, PageProbeResult,
    SharedArchiveData, UgoiraMetadata, VideoPreviewRangeResult, MAX_ANIMATION_FULL_PROBE_BYTES,
    MAX_ENTRY_UNCOMPRESSED_SIZE, MAX_METADATA_UNCOMPRESSED_SIZE, MAX_VIDEO_UNCOMPRESSED_SIZE,
};

/// 7z ヘッダー・辞書デコード時のメモリ上限（256 MB）
pub(crate) const SEVENZ_MEMORY_LIMIT_KB: usize = 256 * 1024;

/// 1アーカイブあたりのソリッドオンメモリキャッシュ総量上限（512 MB）
pub const MAX_SOLID_CACHE_BYTES: usize = 512 * 1024 * 1024;

/// 初回要求ページ（表紙等）展開直後に後続ページの展開を一時停止するザッピング猶予ウィンドウ（150ms）
pub const SOLID_COVER_PAUSE_WINDOW: Duration = Duration::from_millis(150);

/// キャンセルフラグを確認するチャンクサイズ（64 KB）
const CANCEL_CHECK_CHUNK_BYTES: usize = 64 * 1024;

/// ザッピング等によるキャンセル時に返す標準エラーメッセージ（フロントエンドのキャンセル抑制と一致）
pub const CANCELLED_ERR_MSG: &str = "Book opening cancelled";

/// 7z 内の1ページに対応する物理位置情報
#[derive(Debug, Clone, Copy)]
pub(crate) struct SevenZEntryLocation {
    /// `Archive::files` 内の元ファイルインデックス
    pub archive_file_index: usize,
    /// 所属する圧縮ブロックインデックス（空ファイル等のストリーム無しエントリは `None`）
    pub block_index: Option<usize>,
    /// 所属ブロックがソリッド（2つ以上のストリームを含む）かどうか
    pub is_solid_block: bool,
    /// 非圧縮サイズ
    pub uncompressed_size: u64,
}

/// 64KB チャンクごとに `cancel_flag` を検査する中断対応 `Cursor<SharedArchiveData>` ラッパー
struct CancellableSharedMmapCursor {
    inner: Cursor<SharedArchiveData>,
    cancel_flag: Arc<AtomicBool>,
}

impl CancellableSharedMmapCursor {
    #[inline]
    fn new(data: SharedArchiveData, cancel_flag: Arc<AtomicBool>) -> Self {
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
fn read_entry_limited_cancellable<R: Read + ?Sized>(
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
fn drain_entry_cancellable<R: Read + ?Sized>(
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
enum SolidBlockFailure {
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

    fn to_core_error(&self) -> CoreError {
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
enum SolidBlockStatus {
    Idle,
    Decoding,
    Completed,
    Failed(SolidBlockFailure),
}

struct SolidBlockProgress {
    status: SolidBlockStatus,
    pages: HashMap<usize, Arc<Vec<u8>>>,
    awaited_pages: HashMap<usize, usize>,
    initial_target_page: Option<usize>,
    resume_requested: bool,
    is_paused_after_initial: bool,
    active_workers: usize,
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
struct AwaitedPageGuard {
    slot: Arc<SolidBlockSlot>,
    page_index: usize,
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
    state: Mutex<SolidBlockProgress>,
    condvar: Condvar,
}

impl SolidBlockSlot {
    fn new() -> Self {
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

/// 開かれた 7z / CB7 アーカイブの内部状態
pub(crate) struct SevenZArchiveState {
    path: PathBuf,
    mmap: SharedArchiveData,
    archive: Arc<Archive>,
    entry_locations: Vec<SevenZEntryLocation>,
    /// `block_index` -> (`archive_file_index` -> `page_index`)
    block_page_map: Vec<Arc<HashMap<usize, usize>>>,
    /// ソリッドブロック単位の段階進行キャッシュスロット
    solid_block_slots: Vec<Arc<SolidBlockSlot>>,
    /// このアーカイブで現在キャッシュ済みの総バイト数
    cached_bytes_total: Arc<AtomicUsize>,
    /// ソリッドオンメモリキャッシュの総量上限
    max_solid_cache_bytes: Arc<AtomicUsize>,
    /// バックグラウンド展開の中断フラグ
    cancel_flag: Arc<AtomicBool>,
    /// 初回ページ展開後の一時停止ウィンドウ長
    pause_window: Duration,
}

impl Drop for SevenZArchiveState {
    fn drop(&mut self) {
        self.cancel_background_work();
    }
}

impl SevenZArchiveState {
    /// バックグラウンド展開がキャンセル済みかどうかを返す
    #[inline]
    pub(crate) fn is_background_work_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Acquire)
    }

    /// バックグラウンド展開ワーカーへ非ブロッキングで即時キャンセルを発火する
    pub(crate) fn cancel_background_work(&self) {
        self.cancel_flag.store(true, Ordering::Release);
        for slot in &self.solid_block_slots {
            if let Ok(mut guard) = slot.state.lock() {
                guard.resume_requested = true;
            }
            slot.condvar.notify_all();
        }
    }

    /// キャンセルを発火し、すべてのバックグラウンド展開ワーカーが停止（`Mmap` 解放）するまで最大 `timeout` 待機する
    pub(crate) fn cancel_and_wait_background_work(&self, timeout: Duration) {
        self.cancel_background_work();
        let deadline = Instant::now() + timeout;
        for slot in &self.solid_block_slots {
            if let Ok(mut guard) = slot.state.lock() {
                while guard.active_workers > 0 {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let remain = deadline.saturating_duration_since(now);
                    match slot.condvar.wait_timeout(guard, remain) {
                        Ok((g, timeout_res)) => {
                            guard = g;
                            if timeout_res.timed_out() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    }

    /// ソリッド圧縮ブロック（2つ以上のストリームを含むブロック）を1つ以上持つか返す
    #[inline]
    pub(crate) fn has_solid_block(&self) -> bool {
        self.entry_locations.iter().any(|loc| loc.is_solid_block)
    }

    /// すべてのソリッドブロック対象ページが既に `Completed` かつオンメモリ保持されており、再展開なしでランダムアクセスできるか返す
    pub(crate) fn are_all_solid_blocks_cached(&self) -> bool {
        for (page_idx, loc) in self.entry_locations.iter().enumerate() {
            if !loc.is_solid_block {
                continue;
            }
            let Some(bi) = loc.block_index else {
                continue;
            };
            let is_cached = self
                .solid_block_slots
                .get(bi)
                .and_then(|slot| slot.state.lock().ok())
                .is_some_and(|guard| {
                    matches!(guard.status, SolidBlockStatus::Completed)
                        && guard.pages.contains_key(&page_idx)
                });
            if !is_cached {
                return false;
            }
        }
        true
    }

    /// テスト用: ソリッドキャッシュ総量上限を差し替える
    #[cfg(test)]
    pub(crate) fn set_max_solid_cache_bytes(&mut self, limit: usize) {
        self.max_solid_cache_bytes.store(limit, Ordering::SeqCst);
    }

    /// テスト用: 初回ページ展開後の一時停止ウィンドウを差し替える
    #[cfg(test)]
    pub(crate) fn set_pause_window(&mut self, duration: Duration) {
        self.pause_window = duration;
    }

    /// テスト用: 指定ソリッドブロックの全対象ページ展開が完了（`Completed`）しているか確認する
    #[cfg(test)]
    pub(crate) fn is_solid_block_cached(&self, block_index: usize) -> bool {
        self.solid_block_slots
            .get(block_index)
            .and_then(|slot| slot.state.lock().ok())
            .map(|guard| matches!(guard.status, SolidBlockStatus::Completed))
            .unwrap_or(false)
    }

    /// テスト用: 指定ソリッドブロックで現在キャッシュ済みのページ数を返す
    #[cfg(test)]
    pub(crate) fn cached_page_count_in_block(&self, block_index: usize) -> usize {
        self.solid_block_slots
            .get(block_index)
            .and_then(|slot| slot.state.lock().ok())
            .map(|guard| guard.pages.len())
            .unwrap_or(0)
    }

    /// テスト用: 指定ソリッドブロックの全展開完了（`Completed`）まで最大 `timeout` 待機する
    #[cfg(test)]
    pub(crate) fn wait_for_solid_block_completed(
        &self,
        block_index: usize,
        timeout: Duration,
    ) -> bool {
        let Some(slot) = self.solid_block_slots.get(block_index) else {
            return false;
        };
        let deadline = Instant::now() + timeout;
        let Ok(mut guard) = slot.state.lock() else {
            return false;
        };
        // 一時停止中であれば即時再開を促す
        if !guard.resume_requested {
            guard.resume_requested = true;
            slot.condvar.notify_all();
        }
        while !matches!(guard.status, SolidBlockStatus::Completed) {
            if matches!(guard.status, SolidBlockStatus::Failed(_)) {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remain = deadline.saturating_duration_since(now);
            match slot.condvar.wait_timeout(guard, remain) {
                Ok((g, res)) => {
                    guard = g;
                    if res.timed_out() {
                        break;
                    }
                }
                Err(_) => return false,
            }
        }
        matches!(guard.status, SolidBlockStatus::Completed)
    }

    /// 指定ページが属するブロックがソリッドブロックかどうか
    #[cfg(test)]
    pub(crate) fn is_page_in_solid_block(&self, page_index: usize) -> bool {
        self.entry_locations
            .get(page_index)
            .map(|loc| loc.is_solid_block)
            .unwrap_or(false)
    }

    /// 指定ページ番号の生バイト列を `Arc<Vec<u8>>` として取得する（`prefetched_page` とのメモリ共有用）
    pub(crate) fn extract_page_bytes_arc(
        &self,
        page_index: usize,
        entry_name: &str,
    ) -> CoreResult<Arc<Vec<u8>>> {
        let loc = self
            .entry_locations
            .get(page_index)
            .copied()
            .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;

        if loc.uncompressed_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
            return Err(CoreError::ZipBombDetected {
                entry_name: entry_name.to_string(),
                max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
            });
        }

        if self.cancel_flag.load(Ordering::Acquire) {
            return Err(CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)));
        }

        let Some(block_index) = loc.block_index else {
            return Ok(Arc::new(Vec::new()));
        };

        if loc.is_solid_block {
            return self.extract_solid_page_arc(block_index, page_index);
        }

        let mut cursor =
            CancellableSharedMmapCursor::new(self.mmap.clone(), Arc::clone(&self.cancel_flag));
        let bytes = extract_single_entry_from_block_cancellable(
            &self.archive,
            &mut cursor,
            block_index,
            loc.archive_file_index,
            MAX_ENTRY_UNCOMPRESSED_SIZE,
            &self.path,
            &self.cancel_flag,
        )?;
        Ok(Arc::new(bytes))
    }

    /// 指定ページ番号の生バイト列を展開・取得する
    pub(crate) fn extract_page_bytes(
        &self,
        page_index: usize,
        entry_name: &str,
    ) -> CoreResult<Vec<u8>> {
        let arc_bytes = self.extract_page_bytes_arc(page_index, entry_name)?;
        Ok(arc_bytes.as_ref().clone())
    }

    /// 複数ページの画像寸法とアニメーション有無を一括取得する（ソリッドブロックは段階キャッシュ経由、非ソリッドは先頭2KBのみ）
    pub(crate) fn probe_pages_batch_with_cancel(
        &self,
        entries: &[ArchiveImageEntry],
        page_indices: &[usize],
        cancel_token: Option<&AtomicBool>,
    ) -> CoreResult<Vec<PageProbeResult>> {
        let mut results = Vec::with_capacity(page_indices.len());

        for &page_index in page_indices {
            if self.cancel_flag.load(Ordering::Acquire) {
                break;
            }
            if let Some(cancel) = cancel_token {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
            }

            let Some(entry) = entries.get(page_index) else {
                continue;
            };
            if is_video_entry(&entry.name) {
                results.push(PageProbeResult {
                    page_index,
                    dimension: Some(ImageDimension::new(1920, 1080)),
                    is_animated: false,
                });
                continue;
            }

            let Some(loc) = self.entry_locations.get(page_index).copied() else {
                continue;
            };
            let Some(block_index) = loc.block_index else {
                continue;
            };

            if loc.is_solid_block {
                if let Ok(bytes) = self.extract_solid_page_arc(block_index, page_index) {
                    let dimension = get_image_dimension_from_bytes(&bytes).filter(|d| {
                        MangaArchive::validate_image_dimensions(d.width, d.height).is_ok()
                    });
                    let is_animated = animated::detect_animated_image_format(&bytes).is_some();
                    if dimension.is_some() || is_animated {
                        results.push(PageProbeResult {
                            page_index,
                            dimension,
                            is_animated,
                        });
                    }
                }
            } else {
                let mut cursor = CancellableSharedMmapCursor::new(
                    self.mmap.clone(),
                    Arc::clone(&self.cancel_flag),
                );
                if let Ok(header_bytes) = extract_entry_prefix_from_block(
                    &self.archive,
                    &mut cursor,
                    block_index,
                    loc.archive_file_index,
                    2048,
                    &self.path,
                ) {
                    let dimension = get_image_dimension_from_bytes(&header_bytes).filter(|d| {
                        MangaArchive::validate_image_dimensions(d.width, d.height).is_ok()
                    });
                    let is_animated = match animated::probe_animated_image_from_prefix(&header_bytes)
                    {
                        Some(v) => v,
                        None => {
                            if self.cancel_flag.load(Ordering::Acquire)
                                || cancel_token.is_some_and(|c| c.load(Ordering::Relaxed))
                            {
                                break;
                            }
                            if entry.uncompressed_size <= MAX_ANIMATION_FULL_PROBE_BYTES {
                                self.extract_page_bytes_arc(page_index, &entry.name)
                                    .ok()
                                    .is_some_and(|b| {
                                        animated::detect_animated_image_format(&b).is_some()
                                    })
                            } else {
                                true
                            }
                        }
                    };
                    if dimension.is_some() || is_animated {
                        results.push(PageProbeResult {
                            page_index,
                            dimension,
                            is_animated,
                        });
                    }
                }
            }
        }

        Ok(results)
    }

    /// ソリッドブロックから指定ページを段階キャッシュ経由で取得する（表紙が展開された瞬間に即返却）
    fn extract_solid_page_arc(
        &self,
        block_index: usize,
        page_index: usize,
    ) -> CoreResult<Arc<Vec<u8>>> {
        let slot = self.solid_block_slots.get(block_index).ok_or_else(|| {
            CoreError::SevenZ(format!("Invalid 7z block index: {}", block_index))
        })?;
        let target_map = self.block_page_map.get(block_index).ok_or_else(|| {
            CoreError::SevenZ(format!("Missing 7z block page map: {}", block_index))
        })?;

        let mut retried_after_evict = false;
        loop {
            let mut guard = slot.state.lock().map_err(|_| {
                CoreError::Io(std::io::Error::other(
                    "Failed to lock 7z solid block progress",
                ))
            })?;

            // Fast path: 対象ページが既に展開済みなら後続が展開中でも待たずに即返却
            if let Some(bytes) = guard.pages.get(&page_index) {
                return Ok(Arc::clone(bytes));
            }

            if self.cancel_flag.load(Ordering::Acquire) {
                return Err(CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)));
            }

            let need_spawn = matches!(
                guard.status,
                SolidBlockStatus::Idle | SolidBlockStatus::Completed
            );
            if need_spawn {
                guard.status = SolidBlockStatus::Decoding;
                guard.initial_target_page = Some(page_index);
                guard.resume_requested = false;
                guard.is_paused_after_initial = false;
                guard.active_workers += 1;
            } else if matches!(guard.status, SolidBlockStatus::Decoding)
                && guard.initial_target_page != Some(page_index)
                && !guard.resume_requested
            {
                // 初回要求ページ以外のページが要求されたら 150ms 一時停止ウィンドウを即解除
                guard.resume_requested = true;
                slot.condvar.notify_all();
            }

            *guard.awaited_pages.entry(page_index).or_insert(0) += 1;
            let _awaited_guard = AwaitedPageGuard {
                slot: Arc::clone(slot),
                page_index,
            };

            drop(guard);

            if need_spawn {
                let slot_clone = Arc::clone(slot);
                let all_slots_clone = self.solid_block_slots.clone();
                let target_map_clone = Arc::clone(target_map);
                let mmap_clone = self.mmap.clone();
                let archive_clone = Arc::clone(&self.archive);
                let cached_bytes_clone = Arc::clone(&self.cached_bytes_total);
                let max_cache_clone = Arc::clone(&self.max_solid_cache_bytes);
                let cancel_clone = Arc::clone(&self.cancel_flag);
                let path_clone = self.path.clone();
                let pause_window = self.pause_window;

                let spawn_res = std::thread::Builder::new()
                    .name(format!("sevenz-solid-b{}", block_index))
                    .spawn(move || {
                        run_solid_block_worker(SolidBlockWorkerArgs {
                            block_index,
                            initial_target_page: page_index,
                            pause_window,
                            path: path_clone,
                            mmap: mmap_clone,
                            archive: archive_clone,
                            target_map: target_map_clone,
                            slot: slot_clone,
                            all_slots: all_slots_clone,
                            cached_bytes_total: cached_bytes_clone,
                            max_solid_cache_bytes: max_cache_clone,
                            cancel_flag: cancel_clone,
                        });
                    });

                if let Err(e) = spawn_res {
                    if let Ok(mut g) = slot.state.lock() {
                        g.active_workers = g.active_workers.saturating_sub(1);
                        g.status = SolidBlockStatus::Failed(SolidBlockFailure::Io(e.to_string()));
                        slot.condvar.notify_all();
                    }
                    return Err(CoreError::Io(e));
                }
            }

            let mut guard = slot.state.lock().map_err(|_| {
                CoreError::Io(std::io::Error::other(
                    "Failed to lock 7z solid block progress",
                ))
            })?;

            let should_retry = loop {
                if let Some(bytes) = guard.pages.get(&page_index) {
                    return Ok(Arc::clone(bytes));
                }
                if self.cancel_flag.load(Ordering::Acquire) {
                    return Err(CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)));
                }
                match &guard.status {
                    SolidBlockStatus::Completed => {
                        if !retried_after_evict {
                            // 既に展開・退避済みだったページをワーカー完了前に再要求した場合、1回だけ再展開する
                            break true;
                        }
                        return Err(CoreError::NoValidImages(self.path.clone()));
                    }
                    SolidBlockStatus::Failed(fail) => {
                        return Err(fail.to_core_error());
                    }
                    SolidBlockStatus::Idle | SolidBlockStatus::Decoding => {
                        guard = slot.condvar.wait(guard).map_err(|_| {
                            CoreError::Io(std::io::Error::other(
                                "7z solid block condvar wait poisoned",
                            ))
                        })?;
                    }
                }
            };
            drop(guard);
            drop(_awaited_guard);
            if should_retry {
                retried_after_evict = true;
                continue;
            }
        }
    }
}

struct SolidBlockWorkerArgs {
    block_index: usize,
    initial_target_page: usize,
    pause_window: Duration,
    path: PathBuf,
    mmap: SharedArchiveData,
    archive: Arc<Archive>,
    target_map: Arc<HashMap<usize, usize>>,
    slot: Arc<SolidBlockSlot>,
    all_slots: Vec<Arc<SolidBlockSlot>>,
    cached_bytes_total: Arc<AtomicUsize>,
    max_solid_cache_bytes: Arc<AtomicUsize>,
    cancel_flag: Arc<AtomicBool>,
}

/// バックグラウンドスレッドでソリッドブロックを1パス段階展開し、1ページ完了ごとに通知する
fn run_solid_block_worker(args: SolidBlockWorkerArgs) {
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
        } else if entry.has_stream() && entry.size() > 0 {
            // 非対象エントリも sevenz-rust2 内部の無条件 io::sink() ドレインに任せず、64KB 単位でキャンセル判定しながら読み捨てる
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

/// `sevenz_rust2::Error` を `CoreError` へ変換する
pub(crate) fn map_sevenz_error(err: SevenZError, path: &Path) -> CoreError {
    match err {
        SevenZError::PasswordRequired | SevenZError::MaybeBadPassword(_) => {
            CoreError::PasswordProtectedSevenZ(path.to_path_buf())
        }
        SevenZError::UnsupportedCompressionMethod(ref method)
            if method.to_ascii_uppercase().contains("AES") =>
        {
            CoreError::PasswordProtectedSevenZ(path.to_path_buf())
        }
        SevenZError::MaxMemLimited { max_kb, .. } => CoreError::ZipBombDetected {
            entry_name: path.to_string_lossy().into_owned(),
            max_size: (max_kb as u64).saturating_mul(1024),
        },
        SevenZError::Io(e, _) if e.to_string().contains(CANCELLED_ERR_MSG) => {
            CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG))
        }
        other => CoreError::SevenZ(other.to_string()),
    }
}

/// アーカイブ内のいずれかのブロックに AES256 暗号化コーダーが含まれている場合は非対応エラーを返す
fn ensure_not_encrypted(archive: &Archive, path: &Path) -> CoreResult<()> {
    let has_encrypted_block = archive.blocks.iter().any(|block| {
        block
            .coders
            .iter()
            .any(|coder| coder.encoder_method_id() == EncoderMethod::ID_AES256_SHA256)
    });
    if has_encrypted_block {
        return Err(CoreError::PasswordProtectedSevenZ(path.to_path_buf()));
    }
    Ok(())
}

/// エントリ名が pixiv うごイラのメタデータ JSON か判定する
#[inline]
fn is_ugoira_json_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "animation.json"
        || lower.ends_with("/animation.json")
        || lower.ends_with("\\animation.json")
        || lower == "ugoira.json"
        || lower.ends_with("/ugoira.json")
        || lower.ends_with("\\ugoira.json")
}

/// 各ブロックに含まれるストリーム付きファイル数を集計する
fn count_streams_per_block(archive: &Archive) -> Vec<usize> {
    let mut counts = vec![0usize; archive.blocks.len()];
    for (file_idx, file) in archive.files.iter().enumerate() {
        if file.has_stream() && !file.is_directory() {
            if let Some(Some(block_idx)) = archive.stream_map.file_block_index.get(file_idx) {
                if let Some(c) = counts.get_mut(*block_idx) {
                    *c += 1;
                }
            }
        }
    }
    counts
}

/// 指定ブロックから単一ファイルエントリをキャンセル＆物理上限付きで抽出する（対象読了後即 Early Exit）
fn extract_single_entry_from_block_cancellable<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    block_index: usize,
    target_file_index: usize,
    max_size: u64,
    path: &Path,
    cancel_flag: &AtomicBool,
) -> CoreResult<Vec<u8>> {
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
    let mut extracted: Option<Vec<u8>> = None;
    let mut captured_err: Option<CoreError> = None;

    let decode_res = decoder.for_each_entries(&mut |entry, mut reader| {
        if cancel_flag.load(Ordering::Acquire) {
            captured_err = Some(CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)));
            return Ok(false);
        }
        let file_index = start_file_index + local_idx;
        local_idx += 1;

        if file_index == target_file_index {
            let declared_size = entry.size();
            if declared_size > max_size {
                captured_err = Some(CoreError::ZipBombDetected {
                    entry_name: entry.name().to_string(),
                    max_size,
                });
                return Ok(false);
            }
            match read_entry_limited_cancellable(
                &mut reader,
                entry.name(),
                declared_size,
                max_size,
                cancel_flag,
            ) {
                Ok(bytes) => extracted = Some(bytes),
                Err(e) => captured_err = Some(e),
            }
            return Ok(false);
        }

        Ok(true)
    });

    if let Some(err) = captured_err {
        return Err(err);
    }
    decode_res.map_err(|e| map_sevenz_error(e, path))?;

    extracted.ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))
}

/// 指定ブロックから単一ファイルエントリを物理上限付きで抽出する（サムネイル・動画プレビュー用: 対象読了後即 Early Exit）
fn extract_single_entry_from_block<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    block_index: usize,
    target_file_index: usize,
    max_size: u64,
    path: &Path,
) -> CoreResult<Vec<u8>> {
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
    let mut extracted: Option<Vec<u8>> = None;
    let mut captured_err: Option<CoreError> = None;

    let decode_res = decoder.for_each_entries(&mut |entry, mut reader| {
        let file_index = start_file_index + local_idx;
        local_idx += 1;

        if file_index == target_file_index {
            let declared_size = entry.size();
            if declared_size > max_size {
                captured_err = Some(CoreError::ZipBombDetected {
                    entry_name: entry.name().to_string(),
                    max_size,
                });
                return Ok(false);
            }
            match read_entry_limited(&mut reader, entry.name(), declared_size, max_size) {
                Ok(bytes) => extracted = Some(bytes),
                Err(e) => captured_err = Some(e),
            }
            return Ok(false);
        }

        Ok(true)
    });

    if let Some(err) = captured_err {
        return Err(err);
    }
    decode_res.map_err(|e| map_sevenz_error(e, path))?;

    extracted.ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))
}

/// 指定ブロックから単一ファイルエントリの先頭 `prefix_len` バイトのみ抽出する（寸法取得用）
fn extract_entry_prefix_from_block<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    block_index: usize,
    target_file_index: usize,
    prefix_len: u64,
    path: &Path,
) -> CoreResult<Vec<u8>> {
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
    let mut header_buf: Option<Vec<u8>> = None;

    let decode_res = decoder.for_each_entries(&mut |_entry, reader| {
        let file_index = start_file_index + local_idx;
        local_idx += 1;

        if file_index == target_file_index {
            let mut buf = Vec::with_capacity(prefix_len as usize);
            let _ = reader.take(prefix_len).read_to_end(&mut buf);
            header_buf = Some(buf);
            return Ok(false);
        }

        Ok(true)
    });

    decode_res.map_err(|e| map_sevenz_error(e, path))?;
    header_buf.ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))
}

type SolidBlockUgoiraResult = (Option<Vec<u8>>, HashMap<usize, Arc<Vec<u8>>>, usize);

/// ソリッドブロックからうごイラ JSON を抽出しつつ、同ブロック内の全画像フレームを1パスでオンメモリキャッシュする（二重展開の完全排除）
fn extract_ugoira_json_and_cache_solid_block<R: Read + Seek>(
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

/// メモリマップ上の 7z / CB7 アーカイブを開き、ヘッダー情報からエントリ一覧と内部状態を構築する
pub(crate) fn open_sevenz_archive(
    path: &Path,
    mmap: &SharedArchiveData,
) -> CoreResult<(
    Vec<ArchiveImageEntry>,
    SevenZArchiveState,
    Option<UgoiraMetadata>,
)> {
    let mut cursor = Cursor::new(mmap.clone());
    let archive = Archive::read_with_memory_limit(
        &mut cursor,
        &Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .map_err(|e| map_sevenz_error(e, path))?;

    ensure_not_encrypted(&archive, path)?;

    let block_stream_counts = count_streams_per_block(&archive);

    struct RawEntry {
        name: String,
        archive_file_index: usize,
        block_index: Option<usize>,
        is_solid_block: bool,
        uncompressed_size: u64,
    }

    let mut raw_entries: Vec<RawEntry> = Vec::new();
    let mut ugoira_file_index: Option<usize> = None;

    for (file_index, file) in archive.files.iter().enumerate() {
        if file.is_directory() || file.is_anti_item() {
            continue;
        }
        let name = file.name();
        if is_macos_system_entry(name) {
            continue;
        }
        if is_ugoira_json_name(name) {
            ugoira_file_index = Some(file_index);
            continue;
        }
        if is_valid_image_entry(name) {
            let block_index = archive
                .stream_map
                .file_block_index
                .get(file_index)
                .copied()
                .flatten();
            let is_solid_block = block_index
                .and_then(|bi| block_stream_counts.get(bi).copied())
                .map(|cnt| cnt > 1)
                .unwrap_or(false);
            raw_entries.push(RawEntry {
                name: name.to_string(),
                archive_file_index: file_index,
                block_index,
                is_solid_block,
                uncompressed_size: file.size(),
            });
        }
    }

    if raw_entries.is_empty() {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    }

    raw_entries.sort_by(|a, b| natural_compare(&a.name, &b.name));

    let mut entries = Vec::with_capacity(raw_entries.len());
    let mut entry_locations = Vec::with_capacity(raw_entries.len());
    let mut raw_block_maps: Vec<HashMap<usize, usize>> =
        (0..archive.blocks.len()).map(|_| HashMap::new()).collect();

    for (page_idx, raw) in raw_entries.into_iter().enumerate() {
        if let Some(bi) = raw.block_index {
            if let Some(map) = raw_block_maps.get_mut(bi) {
                map.insert(raw.archive_file_index, page_idx);
            }
        }
        entries.push(ArchiveImageEntry {
            name: raw.name,
            zip_index: page_idx,
            uncompressed_size: raw.uncompressed_size,
        });
        entry_locations.push(SevenZEntryLocation {
            archive_file_index: raw.archive_file_index,
            block_index: raw.block_index,
            is_solid_block: raw.is_solid_block,
            uncompressed_size: raw.uncompressed_size,
        });
    }

    let solid_block_slots: Vec<Arc<SolidBlockSlot>> = (0..archive.blocks.len())
        .map(|_| Arc::new(SolidBlockSlot::new()))
        .collect();
    let mut initial_cached_bytes: usize = 0;

    // うごイラ JSON がある場合は該当ブロックから読み出してメタデータを構築
    // （ソリッドブロックの場合は道中の画像フレームを読み捨てず1パスで同時にオンメモリキャッシュして二重展開を排除）
    let ugoira_metadata = if let Some(json_file_idx) = ugoira_file_index {
        let json_block = archive
            .stream_map
            .file_block_index
            .get(json_file_idx)
            .copied()
            .flatten();
        if let Some(bi) = json_block {
            let is_solid_json_block = block_stream_counts
                .get(bi)
                .copied()
                .map(|cnt| cnt > 1)
                .unwrap_or(false);
            let mut json_cursor = Cursor::new(mmap.clone());
            if is_solid_json_block {
                let empty_map = HashMap::new();
                let target_map = raw_block_maps.get(bi).unwrap_or(&empty_map);
                let (json_bytes_opt, cached_pages, cached_len) =
                    extract_ugoira_json_and_cache_solid_block(
                        &archive,
                        &mut json_cursor,
                        bi,
                        json_file_idx,
                        target_map,
                        path,
                    )?;
                if let Some(slot) = solid_block_slots.get(bi) {
                    if let Ok(mut guard) = slot.state.lock() {
                        guard.pages = cached_pages;
                        guard.status = SolidBlockStatus::Completed;
                    }
                }
                initial_cached_bytes = cached_len;
                json_bytes_opt.and_then(|bytes| parse_ugoira_metadata(&bytes, &entries))
            } else {
                extract_single_entry_from_block(
                    &archive,
                    &mut json_cursor,
                    bi,
                    json_file_idx,
                    MAX_METADATA_UNCOMPRESSED_SIZE,
                    path,
                )
                .ok()
                .and_then(|bytes| parse_ugoira_metadata(&bytes, &entries))
            }
        } else {
            None
        }
    } else {
        None
    };

    let block_page_map: Vec<Arc<HashMap<usize, usize>>> =
        raw_block_maps.into_iter().map(Arc::new).collect();
    let pause_window = if ugoira_metadata.is_some() {
        Duration::ZERO
    } else {
        SOLID_COVER_PAUSE_WINDOW
    };

    let state = SevenZArchiveState {
        path: path.to_path_buf(),
        mmap: mmap.clone(),
        archive: Arc::new(archive),
        entry_locations,
        block_page_map,
        solid_block_slots,
        cached_bytes_total: Arc::new(AtomicUsize::new(initial_cached_bytes)),
        max_solid_cache_bytes: Arc::new(AtomicUsize::new(MAX_SOLID_CACHE_BYTES)),
        cancel_flag: Arc::new(AtomicBool::new(false)),
        pause_window,
    };

    Ok((entries, state, ugoira_metadata))
}

/// 7z / CB7 から最初に見つかった有効な静止画バイト列を高速抽出する（Early Exit）
pub(crate) fn extract_first_sevenz_image_fast(path: &Path) -> CoreResult<Vec<u8>> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let archive = Archive::read_with_memory_limit(
        &mut reader,
        &Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .map_err(|e| map_sevenz_error(e, path))?;

    ensure_not_encrypted(&archive, path)?;

    let target = archive
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            !f.is_directory()
                && !f.is_anti_item()
                && f.has_stream()
                && f.size() > 0
                && !is_macos_system_entry(f.name())
                && is_valid_static_image_entry(f.name())
        })
        .min_by(|(_, a), (_, b)| natural_compare(a.name(), b.name()))
        .map(|(idx, f)| (idx, f.size()));

    let Some((file_index, size)) = target else {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    };

    if size > MAX_ENTRY_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: archive.files[file_index].name().to_string(),
            max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
        });
    }

    let Some(block_index) = archive
        .stream_map
        .file_block_index
        .get(file_index)
        .copied()
        .flatten()
    else {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    };

    extract_single_entry_from_block(
        &archive,
        &mut reader,
        block_index,
        file_index,
        MAX_ENTRY_UNCOMPRESSED_SIZE,
        path,
    )
}

/// 7z / CB7 から最初に見つかった動画バイト列を抽出する
pub(crate) fn extract_first_sevenz_video_fast(path: &Path) -> CoreResult<Option<Vec<u8>>> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let archive = Archive::read_with_memory_limit(
        &mut reader,
        &Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .map_err(|e| map_sevenz_error(e, path))?;

    ensure_not_encrypted(&archive, path)?;

    let target = archive
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.is_directory() && !f.is_anti_item() && is_video_entry(f.name()))
        .min_by(|(_, a), (_, b)| natural_compare(a.name(), b.name()))
        .map(|(idx, _)| idx);

    let Some(file_index) = target else {
        return Ok(None);
    };

    let Some(block_index) = archive
        .stream_map
        .file_block_index
        .get(file_index)
        .copied()
        .flatten()
    else {
        return Ok(None);
    };

    let bytes = extract_single_entry_from_block(
        &archive,
        &mut reader,
        block_index,
        file_index,
        MAX_VIDEO_UNCOMPRESSED_SIZE,
        path,
    )?;
    Ok(Some(bytes))
}

/// 7z / CB7 から最初に見つかった動画の指定バイト範囲を抽出する
pub(crate) fn extract_first_sevenz_video_range(
    path: &Path,
    range: Option<ByteRangeSpec>,
) -> CoreResult<Option<VideoPreviewRangeResult>> {
    let Some(buffer) = extract_first_sevenz_video_fast(path)? else {
        return Ok(None);
    };
    let is_webm = buffer.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]);
    let range_result = MediaRangeResult::from_full_bytes(buffer, range);
    Ok(Some(VideoPreviewRangeResult {
        range_result,
        is_webm,
    }))
}

/// 7z / CB7 を走査し、ページ数・メディア種別判定・先頭画像サムネイルおよび dHash を生成する
pub(crate) fn inspect_sevenz_and_generate_fast_thumbnail(
    path: &Path,
    max_width: u32,
    max_height: u32,
) -> CoreResult<FastInspectResult> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let archive = Archive::read_with_memory_limit(
        &mut reader,
        &Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .map_err(|e| map_sevenz_error(e, path))?;

    ensure_not_encrypted(&archive, path)?;

    let mut static_image_count = 0u32;
    let mut video_count = 0u32;
    let mut min_static_image: Option<(usize, &str)> = None;
    let mut min_video_entry: Option<(usize, &str)> = None;
    let mut has_ugoira = false;

    for (idx, entry) in archive.files.iter().enumerate() {
        if entry.is_directory() || entry.is_anti_item() {
            continue;
        }
        let name = entry.name();
        if is_macos_system_entry(name) {
            continue;
        }
        if is_ugoira_json_name(name) {
            has_ugoira = true;
        }
        if is_video_entry(name) {
            video_count += 1;
            if min_video_entry.is_none_or(|(_, cur)| natural_compare(name, cur).is_lt()) {
                min_video_entry = Some((idx, name));
            }
        }
        if is_valid_static_image_entry(name) {
            static_image_count += 1;
            if min_static_image.is_none_or(|(_, cur)| natural_compare(name, cur).is_lt()) {
                min_static_image = Some((idx, name));
            }
        }
    }

    let total_page_count = static_image_count + video_count;
    let media_type = if has_ugoira {
        MediaType::Ugoira
    } else if video_count == 1 && static_image_count == 0 {
        MediaType::Video
    } else {
        MediaType::Image
    };

    if let Some((file_idx, _)) = min_static_image {
        if let Some(block_idx) = archive
            .stream_map
            .file_block_index
            .get(file_idx)
            .copied()
            .flatten()
        {
            if let Ok(raw_bytes) = extract_single_entry_from_block(
                &archive,
                &mut reader,
                block_idx,
                file_idx,
                MAX_ENTRY_UNCOMPRESSED_SIZE,
                path,
            ) {
                if let Ok((thumb, cover_dhash)) = MangaArchive::encode_raw_bytes_to_jpeg_with_dhash(
                    raw_bytes,
                    max_width,
                    max_height,
                ) {
                    return Ok(FastInspectResult {
                        thumbnail_bytes: Some(thumb),
                        page_count: total_page_count,
                        media_type,
                        cover_dhash,
                    });
                }
            }
        }
    }

    if let Some((file_idx, _)) = min_video_entry {
        if let Some(block_idx) = archive
            .stream_map
            .file_block_index
            .get(file_idx)
            .copied()
            .flatten()
        {
            if let Ok(raw_bytes) = extract_single_entry_from_block(
                &archive,
                &mut reader,
                block_idx,
                file_idx,
                MAX_VIDEO_UNCOMPRESSED_SIZE,
                path,
            ) {
                if let Ok(thumb) =
                    crate::video::extract_video_thumbnail_bytes(&raw_bytes, max_width, max_height)
                {
                    let cover_dhash = MangaArchive::compute_dhash_from_image_bytes(&thumb);
                    return Ok(FastInspectResult {
                        thumbnail_bytes: Some(thumb),
                        page_count: total_page_count,
                        media_type,
                        cover_dhash,
                    });
                }
            }
        }
    }

    Ok(FastInspectResult {
        thumbnail_bytes: None,
        page_count: total_page_count,
        media_type,
        cover_dhash: None,
    })
}

#[cfg(test)]
mod tests;
