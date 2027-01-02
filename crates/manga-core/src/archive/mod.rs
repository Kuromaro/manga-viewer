//! 漫画アーカイブ（ZIP / CBZ / 7z / CB7 / EPUB / PDF / WebM）統合モジュール
//! ゼロコピー展開、オンデマンド寸法取得、高速サムネイル抽出を提供します。

pub mod animated;
pub mod epub;
mod format;
mod image_decode;
pub mod pdf;
mod pdf_common;
mod pdf_lazy;
mod range;
pub mod sevenz;
pub mod single_video;
mod thumbnail;
pub mod zip;

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};

#[cfg(test)]
use image::{DynamicImage, GenericImageView, ImageFormat};
use memmap2::Mmap;

use crate::error::{CoreError, CoreResult};
use crate::layout::ImageDimension;

pub use animated::{
    decode_animated_frames_streaming, detect_animated_image_format,
    is_animated_image_candidate_entry, probe_animated_image_from_prefix, AnimatedImageFormat,
};
pub use format::{
    is_valid_image_entry, is_video_entry, ArchiveImageEntry, FastInspectResult, MediaType,
    PageProbeResult, SupportedFormat, UgoiraFrame, UgoiraMetadata,
};
pub(crate) use format::{
    is_macos_system_entry, is_valid_static_image_entry, normalize_zip_entry_path,
    percent_decode_path,
};
pub(crate) use image_decode::build_image_decode_limits;
use image_decode::decode_bytes_with_timing;
#[cfg(test)]
use image_decode::detect_image_format_label;
pub use image_decode::{get_image_dimension_from_bytes, PageDecodeTiming};
pub use range::{ByteRangeSpec, MediaRangeResult, VideoPreviewRangeResult, resolve_byte_range};
pub use zip::read_entry_limited;

/// ネットワークパスでメモリバッファへ一括読込するアーカイブサイズ上限（512MB）
pub const MAX_NETWORK_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
/// 1エントリあたりの最大展開サイズ（静止画・アニメーションWebP・動画共通: 200MB）
pub const MAX_ENTRY_UNCOMPRESSED_SIZE: u64 = 200 * 1024 * 1024;
/// 動画1エントリあたりの最大展開サイズ（200MB）
pub const MAX_VIDEO_UNCOMPRESSED_SIZE: u64 = 200 * 1024 * 1024;
/// メタデータ JSON の最大展開サイズ（10MB）
pub const MAX_METADATA_UNCOMPRESSED_SIZE: u64 = 10 * 1024 * 1024;
/// 許容される画像の最大幅・最大高さ（16,384px）
pub const MAX_IMAGE_DIMENSION: u32 = 16_384;
/// 許容される画像の最大総画素数（1億画素）
pub const MAX_IMAGE_PIXELS: u64 = 100_000_000;
/// 寸法スキャン時にアニメーション二次判定のためエントリ全体を抽出する最大サイズ（32MB）
pub const MAX_ANIMATION_FULL_PROBE_BYTES: u64 = 32 * 1024 * 1024;

/// ローカルではゼロコピー `Mmap`、ネットワークパスでは安全なメモリバッファを保持する共有データ型。
///
/// SMB 越しの `Mmap` はネットワーク瞬断・スリープ復帰時に in-page error でプロセス終了し得るため、
/// UNC パスおよびリモートドライブでは `Read` ベースのバッファ読込へ切り替える。
#[derive(Clone)]
pub(crate) enum SharedArchiveData {
    Mmap(Arc<Mmap>),
    Bytes(Arc<[u8]>),
}

impl SharedArchiveData {
    pub(crate) fn from_file(
        path: &Path,
        file: File,
        file_size: u64,
        max_network_bytes: u64,
    ) -> CoreResult<Self> {
        if crate::is_network_path(path) {
            if file_size > max_network_bytes {
                return Err(CoreError::ZipBombDetected {
                    entry_name: path.to_string_lossy().to_string(),
                    max_size: max_network_bytes,
                });
            }
            let cap = usize::try_from(file_size).unwrap_or(0);
            let mut buf = Vec::with_capacity(cap);
            file.take(max_network_bytes.saturating_add(1))
                .read_to_end(&mut buf)?;
            if buf.len() as u64 > max_network_bytes {
                return Err(CoreError::ZipBombDetected {
                    entry_name: path.to_string_lossy().to_string(),
                    max_size: max_network_bytes,
                });
            }
            Ok(Self::Bytes(Arc::from(buf)))
        } else {
            // SAFETY: `open_file_for_shared_read` により Windows 上では外部書込・削除・トランケートを OS 排他している。
            let mmap = unsafe { Mmap::map(&file)? };
            Ok(Self::Mmap(Arc::new(mmap)))
        }
    }
}

impl AsRef<[u8]> for SharedArchiveData {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Mmap(m) => &m[..],
            Self::Bytes(b) => b,
        }
    }
}

impl std::ops::Deref for SharedArchiveData {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        self.as_ref()
    }
}

/// `memmap2::Mmap::map` の安全性契約（他プロセスによる変更・トランケート禁止）を満たすため、
/// Windows では `FILE_SHARE_READ`（share_mode = 1）のみでファイルを開く。
pub(crate) fn open_file_for_shared_read(path: &Path) -> std::io::Result<File> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ のみ（他プロセスによる書込・削除・トランケートを防止）
            .open(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        File::open(path)
    }
}

/// オンデマンド解決済みの ZIP エントリ配置情報（Stored / Deflated のロックフリー高速アクセス用）
#[derive(Debug, Clone, Copy)]
struct CachedZipEntryLocation {
    loc: zip::ZipEntryLocation,
    deflated_span: Option<(usize, usize)>,
}

/// ロック内から安全に取り出せる ZIP エントリメタ情報
struct ResolvedZipEntryMeta {
    size: u64,
    loc: zip::ZipEntryLocation,
    deflated_span: Option<(usize, usize)>,
}

fn resolve_zip_entry_meta<R: std::io::Read>(
    zip_file: &::zip::read::ZipFile<'_, R>,
    mmap_len: usize,
) -> ResolvedZipEntryMeta {
    let size = zip_file.size();
    let data_start_opt = zip_file.data_start();
    let unencrypted = !zip_file.encrypted();
    let is_stored = unencrypted
        && zip_file.compression() == ::zip::CompressionMethod::Stored
        && zip_file.compressed_size() == size
        && data_start_opt.is_some();
    let loc = zip::ZipEntryLocation {
        data_start: data_start_opt.unwrap_or(0),
        uncompressed_size: size,
        is_stored,
        crc32: zip_file.crc32(),
    };
    let deflated_span = if unencrypted
        && zip_file.compression() == ::zip::CompressionMethod::Deflated
    {
        let start = data_start_opt.and_then(|v| usize::try_from(v).ok());
        let len = usize::try_from(zip_file.compressed_size()).ok();
        match (start, len) {
            (Some(s), Some(l)) => s
                .checked_add(l)
                .filter(|&end| end <= mmap_len)
                .map(|end| (s, end)),
            _ => None,
        }
    } else {
        None
    };
    ResolvedZipEntryMeta {
        size,
        loc,
        deflated_span,
    }
}

