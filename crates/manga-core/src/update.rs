//! アプリケーションのアップデート確認・検証・ポータブル展開の純粋ロジックモジュール。

use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// GitHub Releases 最新版確認 API のエンドポイント
pub const GITHUB_LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/Kuromaro/manga-viewer/releases/latest";

/// GitHub Releases ページ URL（フォールバック用）
pub const GITHUB_RELEASES_PAGE_URL: &str =
    "https://github.com/Kuromaro/manga-viewer/releases";

/// 自動更新チェックの既定間隔（24時間 = 86,400秒）
pub const AUTO_UPDATE_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

/// ダウンロードするアセットの最大許容サイズ（200 MiB）
pub const MAX_UPDATE_ASSET_BYTES: u64 = 200 * 1024 * 1024;

/// `SHA256SUMS.txt` の最大許容サイズ（1 MiB）
pub const MAX_CHECKSUMS_BYTES: u64 = 1024 * 1024;

/// セマンティックバージョン（`MAJOR.MINOR.PATCH`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct UpdateVersion {
    /// メジャーバージョン
    pub major: u64,
    /// マイナーバージョン
    pub minor: u64,
    /// パッチバージョン
    pub patch: u64,
}

impl UpdateVersion {
    /// バージョン文字列（例: `"v2.18.0"`, `"2.18.0"`, `"2.18.0-beta.1"`）をパースする。
    /// プレリリースサフィックス（`-...`）やビルドメタデータ（`+...`）が含まれる場合は除外して判定する。
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        let stripped = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let core = stripped.split(['-', '+']).next()?.trim();
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// 自身が `other` より新しいバージョンか判定する
    pub fn is_newer_than(self, other: Self) -> bool {
        self > other
    }
}

impl std::fmt::Display for UpdateVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// インストール形態（`.installed` マーカーファイルの有無で判別）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateChannelKind {
    /// インストーラー版（`.installed` あり）
    Installer,
    /// ポータブル版（`.installed` なし）
    Portable,
}

impl UpdateChannelKind {
    /// 実行ファイル配置ディレクトリに `.installed` が存在するかどうかで配布形態を判定する。
    /// 書き込み権限フォールバックの起きる `StoragePaths::is_portable` とは独立して判定する。
    pub fn detect_from_exe_dir(exe_dir: &Path) -> Self {
        if exe_dir.join(crate::config::StoragePaths::INSTALLED_MARKER_FILE).exists() {
            Self::Installer
        } else {
            Self::Portable
        }
    }
}

/// ダウンロード対象のアセット情報
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAsset {
    /// ファイル名（例: `manga-viewer-v2.19.0-windows-x64.zip`）
    pub name: String,
    /// HTTPS ダウンロード URL
    pub download_url: String,
    /// ファイルサイズ（バイト）
    pub size: u64,
}

/// GitHub Release から抽出した最新リリース情報
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// パース済みバージョン
    pub version: UpdateVersion,
    /// タグ名（例: `v2.19.0`）
    pub tag_name: String,
    /// GitHub Release ページの URL
    pub html_url: String,
    /// リリースノート本文（Markdown）
    pub notes: String,
    /// インストーラー EXE アセット（存在する場合）
    pub installer: Option<UpdateAsset>,
    /// ポータブル版 ZIP アセット（存在する場合）
    pub portable: Option<UpdateAsset>,
    /// `SHA256SUMS.txt` アセット（存在する場合）
    pub checksums: Option<UpdateAsset>,
}

