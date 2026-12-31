//! アプリケーション設定、キー/マウスバインド、ポータブル対応のパス解決および永続化モジュール。

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::layout::ViewMode;
use crate::library::SortOrder;

/// アプリケーションの表示言語設定
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Language {
    /// OS の表示言語に追従（日本語環境は日本語、それ以外は英語）
    #[default]
    System,
    /// 日本語
    Ja,
    /// 英語
    En,
}

/// 外観テーマ
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    /// OS のシステムテーマに追従
    #[default]
    System,
    /// ダークテーマ
    Dark,
    /// ライトテーマ
    Light,
}

/// ウィンドウ背景マテリアル（Windows 11 22H2 以降で有効）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WindowMaterial {
    /// Mica（壁紙を淡く滲ませる標準マテリアル）
    #[default]
    Mica,
    /// Mica Alt（よりコントラストの強いタブウィンドウ向けマテリアル）
    MicaAlt,
    /// ソリッド（不透明の従来背景）
    Solid,
}

/// 閲覧画面（リーダー）の背景色プリセット
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ReaderBackground {
    /// 純黒（`#000000`）
    #[default]
    Black,
    /// ダークグレー（`#18181B`）
    DarkGray,
    /// グレー（`#404040`）
    Gray,
    /// ホワイト（`#FFFFFF`）
    White,
    /// ユーザー指定のカスタム HEX カラー
    Custom,
}

impl ReaderBackground {
    /// プリセットおよびカスタム HEX 文字列から実際の背景 RGB 値（`0x00RRGGBB`）を返す。
    ///
    /// カスタム HEX が不正な場合は既定の純黒（`0x000000`）にフォールバックする。
    pub fn resolve_rgb(self, custom_hex: &str) -> u32 {
        match self {
            Self::Black => 0x000000,
            Self::DarkGray => 0x18181b,
            Self::Gray => 0x404040,
            Self::White => 0xffffff,
            Self::Custom => parse_hex_color(custom_hex).unwrap_or(0x000000),
        }
    }
}

/// HEX カラー文字列（`#RGB` / `RGB` / `#RRGGBB` / `RRGGBB`）を `0x00RRGGBB` の `u32` へ変換する。
pub fn parse_hex_color(input: &str) -> Option<u32> {
    let trimmed = input.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    match hex.len() {
        3 => {
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            Some((((r << 4) | r) as u32) << 16 | (((g << 4) | g) as u32) << 8 | ((b << 4) | b) as u32)
        }
        6 => {
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u32::from_str_radix(hex, 16).ok()
        }
        _ => None,
    }
}

/// RGB 値（`0x00RRGGBB`）を大文字 `#RRGGBB` 形式へ整形する。
pub fn format_hex_color(rgb: u32) -> String {
    format!("#{:06X}", rgb & 0x00ff_ffff)
}

/// ウィンドウ表示状態
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    /// ウィンドウ左上の X 座標（物理ピクセル）
    pub x: i32,
    /// ウィンドウ左上の Y 座標（物理ピクセル）
    pub y: i32,
    /// ウィンドウの幅（物理ピクセル）
    pub width: u32,
    /// ウィンドウの高さ（物理ピクセル）
    pub height: u32,
    /// 最大化状態かどうか
    pub is_maximized: bool,
}

/// マウス操作アクション
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseAction {
    /// 割り当てなし
    None,
    /// 次のスプレッド（ページ）へ進む
    NextPage,
    /// 前のスプレッド（ページ）へ戻る
    PrevPage,
    /// 見開きを1ページ分だけずらす
    StepNextPage,
    /// 次の書籍へ移動
    NextBook,
    /// 前の書籍へ移動
    PrevBook,
    /// フルスクリーン表示を切り替え
    ToggleFullscreen,
    /// 本棚画面へ戻る
    BackToShelf,
    /// 表示モード（見開き / 単ページ）を循環切り替え
    CycleViewMode,
    /// 現在のページを表紙位置として設定
    SetCoverPage,
    /// 最初のスプレッドへ移動
    FirstSpread,
    /// 最後のスプレッドへ移動
    LastSpread,
}

/// マウス操作設定
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MouseBindings {
    /// ホイール下回転時のアクション
    pub wheel_down: MouseAction,
    /// ホイール上回転時のアクション
    pub wheel_up: MouseAction,
    /// 中クリック時のアクション
    pub middle_click: MouseAction,
    /// 右クリック時のアクション
    pub right_click: MouseAction,
    /// マウスサイドボタン（戻る）時のアクション
    pub side_back: MouseAction,
    /// マウスサイドボタン（進む）時のアクション
    pub side_forward: MouseAction,
}

impl Default for MouseBindings {
    fn default() -> Self {
        Self {
            wheel_down: MouseAction::NextPage,
            wheel_up: MouseAction::PrevPage,
            middle_click: MouseAction::ToggleFullscreen,
            right_click: MouseAction::BackToShelf,
            side_back: MouseAction::PrevBook,
            side_forward: MouseAction::NextBook,
        }
    }
}