fn decompress_deflated_checked(
    compressed_slice: &[u8],
    entry_name: &str,
    size_hint: u64,
    expected_crc: u32,
) -> CoreResult<Vec<u8>> {
    let mut decoder = flate2::read::DeflateDecoder::new(compressed_slice);
    let bytes = read_entry_limited(
        &mut decoder,
        entry_name,
        size_hint,
        MAX_ENTRY_UNCOMPRESSED_SIZE,
    )?;
    if !zip::verify_crc32(&bytes, expected_crc) {
        return Err(CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Deflated ZIP entry CRC32 mismatch: {}", entry_name),
        )));
    }
    Ok(bytes)
}

/// アーカイブフォーマット別の内部バックエンド
#[derive(Clone)]
enum LopdfFallbackError {
    ZipBombDetected {
        entry_name: String,
        max_size: u64,
    },
    ImageDimensionTooLarge {
        actual_width: u32,
        actual_height: u32,
        max_dimension: u32,
    },
    ImagePixelsTooLarge {
        width: u32,
        height: u32,
    },
}

impl LopdfFallbackError {
    fn from_core_error(err: &CoreError) -> Option<Self> {
        match err {
            CoreError::ZipBombDetected {
                entry_name,
                max_size,
            } => Some(Self::ZipBombDetected {
                entry_name: entry_name.clone(),
                max_size: *max_size,
            }),
            CoreError::ImageDimensionTooLarge {
                actual_width,
                actual_height,
                max_dimension,
            } => Some(Self::ImageDimensionTooLarge {
                actual_width: *actual_width,
                actual_height: *actual_height,
                max_dimension: *max_dimension,
            }),
            CoreError::ImagePixelsTooLarge { width, height } => Some(Self::ImagePixelsTooLarge {
                width: *width,
                height: *height,
            }),
            _ => None,
        }
    }

    fn to_core_error(&self) -> CoreError {
        match self {
            Self::ZipBombDetected {
                entry_name,
                max_size,
            } => CoreError::ZipBombDetected {
                entry_name: entry_name.clone(),
                max_size: *max_size,
            },
            Self::ImageDimensionTooLarge {
                actual_width,
                actual_height,
                max_dimension,
            } => CoreError::ImageDimensionTooLarge {
                actual_width: *actual_width,
                actual_height: *actual_height,
                max_dimension: *max_dimension,
            },
            Self::ImagePixelsTooLarge { width, height } => CoreError::ImagePixelsTooLarge {
                width: *width,
                height: *height,
            },
        }
    }
}

enum LopdfFallback {
    Loaded(Box<lopdf::Document>, Vec<pdf::PdfPageImageInfo>),
    SecurityError(LopdfFallbackError),
    Unavailable,
}

enum ArchiveBackend {
    Zip {
        mmap: SharedArchiveData,
        /// ページインデックス単位でオンデマンド解決・キャッシュする物理配置情報
        locations: RwLock<Vec<Option<CachedZipEntryLocation>>>,
        archive: Mutex<::zip::ZipArchive<Cursor<SharedArchiveData>>>,
    },
    Pdf {
        doc: Box<lopdf::Document>,
        pages: Vec<pdf::PdfPageImageInfo>,
    },
    PdfLazy {
        mmap: SharedArchiveData,
        index: Box<pdf_lazy::LazyPdfIndex>,
        /// 後続ページで遅延パーサ未対応機能（LZW/RunLength 等）へ遭遇した際の遅延 lopdf フォールバック
        lopdf_fallback: Mutex<Option<LopdfFallback>>,
    },
    SevenZ(sevenz::SevenZArchiveState),
    SingleVideo {
        path: PathBuf,
        file_size: u64,
    },
}

/// ゼロコピーでZIP/CBZ/EPUB/PDF/WEBMを展開・参照する漫画アーカイブ
pub struct MangaArchive {
    path: PathBuf,
    backend: ArchiveBackend,
    entries: Vec<ArchiveImageEntry>,
    ugoira_metadata: Option<UgoiraMetadata>,
    /// オープン時に先行抽出した初期表示ページ（表紙）のオンメモリキャッシュ `(page_index, Arc<Vec<u8>>)`
    prefetched_page: Mutex<Option<(usize, Arc<Vec<u8>>)>>,
    /// 表紙（または初期ページ）の配信が完了したことをバックグラウンド袖判定タスクへ通知する同期プリミティブ
    cover_served_signal: (Mutex<bool>, Condvar),
}

impl MangaArchive {
    // 以下のバリアントは LopdfFallbackError と同期を保つこと
    fn is_pdf_security_error(err: &CoreError) -> bool {
        matches!(
            err,
            CoreError::ZipBombDetected { .. }
                | CoreError::ImageDimensionTooLarge { .. }
                | CoreError::ImagePixelsTooLarge { .. }
        )
    }

