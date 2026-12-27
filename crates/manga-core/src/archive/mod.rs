//! 漫画アーカイブ（ZIP / CBZ / 7z / CB7 / EPUB / PDF / WebM）統合モジュール
//! ゼロコピー展開、オンデマンド寸法取得、高速サムネイル抽出を提供します。

pub mod animated;
pub mod epub;
pub mod pdf;
mod pdf_lazy;
pub mod sevenz;
pub mod single_video;
pub mod zip;

use std::cell::RefCell;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};

use fast_image_resize::images::ImageRef;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ExtendedColorType, GenericImageView, ImageDecoder, ImageFormat};
use memmap2::Mmap;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::layout::ImageDimension;

pub use animated::{
    decode_animated_frames_streaming, detect_animated_image_format,
    is_animated_image_candidate_entry, probe_animated_image_from_prefix, AnimatedImageFormat,
};
pub use zip::read_entry_limited;

thread_local! {
    /// スレッドローカルで再利用する高速リサイザー（毎回の初期化アロケーションを排除）
    static THUMB_RESIZER: RefCell<Resizer> = RefCell::new(Resizer::new());
}

/// サムネイル JPEG エンコード品質（画質と容量・速度の最適バランス）
const THUMBNAIL_JPEG_QUALITY: u8 = 85;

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

/// ページ寸法およびアニメーション画像判定結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageProbeResult {
    /// 0始まりのページインデックス
    pub page_index: usize,
    /// ヘッダから取得した画像寸法（取得成功時）
    pub dimension: Option<ImageDimension>,
    /// 複数フレームのアニメーション GIF / WebP かどうか
    pub is_animated: bool,
}

/// サポート対象の電子書籍・アーカイブファイル形式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SupportedFormat {
    /// 標準ZIPアーカイブ (.zip)
    Zip,
    /// Comic Book ZIP (.cbz)
    Cbz,
    /// 7-Zip アーカイブ (.7z)
    SevenZ,
    /// Comic Book 7z (.cb7)
    Cb7,
    /// EPUB電子書籍 (.epub)
    Epub,
    /// PDFドキュメント (.pdf)
    Pdf,
    /// 単体MP4動画 (.mp4)
    Mp4,
    /// 単体M4V動画 (.m4v)
    M4v,
    /// 単体WebM動画 (.webm)
    Webm,
}

impl SupportedFormat {
    /// サポート対象の拡張子一覧（小文字・ドットなし）
    pub const EXTENSIONS: &'static [&'static str] =
        &["zip", "cbz", "7z", "cb7", "epub", "pdf", "mp4", "m4v", "webm"];

    /// 単体動画フォーマット（.mp4, .m4v, .webm）かどうかを判定
    pub fn is_single_video(self) -> bool {
        matches!(self, Self::Mp4 | Self::M4v | Self::Webm)
    }

    /// 拡張子文字列（ドットあり/なし両対応、大文字小文字無視）からフォーマットを判定
    pub fn from_extension(ext: &str) -> Option<Self> {
        let clean = ext.trim().trim_start_matches('.');
        if clean.eq_ignore_ascii_case("zip") {
            Some(Self::Zip)
        } else if clean.eq_ignore_ascii_case("cbz") {
            Some(Self::Cbz)
        } else if clean.eq_ignore_ascii_case("7z") {
            Some(Self::SevenZ)
        } else if clean.eq_ignore_ascii_case("cb7") {
            Some(Self::Cb7)
        } else if clean.eq_ignore_ascii_case("epub") {
            Some(Self::Epub)
        } else if clean.eq_ignore_ascii_case("pdf") {
            Some(Self::Pdf)
        } else if clean.eq_ignore_ascii_case("mp4") {
            Some(Self::Mp4)
        } else if clean.eq_ignore_ascii_case("m4v") {
            Some(Self::M4v)
        } else if clean.eq_ignore_ascii_case("webm") {
            Some(Self::Webm)
        } else {
            None
        }
    }

    /// ファイルパスからサポート対象フォーマットを判定
    pub fn from_path(path: impl AsRef<Path>) -> Option<Self> {
        path.as_ref()
            .extension()
            .and_then(|e| e.to_str())
            .and_then(Self::from_extension)
    }

    /// 指定された拡張子がサポート対象かどうかを判定
    pub fn is_supported_extension(ext: &str) -> bool {
        Self::from_extension(ext).is_some()
    }

    /// 指定されたファイルパスがサポート対象の拡張子を持つか判定
    pub fn is_supported_path(path: impl AsRef<Path>) -> bool {
        Self::from_path(path).is_some()
    }
}

/// 書籍アーカイブのメディア種別
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum MediaType {
    /// 通常の静止画漫画
    Image = 0,
    /// 動画（WebM, MP4, M4V等）
    Video = 1,
    /// pixivうごイラ
    Ugoira = 2,
}

impl MediaType {
    /// 後方互換用エイリアス
    #[allow(non_upper_case_globals)]
    pub const WebM: Self = Self::Video;

    /// 整数値（`u8`）から [`MediaType`] を復元する（未知の値は [`MediaType::Image`] にフォールバック）
    pub fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::Video,
            2 => Self::Ugoira,
            _ => Self::Image,
        }
    }

    /// [`MediaType`] をキャッシュ保存用の `u8` 値へ変換する
    pub fn to_u8(self) -> u8 {
        self as u8
    }
}