/// キーバインド設定（各アクションにつき複数キーを保持、UI上は最大2つまで割り当て）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyBindings {
    /// リーダー：次のページへ進むキー一覧
    pub viewer_next_page: Vec<String>,
    /// リーダー：前のページへ戻るキー一覧
    pub viewer_prev_page: Vec<String>,
    /// リーダー：見開きを1ページずらすキー一覧
    pub viewer_step_next_page: Vec<String>,
    /// リーダー：次の書籍へ移動するキー一覧
    pub viewer_next_book: Vec<String>,
    /// リーダー：前の書籍へ移動するキー一覧
    pub viewer_prev_book: Vec<String>,
    /// リーダー：フルスクリーンを切り替えるキー一覧
    pub viewer_toggle_fullscreen: Vec<String>,
    /// リーダー：本棚画面へ戻るキー一覧
    pub viewer_back_to_shelf: Vec<String>,
    /// リーダー：表示モードを切り替えるキー一覧
    pub viewer_cycle_view_mode: Vec<String>,
    /// リーダー：現在ページを表紙に設定するキー一覧
    pub viewer_set_cover_page: Vec<String>,
    /// リーダー：先頭スプレッドへ移動するキー一覧
    pub viewer_first_spread: Vec<String>,
    /// リーダー：最終スプレッドへ移動するキー一覧
    pub viewer_last_spread: Vec<String>,
    /// 本棚：検索バーにフォーカスするキー一覧
    pub shelf_focus_search: Vec<String>,
    /// 本棚：フォルダを再スキャンするキー一覧
    pub shelf_refresh: Vec<String>,
    /// 本棚：選択中の書籍をリネームするキー一覧
    pub shelf_rename_book: Vec<String>,
    /// 本棚：選択中の書籍を削除するキー一覧
    pub shelf_delete_book: Vec<String>,
    /// 本棚：選択中の書籍を開くキー一覧
    pub shelf_open_book: Vec<String>,
    /// 本棚：選択中の書籍をエクスプローラーで開くキー一覧
    pub shelf_reveal_in_explorer: Vec<String>,
}

impl Default for KeyBindings {
    fn default() -> Self {
        Self {
            viewer_next_page: vec!["Left".to_string(), "Space".to_string()], // 日本の漫画（右開き）では左キー/Spaceで次へ
            viewer_prev_page: vec!["Right".to_string()],
            viewer_step_next_page: vec!["s".to_string()],
            viewer_next_book: vec!["PageDown".to_string(), "Down".to_string()],
            viewer_prev_book: vec!["PageUp".to_string(), "Up".to_string()],
            viewer_toggle_fullscreen: vec!["F11".to_string()],
            viewer_back_to_shelf: vec!["Escape".to_string()],
            viewer_cycle_view_mode: vec!["v".to_string()],
            viewer_set_cover_page: vec!["t".to_string()],
            viewer_first_spread: vec!["Home".to_string()],
            viewer_last_spread: vec!["End".to_string()],
            shelf_focus_search: vec!["/".to_string(), "Ctrl+F".to_string()],
            shelf_refresh: vec!["F5".to_string()],
            shelf_rename_book: vec!["F2".to_string()],
            shelf_delete_book: vec!["Delete".to_string()],
            shelf_open_book: vec!["Enter".to_string(), "Space".to_string()],
            shelf_reveal_in_explorer: vec!["Ctrl+E".to_string()],
        }
    }
}

/// 最近開いたフォルダの履歴エントリ（フォルダごとの表示モード・ソート順設定を含む）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentFolderEntry {
    /// フォルダのパス
    pub path: PathBuf,
    /// このフォルダに対して記憶された表示モード
    #[serde(default)]
    pub view_mode: ViewMode,
    /// このフォルダに対して記憶された本棚の並び順
    #[serde(default)]
    pub sort_order: SortOrder,
}

impl RecentFolderEntry {
    /// 指定されたパスと表示モードから [`RecentFolderEntry`] を生成する（ソート順は既定の自然順）
    pub fn new(path: PathBuf, view_mode: ViewMode) -> Self {
        Self {
            path,
            view_mode,
            sort_order: SortOrder::default(),
        }
    }

    /// ソート順を指定した [`RecentFolderEntry`] を返す
    pub fn with_sort_order(mut self, sort_order: SortOrder) -> Self {
        self.sort_order = sort_order;
        self
    }
}

/// アプリケーション設定構造体
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// 最後に開いたフォルダパス
    pub last_opened_folder: Option<PathBuf>,
    /// ユーザー指定のカスタムキャッシュディレクトリ
    pub custom_cache_dir: Option<PathBuf>,
    /// 外観テーマ
    pub theme: ThemeMode,
    /// 表示言語
    pub language: Language,
    /// ウィンドウ背景マテリアル
    pub window_material: WindowMaterial,
    /// 閲覧画面（リーダー）の背景色プリセット
    pub reader_background: ReaderBackground,
    /// 閲覧画面（リーダー）のカスタム背景色（HEX 形式 `#RRGGBB`）
    pub reader_background_custom: String,
    /// 2ページ目が本文の場合に左側単独で開始するか（袖・見返し自動判別 / 見開き左右ズレ自動防止）
    pub auto_left_second_page: bool,
    /// 低解像度静止画の拡大表示時に GPU FSR 1.0 EASU 補間を有効にするか（既定: `true`）
    #[serde(default = "default_true")]
    pub enable_fsr_upscale: bool,
    /// 自動キーワード抽出から除外するNGワード
    pub ng_keywords: Vec<String>,
    /// 本棚の検索履歴（最大20件）
    pub search_history: Vec<String>,
    /// お気に入り検索キーワード一覧
    pub search_bookmarks: Vec<String>,
    /// キーバインド設定
    pub key_bindings: KeyBindings,
    /// マウス操作設定
    pub mouse_bindings: MouseBindings,
    /// ウィンドウ状態
    pub window_state: Option<WindowState>,
    /// 最近開いたフォルダ履歴（フォルダごとの設定を保持するため件数上限なし）
    pub recent_folders: Vec<RecentFolderEntry>,
    /// 起動時に最新バージョンを自動確認するか（既定: `true`）
    #[serde(default = "default_true")]
    pub check_updates_on_startup: bool,
    /// ユーザーが「スキップ」を選択したバージョン（例: `"2.19.0"`）
    pub skipped_update_version: Option<String>,
    /// 最終アップデート確認日時（UNIX エポック秒）
    pub last_update_check_epoch: Option<u64>,
    /// 前回の GitHub Releases API 応答 ETag
    pub last_update_etag: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Windowsパス表記ゆれ（`\` と `/`）・末尾スラッシュ・大文字小文字を正規化したキー文字列を返す
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use manga_core::normalize_folder_path;
///
/// assert_eq!(normalize_folder_path(Path::new(r"C:\Manga\Shelf\")), "c:/manga/shelf");
/// ```
pub fn normalize_folder_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/").to_lowercase();
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() && s.starts_with('/') {
        "/".to_string()
    } else if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
        && s.len() > 2
    {
        format!("{trimmed}/")
    } else {
        trimmed.to_string()
    }
}

