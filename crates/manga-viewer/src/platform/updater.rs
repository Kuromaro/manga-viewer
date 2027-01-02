use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use manga_core::{
    parse_github_release_json, ReleaseInfo, UpdateChannelKind, GITHUB_LATEST_RELEASE_API_URL,
};

use super::winhttp;

/// 現在のアプリ実行ファイルバージョン文字列（`Cargo.toml` 由来）
pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 自己マルチコールでアップデーターモードへ入るための専用起動引数フラグ
pub const UPDATER_CLI_FLAG: &str = "--manga-viewer-run-updater";

/// 一時コピーしたアップデーター実行ファイル名
pub const TEMP_UPDATER_EXE_NAME: &str = "manga-viewer-updater.exe";

/// `v2.19.0` 以前で同梱されていた旧アップデーター実行ファイル名（移行時に自動削除）
const LEGACY_UPDATER_EXE_NAME: &str = "manga-updater.exe";

const MAX_JSON_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// 起動時の自動アップデート確認結果
#[derive(Debug, Clone)]
pub enum ReleaseCheckResult {
    /// 304 Not Modified（前回 ETag と同じ内容）
    NotModified,
    /// 最新リリース情報を取得完了
    Found {
        release: Box<ReleaseInfo>,
        etag: Option<String>,
    },
}

/// UI に共有するアップデート確認状態
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        checked_at_epoch: u64,
    },
    Available(Box<ReleaseInfo>),
    Error(String),
}

impl UpdateState {
    /// 確認処理中か返す
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking)
    }

    /// 検出済みの最新リリース情報を返す
    pub fn available_release(&self) -> Option<&ReleaseInfo> {
        match self {
            Self::Available(r) => Some(r.as_ref()),
            _ => None,
        }
    }
}

/// 現在の UNIX エポック秒を返す
pub fn now_unix_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 現在の実行ファイルの配布形態（`.installed` マーカー有無）を検出する
pub fn detect_current_channel() -> UpdateChannelKind {
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            return UpdateChannelKind::detect_from_exe_dir(exe_dir);
        }
    }
    UpdateChannelKind::Portable
}

/// 開発ビルド（デバッグビルドまたは `target\debug` / `target\release` 配下）かどうか判定する。
/// 開発環境での誤った自己上書きを防ぐために使用する。
pub fn is_dev_build() -> bool {
    if cfg!(debug_assertions) {
        return true;
    }
    if let Ok(exe_path) = std::env::current_exe() {
        let lower = exe_path.to_string_lossy().to_ascii_lowercase();
        if lower.contains("\\target\\debug\\")
            || lower.contains("\\target\\release\\")
            || lower.contains("/target/debug/")
            || lower.contains("/target/release/")
        {
            return true;
        }
    }
    false
}

/// アップデート一時作業用のルートディレクトリ（`%TEMP%\MangaViewerUpdate`）
pub fn update_temp_root() -> PathBuf {
    std::env::temp_dir().join("MangaViewerUpdate")
}

/// 過去の更新作業で残った一時ファイルおよび `v2.19.0` の旧 `manga-updater.exe` を安全に削除する
pub fn cleanup_stale_update_temp_dir() {
    let root = update_temp_root();
    if root.exists() {
        let _ = std::fs::remove_dir_all(&root);
    }
    if !is_dev_build() {
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                let legacy = exe_dir.join(LEGACY_UPDATER_EXE_NAME);
                if legacy.is_file() {
                    let _ = std::fs::remove_file(legacy);
                }
            }
        }
    }
}

pub fn fetch_latest_release(etag: Option<&str>) -> Result<ReleaseCheckResult, String> {
    let mut headers = String::from(
        "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n",
    );
    if let Some(tag) = etag.map(str::trim).filter(|s| !s.is_empty()) {
        headers.push_str(&format!("If-None-Match: {tag}\r\n"));
    }
    let ua = format!("MangaViewer/{CURRENT_APP_VERSION}");
    let resp = winhttp::open_https_get(&ua, GITHUB_LATEST_RELEASE_API_URL, &headers)?;
    match resp.status {
        304 => Ok(ReleaseCheckResult::NotModified),
        200 => {
            let bytes = winhttp::read_response_to_vec(&resp, MAX_JSON_RESPONSE_BYTES)?;
            let body = String::from_utf8(bytes)
                .map_err(|e| format!("Invalid UTF-8 in release response: {e}"))?;
            let release = parse_github_release_json(&body)?;
            Ok(ReleaseCheckResult::Found {
                release: Box::new(release),
                etag: resp.etag,
            })
        }
        403 | 429 => Err(format!(
            "GitHub API rate limit reached (HTTP {})",
            resp.status
        )),
        code => Err(format!("GitHub API returned HTTP {code}")),
    }
}