/// 高速サムネイル生成および目録検査結果
#[derive(Debug, Clone)]
pub struct FastInspectResult {
    /// 生成されたJPEGサムネイル（静止画が抽出できた場合）
    pub thumbnail_bytes: Option<Vec<u8>>,
    /// 静止画の総ページ数
    pub page_count: u32,
    /// メディア種別
    pub media_type: MediaType,
    /// リサイズ直後の RGB8 から直接算出した 64-bit dHash
    pub cover_dhash: Option<u64>,
}

/// pixivうごイラの単一フレーム定義
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UgoiraFrame {
    /// フレーム画像ファイル名（例: "000000.jpg"）
    pub file: String,
    /// 表示遅延時間（ミリ秒）
    pub delay: u64,
    /// アーカイブ全体における0始まりのページインデックス
    pub page_index: usize,
}

/// pixivうごイラのメタデータ
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UgoiraMetadata {
    /// 全フレーム定義（再生順）
    pub frames: Vec<UgoiraFrame>,
}

/// ZIPアーカイブ内の1つの画像エントリ情報
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveImageEntry {
    /// ZIP内でのパス／ファイル名
    pub name: String,
    /// ZipArchive 内の元のエントリインデックス
    pub zip_index: usize,
    /// 解凍前の非圧縮サイズ
    pub uncompressed_size: u64,
}

/// 画像バイト列のヘッダから幅・高さを高速取得する（ピクセル全体はデコードしない）
pub fn get_image_dimension_from_bytes(bytes: &[u8]) -> Option<ImageDimension> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let (width, height) = reader.into_dimensions().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(ImageDimension { width, height })
}

/// HTTP Range 要求の指定（`bytes=start-end` / `bytes=start-` / `bytes=-suffix`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRangeSpec {
    /// 先頭オフセット指定（終了省略時は末尾まで）
    FromTo {
        /// 開始バイト位置（0始まり）
        start: u64,
        /// 終了バイト位置（両端含む・省略時は末尾まで）
        end: Option<u64>,
    },
    /// 末尾からのバイト数指定（`bytes=-suffix`）
    Suffix(u64),
}

/// バイト範囲指定を `[start, end]`（両端含む）へ解決する（範囲外なら `None`）
pub fn resolve_byte_range(spec: ByteRangeSpec, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    match spec {
        ByteRangeSpec::Suffix(suffix) => {
            if suffix == 0 {
                return None;
            }
            let start = total_len.saturating_sub(suffix);
            Some((start, total_len - 1))
        }
        ByteRangeSpec::FromTo { start, end } => {
            if start >= total_len {
                return None;
            }
            let resolved_end = match end {
                Some(e) => e.min(total_len - 1),
                None => total_len - 1,
            };
            if start > resolved_end {
                None
            } else {
                Some((start, resolved_end))
            }
        }
    }
}

/// 範囲読み出し結果（200 全量・206 部分・416 範囲外を統一表現）
#[derive(Debug, Clone)]
pub struct MediaRangeResult {
    /// 読み出したバイト列（範囲外時は空）
    pub data: Vec<u8>,
    /// リソース全体のバイト長
    pub total_len: u64,
    /// 206 Partial Content 時の実範囲 `(start, end)`（両端含む）。200 OK 時は `None`
    pub range: Option<(u64, u64)>,
    /// 要求範囲が不正・範囲外（416 Range Not Satisfiable）かどうか
    pub unsatisfiable: bool,
}

impl MediaRangeResult {
    /// 全量レスポンス（200 OK）を構築
    pub fn full(data: Vec<u8>) -> Self {
        let total_len = data.len() as u64;
        Self {
            data,
            total_len,
            range: None,
            unsatisfiable: false,
        }
    }

    /// 部分レスポンス（206 Partial Content）を構築
    pub fn partial(data: Vec<u8>, total_len: u64, start: u64, end: u64) -> Self {
        Self {
            data,
            total_len,
            range: Some((start, end)),
            unsatisfiable: false,
        }
    }

    /// 範囲外レスポンス（416 Range Not Satisfiable）を構築
    pub fn unsatisfiable(total_len: u64) -> Self {
        Self {
            data: Vec::new(),
            total_len,
            range: None,
            unsatisfiable: true,
        }
    }

    /// 全量バイト列から任意の Range 指定を適用して構築
    pub fn from_full_bytes(bytes: Vec<u8>, range: Option<ByteRangeSpec>) -> Self {
        let total_len = bytes.len() as u64;
        match range {
            Some(spec) => match resolve_byte_range(spec, total_len) {
                Some((start, end)) => Self::partial(
                    bytes[start as usize..=end as usize].to_vec(),
                    total_len,
                    start,
                    end,
                ),
                None => Self::unsatisfiable(total_len),
            },
            None => Self::full(bytes),
        }
    }
}

/// 動画プレビュー（`video-preview`）の範囲読み出し結果
#[derive(Debug, Clone)]
pub struct VideoPreviewRangeResult {
    /// 範囲読み出しデータ
    pub range_result: MediaRangeResult,
    /// 先頭マジックバイトが WebM (EBML) かどうか
    pub is_webm: bool,
}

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

/// 画像デコード時のメモリ爆弾を防ぐための `image::Limits` を構築する
pub(crate) fn build_image_decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(512 * 1024 * 1024);
    limits
}

/// アーカイブフォーマット別の内部バックエンド
type LopdfFallback = Option<(Box<lopdf::Document>, Vec<pdf::PdfPageImageInfo>)>;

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

