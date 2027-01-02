//! `manga-core` 全体で使用するエラー型および結果型の定義。

use std::path::PathBuf;
use thiserror::Error;

/// `manga-core` 内で発生するエラーの列挙型
#[derive(Debug, Error)]
pub enum CoreError {
    /// 標準 I/O 操作で発生したエラー
    #[error("I/Oエラーが発生しました: {0}")]
    Io(#[from] std::io::Error),

    /// ZIP アーカイブの読み取り・解析エラー
    #[error("ZIPアーカイブの処理に失敗しました: {0}")]
    Zip(#[from] zip::result::ZipError),

    /// 7z アーカイブの読み取り・解析エラー
    #[error("7zアーカイブの処理に失敗しました: {0}")]
    SevenZ(String),

    /// PDF ドキュメントの読み取り・解析エラー
    #[error("PDFドキュメントの処理に失敗しました: {0}")]
    Pdf(#[from] lopdf::Error),

    /// 画像のデコードまたはエンコードエラー
    #[error("画像のデコードに失敗しました: {0}")]
    Image(#[from] image::ImageError),

    /// 設定等の JSON シリアライズ / デシリアライズエラー
    #[error("設定のシリアライズ/デシリアライズに失敗しました: {0}")]
    Json(#[from] serde_json::Error),

    /// 設定等の TOML シリアライズエラー
    #[error("設定のTOMLシリアライズに失敗しました: {0}")]
    TomlSer(#[from] toml::ser::Error),

    /// 設定等の TOML デシリアライズエラー
    #[error("設定のTOMLデシリアライズに失敗しました: {0}")]
    TomlDe(#[from] toml::de::Error),

    /// 展開後サイズが許容上限を超過した（ZIP ボム対策）
    #[error("ZIPエントリサイズが上限({max_size} bytes)を超過しています: {entry_name}")]
    ZipBombDetected {
        /// 上限を超過したエントリ名
        entry_name: String,
        /// 許容されている最大サイズ（バイト）
        max_size: u64,
    },

    /// 画像の幅または高さが許容上限を超過した
    #[error("画像寸法が許容上限({max_dimension}px)を超過しています: {actual_width}x{actual_height}")]
    ImageDimensionTooLarge {
        /// 実際の画像幅（ピクセル）
        actual_width: u32,
        /// 実際の画像高さ（ピクセル）
        actual_height: u32,
        /// 許容される最大辺長（ピクセル）
        max_dimension: u32,
    },

    /// パストラバーサルが検出された
    #[error("指定されたパスは親ディレクトリの外部を指しています: {0}")]
    PathTraversalDetected(PathBuf),

    /// アーカイブ内に有効な画像エントリが存在しない
    #[error("アーカイブ内に有効な画像エントリが見つかりませんでした: {0}")]
    NoValidImages(PathBuf),

    /// 暗号化・保護された PDF のため非対応
    #[error("暗号化または保護されたPDFには対応していません: {0}")]
    EncryptedPdf(PathBuf),

    /// パスワード保護された ZIP アーカイブのため非対応
    #[error("パスワードで保護されたアーカイブには対応していません: {0}")]
    PasswordProtectedZip(PathBuf),

    /// パスワード保護された 7z アーカイブのため非対応
    #[error("パスワードで保護されたアーカイブには対応していません: {0}")]
    PasswordProtectedSevenZ(PathBuf),

    /// サポート対象外のファイル形式
    #[error("サポートされていないファイル形式です: {0}")]
    UnsupportedFormat(PathBuf),

    /// pixiv うごイラ形式ではないアーカイブに対してうごイラ操作を行った
    #[error("うごイラ作品ではありません: {0}")]
    NotUgoira(PathBuf),

    /// 処理がキャンセルされた
    #[error("処理がキャンセルされました")]
    Cancelled,

    /// 画像の総ピクセル数が許容上限を超過した
    #[error("画像の総ピクセル数が許容上限を超過しています: {width}x{height}")]
    ImagePixelsTooLarge {
        /// 実際の画像幅（ピクセル）
        width: u32,
        /// 実際の画像高さ（ピクセル）
        height: u32,
    },

    /// 動画フレームのデコードエラー
    #[error("動画のデコードに失敗しました: {0}")]
    VideoDecode(String),

    /// アーカイブ展開時のメモリ使用量が上限を超過した
    #[error("アーカイブ展開のメモリ使用量が上限を超過しました: {0}")]
    ArchiveMemoryLimitExceeded(String),
}

/// `manga-core` で標準的に使用する [`Result`] 型エイリアス
pub type CoreResult<T> = Result<T, CoreError>;

impl CoreError {
    /// サイズ上限超過エラー（`ZipBombDetected`）を構築する内部ヘルパー
    pub(crate) fn zip_bomb(entry_name: impl Into<String>, max_size: u64) -> Self {
        Self::ZipBombDetected {
            entry_name: entry_name.into(),
            max_size,
        }
    }
}