impl ReleaseInfo {
    /// 現在の配布形態に対応するダウンロードアセットを返す
    pub fn asset_for_channel(&self, channel: UpdateChannelKind) -> Option<&UpdateAsset> {
        match channel {
            UpdateChannelKind::Installer => self.installer.as_ref(),
            UpdateChannelKind::Portable => self.portable.as_ref(),
        }
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// アップデート通信・ブラウザ遷移で許可する信頼ホストかどうかを検証する（HTTPS 必須）
pub fn is_trusted_update_url(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host_port = authority.split(':').next().unwrap_or("");
    let host = host_port.to_ascii_lowercase();
    if let Some(port_str) = authority.split_once(':').map(|(_, p)| p) {
        if port_str != "443" {
            return false;
        }
    }
    matches!(
        host.as_str(),
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

/// HTTPS 信頼 URL を `(host, port, path_and_query)` へ分解する
pub fn parse_trusted_https_url(raw_url: &str) -> Result<(String, u16, String), String> {
    if !is_trusted_update_url(raw_url) {
        return Err(format!("Untrusted or non-HTTPS update URL: {raw_url}"));
    }
    let rest = raw_url
        .trim()
        .strip_prefix("https://")
        .ok_or_else(|| "URL must use HTTPS".to_string())?;
    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (
            h.to_string(),
            p.parse::<u16>().map_err(|_| "Invalid port".to_string())?,
        ),
        None => (authority.to_string(), 443),
    };
    Ok((host, port, path_part.to_string()))
}

/// タグ名を `%TEMP%\MangaViewerUpdate\<tag>` 配下の安全な単一ディレクトリ名へサニタイズする。
/// 空文字・`.`・`..` を含む危険な値はエラーとして拒否する。
pub fn sanitize_release_tag_dir(tag_name: &str) -> Result<String, String> {
    let safe_tag: String = tag_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if safe_tag.is_empty() || safe_tag == "." || safe_tag.contains("..") {
        return Err(format!("Invalid release tag name: {tag_name}"));
    }
    Ok(safe_tag)
}

/// GitHub Releases API の JSON 応答を解析して [`ReleaseInfo`] を返す。
/// ドラフト・プレリリースはエラーとして拒否し、信頼外 URL のアセットは無視する。
pub fn parse_github_release_json(json: &str) -> Result<ReleaseInfo, String> {
    let raw: GhRelease =
        serde_json::from_str(json).map_err(|e| format!("Failed to parse release JSON: {e}"))?;
    if raw.draft || raw.prerelease {
        return Err("Latest release is a draft or prerelease".to_string());
    }
    let version = UpdateVersion::parse(&raw.tag_name)
        .ok_or_else(|| format!("Invalid release tag version: {}", raw.tag_name))?;
    let html_url = if is_trusted_update_url(&raw.html_url) {
        raw.html_url
    } else {
        GITHUB_RELEASES_PAGE_URL.to_string()
    };

    let mut installer = None;
    let mut portable = None;
    let mut checksums = None;

    for asset in raw.assets {
        if !is_trusted_update_url(&asset.browser_download_url) {
            continue;
        }
        let lower = asset.name.to_ascii_lowercase();
        let mapped = UpdateAsset {
            name: asset.name,
            download_url: asset.browser_download_url,
            size: asset.size,
        };
        if lower == "sha256sums.txt" {
            checksums = Some(mapped);
        } else if lower.ends_with("-windows-x64-setup.exe") {
            installer = Some(mapped);
        } else if lower.ends_with("-windows-x64.zip") {
            portable = Some(mapped);
        }
    }

    Ok(ReleaseInfo {
        version,
        tag_name: raw.tag_name,
        html_url,
        notes: raw.body.unwrap_or_default(),
        installer,
        portable,
        checksums,
    })
}

/// `SHA256SUMS.txt` のテキストから指定ファイル名の SHA-256 ハッシュ（小文字 hex 64文字）を取得する
pub fn parse_sha256sums(text: &str, target_filename: &str) -> Option<String> {
    let target_lower = target_filename.to_ascii_lowercase();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
        let hash = parts.next()?.trim();
        let rest = parts.next()?.trim();
        // sha256sum バイナリモードの先頭 `*` や `./` を許容する
        let file = rest
            .strip_prefix('*')
            .unwrap_or(rest)
            .strip_prefix("./")
            .unwrap_or(rest.strip_prefix('*').unwrap_or(rest))
            .trim();
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && file.to_ascii_lowercase() == target_lower
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// ファイルの SHA-256 ハッシュ（小文字 hex 64文字）を計算する
pub fn compute_file_sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// 自動更新チェックを実行すべきタイミングか判定する（前回チェックから 24 時間以上経過、または未実施）
pub fn should_auto_check(last_check_epoch: Option<u64>, now_epoch: u64) -> bool {
    match last_check_epoch {
        None => true,
        Some(prev) => now_epoch.saturating_sub(prev) >= AUTO_UPDATE_CHECK_INTERVAL_SECS,
    }
}

/// スキップ設定を考慮し、ユーザーに通知すべき新バージョンか判定する
pub fn should_notify_update(
    latest: UpdateVersion,
    current: UpdateVersion,
    skipped_version: Option<&str>,
) -> bool {
    if !latest.is_newer_than(current) {
        return false;
    }
    if let Some(skipped) = skipped_version {
        if let Some(skipped_ver) = UpdateVersion::parse(skipped) {
            if skipped_ver == latest {
                return false;
            }
        } else if skipped.trim().eq_ignore_ascii_case(&latest.to_string()) {
            return false;
        }
    }
    true
}

/// ポータブル版 ZIP 展開時に絶対に上書き・抽出してはならない保護パスか判定する
pub fn is_protected_portable_rel_path(rel_path: &Path) -> bool {
    let mut first = None;
    for comp in rel_path.components() {
        if let Component::Normal(s) = comp {
            first = Some(s.to_string_lossy().to_ascii_lowercase());
            break;
        }
    }
    let Some(top) = first else {
        return true;
    };
    top == "settings.toml"
        || top.starts_with(".settings.toml")
        || top == "cache"
        || top == ".installed"
        || top == "mangaviewercache"
}

/// ZIP エントリの相対パスがディレクトリトラバーサル等の危険を含まないか検証し、正規化済み相対パスを返す
pub fn sanitize_zip_rel_path(entry_name: &str) -> Option<PathBuf> {
    if entry_name.is_empty() || entry_name.contains('\0') {
        return None;
    }
    let normalized = entry_name.replace('\\', "/");
    if normalized.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." || segment.contains(':') {
            return None;
        }
        out.push(segment);
    }
    if out.as_os_str().is_empty() {
        return None;
    }
    Some(out)
}

/// ポータブル版 ZIP を安全に一時展開し、`settings.toml` / `cache/` / `.installed` を除外する。
/// 展開後に `manga-viewer.exe` の存在を検証し、展開したファイルの相対パス一覧を返す。
pub fn extract_portable_zip_safe(zip_path: &Path, dest_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let file = File::open(zip_path).map_err(|e| format!("Failed to open update zip: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Invalid update zip archive: {e}"))?;

    if dest_dir.exists() {
        fs::remove_dir_all(dest_dir)
            .map_err(|e| format!("Failed to clear staging dir: {e}"))?;
    }
    fs::create_dir_all(dest_dir).map_err(|e| format!("Failed to create staging dir: {e}"))?;

    let mut extracted = Vec::new();
    let mut total_uncompressed: u64 = 0;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read zip entry {i}: {e}"))?;
        let name = entry
            .name()
            .map_err(|e| format!("Invalid zip entry name at {i}: {e}"))?
            .into_owned();
        if entry.is_dir() {
            continue;
        }
        let Some(rel) = sanitize_zip_rel_path(&name) else {
            return Err(format!("Unsafe zip entry path rejected: {name}"));
        };
        if is_protected_portable_rel_path(&rel) {
            continue;
        }
        total_uncompressed = total_uncompressed
            .checked_add(entry.size())
            .ok_or_else(|| "Update archive size overflow".to_string())?;
        if total_uncompressed > MAX_UPDATE_ASSET_BYTES * 2 {
            return Err("Update archive exceeds maximum allowed extracted size".to_string());
        }

        let target = dest_dir.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create directory for {name}: {e}"))?;
        }
        let max_total = MAX_UPDATE_ASSET_BYTES * 2;
        let remaining = max_total.saturating_sub(total_uncompressed.saturating_sub(entry.size()));
        let mut out_file =
            File::create(&target).map_err(|e| format!("Failed to create file {name}: {e}"))?;
        let mut limited = io::Read::take(&mut entry, remaining.saturating_add(1));
        let copied = io::copy(&mut limited, &mut out_file)
            .map_err(|e| format!("Failed to extract {name}: {e}"))?;
        if copied > remaining {
            let _ = fs::remove_file(&target);
            return Err("Update archive exceeded maximum allowed extracted size (actual bytes)".to_string());
        }
        // 実コピーバイト数で再計算する（ヘッダ偽装対策）
        total_uncompressed = total_uncompressed
            .saturating_sub(entry.size())
            .saturating_add(copied);
        extracted.push(rel);
    }