/// `decode_page_timed` が返す処理時間の内訳と画像形式ラベル。
#[derive(Debug, Clone, Copy, Default)]
pub struct PageDecodeTiming {
    /// アーカイブから画像バイト列を取り出すのにかかった時間（ミリ秒）
    pub extract_ms: f64,
    /// 画像バイト列のデコードにかかった時間（ミリ秒）
    pub decode_ms: f64,
    /// 推定された画像形式ラベル（`"jpg"` / `"png"` / `"webp_vp8"` / `"webp_vp8l"` / `"pdf"` 等）
    pub img_fmt: &'static str,
    /// WebP デコードに使用されたバックエンド（`"wpd"` / `"fallback"`、非 WebP 時は `None`）
    pub webp_decoder: Option<&'static str>,
}

fn detect_webp_subformat_label(bytes: &[u8]) -> &'static str {
    // RIFF(4) + size(4) + WEBP(4) 以降にチャンクが続く
    let mut offset = 12usize;
    let mut steps = 0usize;
    while offset + 8 <= bytes.len() && steps < 16 {
        let fourcc = &bytes[offset..offset + 4];
        let payload_len = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        match fourcc {
            b"VP8 " => return "webp_vp8",
            b"VP8L" => return "webp_vp8l",
            b"ANMF" => return "webp_anim",
            _ => {
                // RIFF チャンクは奇数バイト長の末尾に 1 バイトのパディングを持つ
                let padded = payload_len.saturating_add(payload_len & 1);
                match offset.checked_add(8).and_then(|o| o.checked_add(padded)) {
                    Some(next) if next > offset => offset = next,
                    _ => break,
                }
            }
        }
        steps += 1;
    }
    "webp"
}

fn detect_image_format_label(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "png"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        detect_webp_subformat_label(bytes)
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else if bytes.starts_with(b"BM") {
        "bmp"
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        match &bytes[8..12] {
            b"avif" | b"avis" => "avif",
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => "heif",
            _ => "other",
        }
    } else {
        "other"
    }
}

