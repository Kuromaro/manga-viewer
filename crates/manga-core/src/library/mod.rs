//! 本棚ライブラリ管理（スキャン・キャッシュ・バッチサムネイル生成・書籍操作）

mod book_ops;
mod cache_ops;
mod scan;
mod thumbnail_batch;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::naming::ParsedBookName;

/// 本棚に登録される漫画作品アイテム
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MangaBookItem {
    /// 書籍ZIPの絶対パス
    pub path: PathBuf,
    /// ファイル名（拡張子含む）
    pub file_name: String,
    /// 解析されたメタデータ（タイトルなど）
    pub metadata: ParsedBookName,
    /// ファイルサイズ（バイト）
    pub file_size: u64,
    /// 更新日時（UNIXエポック秒）
    pub modified_time: u64,
    /// 総ページ数（未キャッシュ時は None、キャッシュヒットまたはサムネイル生成時に確定）
    pub page_count: Option<usize>,
    /// メディア種別（0: 通常画像, 1: WebM動画, 2: pixivうごイラ）
    pub media_type: u8,
    /// 生成済みサムネイル（JPEG）のトークンパス（例: "{folder_hash}/{thumb_key}.jpg"）
    pub thumbnail_path: Option<PathBuf>,
    /// 表紙ビジュアル類似判定用の 64-bit dHash（16桁16進数文字列、未生成または単色無地時は None）
    #[serde(default)]
    pub cover_dhash: Option<String>,
}

/// 事前取得済みメタデータ付きのバッチサムネイル生成ターゲット
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchThumbnailTarget {
    /// 書籍ファイルのパス
    pub path: PathBuf,
    /// ファイルサイズ（バイト）
    pub file_size: u64,
    /// 更新日時（UNIX エポック秒）
    pub modified_time: u64,
}

/// バッチサムネイル生成結果の単一アイテム情報
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchThumbnailItem {
    /// サムネイルトークン文字列（例: "{folder_hash}/{thumb_key}.jpg"）
    pub thumbnail_path: String,
    /// ページ数（静止画枚数）
    pub page_count: Option<usize>,
    /// メディア種別（0: 通常画像, 1: WebM動画, 2: pixivうごイラ）
    pub media_type: u8,
    /// 表紙ビジュアル類似判定用の 64-bit dHash（16桁16進数文字列）
    #[serde(default)]
    pub cover_dhash: Option<String>,
}

/// バッチサムネイル生成の中断状態
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchCancelState {
    /// 継続中
    Continue,
    /// 同一フォルダ内でのスクロール・リーダー遷移等による中断（生成済み分はDBコミットして保存する）
    CancelledSameFolder,
    /// 別フォルダへの移動による中断（旧フォルダのDB再オープンを行わず一時バッファを破棄する）
    CancelledFolderChanged,
}

/// 本棚の並び順
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortOrder {
    /// ファイル名の自然順（デフォルト）
    #[default]
    NameNatural,
    /// 更新日時の新しい順（降順）
    ModifiedDesc,
    /// 更新日時の古い順（昇順）
    ModifiedAsc,
}

/// 本棚ライブラリマネージャー
pub struct LibraryManager;

#[cfg(test)]
use std::collections::HashMap;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::path::Path;
#[cfg(test)]
use std::time::UNIX_EPOCH;
#[cfg(test)]
use crate::naming::BookNameParser;
#[cfg(test)]
use thumbnail_batch::{commit_pending_thumbnail_chunk, PendingDbEntry};

#[cfg(test)]
mod tests;
