//! アーカイブ形式判定・エントリメタデータ・パス正規化ユーティリティ

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::layout::ImageDimension;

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