    fn with_lopdf_fallback<R>(
        path: &Path,
        mmap: &SharedArchiveData,
        slot: &Mutex<Option<LopdfFallback>>,
        expected_page_count: usize,
        page_index: usize,
        f: impl FnOnce(&lopdf::Document, &pdf::PdfPageImageInfo) -> CoreResult<R>,
    ) -> CoreResult<R> {
        let mut guard = slot
            .lock()
            .map_err(|_| CoreError::Io(std::io::Error::other("Failed to lock lopdf fallback")))?;
        if guard.is_none() {
            let loaded = match pdf::open_pdf_archive(path.to_path_buf(), mmap) {
                Ok((doc, pages, _entries)) => LopdfFallback::Loaded(Box::new(doc), pages),
                Err(e) if Self::is_pdf_security_error(&e) => {
                    if let Some(sec_err) = LopdfFallbackError::from_core_error(&e) {
                        *guard = Some(LopdfFallback::SecurityError(sec_err));
                    } else {
                        *guard = Some(LopdfFallback::Unavailable);
                    }
                    return Err(e);
                }
                Err(_) => LopdfFallback::Unavailable,
            };
            *guard = Some(loaded);
        }
        let (doc, pages) = match guard.as_ref() {
            Some(LopdfFallback::Loaded(doc, pages)) => (doc, pages),
            Some(LopdfFallback::SecurityError(sec_err)) => return Err(sec_err.to_core_error()),
            Some(LopdfFallback::Unavailable) | None => {
                return Err(CoreError::NoValidImages(path.to_path_buf()));
            }
        };
        // ページ数不一致（途中に画像なしページが含まれる等）ではインデックスずれによる誤ページ返却を防止
        if pages.len() != expected_page_count {
            return Err(CoreError::NoValidImages(path.to_path_buf()));
        }
        let page_info = pages
            .get(page_index)
            .ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))?;
        f(doc, page_info)
    }

    /// アーカイブファイルを開き、有効な画像エントリを収集する
    pub fn open(path: impl AsRef<Path>) -> CoreResult<Self> {
        let path = path.as_ref().to_path_buf();
        let format = SupportedFormat::from_path(&path);
        if path.extension().is_some() && format.is_none() {
            return Err(CoreError::UnsupportedFormat(path));
        }

        if format.is_some_and(SupportedFormat::is_single_video) {
            let file = File::open(&path)?;
            let file_size = file.metadata()?.len();
            if file_size == 0 {
                return Err(CoreError::NoValidImages(path));
            }
            let (entries, vpath, size) = single_video::open_single_video(&path, file_size);
            return Ok(Self {
                path: vpath.clone(),
                backend: ArchiveBackend::SingleVideo {
                    path: vpath,
                    file_size: size,
                },
                entries,
                ugoira_metadata: None,
                prefetched_page: Mutex::new(None),
                cover_served_signal: (Mutex::new(false), Condvar::new()),
            });
        }

        let file = open_file_for_shared_read(&path)?;
        let file_size = file.metadata()?.len();
        if file_size == 0 {
            return Err(CoreError::NoValidImages(path));
        }

        const MAX_PDF_FILE_SIZE: u64 = 1024 * 1024 * 1024;
        if format == Some(SupportedFormat::Pdf) && file_size > MAX_PDF_FILE_SIZE {
            return Err(CoreError::ZipBombDetected {
                entry_name: path.to_string_lossy().to_string(),
                max_size: MAX_PDF_FILE_SIZE,
            });
        }

        let shared_data =
            SharedArchiveData::from_file(&path, file, file_size, MAX_NETWORK_ARCHIVE_BYTES)?;

        if format == Some(SupportedFormat::Pdf) {
            if let Some(index) = pdf_lazy::try_open_lazy_pdf(&shared_data) {
                let entries = index.entries.clone();
                return Ok(Self {
                    path,
                    backend: ArchiveBackend::PdfLazy {
                        mmap: shared_data,
                        index: Box::new(index),
                        lopdf_fallback: Mutex::new(None),
                    },
                    entries,
                    ugoira_metadata: None,
                    prefetched_page: Mutex::new(None),
                    cover_served_signal: (Mutex::new(false), Condvar::new()),
                });
            }
            let (doc, pages, entries) = pdf::open_pdf_archive(path.clone(), &shared_data)?;
            return Ok(Self {
                path,
                backend: ArchiveBackend::Pdf {
                    doc: Box::new(doc),
                    pages,
                },
                entries,
                ugoira_metadata: None,
                prefetched_page: Mutex::new(None),
                cover_served_signal: (Mutex::new(false), Condvar::new()),
            });
        }

        if matches!(format, Some(SupportedFormat::SevenZ | SupportedFormat::Cb7)) {
            let (entries, state, ugoira_metadata) =
                sevenz::open_sevenz_archive(&path, &shared_data)?;
            return Ok(Self {
                path,
                backend: ArchiveBackend::SevenZ(state),
                entries,
                ugoira_metadata,
                prefetched_page: Mutex::new(None),
                cover_served_signal: (Mutex::new(false), Condvar::new()),
            });
        }

        let is_epub = format == Some(SupportedFormat::Epub);
        let (entries, zip_archive, ugoira_metadata) =
            zip::open_zip_archive_cached(&path, &shared_data, is_epub)?;
        let page_len = entries.len();

        Ok(Self {
            path,
            backend: ArchiveBackend::Zip {
                mmap: shared_data,
                locations: RwLock::new(vec![None; page_len]),
                archive: Mutex::new(zip_archive),
            },
            entries,
            ugoira_metadata,
            prefetched_page: Mutex::new(None),
            cover_served_signal: (Mutex::new(false), Condvar::new()),
        })
    }

    /// 初期表示ページ（表紙）のバイト列を先行抽出してオンメモリ保持しつつ、その画像寸法を返す（Fast-Cover 用）
    pub fn prefetch_page_and_get_dimension(
        &self,
        page_index: usize,
    ) -> CoreResult<Option<ImageDimension>> {
        let entry = match self.entries.get(page_index) {
            Some(e) => e,
            None => return Ok(None),
        };
        if is_video_entry(&entry.name) {
            return Ok(Some(ImageDimension::new(1920, 1080)));
        }
        let bytes_arc = match &self.backend {
            ArchiveBackend::SevenZ(state) => state.extract_page_bytes_arc(page_index, &entry.name)?,
            _ => Arc::new(self.extract_page_bytes(page_index)?),
        };
        let dim = match &self.backend {
            ArchiveBackend::Pdf { pages, .. } => pages.get(page_index).and_then(|p| {
                let (w, h) = if p.rotation == 90 || p.rotation == 270 {
                    (p.height, p.width)
                } else {
                    (p.width, p.height)
                };
                if Self::validate_image_dimensions(w, h).is_ok() {
                    Some(ImageDimension::new(w, h))
                } else {
                    None
                }
            }),
            ArchiveBackend::PdfLazy {
                mmap,
                index,
                lopdf_fallback,
            } => index
                .resolve_page(mmap, page_index)
                .map(|p| (p.width, p.height, p.rotation))
                .or_else(|| {
                    Self::with_lopdf_fallback(
                        &self.path,
                        mmap,
                        lopdf_fallback,
                        self.entries.len(),
                        page_index,
                        |_doc, p| Ok((p.width, p.height, p.rotation)),
                    )
                    .ok()
                })
                .and_then(|(pw, ph, rot)| {
                    let (w, h) = if rot == 90 || rot == 270 {
                        (ph, pw)
                    } else {
                        (pw, ph)
                    };
                    if Self::validate_image_dimensions(w, h).is_ok() {
                        Some(ImageDimension::new(w, h))
                    } else {
                        None
                    }
                }),
            _ => get_image_dimension_from_bytes(&bytes_arc)
                .filter(|d| Self::validate_image_dimensions(d.width, d.height).is_ok()),
        };
        if let Ok(mut guard) = self.prefetched_page.lock() {
            *guard = Some((page_index, bytes_arc));
        }
        Ok(dim)
    }

    /// バックグラウンド展開ワーカー（ソリッド 7z 等）へ非ブロッキングで即時キャンセルを発火する
    pub fn cancel_background_work(&self) {
        if let ArchiveBackend::SevenZ(ref state) = self.backend {
            state.cancel_background_work();
        }
    }

    /// バックグラウンド展開ワーカーへキャンセルを発火し、ワーカーが終了（`Mmap` 解放）するまで最大 `timeout` 待機する
    pub fn cancel_and_wait_background_work(&self, timeout: std::time::Duration) {
        if let ArchiveBackend::SevenZ(ref state) = self.backend {
            state.cancel_and_wait_background_work(timeout);
        }
    }

    /// このアーカイブが 7z / CB7 バックエンドかどうかを返す
    #[inline]
    pub fn is_sevenz_archive(&self) -> bool {
        matches!(self.backend, ArchiveBackend::SevenZ(_))
    }

    /// ソリッド圧縮ブロック（2つ以上のストリームを共有するブロック）を含むかどうかを返す（7z 以外は false）
    #[inline]
    pub fn has_solid_blocks(&self) -> bool {
        match &self.backend {
            ArchiveBackend::SevenZ(state) => state.has_solid_block(),
            _ => false,
        }
    }

    /// すべてのソリッドブロックが既にオンメモリキャッシュ済みか返す（非ソリッド・7z 以外は true）
    #[inline]
    pub fn are_all_solid_blocks_cached(&self) -> bool {
        match &self.backend {
            ArchiveBackend::SevenZ(state) => state.are_all_solid_blocks_cached(),
            _ => true,
        }
    }

    /// バックグラウンド展開がキャンセル済みかどうかを返す（7z 以外は false）
    pub fn is_background_work_cancelled(&self) -> bool {
        match &self.backend {
            ArchiveBackend::SevenZ(state) => state.is_background_work_cancelled(),
            _ => false,
        }
    }

    /// エラーがザッピング等のキャンセルによる中断かどうかを判定する
    pub fn is_cancelled_error(err: &CoreError) -> bool {
        match err {
            CoreError::Io(e) => e.to_string().contains(sevenz::CANCELLED_ERR_MSG),
            CoreError::SevenZ(msg) => msg.contains(sevenz::CANCELLED_ERR_MSG),
            _ => false,
        }
    }

    /// 表紙（または初期ページ）のプロトコル配信が完了したことを通知する
    pub fn notify_cover_served(&self) {
        let (lock, cvar) = &self.cover_served_signal;
        if let Ok(mut served) = lock.lock() {
            if !*served {
                *served = true;
                cvar.notify_all();
            }
        }
    }

    /// 表紙のプロトコル配信が完了するか、指定タイムアウトが経過するまで待機する
    pub fn wait_until_cover_served(&self, timeout: std::time::Duration) {
        let (lock, cvar) = &self.cover_served_signal;
        if let Ok(served) = lock.lock() {
            if !*served {
                let _ = cvar.wait_timeout_while(served, timeout, |s| !*s);
            }
        }
    }

    /// 有効な画像エントリ一覧
    pub fn entries(&self) -> &[ArchiveImageEntry] {
        &self.entries
    }

    /// アーカイブのファイルパス
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// pixivうごイラ作品の場合、そのメタデータを返す
    pub fn ugoira_metadata(&self) -> Option<&UgoiraMetadata> {
        self.ugoira_metadata.as_ref()
    }

    /// 有効な画像の総ページ数
    pub fn page_count(&self) -> usize {
        self.entries.len()
    }

    /// 指定されたページ番号の生バイト列を解凍・取得する
    pub fn extract_page_bytes(&self, page_index: usize) -> CoreResult<Vec<u8>> {
        let entry = self
            .entries
            .get(page_index)
            .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;

        if entry.uncompressed_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
            return Err(CoreError::ZipBombDetected {
                entry_name: entry.name.clone(),
                max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
            });
        }

        // 先行プリフェッチ済みのページ（表紙等）であればロック競合や再解凍なしで即座に返却
        if let Ok(guard) = self.prefetched_page.lock() {
            if let Some((cached_idx, ref bytes_arc)) = *guard {
                if cached_idx == page_index {
                    return Ok(bytes_arc.as_ref().clone());
                }
            }
        }

        match &self.backend {
            ArchiveBackend::Zip {
                mmap,
                locations,
                archive,
            } => {
                // 既にオンデマンド解決済みのエントリであればロックなしで Mmap から直接切り出し/展開する
                let cached = locations
                    .read()
                    .ok()
                    .and_then(|loc_guard| loc_guard.get(page_index).and_then(|l| *l));
                if let Some(cached) = cached {
                    if cached.loc.uncompressed_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
                        return Err(CoreError::ZipBombDetected {
                            entry_name: entry.name.clone(),
                            max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
                        });
                    }
                    if let Some(slice) = zip::stored_entry_slice(mmap, cached.loc) {
                        if zip::verify_crc32(slice, cached.loc.crc32) {
                            return Ok(slice.to_vec());
                        }
                        return Err(CoreError::Io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("Stored ZIP entry CRC32 mismatch: {}", entry.name),
                        )));
                    }
                    if let Some((start, end)) = cached.deflated_span {
                        return decompress_deflated_checked(
                            &mmap[start..end],
                            &entry.name,
                            cached.loc.uncompressed_size,
                            cached.loc.crc32,
                        );
                    }
                }
                let mut zip_guard = archive.lock().map_err(|_| {
                    CoreError::Io(std::io::Error::other("Failed to lock cached ZipArchive"))
                })?;
                let mut zip_file = zip_guard
                    .by_name(&entry.name)
                    .map_err(|e| zip::map_zip_error(e, &self.path))?;
                let meta = resolve_zip_entry_meta(&zip_file, mmap.len());
                if meta.size > MAX_ENTRY_UNCOMPRESSED_SIZE {
                    return Err(CoreError::ZipBombDetected {
                        entry_name: entry.name.clone(),
                        max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
                    });
                }
                if let Ok(mut loc_write) = locations.write() {
                    if let Some(slot) = loc_write.get_mut(page_index) {
                        *slot = Some(CachedZipEntryLocation {
                            loc: meta.loc,
                            deflated_span: meta.deflated_span,
                        });
                    }
                }
                if meta.loc.is_stored {
                    drop(zip_file);
                    drop(zip_guard);
                    if let Some(slice) = zip::stored_entry_slice(mmap, meta.loc) {
                        if zip::verify_crc32(slice, meta.loc.crc32) {
                            return Ok(slice.to_vec());
                        }
                        return Err(CoreError::Io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("Stored ZIP entry CRC32 mismatch: {}", entry.name),
                        )));
                    }
                    let mut zip_guard = archive.lock().map_err(|_| {
                        CoreError::Io(std::io::Error::other("Failed to lock cached ZipArchive"))
                    })?;
                    let mut zip_file = zip_guard
                        .by_name(&entry.name)
                        .map_err(|e| zip::map_zip_error(e, &self.path))?;
                    return read_entry_limited(
                        &mut zip_file,
                        &entry.name,
                        meta.size,
                        MAX_ENTRY_UNCOMPRESSED_SIZE,
                    );
                }
                if let Some((start, end)) = meta.deflated_span {
                    let expected_crc = meta.loc.crc32;
                    drop(zip_file);
                    drop(zip_guard);
                    return decompress_deflated_checked(
                        &mmap[start..end],
                        &entry.name,
                        meta.size,
                        expected_crc,
                    );
                }
                read_entry_limited(
                    &mut zip_file,
                    &entry.name,
                    meta.size,
                    MAX_ENTRY_UNCOMPRESSED_SIZE,
                )
            }
            ArchiveBackend::Pdf { doc, pages } => {
                let page_info = pages
                    .get(page_index)
                    .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;
                pdf::extract_pdf_image_bytes(doc, page_info, &entry.name)
            }
            ArchiveBackend::PdfLazy {
                mmap,
                index,
                lopdf_fallback,
            } => {
                if let Some(page_info) = index.resolve_page(mmap, page_index) {
                    match pdf_lazy::extract_lazy_pdf_image_bytes(mmap, &page_info, &entry.name) {
                        Ok(bytes) => return Ok(bytes),
                        Err(e) if Self::is_pdf_security_error(&e) => return Err(e),
                        Err(_) => {}
                    }
                }
                Self::with_lopdf_fallback(
                    &self.path,
                    mmap,
                    lopdf_fallback,
                    self.entries.len(),
                    page_index,
                    |doc, page_info| pdf::extract_pdf_image_bytes(doc, page_info, &entry.name),
                )
            }
            ArchiveBackend::SevenZ(state) => state.extract_page_bytes(page_index, &entry.name),
            ArchiveBackend::SingleVideo { path, file_size } => {
                single_video::extract_single_video_bytes(path, *file_size)
            }
        }
    }

    /// 指定されたページ番号のバイト範囲を最小限の I/O で読み出す（動画 HTTP Range 最適化）
    pub fn extract_page_range(
        &self,
        page_index: usize,
        range: Option<ByteRangeSpec>,
    ) -> CoreResult<MediaRangeResult> {
        let entry = self
            .entries
            .get(page_index)
            .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;

        if entry.uncompressed_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
            return Err(CoreError::ZipBombDetected {
                entry_name: entry.name.clone(),
                max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
            });
        }

        // 先行プリフェッチ済みのページ（表紙等）であればロック競合や再解凍なしで即座に返却
        if let Ok(guard) = self.prefetched_page.lock() {
            if let Some((cached_idx, ref bytes_arc)) = *guard {
                if cached_idx == page_index {
                    return Ok(MediaRangeResult::from_full_bytes(
                        bytes_arc.as_ref().clone(),
                        range,
                    ));
                }
            }
        }

        if range.is_none() {
            return Ok(MediaRangeResult::full(self.extract_page_bytes(page_index)?));
        }

        match &self.backend {
            ArchiveBackend::SingleVideo { path, file_size } => {
                single_video::extract_single_video_range(path, *file_size, range)
            }
            ArchiveBackend::Zip {
                mmap,
                locations,
                archive,
            } => {
                let cached = locations
                    .read()
                    .ok()
                    .and_then(|g| g.get(page_index).and_then(|l| *l));
                let cached = match cached {
                    Some(c) => c,
                    None => {
                        let mut zip_guard = archive.lock().map_err(|_| {
                            CoreError::Io(std::io::Error::other("Failed to lock cached ZipArchive"))
                        })?;
                        let zip_file = zip_guard
                            .by_name(&entry.name)
                            .map_err(|e| zip::map_zip_error(e, &self.path))?;
                        let meta = resolve_zip_entry_meta(&zip_file, mmap.len());
                        let resolved = CachedZipEntryLocation {
                            loc: meta.loc,
                            deflated_span: meta.deflated_span,
                        };
                        if let Ok(mut loc_write) = locations.write() {
                            if let Some(slot) = loc_write.get_mut(page_index) {
                                *slot = Some(resolved);
                            }
                        }
                        resolved
                    }
                };
                if cached.loc.uncompressed_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
                    return Err(CoreError::ZipBombDetected {
                        entry_name: entry.name.clone(),
                        max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
                    });
                }
                if let Some(full_slice) = zip::stored_entry_slice(mmap, cached.loc) {
                    return Ok(MediaRangeResult::from_slice_range(full_slice, range));
                }
                if let Some((start, end)) = cached.deflated_span {
                    let bytes = decompress_deflated_checked(
                        &mmap[start..end],
                        &entry.name,
                        cached.loc.uncompressed_size,
                        cached.loc.crc32,
                    )?;
                    return Ok(MediaRangeResult::from_full_bytes(bytes, range));
                }
                let bytes = {
                    let mut zip_guard = archive.lock().map_err(|_| {
                        CoreError::Io(std::io::Error::other("Failed to lock cached ZipArchive"))
                    })?;
                    let mut zip_file = zip_guard
                        .by_name(&entry.name)
                        .map_err(|e| zip::map_zip_error(e, &self.path))?;
                    let size = zip_file.size();
                    read_entry_limited(
                        &mut zip_file,
                        &entry.name,
                        size,
                        MAX_ENTRY_UNCOMPRESSED_SIZE,
                    )?
                };
                Ok(MediaRangeResult::from_full_bytes(bytes, range))
            }
            ArchiveBackend::Pdf { .. } | ArchiveBackend::PdfLazy { .. } => {
                let bytes = self.extract_page_bytes(page_index)?;
                Ok(MediaRangeResult::from_full_bytes(bytes, range))
            }
            ArchiveBackend::SevenZ(state) => {
                let arc_bytes = state.extract_page_bytes_arc(page_index, &entry.name)?;
                Ok(MediaRangeResult::from_slice_range(arc_bytes.as_ref(), range))
            }
        }
    }

    /// キャンセルシグナルを監視しつつ複数ページの寸法およびアニメーション有無を一括高速判定する
    pub fn probe_pages_batch_with_cancel(
        &self,
        page_indices: &[usize],
        cancel_token: Option<&AtomicBool>,
    ) -> CoreResult<Vec<PageProbeResult>> {
        if page_indices.is_empty() {
            return Ok(Vec::new());
        }

        match &self.backend {
            ArchiveBackend::Pdf { pages, .. } => {
                let mut results = Vec::with_capacity(page_indices.len());
                for &page_index in page_indices {
                    if let Some(cancel) = cancel_token {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                    if let Some(p) = pages.get(page_index) {
                        let (w, h) = if p.rotation == 90 || p.rotation == 270 {
                            (p.height, p.width)
                        } else {
                            (p.width, p.height)
                        };
                        if Self::validate_image_dimensions(w, h).is_ok() {
                            results.push(PageProbeResult {
                                page_index,
                                dimension: Some(ImageDimension::new(w, h)),
                                is_animated: false,
                            });
                        }
                    }
                }
                Ok(results)
            }
            ArchiveBackend::PdfLazy {
                mmap,
                index,
                lopdf_fallback,
            } => {
                let mut results = Vec::with_capacity(page_indices.len());
                for &page_index in page_indices {
                    if let Some(cancel) = cancel_token {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                    let dim_opt = index
                        .resolve_page(mmap, page_index)
                        .map(|p| (p.width, p.height, p.rotation))
                        .or_else(|| {
                            Self::with_lopdf_fallback(
                                &self.path,
                                mmap,
                                lopdf_fallback,
                                self.entries.len(),
                                page_index,
                                |_doc, p| Ok((p.width, p.height, p.rotation)),
                            )
                            .ok()
                        });
                    if let Some((pw, ph, rot)) = dim_opt {
                        let (w, h) = if rot == 90 || rot == 270 {
                            (ph, pw)
                        } else {
                            (pw, ph)
                        };
                        if Self::validate_image_dimensions(w, h).is_ok() {
                            results.push(PageProbeResult {
                                page_index,
                                dimension: Some(ImageDimension::new(w, h)),
                                is_animated: false,
                            });
                        }
                    }
                }
                Ok(results)
            }
            ArchiveBackend::Zip {
                mmap,
                locations,
                archive,
            } => {
                let mut results = Vec::with_capacity(page_indices.len());

                for &page_index in page_indices {
                    if let Some(cancel) = cancel_token {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                    }

                    let entry = match self.entries.get(page_index) {
                        Some(e) => e,
                        None => continue,
                    };

                    if is_video_entry(&entry.name) {
                        results.push(PageProbeResult {
                            page_index,
                            dimension: Some(ImageDimension::new(1920, 1080)),
                            is_animated: false,
                        });
                        continue;
                    }

                    // 既にオンデマンド解決済みの Stored / Deflated エントリはロックなしで先頭 2KB を直接参照・展開
                    let cached = locations
                        .read()
                        .ok()
                        .and_then(|g| g.get(page_index).and_then(|l| *l));

                    let mut header_buf;
                    let mut stored_full_slice: Option<&[u8]> = None;
                    let header_slice: &[u8] = if let Some(cached) = cached {
                        if let Some(slice) = zip::stored_entry_slice(mmap, cached.loc) {
                            stored_full_slice = Some(slice);
                            &slice[..slice.len().min(2048)]
                        } else if let Some((start, end)) = cached.deflated_span {
                            header_buf = Vec::with_capacity(2048);
                            let mut decoder =
                                flate2::read::DeflateDecoder::new(&mmap[start..end]).take(2048);
                            let _ = decoder.read_to_end(&mut header_buf);
                            &header_buf
                        } else {
                            let mut zip_guard = archive.lock().map_err(|_| {
                                CoreError::Io(std::io::Error::other(
                                    "Failed to lock cached ZipArchive",
                                ))
                            })?;
                            let mut zip_file = match zip_guard.by_name(&entry.name) {
                                Ok(f) => f,
                                Err(_) => continue,
                            };
                            header_buf = Vec::with_capacity(2048);
                            let mut take = (&mut zip_file).take(2048);
                            let _ = take.read_to_end(&mut header_buf);
                            &header_buf
                        }
                    } else {
                        // ページ単位で短時間だけロックし、展開・画像ヘッダ解析はロック外で行って先読みとの競合を防ぐ
                        let (meta, fallback_header) = {
                            let mut zip_guard = archive.lock().map_err(|_| {
                                CoreError::Io(std::io::Error::other(
                                    "Failed to lock cached ZipArchive",
                                ))
                            })?;
                            let mut zip_file = match zip_guard.by_name(&entry.name) {
                                Ok(f) => f,
                                Err(_) => continue,
                            };
                            let meta = resolve_zip_entry_meta(&zip_file, mmap.len());
                            let fallback_header =
                                if meta.loc.is_stored || meta.deflated_span.is_some() {
                                    None
                                } else {
                                    let mut buf = Vec::with_capacity(2048);
                                    let mut take = (&mut zip_file).take(2048);
                                    let _ = take.read_to_end(&mut buf);
                                    Some(buf)
                                };
                            (meta, fallback_header)
                        };
                        if let Ok(mut loc_write) = locations.write() {
                            if let Some(slot) = loc_write.get_mut(page_index) {
                                *slot = Some(CachedZipEntryLocation {
                                    loc: meta.loc,
                                    deflated_span: meta.deflated_span,
                                });
                            }
                        }
                        if let Some(slice) = zip::stored_entry_slice(mmap, meta.loc) {
                            stored_full_slice = Some(slice);
                            &slice[..slice.len().min(2048)]
                        } else if let Some((start, end)) = meta.deflated_span {
                            header_buf = Vec::with_capacity(2048);
                            let mut decoder =
                                flate2::read::DeflateDecoder::new(&mmap[start..end]).take(2048);
                            let _ = decoder.read_to_end(&mut header_buf);
                            &header_buf
                        } else if let Some(buf) = fallback_header {
                            header_buf = buf;
                            &header_buf
                        } else {
                            continue;
                        }
                    };

                    let dimension = image::ImageReader::new(Cursor::new(header_slice))
                        .with_guessed_format()
                        .ok()
                        .and_then(|r| r.into_dimensions().ok())
                        .filter(|&(w, h)| Self::validate_image_dimensions(w, h).is_ok())
                        .map(|(w, h)| ImageDimension::new(w, h));

                    let is_animated = match animated::probe_animated_image_from_prefix(header_slice)
                    {
                        Some(v) => v,
                        None => {
                            if let Some(full_slice) = stored_full_slice {
                                if let Some(cancel) = cancel_token {
                                    if cancel.load(Ordering::Relaxed) {
                                        break;
                                    }
                                }
                                animated::detect_animated_image_format(full_slice).is_some()
                            } else {
                                if let Some(cancel) = cancel_token {
                                    if cancel.load(Ordering::Relaxed) {
                                        break;
                                    }
                                }
                                if entry.uncompressed_size <= MAX_ANIMATION_FULL_PROBE_BYTES {
                                    self.extract_page_bytes(page_index)
                                        .ok()
                                        .is_some_and(|b| {
                                            animated::detect_animated_image_format(&b).is_some()
                                        })
                                } else {
                                    // 巨大ファイルは二重展開回避のためアニメーション候補として扱い、再生側でフレーム数を確認する
                                    true
                                }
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

                Ok(results)
            }
            ArchiveBackend::SevenZ(state) => {
                state.probe_pages_batch_with_cancel(&self.entries, page_indices, cancel_token)
            }
            ArchiveBackend::SingleVideo { .. } => {
                let mut results = Vec::with_capacity(page_indices.len());
                for &page_index in page_indices {
                    if page_index == 0 {
                        results.push(PageProbeResult {
                            page_index: 0,
                            dimension: Some(ImageDimension::new(1920, 1080)),
                            is_animated: false,
                        });
                    }
                }
                Ok(results)
            }
        }
    }

    /// キャンセルシグナルが true になった場合は残りの走査を中断して即座に返却
    pub fn get_dimensions_batch_with_cancel(
        &self,
        page_indices: &[usize],
        cancel_token: Option<&AtomicBool>,
    ) -> CoreResult<Vec<(usize, ImageDimension)>> {
        let probed = self.probe_pages_batch_with_cancel(page_indices, cancel_token)?;
        Ok(probed
            .into_iter()
            .filter_map(|p| p.dimension.map(|d| (p.page_index, d)))
            .collect())
    }

    /// 複数ページの画像寸法（幅・高さ）を一括高速取得する
    pub fn get_dimensions_batch(
        &self,
        page_indices: &[usize],
    ) -> CoreResult<Vec<(usize, ImageDimension)>> {
        self.get_dimensions_batch_with_cancel(page_indices, None)
    }

    /// 指定されたページの画像寸法（幅・高さ）をヘッダーから高速取得する（先頭2KBストリーミング）
    pub fn get_image_dimension(&self, page_index: usize) -> CoreResult<ImageDimension> {
        let batch = self.get_dimensions_batch(&[page_index])?;
        if let Some((_, dim)) = batch.into_iter().next() {
            Ok(dim)
        } else {
            Err(CoreError::NoValidImages(self.path.clone()))
        }
    }

    /// 指定されたページをデコードして DynamicImage を生成する（セキュリティ検証付き）
    /// Stored / Deflated ZIP エントリはキャッシュ済みの配置情報でロックフリー展開・デコードし、
    /// 7z は `Arc<Vec<u8>>` からコピーゼロで、PDF は PNG 往復なしで直接デコードする。
    pub fn decode_page(&self, page_index: usize) -> CoreResult<image::DynamicImage> {
        let (img, _) = self.decode_page_inner(page_index, None)?;
        Ok(img)
    }

    /// 指定されたページをデコードし、複数フレームのアニメーション画像かどうかも併せて返す。
    pub fn decode_page_with_animation_flag(
        &self,
        page_index: usize,
    ) -> CoreResult<(image::DynamicImage, bool)> {
        self.decode_page_inner(page_index, None)
    }

    /// `decode_page` と同じ処理を行い、展開時間・画像デコード時間・画像形式ラベルを併せて返す。
    pub fn decode_page_timed(
        &self,
        page_index: usize,
    ) -> CoreResult<(image::DynamicImage, PageDecodeTiming)> {
        let mut timing = PageDecodeTiming::default();
        let (img, _) = self.decode_page_inner(page_index, Some(&mut timing))?;
        Ok((img, timing))
    }

    /// `decode_page_timed` に加え、複数フレームのアニメーション画像かどうかも併せて返す。
    pub fn decode_page_timed_with_animation_flag(
        &self,
        page_index: usize,
    ) -> CoreResult<(image::DynamicImage, PageDecodeTiming, bool)> {
        let mut timing = PageDecodeTiming::default();
        let (img, is_animated) = self.decode_page_inner(page_index, Some(&mut timing))?;
        Ok((img, timing, is_animated))
    }

    fn decode_page_inner(
        &self,
        page_index: usize,
        mut timing: Option<&mut PageDecodeTiming>,
    ) -> CoreResult<(image::DynamicImage, bool)> {
        let extract_start = timing.as_ref().map(|_| std::time::Instant::now());
        let prefetched_arc = self.prefetched_page.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .filter(|(cached_idx, _)| *cached_idx == page_index)
                .map(|(_, bytes_arc)| Arc::clone(bytes_arc))
        });
        if let Some(bytes_arc) = prefetched_arc {
            return decode_bytes_with_timing(
                bytes_arc.as_slice(),
                timing.as_deref_mut(),
                extract_start,
            );
        }

        match &self.backend {
            ArchiveBackend::Zip {
                mmap,
                locations,
                archive,
            } => {
                if let Some(entry) = self.entries.get(page_index) {
                    if entry.uncompressed_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
                        return Err(CoreError::ZipBombDetected {
                            entry_name: entry.name.clone(),
                            max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
                        });
                    }
                    let cached = locations
                        .read()
                        .ok()
                        .and_then(|g| g.get(page_index).and_then(|l| *l));
                    let cached = match cached {
                        Some(c) => Some(c),
                        None => {
                            let (meta, fallback_bytes) = {
                                let mut zip_guard = archive.lock().map_err(|_| {
                                    CoreError::Io(std::io::Error::other(
                                        "Failed to lock cached ZipArchive",
                                    ))
                                })?;
                                let mut zip_file = zip_guard
                                    .by_name(&entry.name)
                                    .map_err(|e| zip::map_zip_error(e, &self.path))?;
                                let meta = resolve_zip_entry_meta(&zip_file, mmap.len());
                                if meta.size > MAX_ENTRY_UNCOMPRESSED_SIZE {
                                    return Err(CoreError::ZipBombDetected {
                                        entry_name: entry.name.clone(),
                                        max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
                                    });
                                }
                                let fallback_bytes =
                                    if meta.loc.is_stored || meta.deflated_span.is_some() {
                                        None
                                    } else {
                                        Some(read_entry_limited(
                                            &mut zip_file,
                                            &entry.name,
                                            meta.size,
                                            MAX_ENTRY_UNCOMPRESSED_SIZE,
                                        )?)
                                    };
                                (meta, fallback_bytes)
                            };
                            let resolved = CachedZipEntryLocation {
                                loc: meta.loc,
                                deflated_span: meta.deflated_span,
                            };
                            if let Ok(mut loc_write) = locations.write() {
                                if let Some(slot) = loc_write.get_mut(page_index) {
                                    *slot = Some(resolved);
                                }
                            }
                            if let Some(bytes) = fallback_bytes {
                                return decode_bytes_with_timing(
                                    &bytes,
                                    timing.as_deref_mut(),
                                    extract_start,
                                );
                            }
                            Some(resolved)
                        }
                    };
                    if let Some(cached) = cached {
                        if cached.loc.uncompressed_size > MAX_ENTRY_UNCOMPRESSED_SIZE {
                            return Err(CoreError::ZipBombDetected {
                                entry_name: entry.name.clone(),
                                max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
                            });
                        }
                        if let Some(slice) = zip::stored_entry_slice(mmap, cached.loc) {
                            if !zip::verify_crc32(slice, cached.loc.crc32) {
                                return Err(CoreError::Io(std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    format!("Stored ZIP entry CRC32 mismatch: {}", entry.name),
                                )));
                            }
                            return decode_bytes_with_timing(
                                slice,
                                timing.as_deref_mut(),
                                extract_start,
                            );
                        }
                        if let Some((start, end)) = cached.deflated_span {
                            let bytes = decompress_deflated_checked(
                                &mmap[start..end],
                                &entry.name,
                                cached.loc.uncompressed_size,
                                cached.loc.crc32,
                            )?;
                            return decode_bytes_with_timing(
                                &bytes,
                                timing.as_deref_mut(),
                                extract_start,
                            );
                        }
                    }
                }
            }
            ArchiveBackend::SevenZ(state) => {
                let entry = self
                    .entries
                    .get(page_index)
                    .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;
                let arc_bytes = state.extract_page_bytes_arc(page_index, &entry.name)?;
                return decode_bytes_with_timing(
                    arc_bytes.as_slice(),
                    timing.as_deref_mut(),
                    extract_start,
                );
            }
            ArchiveBackend::Pdf { doc, pages } => {
                let entry = self
                    .entries
                    .get(page_index)
                    .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;
                let page_info = pages
                    .get(page_index)
                    .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;
                let img = pdf::decode_pdf_page_image(doc, page_info, &entry.name)?;
                if let (Some(t), Some(t0)) = (timing, extract_start) {
                    t.extract_ms = 0.0;
                    t.decode_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    t.img_fmt = "pdf";
                }
                return Ok((img, false));
            }
            ArchiveBackend::PdfLazy {
                mmap,
                index,
                lopdf_fallback,
            } => {
                let entry = self
                    .entries
                    .get(page_index)
                    .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;
                let img = match index.resolve_page(mmap, page_index) {
                    Some(page_info) => {
                        match pdf_lazy::decode_lazy_pdf_page(mmap, &page_info, &entry.name) {
                            Ok(img) => img,
                            Err(e) if Self::is_pdf_security_error(&e) => return Err(e),
                            Err(_) => Self::with_lopdf_fallback(
                                &self.path,
                                mmap,
                                lopdf_fallback,
                                self.entries.len(),
                                page_index,
                                |doc, p| pdf::decode_pdf_page_image(doc, p, &entry.name),
                            )?,
                        }
                    }
                    None => Self::with_lopdf_fallback(
                        &self.path,
                        mmap,
                        lopdf_fallback,
                        self.entries.len(),
                        page_index,
                        |doc, p| pdf::decode_pdf_page_image(doc, p, &entry.name),
                    )?,
                };
                if let (Some(t), Some(t0)) = (timing, extract_start) {
                    t.extract_ms = 0.0;
                    t.decode_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    t.img_fmt = "pdf";
                }
                return Ok((img, false));
            }
            ArchiveBackend::SingleVideo { .. } => {}
        }

        let bytes = self.extract_page_bytes(page_index)?;
        decode_bytes_with_timing(&bytes, timing, extract_start)
    }

    /// アーカイブから最初に見つかった有効な画像バイト列を高速に抽出する（Early Exit・1シーク最適化）
    pub fn extract_first_image_fast(path: impl AsRef<Path>) -> CoreResult<Vec<u8>> {
        let path = path.as_ref();
        let format = SupportedFormat::from_path(path);
        if path.extension().is_some() && format.is_none() {
            return Err(CoreError::UnsupportedFormat(path.to_path_buf()));
        }
        if format == Some(SupportedFormat::Pdf) {
            let (first_bytes, _) = pdf::extract_pdf_first_image_and_count(path)?;
            return Ok(first_bytes);
        }
        if matches!(format, Some(SupportedFormat::SevenZ | SupportedFormat::Cb7)) {
            return sevenz::extract_first_sevenz_image_fast(path);
        }
        if format.is_some_and(SupportedFormat::is_single_video) {
            return Err(CoreError::NoValidImages(path.to_path_buf()));
        }

        let is_epub = format == Some(SupportedFormat::Epub);
        zip::extract_first_zip_image_fast(path, is_epub)
    }

    /// ZIP/7zアーカイブまたは単体動画ファイル（WebM, MP4, M4V）から最初に見つかった動画の指定バイト範囲を高速抽出する
    pub fn extract_first_video_range(
        path: impl AsRef<Path>,
        range: Option<ByteRangeSpec>,
    ) -> CoreResult<Option<VideoPreviewRangeResult>> {
        let path = path.as_ref();
        let format = SupportedFormat::from_path(path);
        if format == Some(SupportedFormat::Pdf) {
            return Ok(None);
        }
        if matches!(format, Some(SupportedFormat::SevenZ | SupportedFormat::Cb7)) {
            return sevenz::extract_first_sevenz_video_range(path, range);
        }
        if format.is_some_and(SupportedFormat::is_single_video) {
            return single_video::extract_first_single_video_range(path, range);
        }
        zip::extract_first_zip_video_range(path, range)
    }

    /// ZIP/7zアーカイブまたは単体動画ファイル（WebM, MP4, M4V）から最初に見つかった動画バイト列を BufReader で高速抽出する
    pub fn extract_first_video_fast(path: impl AsRef<Path>) -> CoreResult<Option<Vec<u8>>> {
        let path = path.as_ref();
        let format = SupportedFormat::from_path(path);
        if format == Some(SupportedFormat::Pdf) {
            return Ok(None);
        }
        if matches!(format, Some(SupportedFormat::SevenZ | SupportedFormat::Cb7)) {
            return sevenz::extract_first_sevenz_video_fast(path);
        }
        if format.is_some_and(SupportedFormat::is_single_video) {
            return single_video::extract_first_single_video_fast(path);
        }
        zip::extract_first_zip_video_fast(path)
    }

    /// pixivうごイラの全フレーム画像バイト列を高速一括展開
    pub fn extract_ugoira_frames_bytes(&self) -> CoreResult<Vec<Vec<u8>>> {
        let ugoira = self
            .ugoira_metadata
            .as_ref()
            .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;

        match &self.backend {
            ArchiveBackend::Zip { .. } | ArchiveBackend::SevenZ(_) => {
                let mut results = Vec::with_capacity(ugoira.frames.len());
                for frame in &ugoira.frames {
                    results.push(self.extract_page_bytes(frame.page_index)?);
                }
                Ok(results)
            }
            _ => Err(CoreError::NoValidImages(self.path.clone())),
        }
    }
}

#[cfg(test)]
mod tests;