    let has_exe = extracted.iter().any(|p| {
        p.components().count() == 1
            && p.to_string_lossy().eq_ignore_ascii_case("manga-viewer.exe")
    });
    if !has_exe {
        return Err("Update archive does not contain manga-viewer.exe".to_string());
    }
    Ok(extracted)
}

/// アップデータープロセス（`manga-updater.exe`）へ引き渡す JSON マニフェスト
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    /// 更新先バージョン文字列（例: `"2.19.0"`）
    pub version: String,
    /// リリースタグ名（例: `"v2.19.0"`）
    pub tag_name: String,
    /// インストール形態（インストーラー版 / ポータブル版）
    pub channel: UpdateChannelKind,
    /// ダウンロードするアセットのファイル名
    pub asset_name: String,
    /// ダウンロードするアセットの HTTPS URL
    pub asset_url: String,
    /// アセットの期待サイズ（バイト、不明時は `0`）
    pub asset_size: u64,
    /// `SHA256SUMS.txt` の HTTPS URL
    pub checksums_url: String,
    /// GitHub Releases ページ URL
    pub html_url: String,
    /// 再起動対象の `manga-viewer.exe` フルパス
    pub target_exe: PathBuf,
    /// 終了を待機する本体アプリのプロセス ID
    pub parent_pid: u32,
    /// 一時作業ディレクトリ（`%TEMP%\MangaViewerUpdate\<tag>`）
    pub work_dir: PathBuf,
    /// ダークテーマを使用するかどうか
    pub is_dark: bool,
    /// 日本語表示を使用するかどうか
    pub locale_ja: bool,
}