impl AppConfig {
    /// 指定されたフォルダの表示モードを取得（履歴にあればその設定、なければ None）
    pub fn find_folder_view_mode(&self, folder_path: &Path) -> Option<ViewMode> {
        let target_norm = normalize_folder_path(folder_path);
        for entry in &self.recent_folders {
            if normalize_folder_path(&entry.path) == target_norm {
                return Some(entry.view_mode);
            }
        }
        None
    }

    /// 指定されたフォルダの表示モードを取得（履歴にあればその設定、なければ既定の見開き表示）
    pub fn get_folder_view_mode(&self, folder_path: &Path) -> ViewMode {
        self.find_folder_view_mode(folder_path).unwrap_or_default()
    }

    /// 指定されたフォルダの表示モードを更新（履歴にあれば更新、なければ先頭に追加）
    pub fn set_folder_view_mode(&mut self, folder_path: PathBuf, mode: ViewMode) {
        let target_norm = normalize_folder_path(&folder_path);
        if let Some(pos) = self.recent_folders.iter().position(|e| normalize_folder_path(&e.path) == target_norm) {
            self.recent_folders[pos].view_mode = mode;
        } else {
            self.recent_folders.insert(0, RecentFolderEntry::new(folder_path, mode));
        }
    }

    /// 指定されたフォルダのソート順を取得（履歴にあればその設定、なければ None）
    pub fn find_folder_sort_order(&self, folder_path: &Path) -> Option<SortOrder> {
        let target_norm = normalize_folder_path(folder_path);
        for entry in &self.recent_folders {
            if normalize_folder_path(&entry.path) == target_norm {
                return Some(entry.sort_order);
            }
        }
        None
    }

    /// 指定されたフォルダのソート順を取得（履歴にあればその設定、なければ既定の自然順）
    pub fn get_folder_sort_order(&self, folder_path: &Path) -> SortOrder {
        self.find_folder_sort_order(folder_path).unwrap_or_default()
    }

    /// 指定されたフォルダのソート順を更新（履歴にあれば更新、なければ先頭に追加）
    pub fn set_folder_sort_order(&mut self, folder_path: PathBuf, order: SortOrder) {
        let target_norm = normalize_folder_path(&folder_path);
        if let Some(pos) = self.recent_folders.iter().position(|e| normalize_folder_path(&e.path) == target_norm) {
            self.recent_folders[pos].sort_order = order;
        } else {
            self.recent_folders.insert(
                0,
                RecentFolderEntry::new(folder_path, ViewMode::default()).with_sort_order(order),
            );
        }
    }

    /// フォルダを開いた際に履歴に追加・先頭移動（既存の表示モード・ソート順設定は維持）
    pub fn touch_recent_folder(&mut self, folder_path: PathBuf) {
        let existing_mode = self.get_folder_view_mode(&folder_path);
        let existing_sort = self.get_folder_sort_order(&folder_path);
        let target_norm = normalize_folder_path(&folder_path);
        self.recent_folders.retain(|e| normalize_folder_path(&e.path) != target_norm);
        self.recent_folders.insert(
            0,
            RecentFolderEntry::new(folder_path, existing_mode).with_sort_order(existing_sort),
        );
    }

    /// フォルダ履歴から削除
    pub fn remove_recent_folder(&mut self, folder_path: &Path) {
        let target_norm = normalize_folder_path(folder_path);
        self.recent_folders.retain(|e| normalize_folder_path(&e.path) != target_norm);
    }

    /// 検索履歴へクエリを追加（空文字・お気に入り登録済みは無視・重複を排除して先頭移動・最大20件）
    pub fn add_search_history(&mut self, query: &str) {
        let trimmed = query.trim();
        if trimmed.is_empty() || self.is_search_bookmarked(trimmed) {
            return;
        }
        self.search_history.retain(|q| q != trimmed);
        self.search_history.insert(0, trimmed.to_string());
        if self.search_history.len() > 20 {
            self.search_history.truncate(20);
        }
    }

    /// 指定クエリを検索履歴から削除
    pub fn remove_search_history(&mut self, query: &str) {
        let trimmed = query.trim();
        self.search_history.retain(|q| q != trimmed);
    }

    /// お気に入り検索キーワードをトグル（登録時は `true`、解除時は `false` を返す）
    pub fn toggle_search_bookmark(&mut self, query: &str) -> bool {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(pos) = self.search_bookmarks.iter().position(|q| q == trimmed) {
            self.search_bookmarks.remove(pos);
            self.add_search_history(trimmed);
            false
        } else {
            self.search_bookmarks.insert(0, trimmed.to_string());
            self.search_history.retain(|q| q != trimmed);
            true
        }
    }