fn decode_bytes_with_timing(
    bytes: &[u8],
    timing: Option<&mut PageDecodeTiming>,
    extract_start: Option<std::time::Instant>,
) -> CoreResult<(DynamicImage, bool)> {
    let is_animated = animated::detect_animated_image_format(bytes).is_some();
    let (extract_ms, img_fmt, dec_start) = match timing {
        Some(_) => {
            let now = std::time::Instant::now();
            let ex = extract_start
                .map(|t0| now.duration_since(t0).as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            (ex, detect_image_format_label(bytes), Some(now))
        }
        None => (0.0, "", None),
    };
    let mut webp_decoder = None;
    let img = MangaArchive::decode_image_bytes_checked_with_webp_decoder(
        bytes,
        timing.as_ref().map(|_| &mut webp_decoder),
    )?;
    if let (Some(t), Some(t_dec)) = (timing, dec_start) {
        t.extract_ms = extract_ms;
        t.decode_ms = t_dec.elapsed().as_secs_f64() * 1000.0;
        t.img_fmt = img_fmt;
        t.webp_decoder = webp_decoder;
    }
    Ok((img, is_animated))
}

impl MangaArchive {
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
                Ok((doc, pages, _entries)) => Some((Box::new(doc), pages)),
                Err(e) if Self::is_pdf_security_error(&e) => {
                    *guard = Some(None);
                    return Err(e);
                }
                Err(_) => None,
            };
            *guard = Some(loaded);
        }
        let Some((doc, pages)) = guard.as_ref().and_then(|o| o.as_ref()) else {
            return Err(CoreError::NoValidImages(path.to_path_buf()));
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
                    return Ok(match range {
                        Some(spec) => match resolve_byte_range(spec, cached.loc.uncompressed_size) {
                            Some((start, end)) => MediaRangeResult::partial(
                                full_slice[start as usize..=end as usize].to_vec(),
                                cached.loc.uncompressed_size,
                                start,
                                end,
                            ),
                            None => MediaRangeResult::unsatisfiable(cached.loc.uncompressed_size),
                        },
                        None => MediaRangeResult::full(full_slice.to_vec()),
                    });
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
                let total_size = arc_bytes.len() as u64;
                Ok(match range {
                    Some(spec) => match resolve_byte_range(spec, total_size) {
                        Some((start, end)) => MediaRangeResult::partial(
                            arc_bytes[start as usize..=end as usize].to_vec(),
                            total_size,
                            start,
                            end,
                        ),
                        None => MediaRangeResult::unsatisfiable(total_size),
                    },
                    None => MediaRangeResult::full(arc_bytes.as_ref().clone()),
                })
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

    /// 画像寸法と総ピクセル数が安全上限以内か検証する
    pub fn validate_image_dimensions(width: u32, height: u32) -> CoreResult<()> {
        if width == 0 || height == 0 {
            return Err(CoreError::ImageDimensionTooLarge {
                actual_width: width,
                actual_height: height,
                max_dimension: MAX_IMAGE_DIMENSION,
            });
        }
        if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
            return Err(CoreError::ImageDimensionTooLarge {
                actual_width: width,
                actual_height: height,
                max_dimension: MAX_IMAGE_DIMENSION,
            });
        }
        let pixels = (width as u64).saturating_mul(height as u64);
        if pixels > MAX_IMAGE_PIXELS {
            return Err(CoreError::ImagePixelsTooLarge { width, height });
        }
        Ok(())
    }

    fn decode_webp_with_wpd(bytes: &[u8]) -> CoreResult<Option<DynamicImage>> {
        let mut decoder = wpd::api::Decoder::new();
        let frame_size_limit = u32::try_from(MAX_IMAGE_PIXELS).unwrap_or(u32::MAX);
        if decoder
            .set_options(wpd::api::Options {
                // リーダー側で複数ワーカースレッドが並列デコードするため、
                // 1ページデコード内の過剰なスレッド生成・オーバーサブスクライブを防ぐ
                n_threads: 1,
                frame_size_limit,
                ..wpd::api::Options::default()
            })
            .is_err()
        {
            return Ok(None);
        }
        match decoder.open_borrowed(bytes) {
            Ok(()) => {}
            Err(wpd::api::Error::TooLarge) => {
                // wpd は VP8X の 16384px 超過時に寸法を返さず Error::TooLarge を返すため、
                // 既存の ImageDimensionTooLarge エラー型と実寸法を保持する
                if bytes.len() >= 30
                    && &bytes[12..16] == b"VP8X"
                    && u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) == 10
                {
                    let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
                    let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
                    Self::validate_image_dimensions(w, h)?;
                }
                return Err(CoreError::Image(image::ImageError::Limits(
                    image::error::LimitError::from_kind(
                        image::error::LimitErrorKind::DimensionError,
                    ),
                )));
            }
            Err(wpd::api::Error::NoMemory) => {
                return Err(CoreError::ArchiveMemoryLimitExceeded(
                    "wpd failed to allocate memory while opening WebP header".to_string(),
                ));
            }
            Err(_) => return Ok(None),
        }

        let Ok(info) = decoder.info() else {
            return Ok(None);
        };
        if info.width <= 0 || info.height <= 0 {
            return Err(CoreError::ImageDimensionTooLarge {
                actual_width: info.width.max(0) as u32,
                actual_height: info.height.max(0) as u32,
                max_dimension: MAX_IMAGE_DIMENSION,
            });
        }
        let width = info.width as u32;
        let height = info.height as u32;
        Self::validate_image_dimensions(width, height)?;

        // 不透明な非可逆 WebP 静止画（VP8）のみ RGB（3ch）で出力し、後段 Mitchell リサイズ時の
        // alpha_buffer 確保・4ch 処理を省く。
        // - VP8L（ロスレス）は wpd の next_frame_into が RGBA/BGRA 専用であり、next_frame(Rgb) では
        //   内部 ARGB（4 B/px）+ output（3 B/px）+ rgb（3 B/px）= 10 B/px とコピー負荷が悪化するため、
        //   4 B/px 直接デコード経路（next_frame_into）を維持する。
        // - 透過またはアニメーション WebP は安全側で RGBA（4ch）を維持する。
        let use_rgb =
            !info.is_animation && !info.has_alpha && info.coding == wpd::api::Coding::Lossy;
        if use_rgb {
            if decoder.set_format(wpd::api::Format::Rgb).is_err() {
                return Ok(None);
            }
            let row_bytes = (width as usize)
                .checked_mul(3)
                .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;
            let total_bytes = row_bytes
                .checked_mul(height as usize)
                .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;

            let rgb = {
                let pic = match decoder.next_frame() {
                    Ok(Some(pic)) => pic,
                    Ok(None) => return Ok(None),
                    Err(wpd::api::Error::TooLarge) => {
                        Self::validate_image_dimensions(width, height)?;
                        return Err(CoreError::ImagePixelsTooLarge { width, height });
                    }
                    Err(wpd::api::Error::NoMemory) => {
                        return Err(CoreError::ArchiveMemoryLimitExceeded(format!(
                            "wpd failed to allocate memory while decoding WebP ({width}x{height})"
                        )));
                    }
                    Err(_) => return Ok(None),
                };
                if pic.width() != width as i32
                    || pic.height() != height as i32
                    || pic.format() != wpd::api::Format::Rgb
                    || pic.planes() != 1
                    || pic.rows(0) != info.height
                    || pic.has_alpha()
                {
                    return Ok(None);
                }

                let mut rgb = Vec::new();
                rgb.try_reserve_exact(total_bytes).map_err(|e| {
                    CoreError::ArchiveMemoryLimitExceeded(format!(
                        "WebP デコードバッファの確保に失敗しました ({width}x{height}): {e}"
                    ))
                })?;
                for y in 0..info.height {
                    let row = pic.row(0, y);
                    let Some(src) = row.get(..row_bytes) else {
                        return Ok(None);
                    };
                    rgb.extend_from_slice(src);
                }
                rgb
            };
            drop(decoder);

            return Ok(image::RgbImage::from_raw(width, height, rgb).map(DynamicImage::ImageRgb8));
        }

        if decoder.set_format(wpd::api::Format::Rgba).is_err() {
            return Ok(None);
        }
        let row_bytes = (width as usize)
            .checked_mul(4)
            .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;
        let total_bytes = row_bytes
            .checked_mul(height as usize)
            .ok_or(CoreError::ImagePixelsTooLarge { width, height })?;

        let mut rgba = Vec::new();
        rgba.try_reserve_exact(total_bytes).map_err(|e| {
            CoreError::ArchiveMemoryLimitExceeded(format!(
                "WebP デコードバッファの確保に失敗しました ({width}x{height}): {e}"
            ))
        })?;
        rgba.resize(total_bytes, 0);

        let (pic_w, pic_h) = match decoder.next_frame_into(&mut rgba, row_bytes) {
            Ok(Some(pic)) => (pic.width(), pic.height()),
            Ok(None) => return Ok(None),
            Err(wpd::api::Error::TooLarge) => {
                Self::validate_image_dimensions(width, height)?;
                return Err(CoreError::ImagePixelsTooLarge { width, height });
            }
            Err(wpd::api::Error::NoMemory) => {
                return Err(CoreError::ArchiveMemoryLimitExceeded(format!(
                    "wpd failed to allocate memory while decoding WebP ({width}x{height})"
                )));
            }
            Err(_) => return Ok(None),
        };
        drop(decoder);

        if pic_w != width as i32 || pic_h != height as i32 {
            return Ok(None);
        }

        Ok(image::RgbaImage::from_raw(width, height, rgba).map(DynamicImage::ImageRgba8))
    }

    pub(crate) fn decode_image_bytes_checked(bytes: &[u8]) -> CoreResult<DynamicImage> {
        Self::decode_image_bytes_checked_with_webp_decoder(bytes, None)
    }

    fn decode_image_bytes_checked_with_webp_decoder(
        bytes: &[u8],
        webp_decoder: Option<&mut Option<&'static str>>,
    ) -> CoreResult<DynamicImage> {
        // WebP は高速な wpd でデコードを試みる（非対応/軽微な構文逸脱のみ image クレートへフォールバック）
        if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            if let Some(img) = Self::decode_webp_with_wpd(bytes)? {
                if let Some(slot) = webp_decoder {
                    *slot = Some("wpd");
                }
                return Ok(img);
            }
            if let Some(slot) = webp_decoder {
                *slot = Some("fallback");
            }
        }

        // JPEG は高速な zune-jpeg で 1 パスヘッダ検証＋デコードを試みる
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            let options = zune_jpeg::zune_core::options::DecoderOptions::default()
                .set_max_width(MAX_IMAGE_DIMENSION as usize)
                .set_max_height(MAX_IMAGE_DIMENSION as usize);
            let mut decoder =
                zune_jpeg::JpegDecoder::new_with_options(Cursor::new(bytes), options);
            if decoder.decode_headers().is_ok() {
                if let Some((w, h)) = decoder.dimensions() {
                    Self::validate_image_dimensions(w as u32, h as u32)?;
                    if let Ok(pixels) = decoder.decode() {
                        let expected_pixels = w.saturating_mul(h);
                        let cs = decoder.output_colorspace();
                        match cs {
                            Some(zune_jpeg::zune_core::colorspace::ColorSpace::RGB)
                                if pixels.len() == expected_pixels.saturating_mul(3) =>
                            {
                                if let Some(buf) =
                                    image::RgbImage::from_raw(w as u32, h as u32, pixels)
                                {
                                    return Ok(DynamicImage::ImageRgb8(buf));
                                }
                            }
                            Some(zune_jpeg::zune_core::colorspace::ColorSpace::Luma)
                                if pixels.len() == expected_pixels =>
                            {
                                if let Some(buf) =
                                    image::GrayImage::from_raw(w as u32, h as u32, pixels)
                                {
                                    return Ok(DynamicImage::ImageLuma8(buf));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        reader.limits(build_image_decode_limits());
        let decoder = reader.into_decoder()?;
        let (w, h) = decoder.dimensions();
        Self::validate_image_dimensions(w, h)?;
        let img = DynamicImage::from_decoder(decoder)?;
        let (width, height) = img.dimensions();
        Self::validate_image_dimensions(width, height)?;

        Ok(img)
    }

    /// 指定されたページをデコードして DynamicImage を生成する（セキュリティ検証付き）
    /// Stored / Deflated ZIP エントリはキャッシュ済みの配置情報でロックフリー展開・デコードし、
    /// 7z は `Arc<Vec<u8>>` からコピーゼロで、PDF は PNG 往復なしで直接デコードする。
    pub fn decode_page(&self, page_index: usize) -> CoreResult<DynamicImage> {
        let (img, _) = self.decode_page_inner(page_index, None)?;
        Ok(img)
    }

    /// 指定されたページをデコードし、複数フレームのアニメーション画像かどうかも併せて返す。
    pub fn decode_page_with_animation_flag(
        &self,
        page_index: usize,
    ) -> CoreResult<(DynamicImage, bool)> {
        self.decode_page_inner(page_index, None)
    }

    /// `decode_page` と同じ処理を行い、展開時間・画像デコード時間・画像形式ラベルを併せて返す。
    pub fn decode_page_timed(
        &self,
        page_index: usize,
    ) -> CoreResult<(DynamicImage, PageDecodeTiming)> {
        let mut timing = PageDecodeTiming::default();
        let (img, _) = self.decode_page_inner(page_index, Some(&mut timing))?;
        Ok((img, timing))
    }

    /// `decode_page_timed` に加え、複数フレームのアニメーション画像かどうかも併せて返す。
    pub fn decode_page_timed_with_animation_flag(
        &self,
        page_index: usize,
    ) -> CoreResult<(DynamicImage, PageDecodeTiming, bool)> {
        let mut timing = PageDecodeTiming::default();
        let (img, is_animated) = self.decode_page_inner(page_index, Some(&mut timing))?;
        Ok((img, timing, is_animated))
    }

    fn decode_page_inner(
        &self,
        page_index: usize,
        mut timing: Option<&mut PageDecodeTiming>,
    ) -> CoreResult<(DynamicImage, bool)> {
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

    /// 生画像バイト列から JPEG サムネイルと 64-bit dHash を一括生成する（JPEG 再デコード回避）
    pub fn encode_raw_bytes_to_jpeg_with_dhash(
        raw_bytes: Vec<u8>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<(Vec<u8>, Option<u64>)> {
        let reader = image::ImageReader::new(Cursor::new(&raw_bytes)).with_guessed_format()?;
        let format = reader.format();

        let (width, height) = reader.into_dimensions()?;
        Self::validate_image_dimensions(width, height)?;
        if format == Some(ImageFormat::Jpeg) && height <= max_height {
            if let Ok((rgb, _, _)) = Self::decode_to_rgb8(&raw_bytes, format) {
                let dhash = Self::compute_dhash_from_rgb8(&rgb, width, height);
                return Ok((raw_bytes, dhash));
            }
        }

        let (rgb_bytes, src_w, src_h) = Self::decode_to_rgb8(&raw_bytes, format)?;
        Self::resize_rgb8_to_jpeg_and_dhash(&rgb_bytes, src_w, src_h, max_width, max_height)
    }

    /// 生画像バイト列から JPEG サムネイルを生成する共通ヘルパー
    pub fn encode_raw_bytes_to_jpeg(
        raw_bytes: Vec<u8>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<Vec<u8>> {
        let (jpeg, _) = Self::encode_raw_bytes_to_jpeg_with_dhash(raw_bytes, max_width, max_height)?;
        Ok(jpeg)
    }

    /// 任意の画像バイト列を3チャンネル RGB8 バッファへ高速デコードする
    fn decode_to_rgb8(
        raw_bytes: &[u8],
        format: Option<ImageFormat>,
    ) -> CoreResult<(Vec<u8>, u32, u32)> {
        if format == Some(ImageFormat::Jpeg) || raw_bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            let options = zune_jpeg::zune_core::options::DecoderOptions::default()
                .set_max_width(MAX_IMAGE_DIMENSION as usize)
                .set_max_height(MAX_IMAGE_DIMENSION as usize);
            let mut decoder =
                zune_jpeg::JpegDecoder::new_with_options(Cursor::new(raw_bytes), options);
            if decoder.decode_headers().is_ok() {
                if let Some((w, h)) = decoder.dimensions() {
                    Self::validate_image_dimensions(w as u32, h as u32)?;
                    if let Ok(pixels) = decoder.decode() {
                        let src_w = w as u32;
                        let src_h = h as u32;
                        let expected_rgb_len = w.saturating_mul(h).saturating_mul(3);
                        if pixels.len() == expected_rgb_len {
                            return Ok((pixels, src_w, src_h));
                        } else if pixels.len() == w.saturating_mul(h) {
                            let mut rgb = Vec::with_capacity(expected_rgb_len);
                            for g in pixels {
                                rgb.extend_from_slice(&[g, g, g]);
                            }
                            return Ok((rgb, src_w, src_h));
                        }
                    }
                }
            }
        }

        let dim_reader = image::ImageReader::new(Cursor::new(raw_bytes)).with_guessed_format()?;
        let (w, h) = dim_reader.into_dimensions()?;
        Self::validate_image_dimensions(w, h)?;

        let mut reader = image::ImageReader::new(Cursor::new(raw_bytes)).with_guessed_format()?;
        reader.limits(build_image_decode_limits());
        let img = reader.decode()?;
        let (src_w, src_h) = img.dimensions();
        Self::validate_image_dimensions(src_w, src_h)?;
        let rgb_raw = Self::flatten_image_to_rgb8_on_white(img);
        Ok((rgb_raw, src_w, src_h))
    }

    /// 透過チャンネル付き画像を白背景 (255, 255, 255) へアルファ合成した RGB8 バイト列へ変換する (MV-073)
    fn flatten_image_to_rgb8_on_white(img: image::DynamicImage) -> Vec<u8> {
        if !img.color().has_alpha() {
            return img.into_rgb8().into_raw();
        }
        let rgba = img.into_rgba8();
        let (w, h) = rgba.dimensions();
        let mut rgb = Vec::with_capacity((w as usize).saturating_mul(h as usize).saturating_mul(3));
        for px in rgba.pixels() {
            let [r, g, b, a] = px.0;
            if a == 255 {
                rgb.extend_from_slice(&[r, g, b]);
            } else if a == 0 {
                rgb.extend_from_slice(&[255, 255, 255]);
            } else {
                let alpha = a as u16;
                let inv = 255u16 - alpha;
                rgb.push(((r as u16 * alpha + 255 * inv) / 255) as u8);
                rgb.push(((g as u16 * alpha + 255 * inv) / 255) as u8);
                rgb.push(((b as u16 * alpha + 255 * inv) / 255) as u8);
            }
        }
        rgb
    }

    /// 高速サムネイル生成
    pub fn generate_fast_thumbnail(
        path: impl AsRef<Path>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<Vec<u8>> {
        let raw_bytes = Self::extract_first_image_fast(path)?;
        Self::encode_raw_bytes_to_jpeg(raw_bytes, max_width, max_height)
    }

    /// アーカイブを走査し、ページ数・メディア種別判定・先頭画像サムネイル生成を行う
    pub fn inspect_and_generate_fast_thumbnail(
        path: impl AsRef<Path>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<FastInspectResult> {
        let path = path.as_ref();
        let format = SupportedFormat::from_path(path);
        if path.extension().is_some() && format.is_none() {
            return Err(CoreError::UnsupportedFormat(path.to_path_buf()));
        }
        if format == Some(SupportedFormat::Pdf) {
            let (extracted, page_count) =
                pdf::extract_pdf_first_image_and_count_for_thumbnail(path)?;
            let (thumb, cover_dhash) = match extracted {
                pdf::PdfExtractedImage::EncodedBytes(raw_bytes) => {
                    Self::encode_raw_bytes_to_jpeg_with_dhash(raw_bytes, max_width, max_height)?
                }
                pdf::PdfExtractedImage::Decoded(img) => {
                    let (src_w, src_h) = img.dimensions();
                    Self::validate_image_dimensions(src_w, src_h)?;
                    let rgb = Self::flatten_image_to_rgb8_on_white(img);
                    Self::resize_rgb8_to_jpeg_and_dhash(
                        &rgb,
                        src_w,
                        src_h,
                        max_width,
                        max_height,
                    )?
                }
            };
            return Ok(FastInspectResult {
                thumbnail_bytes: Some(thumb),
                page_count,
                media_type: MediaType::Image,
                cover_dhash,
            });
        }
        if format.is_some_and(SupportedFormat::is_single_video) {
            return single_video::extract_single_video_thumbnail_fast(path, max_width, max_height);
        }
        if matches!(format, Some(SupportedFormat::SevenZ | SupportedFormat::Cb7)) {
            return sevenz::inspect_sevenz_and_generate_fast_thumbnail(path, max_width, max_height);
        }

        zip::inspect_zip_and_generate_fast_thumbnail(path, max_width, max_height)
    }

    /// 単体動画ファイルから高速サムネイル生成
    pub fn extract_single_video_thumbnail_fast(
        path: impl AsRef<Path>,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<FastInspectResult> {
        single_video::extract_single_video_thumbnail_fast(path, max_width, max_height)
    }

    /// 指定ページのサムネイル生成
    pub fn generate_page_thumbnail(
        &self,
        page_index: usize,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<Vec<u8>> {
        let entry = self
            .entries
            .get(page_index)
            .ok_or_else(|| CoreError::NoValidImages(self.path.clone()))?;
        let raw_bytes = self.extract_page_bytes(page_index)?;
        if is_video_entry(&entry.name) {
            crate::video::extract_video_thumbnail_bytes(&raw_bytes, max_width, max_height)
        } else {
            Self::encode_raw_bytes_to_jpeg(raw_bytes, max_width, max_height)
        }
    }

    /// 表紙画像（先頭ページ）から高速にサムネイルを生成する
    pub fn generate_thumbnail(&self, max_width: u32, max_height: u32) -> CoreResult<Vec<u8>> {
        self.generate_page_thumbnail(0, max_width, max_height)
    }

    /// RGB8 バイト列をスレッドローカル Resizer（Bilinear）で高速縮小し、直接 JPEG エンコードと dHash 算出を行う
    pub(crate) fn resize_rgb8_to_jpeg_and_dhash(
        src_rgb: &[u8],
        src_w: u32,
        src_h: u32,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<(Vec<u8>, Option<u64>)> {
        if src_w == 0 || src_h == 0 || max_width == 0 || max_height == 0 {
            return Err(CoreError::NoValidImages(PathBuf::from("Zero dimension image")));
        }
        // 縦サイズ（max_height）を基準にアスペクト比を維持して縮小する（拡大はしない）
        let ratio = (max_height as f64 / src_h as f64).min(1.0);
        let dst_w = ((src_w as f64 * ratio).round() as u32).max(1);
        let dst_h = ((src_h as f64 * ratio).round() as u32).max(1);

        let (resized_buf, owned_buf);
        if dst_w == src_w && dst_h == src_h {
            resized_buf = src_rgb;
        } else {
            let resize_opts =
                ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
            let src_image = ImageRef::new(src_w, src_h, src_rgb, PixelType::U8x3).map_err(|e| {
                CoreError::Image(image::ImageError::Parameter(
                    image::error::ParameterError::from_kind(
                        image::error::ParameterErrorKind::Generic(e.to_string()),
                    ),
                ))
            })?;
            let mut dst_image =
                fast_image_resize::images::Image::new(dst_w, dst_h, PixelType::U8x3);

            THUMB_RESIZER
                .with(|resizer_cell| {
                    resizer_cell
                        .borrow_mut()
                        .resize(&src_image, &mut dst_image, Some(&resize_opts))
                })
                .map_err(|e| {
                    CoreError::Image(image::ImageError::Parameter(
                        image::error::ParameterError::from_kind(
                            image::error::ParameterErrorKind::Generic(e.to_string()),
                        ),
                    ))
                })?;
            owned_buf = dst_image.into_vec();
            resized_buf = &owned_buf;
        }

        let dhash = Self::compute_dhash_from_rgb8(resized_buf, dst_w, dst_h);

        let mut output_bytes = Vec::with_capacity(16 * 1024);
        let mut encoder =
            JpegEncoder::new_with_quality(&mut output_bytes, THUMBNAIL_JPEG_QUALITY);
        encoder.encode(
            resized_buf,
            dst_w,
            dst_h,
            ExtendedColorType::Rgb8,
        )?;

        Ok((output_bytes, dhash))
    }

    /// RGB8 バイト列をスレッドローカル Resizer（Bilinear）で高速縮小し直接 JPEG エンコードする
    pub(crate) fn resize_rgb8_and_encode_jpeg(
        src_rgb: &[u8],
        src_w: u32,
        src_h: u32,
        max_width: u32,
        max_height: u32,
    ) -> CoreResult<Vec<u8>> {
        let (jpeg, _) =
            Self::resize_rgb8_to_jpeg_and_dhash(src_rgb, src_w, src_h, max_width, max_height)?;
        Ok(jpeg)
    }

    /// RGB8 バイト列から表紙ビジュアル類似判定用の 64-bit dHash (9x8 水平輝度勾配ハッシュ) を算出する
    /// 単色・白紙・黒ベタ画像（輝度ダイナミックレンジ 16 未満）は誤検知防止のため None を返す
    pub fn compute_dhash_from_rgb8(
        src_rgb: &[u8],
        src_w: u32,
        src_h: u32,
    ) -> Option<u64> {
        if src_w == 0 || src_h == 0 {
            return None;
        }
        let resize_opts =
            ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
        let src_image = ImageRef::new(src_w, src_h, src_rgb, PixelType::U8x3).ok()?;
        let mut dst_image = fast_image_resize::images::Image::new(9, 8, PixelType::U8x3);

        THUMB_RESIZER
            .with(|resizer_cell| {
                resizer_cell
                    .borrow_mut()
                    .resize(&src_image, &mut dst_image, Some(&resize_opts))
            })
            .ok()?;

        let buf = dst_image.buffer();
        if buf.len() < 9 * 8 * 3 {
            return None;
        }

        let mut luma = [0u8; 72];
        let mut min_l = 255u8;
        let mut max_l = 0u8;

        for i in 0..72 {
            let r = buf[i * 3] as u32;
            let g = buf[i * 3 + 1] as u32;
            let b = buf[i * 3 + 2] as u32;
            let y = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
            luma[i] = y;
            if y < min_l {
                min_l = y;
            }
            if y > max_l {
                max_l = y;
            }
        }

        // 単色無地（白紙や黒ベタ等）は誤マッチを防ぐため除外
        if max_l.saturating_sub(min_l) < 16 {
            return None;
        }

        let mut hash = 0u64;
        for row in 0..8 {
            for col in 0..8 {
                let idx = row * 9 + col;
                if luma[idx] > luma[idx + 1] {
                    hash |= 1u64 << (row * 8 + col);
                }
            }
        }
        // 単色無地以外の画像で dHash が 0 になった場合はセンチネル(0)と衝突しないよう 1 へ正規化 (MV-062)
        Some(if hash == 0 { 1 } else { hash })
    }

    /// 任意の画像バイト列（JPEG/PNG/WebP等）から 64-bit dHash を算出する
    pub fn compute_dhash_from_image_bytes(raw_bytes: &[u8]) -> Option<u64> {
        let reader = image::ImageReader::new(Cursor::new(raw_bytes))
            .with_guessed_format()
            .ok()?;
        let format = reader.format();
        let (rgb_bytes, w, h) = Self::decode_to_rgb8(raw_bytes, format).ok()?;
        Self::compute_dhash_from_rgb8(&rgb_bytes, w, h)
    }

    /// 64-bit dHash をフロントエンド転送用の16桁16進数文字列に変換する
    #[inline]
    pub fn format_dhash_hex(hash: u64) -> String {
        format!("{:016x}", hash)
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

/// macOS 特有のシステムファイルかどうかを判定
#[inline]
pub(crate) fn is_macos_system_entry(path: &str) -> bool {
    path.starts_with("__MACOSX/")
        || path.starts_with("__MACOSX\\")
        || path.contains("/__MACOSX/")
        || path.contains("\\__MACOSX\\")
        || path.contains("/._")
        || path.contains("\\._")
        || path.starts_with("._")
}

/// サムネイル生成用の静止画エントリ判定（動画を除外）
pub(crate) fn is_valid_static_image_entry(path: &str) -> bool {
    if is_macos_system_entry(path) {
        return false;
    }
    let path_lower = path.to_ascii_lowercase();
    path_lower.ends_with(".jpg")
        || path_lower.ends_with(".jpeg")
        || path_lower.ends_with(".png")
        || path_lower.ends_with(".webp")
        || path_lower.ends_with(".bmp")
        || path_lower.ends_with(".gif")
}

/// サポート対象の動画エントリかどうかを判定する（WebM, MP4, M4V）
pub fn is_video_entry(path: &str) -> bool {
    if is_macos_system_entry(path) {
        return false;
    }
    let path_lower = path.to_ascii_lowercase();
    path_lower.ends_with(".webm")
        || path_lower.ends_with(".mp4")
        || path_lower.ends_with(".m4v")
}

/// 有効な画像／動画エントリかどうかを判定する
pub fn is_valid_image_entry(path: &str) -> bool {
    is_valid_static_image_entry(path) || is_video_entry(path)
}

/// ZIPエントリパスの正規化
pub(crate) fn normalize_zip_entry_path(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

/// パーセントエンコードされたURLパスをデコード
pub(crate) fn percent_decode_path(input: &str) -> String {
    let raw = input.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(h), Some(l)) = (
                (raw[i + 1] as char).to_digit(16),
                (raw[i + 2] as char).to_digit(16),
            ) {
                bytes.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests;