pub use winhttp::open_url_in_browser;

/// `%TEMP%\MangaViewerUpdate\<tag>\` に `manifest.json` と自身の `manga-viewer.exe` コピーを配置し、
/// `--manga-viewer-run-updater <manifest.json>` で自己マルチコール起動する。
#[cfg(windows)]
pub fn launch_updater_for_release(
    release: &ReleaseInfo,
    channel: UpdateChannelKind,
    is_dark: bool,
    locale_ja: bool,
) -> Result<(), String> {
    use std::fs;
    use std::process::Command;

    use manga_core::{sanitize_release_tag_dir, StoragePaths, UpdateManifest};

    if is_dev_build() {
        return Err("In-app update installation is disabled in development builds.".to_string());
    }
    let asset = release
        .asset_for_channel(channel)
        .ok_or_else(|| "Release does not contain an asset for this installation type".to_string())?;
    let checksum_asset = release
        .checksums
        .as_ref()
        .ok_or_else(|| "Release does not contain SHA256SUMS.txt".to_string())?;

    let exe_path = std::env::current_exe()
        .map_err(|e| format!("Failed to resolve current executable path: {e}"))?;
    let exe_dir = exe_path
        .parent()
        .ok_or_else(|| "Executable parent directory not found".to_string())?;

    if channel == UpdateChannelKind::Portable && !StoragePaths::can_write_to_dir(exe_dir) {
        return Err(
            "Installation folder is not writable. Please update manually from the release page."
                .to_string(),
        );
    }

    let safe_tag = sanitize_release_tag_dir(&release.tag_name)?;
    let temp_root = update_temp_root();
    let work_dir = temp_root.join(safe_tag);
    if !manga_core::is_path_strictly_within_root(&work_dir, &temp_root) {
        return Err("Resolved update work directory is outside the temp root".to_string());
    }
    if let Ok(meta) = work_dir.symlink_metadata() {
        let remove_res = if meta.file_type().is_dir() {
            fs::remove_dir_all(&work_dir)
        } else {
            fs::remove_file(&work_dir)
        };
        remove_res.map_err(|e| format!("Failed to clean existing update work directory: {e}"))?;
    }
    fs::create_dir_all(&work_dir)
        .map_err(|e| format!("Failed to create update work directory: {e}"))?;

    let manifest = UpdateManifest {
        version: release.version.to_string(),
        tag_name: release.tag_name.clone(),
        channel,
        asset_name: asset.name.clone(),
        asset_url: asset.download_url.clone(),
        asset_size: asset.size,
        checksums_url: checksum_asset.download_url.clone(),
        html_url: release.html_url.clone(),
        target_exe: exe_path.clone(),
        parent_pid: std::process::id(),
        work_dir: work_dir.clone(),
        is_dark,
        locale_ja,
    };
    manifest.validate()?;

    let manifest_path = work_dir.join("manifest.json");
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("Failed to serialize update manifest: {e}"))?;
    fs::write(&manifest_path, json)
        .map_err(|e| format!("Failed to write update manifest: {e}"))?;

    let updater_copy = work_dir.join(TEMP_UPDATER_EXE_NAME);
    fs::copy(&exe_path, &updater_copy)
        .map_err(|e| format!("Failed to copy executable to temp dir: {e}"))?;

    Command::new(&updater_copy)
        .arg(UPDATER_CLI_FLAG)
        .arg(&manifest_path)
        .spawn()
        .map_err(|e| format!("Failed to launch updater window: {e}"))?;

    Ok(())
}

#[cfg(not(windows))]
pub fn launch_updater_for_release(
    _release: &ReleaseInfo,
    _channel: UpdateChannelKind,
    _is_dark: bool,
    _locale_ja: bool,
) -> Result<(), String> {
    Err("In-app updates are only supported on Windows".to_string())
}