impl UpdateManifest {
    /// マニフェストの内容（HTTPS・信頼ホスト・必須項目）を検証する
    pub fn validate(&self) -> Result<(), String> {
        if UpdateVersion::parse(&self.version).is_none() {
            return Err(format!("Invalid manifest version: {}", self.version));
        }
        if !is_trusted_update_url(&self.asset_url) {
            return Err(format!("Untrusted asset URL: {}", self.asset_url));
        }
        if !is_trusted_update_url(&self.checksums_url) {
            return Err(format!("Untrusted checksums URL: {}", self.checksums_url));
        }
        if !is_trusted_update_url(&self.html_url) {
            return Err(format!("Untrusted release page URL: {}", self.html_url));
        }
        if self.asset_name.trim().is_empty()
            || self.asset_name.contains(['/', '\\', '\0'])
            || self.asset_name.contains("..")
        {
            return Err(format!("Invalid asset file name: {}", self.asset_name));
        }
        if self.target_exe.as_os_str().is_empty() {
            return Err("Manifest target_exe is empty".to_string());
        }
        let is_expected_exe = self
            .target_exe
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("manga-viewer.exe"));
        if !is_expected_exe {
            return Err(format!(
                "Manifest target_exe must point to manga-viewer.exe: {}",
                self.target_exe.display()
            ));
        }
        Ok(())
    }
}

/// 一時展開ディレクトリ内の全ファイルをインストール先へバックアップ付きで差し替える。
/// 保護対象（`settings.toml` / `.settings.toml*` / `cache/` / `.installed` / `MangaViewerCache`）はスキップする。
/// 途中で 1 ファイルでも失敗した場合は、新規作成したファイルを削除しバックアップをすべて復元する。
pub fn apply_portable_files_with_rollback(
    stage_dir: &Path,
    install_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    let mut staged_files = Vec::new();
    collect_files_recursive(stage_dir, stage_dir, &mut staged_files)
        .map_err(|e| format!("Failed to scan staged update files: {e}"))?;

    let mut backed_up: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut created: Vec<PathBuf> = Vec::new();
    let mut updated_rel: Vec<PathBuf> = Vec::new();

    let apply_res: Result<(), String> = (|| {
        for rel in &staged_files {
            if is_protected_portable_rel_path(rel) {
                continue;
            }
            let src = stage_dir.join(rel);
            let dest = install_dir.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
            }
            if dest.exists() {
                let bak = build_backup_path(&dest);
                if bak.exists() {
                    fs::remove_file(&bak)
                        .map_err(|e| format!("Failed to remove stale backup {}: {e}", bak.display()))?;
                }
                fs::rename(&dest, &bak)
                    .map_err(|e| format!("Failed to back up {}: {e}", dest.display()))?;
                backed_up.push((dest.clone(), bak));
            } else {
                created.push(dest.clone());
            }
            fs::copy(&src, &dest)
                .map_err(|e| format!("Failed to copy {} to {}: {e}", src.display(), dest.display()))?;
            updated_rel.push(rel.clone());
        }
        Ok(())
    })();

    if let Err(err) = apply_res {
        for path in created.into_iter().rev() {
            let _ = fs::remove_file(&path);
        }
        for (dest, bak) in backed_up.into_iter().rev() {
            let _ = fs::remove_file(&dest);
            let _ = fs::rename(&bak, &dest);
        }
        return Err(err);
    }

    for (_, bak) in backed_up {
        let _ = fs::remove_file(&bak);
    }
    Ok(updated_rel)
}

