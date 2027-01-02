//! `manga-core`: 漫画ビューアーのコアロジックライブラリ
//!
//! ZIP / EPUB / PDF / 動画アーカイブの解析、画像抽出、見開きスマートレイアウト判定、
//! ファイル名からのキーワード抽出・自然順ソート、サムネイル管理などを提供します。

#![warn(missing_docs)]

/// `manga-core` クレートのパッケージバージョン
pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 漫画アーカイブ（ZIP / CBZ / EPUB / PDF / WebM）の解析・抽出モジュール
pub mod archive;
/// アプリケーション設定の読み書き・キー/マウスバインド定義モジュール
pub mod config;
/// 重複・類似書籍の 3 段階統合検出モジュール
pub mod duplicate;
/// コアライブラリ共通のエラー型・結果型定義モジュール
pub mod error;
/// 見開きスマートレイアウト判定エンジンモジュール
pub mod layout;
/// 本棚ライブラリ管理・サムネイル生成モジュール
pub mod library;
/// 書籍ファイル名のパース・自然順ソートモジュール
pub mod naming;
/// ネットワークパス（UNC パス / リモートドライブ）判定モジュール
pub mod net_path;
/// 検索クエリ解析・NG キーワードフィルタ・カテゴリ別キーワード抽出モジュール
pub mod search;
/// SQLite / redb 等を用いたメタデータ・サムネイルキャッシュ永続化モジュール
pub mod store;
/// アプリケーションのアップデート確認・検証・ポータブル展開モジュール
pub mod update;
/// 動画・うごイラ等のメタデータ解析および再生補助モジュール
pub mod video;
/// 本棚フォルダのファイルシステム変更監視モジュール
pub mod watcher;

pub use archive::{
    decode_animated_frames_streaming, detect_animated_image_format, get_image_dimension_from_bytes,
    is_animated_image_candidate_entry, probe_animated_image_from_prefix, AnimatedImageFormat,
    ArchiveImageEntry, FastInspectResult, MangaArchive, MediaType, PageDecodeTiming,
    PageProbeResult, SupportedFormat, UgoiraFrame, UgoiraMetadata, MAX_ENTRY_UNCOMPRESSED_SIZE,
    MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS,
};
pub use config::{
    format_hex_color, normalize_folder_path, parse_hex_color, AppConfig, ConfigManager,
    KeyBindings, Language, MouseAction, MouseBindings, ReaderBackground, RecentFolderEntry,
    StoragePaths, ThemeMode, WindowMaterial, WindowState,
};
pub use duplicate::{
    compute_dhash_hamming_distance, detect_duplicate_books, extract_normalized_duplicate_key,
    DuplicateBadgeInfo, DuplicateDetectionResult, DuplicateMatchReason, NormalizedDuplicateKey,
};
pub use error::{CoreError, CoreResult};
pub use layout::{
    classify_front_matter, classify_front_matter_with_video, compute_narrow_right_page_ratio,
    get_scrubber_page_index, resolve_target_spread_from_scrubber, FrontMatterDetectionResult,
    FrontMatterSpec, ImageDimension, LayoutEngine, PageSpread, ViewMode,
};
pub use library::{
    BatchThumbnailItem, BatchThumbnailTarget, LibraryManager, MangaBookItem, SortOrder,
};
pub use naming::{BookNameParser, ParsedBookName, natural_compare, sort_by_natural_order};
pub use net_path::{is_network_path, is_unc_path};
pub use search::{
    collect_rename_bracket_suggestions, extract_categorized_keywords, format_clean_book_base_name,
    format_file_size, matches_search_tokens, parse_search_tokens, sanitize_or_exclude_word,
    validate_file_name, CategorizedKeyword, KeywordCategory, ParsedSearchTokens,
};
pub use update::{
    apply_portable_files_with_rollback, compute_file_sha256, compute_sha256_from_reader,
    extract_portable_zip_safe, extract_portable_zip_safe_from_reader,
    is_path_strictly_within_root, is_protected_portable_rel_path, is_trusted_update_url,
    parse_github_release_json, parse_sha256sums, parse_trusted_https_url,
    sanitize_release_tag_dir, sanitize_zip_rel_path, should_auto_check, should_notify_update,
    ReleaseInfo, UpdateAsset, UpdateChannelKind, UpdateManifest, UpdateVersion,
    AUTO_UPDATE_CHECK_INTERVAL_SECS, GITHUB_LATEST_RELEASE_API_URL, GITHUB_RELEASES_PAGE_URL,
    MAX_CHECKSUMS_BYTES, MAX_UPDATE_ASSET_BYTES,
};
pub use watcher::{ShelfChangeEvent, ShelfWatcher};

const MAX_SAFE_REGEX_CHARS: usize = 256;
const MAX_SAFE_REGEX_BYTES: usize = 1024;
const SAFE_REGEX_SIZE_LIMIT: usize = 256 * 1024;

/// NG キーワード用正規表現パターンをサイズ上限・フラグ付きで安全にコンパイルする
pub(crate) fn compile_safe_regex_with_flags(
    pattern: &str,
    case_insensitive: bool,
    multi_line: bool,
    dot_matches_new_line: bool,
    unicode: bool,
) -> Result<regex::Regex, String> {
    let char_count = pattern.chars().count();
    if char_count == 0 || char_count > MAX_SAFE_REGEX_CHARS || pattern.len() > MAX_SAFE_REGEX_BYTES
    {
        return Err("Regex pattern length must be 1..=256 characters".to_string());
    }
    regex::RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .multi_line(multi_line)
        .dot_matches_new_line(dot_matches_new_line)
        .unicode(unicode)
        .size_limit(SAFE_REGEX_SIZE_LIMIT)
        .dfa_size_limit(SAFE_REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| format!("Invalid or overly complex regex pattern: {}", e))
}

/// NG キーワード用正規表現パターンが線形時間エンジンで安全にコンパイル可能か検証する
pub fn validate_safe_regex_pattern(pattern: &str) -> Result<(), String> {
    compile_safe_regex_with_flags(pattern, false, false, false, true).map(|_| ())
}