    /// 指定クエリがお気に入り検索に登録済みか判定
    pub fn is_search_bookmarked(&self, query: &str) -> bool {
        let trimmed = query.trim();
        !trimmed.is_empty() && self.search_bookmarks.iter().any(|q| q == trimmed)
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            last_opened_folder: None,
            recent_folders: Vec::new(),
            theme: ThemeMode::default(),
            language: Language::default(),
            window_material: WindowMaterial::default(),
            reader_background: ReaderBackground::default(),
            reader_background_custom: "#000000".to_string(),
            auto_left_second_page: true,
            ng_keywords: vec![
                "DL版".to_string(),
                "電子書籍".to_string(),
                "修正版".to_string(),
                "1080p".to_string(),
                "720p".to_string(),
            ],
            key_bindings: KeyBindings::default(),
            mouse_bindings: MouseBindings::default(),
            custom_cache_dir: None,
            window_state: None,
            search_history: Vec::new(),
            search_bookmarks: Vec::new(),
            check_updates_on_startup: true,
            enable_fsr_upscale: true,
            skipped_update_version: None,
            last_update_check_epoch: None,
            last_update_etag: None,
        }
    }
}

/// ストレージパス解決器（ポータブルモード優先 & フォールバック）
pub struct StoragePaths {
    /// 設定・データを格納する基準ディレクトリ
    pub base_dir: PathBuf,
    /// `settings.toml` のフルパス
    pub settings_file: PathBuf,
    /// デフォルトのキャッシュディレクトリパス
    pub cache_dir: PathBuf,
    /// 実行ファイルと同階層を使用するポータブルモードで動作しているか
    pub is_portable: bool,
}

impl StoragePaths {
    /// インストーラー配置版であることを示すマーカーファイル名。
    /// 実行ファイルと同階層にこのファイルが存在する場合、ポータブルモード判定を行わず OS 標準のユーザーデータ領域を使用する。
    pub const INSTALLED_MARKER_FILE: &str = ".installed";

    /// 指定ディレクトリにポータブルモード用の設定・キャッシュを保存してよいか判定する
    fn should_use_portable_dir(exe_dir: &Path) -> bool {
        !exe_dir.join(Self::INSTALLED_MARKER_FILE).exists()
    }

    /// 実行ファイルのパスを基にストレージパスを解決する（ポータブル優先 & 多段フォールバック）
    pub fn resolve() -> Self {
        // 1. 第1優先（ポータブル標準）: インストールマーカーがなく、実行ファイルと同階層に作成・書き込み可能かチェック
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                if Self::should_use_portable_dir(exe_dir) {
                    let portable_cache = exe_dir.join("cache");
                    if Self::can_write_to_dir(exe_dir) && Self::can_write_to_dir(&portable_cache) {
                        return Self {
                            base_dir: exe_dir.to_path_buf(),
                            settings_file: exe_dir.join("settings.toml"),
                            cache_dir: portable_cache,
                            is_portable: true,
                        };
                    }
                }
            }
        }

        // 2. 第2優先（AppData フォールバック）: %LOCALAPPDATA%\MangaViewer
        if let Some(proj) = ProjectDirs::from("", "", "MangaViewer") {
            let local_dir = proj.data_local_dir().to_path_buf();
            let local_cache = local_dir.join("cache");
            if Self::can_write_to_dir(&local_dir) && Self::can_write_to_dir(&local_cache) {
                return Self {
                    base_dir: local_dir.clone(),
                    settings_file: local_dir.join("settings.toml"),
                    cache_dir: local_cache,
                    is_portable: false,
                };
            }
        }

        // 3. 最終フォールバック: システム一時ディレクトリ (%TEMP%\MangaViewer)
        let temp_base = std::env::temp_dir().join("MangaViewer");
        let temp_cache = temp_base.join("cache");
        let _ = fs::create_dir_all(&temp_cache);
        Self {
            base_dir: temp_base.clone(),
            settings_file: temp_base.join("settings.toml"),
            cache_dir: temp_cache,
            is_portable: false,
        }
    }

    /// テスト用など、任意のディレクトリをベースにして解決する
    pub fn from_custom_base(base_dir: impl AsRef<Path>, is_portable: bool) -> Self {
        let base = base_dir.as_ref().to_path_buf();
        Self {
            base_dir: base.clone(),
            settings_file: base.join("settings.toml"),
            cache_dir: base.join("cache"),
            is_portable,
        }
    }

    /// ディレクトリを作成し、実際に書き込み権限があるか検証する
    pub fn can_write_to_dir(dir: &Path) -> bool {
        use std::sync::atomic::{AtomicU64, Ordering};
        static WRITE_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

        if !dir.exists() && fs::create_dir_all(dir).is_err() {
            return false;
        }
        let seq = WRITE_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let test_file = dir.join(format!(".write_test_{}_{}", std::process::id(), seq));
        match File::create(&test_file) {
            Ok(_) => {
                let _ = fs::remove_file(test_file);
                true
            }
            Err(_) => false,
        }
    }
}

/// ロック外で設定ファイルをアトミック書き込みするための準備済みペイロード
pub struct PendingConfigWrite {
    parent: PathBuf,
    target: PathBuf,
    toml: String,
    save_seq: u64,
    write_lock: std::sync::Arc<std::sync::Mutex<()>>,
    latest_written_seq: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl PendingConfigWrite {
    /// 設定 TOML を一時ファイル経由でアトミックにディスクへ書き込む
    pub fn write_atomic(self) -> CoreResult<()> {
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // ロック解放後に別スレッドがより新しい設定を既に書き込んでいた場合は古いペイロードで上書きしない
        let latest = self
            .latest_written_seq
            .load(std::sync::atomic::Ordering::SeqCst);
        if self.save_seq < latest {
            return Ok(());
        }

        if !self.parent.exists() {
            fs::create_dir_all(&self.parent)?;
        }

        static SAVE_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SAVE_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp_file = self
            .parent
            .join(format!(".settings.toml.tmp.{}.{}", std::process::id(), seq));

        let write_result = (|| -> CoreResult<()> {
            let mut file = File::create(&tmp_file)?;
            file.write_all(self.toml.as_bytes())?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_file, &self.target)?;
            Ok(())
        })();

        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_file);
        } else {
            self.latest_written_seq
                .store(self.save_seq, std::sync::atomic::Ordering::SeqCst);
        }
        write_result
    }
}