fn build_backup_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".update_bak");
    PathBuf::from(os)
}

fn collect_files_recursive(base: &Path, current: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_files_recursive(base, &path, out)?;
        } else if file_type.is_file() {
            if let Ok(rel) = path.strip_prefix(base) {
                out.push(rel.to_path_buf());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn parses_and_compares_versions() {
        let v1 = UpdateVersion::parse("v2.18.0").unwrap();
        let v2 = UpdateVersion::parse("2.18.1").unwrap();
        let v3 = UpdateVersion::parse("V2.19.0-rc.1").unwrap();
        assert_eq!(v1.to_string(), "2.18.0");
        assert!(v2.is_newer_than(v1));
        assert!(v3.is_newer_than(v2));
        assert!(!v1.is_newer_than(v1));
        assert!(UpdateVersion::parse("2.18").is_none());
        assert!(UpdateVersion::parse("invalid").is_none());
    }

    #[test]
    fn validates_trusted_update_urls() {
        assert!(is_trusted_update_url(
            "https://api.github.com/repos/Kuromaro/manga-viewer/releases/latest"
        ));
        assert!(is_trusted_update_url(
            "https://github.com/Kuromaro/manga-viewer/releases/download/v2.18.0/manga-viewer-v2.18.0-windows-x64.zip"
        ));
        assert!(is_trusted_update_url(
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/abc"
        ));
        assert!(!is_trusted_update_url("http://github.com/Kuromaro/manga-viewer"));
        assert!(!is_trusted_update_url("https://evil.example.com/setup.exe"));
        assert!(!is_trusted_update_url("https://github.com@evil.example.com/x"));
        assert!(!is_trusted_update_url("https://github.com:8443/x"));
    }

    #[test]
    fn parses_github_release_json_and_assets() {
        let sample = r####"{
            "tag_name": "v2.19.0",
            "html_url": "https://github.com/Kuromaro/manga-viewer/releases/tag/v2.19.0",
            "draft": false,
            "prerelease": false,
            "body": "### Changes\n- Added self update",
            "assets": [
                {
                    "name": "manga-viewer-v2.19.0-windows-x64-setup.exe",
                    "browser_download_url": "https://github.com/Kuromaro/manga-viewer/releases/download/v2.19.0/manga-viewer-v2.19.0-windows-x64-setup.exe",
                    "size": 1000
                },
                {
                    "name": "manga-viewer-v2.19.0-windows-x64.zip",
                    "browser_download_url": "https://github.com/Kuromaro/manga-viewer/releases/download/v2.19.0/manga-viewer-v2.19.0-windows-x64.zip",
                    "size": 2000
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/Kuromaro/manga-viewer/releases/download/v2.19.0/SHA256SUMS.txt",
                    "size": 214
                },
                {
                    "name": "untrusted-windows-x64.zip",
                    "browser_download_url": "https://evil.example.com/bad.zip",
                    "size": 999
                }
            ]
        }"####;

        let info = parse_github_release_json(sample).unwrap();
        assert_eq!(info.version, UpdateVersion::parse("2.19.0").unwrap());
        assert_eq!(info.installer.as_ref().unwrap().size, 1000);
        assert_eq!(
            info.portable.as_ref().unwrap().name,
            "manga-viewer-v2.19.0-windows-x64.zip"
        );
        assert_eq!(info.checksums.as_ref().unwrap().size, 214);
    }

    #[test]
    fn parses_sha256sums_lines() {
        let h1 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let h2 = "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789";
        let text = format!(
            "{h1}  manga-viewer-v2.19.0-windows-x64.zip\n{h2} *manga-viewer-v2.19.0-windows-x64-setup.exe\n"
        );
        assert_eq!(
            parse_sha256sums(&text, "manga-viewer-v2.19.0-windows-x64.zip").as_deref(),
            Some(h1)
        );
        assert_eq!(
            parse_sha256sums(&text, "manga-viewer-v2.19.0-windows-x64-setup.exe").as_deref(),
            Some(h2.to_ascii_lowercase().as_str())
        );
        assert!(parse_sha256sums(&text, "missing.zip").is_none());
    }

    #[test]
    fn extract_portable_zip_safe_skips_protected_files_and_extracts_docs() {
        let dir = tempdir().unwrap();
        let zip_path = dir.path().join("update.zip");
        let stage_dir = dir.path().join("stage");

        let file = File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("manga-viewer.exe", opts).unwrap();
        writer.write_all(b"NEW_EXE").unwrap();
        writer.start_file("README.md", opts).unwrap();
        writer.write_all(b"# Updated").unwrap();
        writer.start_file("settings.toml", opts).unwrap();
        writer.write_all(b"SHOULD_SKIP").unwrap();
        writer.start_file("cache/index.redb", opts).unwrap();
        writer.write_all(b"SHOULD_SKIP").unwrap();
        writer.start_file(".installed", opts).unwrap();
        writer.write_all(b"SHOULD_SKIP").unwrap();
        writer.finish().unwrap();

        let extracted = extract_portable_zip_safe(&zip_path, &stage_dir).unwrap();
        assert_eq!(extracted.len(), 2);
        assert!(stage_dir.join("manga-viewer.exe").exists());
        assert!(stage_dir.join("README.md").exists());
        assert!(!stage_dir.join("settings.toml").exists());
        assert!(!stage_dir.join("cache").exists());
        assert!(!stage_dir.join(".installed").exists());
    }

    #[test]
    fn extract_portable_zip_safe_rejects_traversal() {
        let dir = tempdir().unwrap();
        let zip_path = dir.path().join("bad.zip");
        let stage_dir = dir.path().join("stage");

        let file = File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("../evil.exe", opts).unwrap();
        writer.write_all(b"BAD").unwrap();
        writer.finish().unwrap();

        assert!(extract_portable_zip_safe(&zip_path, &stage_dir).is_err());
    }

    #[test]
    fn checks_auto_update_interval_and_skip_flag() {
        assert!(should_auto_check(None, 1_000));
        assert!(!should_auto_check(Some(1_000), 1_000 + 3_600));
        assert!(should_auto_check(
            Some(1_000),
            1_000 + AUTO_UPDATE_CHECK_INTERVAL_SECS
        ));

        let cur = UpdateVersion::parse("2.18.0").unwrap();
        let next = UpdateVersion::parse("2.19.0").unwrap();
        assert!(should_notify_update(next, cur, None));
        assert!(!should_notify_update(next, cur, Some("2.19.0")));
        assert!(!should_notify_update(next, cur, Some("v2.19.0")));
        assert!(should_notify_update(next, cur, Some("2.18.1")));
        assert!(!should_notify_update(cur, cur, None));
    }

    #[test]
    fn detects_channel_from_installed_marker() {
        let dir = tempdir().unwrap();
        assert_eq!(
            UpdateChannelKind::detect_from_exe_dir(dir.path()),
            UpdateChannelKind::Portable
        );
        fs::write(dir.path().join(".installed"), b"").unwrap();
        assert_eq!(
            UpdateChannelKind::detect_from_exe_dir(dir.path()),
            UpdateChannelKind::Installer
        );
    }

    #[test]
    fn manifest_round_trips_and_validates_urls() {
        let manifest = UpdateManifest {
            version: "2.19.0".to_string(),
            tag_name: "v2.19.0".to_string(),
            channel: UpdateChannelKind::Portable,
            asset_name: "manga-viewer-v2.19.0-windows-x64.zip".to_string(),
            asset_url: "https://github.com/Kuromaro/manga-viewer/releases/download/v2.19.0/manga-viewer-v2.19.0-windows-x64.zip".to_string(),
            asset_size: 12_345,
            checksums_url: "https://github.com/Kuromaro/manga-viewer/releases/download/v2.19.0/SHA256SUMS.txt".to_string(),
            html_url: "https://github.com/Kuromaro/manga-viewer/releases/tag/v2.19.0".to_string(),
            target_exe: PathBuf::from(r"C:\Apps\MangaViewer\manga-viewer.exe"),
            parent_pid: 4242,
            work_dir: PathBuf::from(r"C:\Temp\MangaViewerUpdate\v2.19.0"),
            is_dark: true,
            locale_ja: true,
        };
        let json = serde_json::to_string(&manifest).unwrap();
        let decoded: UpdateManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, manifest);
        assert!(decoded.validate().is_ok());

        let mut bad = manifest.clone();
        bad.asset_url = "http://evil.example.com/bad.zip".to_string();
        assert!(bad.validate().is_err());

        let mut bad_exe = manifest;
        bad_exe.target_exe = PathBuf::from(r"C:\Windows\System32\cmd.exe");
        assert!(bad_exe.validate().is_err());

        assert_eq!(sanitize_release_tag_dir("v2.19.0").unwrap(), "v2.19.0");
        assert!(sanitize_release_tag_dir("..").is_err());
        assert!(sanitize_release_tag_dir(".").is_err());
        assert!(sanitize_release_tag_dir("v1..2").is_err());
        assert!(sanitize_release_tag_dir("///").is_err());
    }

    #[test]
    fn apply_portable_files_updates_exe_and_docs_while_preserving_user_data() {
        let stage = tempdir().unwrap();
        let install = tempdir().unwrap();

        fs::write(install.path().join("manga-viewer.exe"), b"OLD_EXE").unwrap();
        fs::write(install.path().join("manga-updater.exe"), b"OLD_UPDATER").unwrap();
        fs::write(install.path().join("README.md"), b"OLD_README").unwrap();
        fs::write(install.path().join("settings.toml"), b"USER_SETTINGS").unwrap();
        fs::create_dir_all(install.path().join("cache")).unwrap();
        fs::write(install.path().join("cache/data.redb"), b"USER_CACHE").unwrap();

        fs::write(stage.path().join("manga-viewer.exe"), b"NEW_EXE").unwrap();
        fs::write(stage.path().join("manga-updater.exe"), b"NEW_UPDATER").unwrap();
        fs::write(stage.path().join("README.md"), b"NEW_README").unwrap();
        fs::write(stage.path().join("CHANGELOG.md"), b"NEW_CHANGELOG").unwrap();
        fs::write(stage.path().join("settings.toml"), b"OVERWRITE_ATTEMPT").unwrap();
        fs::create_dir_all(stage.path().join("cache")).unwrap();
        fs::write(stage.path().join("cache/data.redb"), b"OVERWRITE_ATTEMPT").unwrap();

        let updated = apply_portable_files_with_rollback(stage.path(), install.path()).unwrap();
        assert_eq!(updated.len(), 4);
        assert_eq!(fs::read(install.path().join("manga-viewer.exe")).unwrap(), b"NEW_EXE");
        assert_eq!(fs::read(install.path().join("manga-updater.exe")).unwrap(), b"NEW_UPDATER");
        assert_eq!(fs::read(install.path().join("README.md")).unwrap(), b"NEW_README");
        assert_eq!(fs::read(install.path().join("CHANGELOG.md")).unwrap(), b"NEW_CHANGELOG");
        assert_eq!(fs::read(install.path().join("settings.toml")).unwrap(), b"USER_SETTINGS");
        assert_eq!(fs::read(install.path().join("cache/data.redb")).unwrap(), b"USER_CACHE");
        assert!(!install.path().join("manga-viewer.exe.update_bak").exists());
    }

    #[test]
    fn apply_portable_files_rolls_back_when_copy_fails() {
        let stage = tempdir().unwrap();
        let install = tempdir().unwrap();

        // 正常に置換されるファイル
        fs::write(install.path().join("manga-viewer.exe"), b"OLD_EXE").unwrap();
        fs::write(stage.path().join("manga-viewer.exe"), b"NEW_EXE").unwrap();
        // 既存ディレクトリに同名ファイルが無い場合にコピー先がディレクトリだと失敗させるための競合
        fs::create_dir_all(stage.path().join("z_conflict/nested")).unwrap();
        fs::write(stage.path().join("z_conflict/nested/doc.md"), b"NEW").unwrap();
        // install 側に z_conflict をファイルとして作成し create_dir_all を失敗させる
        fs::write(install.path().join("z_conflict"), b"BLOCKER").unwrap();

        let err = apply_portable_files_with_rollback(stage.path(), install.path());
        assert!(err.is_err());
        // バックアップが復元され、旧ファイルが無傷で残ること
        assert_eq!(fs::read(install.path().join("manga-viewer.exe")).unwrap(), b"OLD_EXE");
        assert!(!install.path().join("manga-viewer.exe.update_bak").exists());
        assert!(install.path().join("z_conflict").is_file());
    }
}