/// 設定ファイルの管理マネージャー
pub struct ConfigManager {
    paths: StoragePaths,
    config: AppConfig,
    cached_effective_cache_dir: PathBuf,
    last_resolved_custom_cache_dir: Option<PathBuf>,
    /// 起動時の settings.toml 読み取りが一時的な I/O エラー（ロック等）で失敗したため、
    /// 既存設定ファイルの上書き消失を防ぐ保護フラグ
    load_failed_io: bool,
    write_lock: std::sync::Arc<std::sync::Mutex<()>>,
    save_seq: std::sync::atomic::AtomicU64,
    latest_written_seq: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl ConfigManager {
    /// パス解決器を指定してマネージャーを初期化し、設定をロードする
    pub fn new(paths: StoragePaths) -> Self {
        let mut load_failed_io = false;
        let mut last_err = Self::load_config_internal(&paths.settings_file);
        if matches!(&last_err, Err(CoreError::Io(e)) if e.kind() != std::io::ErrorKind::NotFound) {
            for delay_ms in [50u64, 100u64] {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                last_err = Self::load_config_internal(&paths.settings_file);
                if last_err.is_ok()
                    || !matches!(&last_err, Err(CoreError::Io(e)) if e.kind() != std::io::ErrorKind::NotFound)
                {
                    break;
                }
            }
        }
        let config = match last_err {
            Ok(cfg) => cfg,
            Err(CoreError::Io(ref e)) if e.kind() == std::io::ErrorKind::NotFound => {
                AppConfig::default()
            }
            Err(CoreError::Io(ref e)) => {
                eprintln!(
                    "Failed to read settings.toml ({:?}) due to I/O error: {}. Preserving existing file and disabling overwrite.",
                    paths.settings_file, e
                );
                load_failed_io = true;
                AppConfig::default()
            }
            Err(e) => {
                eprintln!(
                    "Failed to load settings.toml ({:?}): {}. Backing up corrupted file.",
                    paths.settings_file, e
                );
                if paths.settings_file.exists() {
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let backup = paths
                        .settings_file
                        .with_extension(format!("toml.corrupt.{}.bak", ts));
                    let _ = fs::rename(&paths.settings_file, &backup);
                }
                AppConfig::default()
            }
        };
        let cached_effective_cache_dir = Self::resolve_effective_cache_dir(&paths, &config);
        let last_resolved_custom_cache_dir = config.custom_cache_dir.clone();
        Self {
            paths,
            config,
            cached_effective_cache_dir,
            last_resolved_custom_cache_dir,
            load_failed_io,
            write_lock: std::sync::Arc::new(std::sync::Mutex::new(())),
            save_seq: std::sync::atomic::AtomicU64::new(0),
            latest_written_seq: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    /// 現在の設定を参照
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// 現在の設定を可変参照
    pub fn config_mut(&mut self) -> &mut AppConfig {
        &mut self.config
    }

    /// ストレージパス情報を参照
    pub fn paths(&self) -> &StoragePaths {
        &self.paths
    }

    /// デフォルトのキャッシュディレクトリ（ポータブルまたはフォールバック先）を取得
    pub fn default_cache_dir(&self) -> PathBuf {
        Self::resolve_default_cache_dir(&self.paths)
    }

    /// デフォルトのキャッシュディレクトリを解決（内部ヘルパー）
    fn resolve_default_cache_dir(paths: &StoragePaths) -> PathBuf {
        if StoragePaths::can_write_to_dir(&paths.cache_dir) {
            return paths.cache_dir.clone();
        }
        let fallback = StoragePaths::resolve();
        fallback.cache_dir
    }

    /// 実際に使用するキャッシュディレクトリを検証・解決（起動時および設定保存時のみ実行）
    fn resolve_effective_cache_dir(paths: &StoragePaths, config: &AppConfig) -> PathBuf {
        if let Some(ref custom) = config.custom_cache_dir {
            if !custom.as_os_str().is_empty() {
                let dir = if custom
                    .file_name()
                    .map(|n| n.to_string_lossy().eq_ignore_ascii_case("MangaViewerCache"))
                    .unwrap_or(false)
                {
                    custom.clone()
                } else {
                    custom.join("MangaViewerCache")
                };
                if StoragePaths::can_write_to_dir(&dir) {
                    return dir;
                }
            }
        }
        Self::resolve_default_cache_dir(paths)
    }

    /// キャッシュディレクトリパスを再計算して更新
    pub fn update_effective_cache_dir(&mut self) {
        self.cached_effective_cache_dir =
            Self::resolve_effective_cache_dir(&self.paths, &self.config);
        self.last_resolved_custom_cache_dir = self.config.custom_cache_dir.clone();
    }

    /// 実際に使用するキャッシュディレクトリを取得（キャッシュ済みパスを返し、HDDテスト書き込みを発生させない）
    pub fn effective_cache_dir(&self) -> PathBuf {
        self.cached_effective_cache_dir.clone()
    }

    /// 設定保存用の TOML ペイロードを準備する（`custom_cache_dir` が変更された場合のみディレクトリ検証・移行を実行）
    /// 戻り値の [`PendingConfigWrite::write_atomic`] はロック解放後に呼び出すことで、並行するサムネイル配信を阻害しない。
    pub fn prepare_save_payload(&mut self) -> CoreResult<PendingConfigWrite> {
        if self.load_failed_io {
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "起動時の settings.toml 読み取りに失敗したため、既存設定保護のため上書き保存を中止しました",
            )));
        }
        if self.config.custom_cache_dir != self.last_resolved_custom_cache_dir {
            self.update_effective_cache_dir();
        }
        let parent = self
            .paths
            .settings_file
            .parent()
            .ok_or_else(|| {
                CoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "親ディレクトリが存在しません",
                ))
            })?
            .to_path_buf();
        let toml = toml::to_string_pretty(&self.config)?;
        let save_seq = self.save_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Ok(PendingConfigWrite {
            parent,
            target: self.paths.settings_file.clone(),
            toml,
            save_seq,
            write_lock: std::sync::Arc::clone(&self.write_lock),
            latest_written_seq: std::sync::Arc::clone(&self.latest_written_seq),
        })
    }

    /// 設定をディスクへアトミック書き込み（.settings.toml.tmp -> リネーム）で安全に永続化する
    pub fn save(&mut self) -> CoreResult<()> {
        self.prepare_save_payload()?.write_atomic()
    }

    fn load_config_internal(path: &Path) -> CoreResult<AppConfig> {
        if !path.exists() {
            return Ok(AppConfig::default());
        }
        let content = fs::read_to_string(path)?;
        let config: AppConfig = toml::from_str(&content)?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_config_save_and_load() {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_custom_base(dir.path(), true);

        let mut manager = ConfigManager::new(paths);
        assert_eq!(manager.config().theme, ThemeMode::System);
        assert!(manager.config().auto_left_second_page);

        // 設定を変更
        manager.config_mut().theme = ThemeMode::Dark;
        manager.config_mut().auto_left_second_page = false;
        manager.config_mut().last_opened_folder = Some(PathBuf::from("E:\\Manga"));
        manager.config_mut().window_state = Some(WindowState {
            x: 100,
            y: 50,
            width: 1280,
            height: 800,
            is_maximized: false,
        });
        manager
            .config_mut()
            .set_folder_view_mode(PathBuf::from("E:\\Manga"), ViewMode::Single);
        manager
            .config_mut()
            .set_folder_sort_order(PathBuf::from("E:\\Manga"), SortOrder::ModifiedDesc);
        manager.save().unwrap();

        // settings.toml が生成されていること
        assert!(dir.path().join("settings.toml").exists());

        // 別インスタンスで再読込
        let paths2 = StoragePaths::from_custom_base(dir.path(), true);
        let manager2 = ConfigManager::new(paths2);

        assert_eq!(manager2.config().theme, ThemeMode::Dark);
        assert!(!manager2.config().auto_left_second_page);
        assert_eq!(
            manager2.config().last_opened_folder,
            Some(PathBuf::from("E:\\Manga"))
        );
        assert_eq!(
            manager2.config().window_state,
            Some(WindowState {
                x: 100,
                y: 50,
                width: 1280,
                height: 800,
                is_maximized: false,
            })
        );
        assert_eq!(
            manager2
                .config()
                .find_folder_view_mode(Path::new("E:\\Manga")),
            Some(ViewMode::Single)
        );
        assert_eq!(
            manager2
                .config()
                .find_folder_sort_order(Path::new("E:\\Manga")),
            Some(SortOrder::ModifiedDesc)
        );
        assert_eq!(
            manager2
                .config()
                .get_folder_sort_order(Path::new("E:\\Unknown")),
            SortOrder::NameNatural
        );
    }

    #[test]
    fn test_default_ng_keywords() {
        let config = AppConfig::default();
        assert_eq!(config.last_opened_folder, None);
        assert!(config.ng_keywords.contains(&"DL版".to_string()));
        assert!(config.ng_keywords.contains(&"電子書籍".to_string()));
    }

    #[test]
    fn test_mouse_and_key_bindings_default() {
        let config = AppConfig::default();
        assert_eq!(config.mouse_bindings.wheel_down, MouseAction::NextPage);
        assert_eq!(config.mouse_bindings.wheel_up, MouseAction::PrevPage);
        assert_eq!(config.mouse_bindings.right_click, MouseAction::BackToShelf);
        assert_eq!(
            config.key_bindings.viewer_next_page,
            vec!["Left".to_string(), "Space".to_string()]
        );
        assert_eq!(
            config.key_bindings.shelf_focus_search,
            vec!["/".to_string(), "Ctrl+F".to_string()]
        );
    }

    #[test]
    fn test_effective_cache_dir_fallback() {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_custom_base(dir.path(), true);
        let expected_default = dir.path().join("cache");

        let mut manager = ConfigManager::new(paths);
        assert_eq!(manager.effective_cache_dir(), expected_default);

        // 書き込み可能なカスタム保存先を指定した場合（専用サブフォルダ MangaViewerCache 配下になること）
        let custom_dir = tempdir().unwrap();
        manager.config_mut().custom_cache_dir = Some(custom_dir.path().to_path_buf());
        manager.update_effective_cache_dir();
        assert_eq!(manager.effective_cache_dir(), custom_dir.path().join("MangaViewerCache"));

        // すでに MangaViewerCache で終わるパスを指定した場合は二重ネストしないこと
        let already_nested = custom_dir.path().join("MangaViewerCache");
        manager.config_mut().custom_cache_dir = Some(already_nested.clone());
        manager.update_effective_cache_dir();
        assert_eq!(manager.effective_cache_dir(), already_nested);

        // 書き込み不可なパス（既存ファイルを親ディレクトリとして指定）の場合はデフォルトへ安全にフォールバック
        let blocker_file = dir.path().join("not_a_dir");
        fs::write(&blocker_file, b"x").unwrap();
        manager.config_mut().custom_cache_dir = Some(blocker_file.join("cache"));
        manager.update_effective_cache_dir();
        assert_eq!(manager.effective_cache_dir(), expected_default);

        #[cfg(windows)]
        {
            manager.config_mut().custom_cache_dir = Some(PathBuf::from("Z:\\?:invalid_drive\\cache"));
            manager.update_effective_cache_dir();
            assert_eq!(manager.effective_cache_dir(), expected_default);
        }
    }

    #[test]
    fn test_invalid_toml_and_recent_folder_operations() {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_custom_base(dir.path(), true);
        assert!(toml::from_str::<AppConfig>("language = [invalid").is_err());

        let mut manager = ConfigManager::new(paths);
        let folder_a = dir.path().join("folder_a");
        let folder_b = dir.path().join("folder_b");
        fs::create_dir_all(&folder_a).unwrap();
        fs::create_dir_all(&folder_b).unwrap();

        manager.config_mut().touch_recent_folder(folder_a.clone());
        manager.config_mut().touch_recent_folder(folder_b.clone());
        assert_eq!(manager.config().recent_folders.len(), 2);
        assert_eq!(manager.config().recent_folders[0].path, folder_b);

        manager.config_mut().touch_recent_folder(folder_a.clone());
        assert_eq!(manager.config().recent_folders.len(), 2);
        assert_eq!(manager.config().recent_folders[0].path, folder_a);

        manager.config_mut().remove_recent_folder(&folder_b);
        assert_eq!(manager.config().recent_folders.len(), 1);
        assert_eq!(manager.config().recent_folders[0].path, folder_a);
    }

    #[test]
    fn test_search_history_and_bookmarks() {
        // 旧設定TOML（search_history / search_bookmarks 未記載）からのデシリアライズ互換
        let cfg_legacy: AppConfig = toml::from_str("").unwrap();
        assert!(cfg_legacy.search_history.is_empty());
        assert!(cfg_legacy.search_bookmarks.is_empty());

        let mut cfg = AppConfig::default();
        cfg.add_search_history("   ");
        assert!(cfg.search_history.is_empty());

        for i in 1..=25 {
            cfg.add_search_history(&format!("query-{}", i));
        }
        assert_eq!(cfg.search_history.len(), 20);
        assert_eq!(cfg.search_history[0], "query-25");

        // 重複追加は先頭に移動し総数は増えない
        cfg.add_search_history(" query-10 ");
        assert_eq!(cfg.search_history.len(), 20);
        assert_eq!(cfg.search_history[0], "query-10");

        cfg.remove_search_history("query-10");
        assert!(!cfg.search_history.contains(&"query-10".to_string()));

        assert!(!cfg.is_search_bookmarked("favorite"));
        assert!(cfg.toggle_search_bookmark(" favorite "));
        assert!(cfg.is_search_bookmarked("favorite"));
        // お気に入り登録済み語句は検索履歴へ重複追加されない
        cfg.add_search_history("favorite");
        assert!(!cfg.search_history.contains(&"favorite".to_string()));
        // お気に入り解除時は履歴先頭へ復帰する
        assert!(!cfg.toggle_search_bookmark("favorite"));
        assert!(!cfg.is_search_bookmarked("favorite"));
        assert_eq!(cfg.search_history.first().map(String::as_str), Some("favorite"));
    }

    #[test]
    fn test_window_material_default_and_legacy_toml() {
        let default_cfg = AppConfig::default();
        assert_eq!(default_cfg.window_material, WindowMaterial::Mica);

        // 旧設定TOML（window_material 未記載）からのデシリアライズ互換
        let legacy: AppConfig = toml::from_str("").unwrap();
        assert_eq!(legacy.window_material, WindowMaterial::Mica);

        for (raw, expected) in [
            ("window_material = \"Mica\"", WindowMaterial::Mica),
            ("window_material = \"MicaAlt\"", WindowMaterial::MicaAlt),
            ("window_material = \"Solid\"", WindowMaterial::Solid),
        ] {
            let parsed: AppConfig = toml::from_str(raw).unwrap();
            assert_eq!(parsed.window_material, expected);
            let serialized = toml::to_string(&parsed).unwrap();
            let roundtrip: AppConfig = toml::from_str(&serialized).unwrap();
            assert_eq!(roundtrip.window_material, expected);
        }
    }

    #[test]
    fn test_installed_marker_disables_portable_mode() {
        let dir = tempdir().unwrap();
        assert!(StoragePaths::should_use_portable_dir(dir.path()));

        fs::write(dir.path().join(StoragePaths::INSTALLED_MARKER_FILE), "").unwrap();
        assert!(!StoragePaths::should_use_portable_dir(dir.path()));
    }

    #[test]
    fn test_folder_sort_order_legacy_toml_and_unlimited_history() {
        // 旧設定TOML（廃止されたグローバル sort_order あり、recent_folders 側に sort_order なし）からの互換読込
        let legacy_toml = r#"
sort_order = "ModifiedDesc"

[[recent_folders]]
path = 'E:\LegacyManga'
view_mode = "Single"
"#;
        let legacy_cfg: AppConfig = toml::from_str(legacy_toml).unwrap();
        assert_eq!(
            legacy_cfg.find_folder_view_mode(Path::new(r"E:\LegacyManga")),
            Some(ViewMode::Single)
        );
        assert_eq!(
            legacy_cfg.find_folder_sort_order(Path::new(r"E:\LegacyManga")),
            Some(SortOrder::NameNatural)
        );
        assert_eq!(
            legacy_cfg.get_folder_sort_order(Path::new(r"e:/legacymanga/")),
            SortOrder::NameNatural
        );
        assert_eq!(
            legacy_cfg.get_folder_sort_order(Path::new(r"E:\Unregistered")),
            SortOrder::NameNatural
        );

        // 10件を超えるフォルダを登録しても切り捨てられず、最古エントリの設定も保持される
        let mut cfg = AppConfig::default();
        for i in 0..15 {
            let p = PathBuf::from(format!(r"E:\Shelf\{i}"));
            let vm = if i % 2 == 0 {
                ViewMode::Spread
            } else {
                ViewMode::Single
            };
            let sort = match i % 3 {
                0 => SortOrder::NameNatural,
                1 => SortOrder::ModifiedDesc,
                _ => SortOrder::ModifiedAsc,
            };
            cfg.set_folder_view_mode(p.clone(), vm);
            cfg.set_folder_sort_order(p, sort);
        }
        assert_eq!(cfg.recent_folders.len(), 15);
        assert_eq!(
            cfg.get_folder_view_mode(Path::new(r"E:\Shelf\0")),
            ViewMode::Spread
        );
        assert_eq!(
            cfg.get_folder_sort_order(Path::new(r"E:\Shelf\0")),
            SortOrder::NameNatural
        );
        assert_eq!(
            cfg.get_folder_view_mode(Path::new(r"E:\Shelf\1")),
            ViewMode::Single
        );
        assert_eq!(
            cfg.get_folder_sort_order(Path::new(r"E:\Shelf\1")),
            SortOrder::ModifiedDesc
        );

        // touch_recent_folder / set_folder_view_mode / set_folder_sort_order を組み合わせても相互に設定が失われない
        let target = PathBuf::from(r"E:\Shelf\2");
        cfg.touch_recent_folder(PathBuf::from(r"e:/shelf/2/"));
        assert_eq!(cfg.recent_folders.len(), 15);
        assert_eq!(
            cfg.get_folder_view_mode(&target),
            ViewMode::Spread
        );
        assert_eq!(
            cfg.get_folder_sort_order(&target),
            SortOrder::ModifiedAsc
        );
        cfg.set_folder_view_mode(target.clone(), ViewMode::Single);
        assert_eq!(
            cfg.get_folder_sort_order(&target),
            SortOrder::ModifiedAsc
        );
        cfg.set_folder_sort_order(target.clone(), SortOrder::ModifiedDesc);
        assert_eq!(cfg.get_folder_view_mode(&target), ViewMode::Single);
        assert_eq!(
            cfg.get_folder_sort_order(&target),
            SortOrder::ModifiedDesc
        );
    }

    #[test]
    fn test_global_spread_mode_removed_and_legacy_toml_fallback() {
        // 旧設定TOML（廃止されたグローバル spread_mode あり、recent_folders 側に view_mode なし）からの互換読込
        let legacy_toml = r#"
spread_mode = "Single"

[[recent_folders]]
path = 'E:\LegacyViewMode'
"#;
        let mut legacy_cfg: AppConfig = toml::from_str(legacy_toml).unwrap();
        assert_eq!(
            legacy_cfg.find_folder_view_mode(Path::new(r"E:\LegacyViewMode")),
            Some(ViewMode::Spread)
        );
        assert_eq!(
            legacy_cfg.get_folder_view_mode(Path::new(r"E:\Unregistered")),
            ViewMode::Spread
        );

        // 未登録フォルダにソート順だけ設定した場合、初期 view_mode は既定の Spread になる
        let new_folder = PathBuf::from(r"E:\NewSortOnly");
        legacy_cfg.set_folder_sort_order(new_folder.clone(), SortOrder::ModifiedDesc);
        assert_eq!(
            legacy_cfg.find_folder_view_mode(&new_folder),
            Some(ViewMode::Spread)
        );
        assert_eq!(
            legacy_cfg.find_folder_sort_order(&new_folder),
            Some(SortOrder::ModifiedDesc)
        );
    }

    #[test]
    fn test_reader_background_hex_and_config_defaults() {
        assert_eq!(parse_hex_color("#1a2b3c"), Some(0x1a2b3c));
        assert_eq!(parse_hex_color("1A2B3C"), Some(0x1a2b3c));
        assert_eq!(parse_hex_color(" #f0a "), Some(0xff00aa));
        assert_eq!(parse_hex_color("fff"), Some(0xffffff));
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#1234567"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
        assert_eq!(format_hex_color(0x1a2b3c), "#1A2B3C");
        assert_eq!(format_hex_color(0xff00000f), "#00000F");

        assert_eq!(ReaderBackground::Black.resolve_rgb("#123456"), 0x000000);
        assert_eq!(ReaderBackground::DarkGray.resolve_rgb("#123456"), 0x18181b);
        assert_eq!(ReaderBackground::Gray.resolve_rgb("#123456"), 0x404040);
        assert_eq!(ReaderBackground::White.resolve_rgb("#123456"), 0xffffff);
        assert_eq!(ReaderBackground::Custom.resolve_rgb("#223344"), 0x223344);
        assert_eq!(ReaderBackground::Custom.resolve_rgb("invalid"), 0x000000);

        let default_cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(default_cfg.reader_background, ReaderBackground::Black);
        assert_eq!(default_cfg.reader_background_custom, "#000000");

        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_custom_base(dir.path(), true);
        let mut mgr = ConfigManager::new(paths);
        mgr.config_mut().reader_background = ReaderBackground::Custom;
        mgr.config_mut().reader_background_custom = "#2A2E35".to_string();
        mgr.save().unwrap();

        let reloaded = ConfigManager::new(StoragePaths::from_custom_base(dir.path(), true));
        assert_eq!(reloaded.config().reader_background, ReaderBackground::Custom);
        assert_eq!(reloaded.config().reader_background_custom, "#2A2E35");
    }

    #[test]
    fn test_config_io_error_preserves_target_and_blocks_overwrite() {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_custom_base(dir.path(), true);
        // settings.toml をディレクトリにして NotFound 以外の I/O エラーを確実に発生させる
        fs::create_dir_all(&paths.settings_file).unwrap();

        let settings_file = paths.settings_file.clone();
        let mut mgr = ConfigManager::new(paths);
        assert!(settings_file.is_dir(), "既存パスがバックアップ退避されないこと");
        assert!(mgr.save().is_err(), "I/O エラーフォールバック後は上書き保存を拒否すること");
    }
}
