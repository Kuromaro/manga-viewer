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
    // 制御文字・空白・別リポジトリの拒否
    assert!(!is_trusted_update_url(
        "https://github.com/Kuromaro/manga-viewer/releases\r\nInjected: 1"
    ));
    assert!(!is_trusted_update_url(
        "https://github.com/Kuromaro/manga-viewer/releases\0"
    ));
    assert!(!is_trusted_update_url(
        "https://github.com/Kuromaro/manga-viewer/releases bad"
    ));
    assert!(!is_trusted_update_url("https://github.com/other/repo/releases"));
    assert!(!is_trusted_update_url(
        "https://api.github.com/repos/other/repo/releases/latest"
    ));
    assert!(!is_trusted_update_url("https://github.com?foo=bar"));
    assert!(is_trusted_update_url(
        "https://github.com/Kuromaro/manga-viewer?tab=readme-ov-file"
    ));
    assert_eq!(
        parse_trusted_https_url(
            "https://github.com/Kuromaro/manga-viewer/releases/latest?a=1#frag"
        )
        .unwrap(),
        (
            "github.com".to_string(),
            443,
            "/Kuromaro/manga-viewer/releases/latest?a=1".to_string()
        )
    );
}

#[test]
fn validates_path_strictly_within_root_and_manifest_temp_root() {
    let root = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let child = root.path().join("v2.21.0");
    fs::create_dir_all(&child).unwrap();

    assert!(is_path_strictly_within_root(&child, root.path()));
    assert!(is_path_strictly_within_root(
        &root.path().join("v2.22.0/manifest.json"),
        root.path()
    ));
    assert!(!is_path_strictly_within_root(root.path(), root.path()));
    assert!(!is_path_strictly_within_root(outside.path(), root.path()));
    assert!(!is_path_strictly_within_root(
        &root.path().join("../escape"),
        root.path()
    ));

    let mut manifest = UpdateManifest {
        version: "2.21.0".to_string(),
        tag_name: "v2.21.0".to_string(),
        channel: UpdateChannelKind::Portable,
        asset_name: "manga-viewer-v2.21.0-windows-x64.zip".to_string(),
        asset_url: "https://github.com/Kuromaro/manga-viewer/releases/download/v2.21.0/manga-viewer-v2.21.0-windows-x64.zip".to_string(),
        asset_size: 100,
        checksums_url: "https://github.com/Kuromaro/manga-viewer/releases/download/v2.21.0/SHA256SUMS.txt".to_string(),
        html_url: "https://github.com/Kuromaro/manga-viewer/releases/tag/v2.21.0".to_string(),
        target_exe: std::env::temp_dir().join("manga-viewer.exe"),
        parent_pid: 1,
        work_dir: child,
        is_dark: true,
        locale_ja: true,
    };
    assert!(manifest.validate_with_temp_root(root.path()).is_ok());

    manifest.work_dir = outside.path().to_path_buf();
    let err = manifest.validate_with_temp_root(root.path()).unwrap_err();
    assert!(
        err.contains("outside"),
        "expected outside-temp-root error, got: {err}"
    );
}

#[test]
fn compute_sha256_and_extract_from_same_reader() {
    use std::io::{Seek, SeekFrom};
    let dir = tempdir().unwrap();
    let zip_path = dir.path().join("single_handle.zip");
    let stage_dir = dir.path().join("stage");
    {
        let file = File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("manga-viewer.exe", opts).unwrap();
        writer.write_all(b"SINGLE_HANDLE_EXE").unwrap();
        writer.finish().unwrap();
    }
    let expected = compute_file_sha256(&zip_path).unwrap();
    let mut handle = File::open(&zip_path).unwrap();
    assert_eq!(compute_sha256_from_reader(&mut handle).unwrap(), expected);
    handle.seek(SeekFrom::Start(0)).unwrap();
    let extracted = extract_portable_zip_safe_from_reader(handle, &stage_dir).unwrap();
    assert_eq!(extracted.len(), 1);
    assert_eq!(
        fs::read(stage_dir.join("manga-viewer.exe")).unwrap(),
        b"SINGLE_HANDLE_EXE"
    );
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
fn extract_portable_zip_safe_rejects_too_many_entries() {
    let dir = tempdir().unwrap();
    let zip_path = dir.path().join("many.zip");
    let stage_dir = dir.path().join("stage");

    let file = File::create(&zip_path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default();
    writer.start_file("manga-viewer.exe", opts).unwrap();
    writer.write_all(b"EXE").unwrap();
    for i in 0..MAX_UPDATE_ZIP_ENTRIES {
        writer.start_file(format!("empty_{i}.txt"), opts).unwrap();
    }
    writer.finish().unwrap();

    let err = extract_portable_zip_safe(&zip_path, &stage_dir).unwrap_err();
    assert!(err.contains("too many entries"), "unexpected err: {err}");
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
        target_exe: std::env::temp_dir().join("manga-viewer.exe"),
        parent_pid: 4242,
        work_dir: std::env::temp_dir().join("MangaViewerUpdate").join("v2.19.0"),
        is_dark: true,
        locale_ja: true,
    };
    let json = serde_json::to_string(&manifest).unwrap();
    let decoded: UpdateManifest = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, manifest);
    assert!(decoded.validate().is_ok());

    let mut bad = manifest.clone();
    bad.asset_url = "http://evil.example.com/bad.zip".to_string();
    let url_err = bad.validate().unwrap_err();
    assert!(
        url_err.to_ascii_lowercase().contains("url"),
        "expected untrusted URL error, got: {url_err}"
    );

    let mut bad_exe = manifest;
    bad_exe.target_exe = std::env::temp_dir().join("cmd.exe");
    let exe_err = bad_exe.validate().unwrap_err();
    assert!(
        exe_err.to_ascii_lowercase().contains("exe") || exe_err.to_ascii_lowercase().contains("target"),
        "expected invalid target_exe error, got: {exe_err}"
    );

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

    let err = apply_portable_files_with_rollback(stage.path(), install.path()).unwrap_err();
    assert!(
        err.to_ascii_lowercase().contains("failed"),
        "expected failure message, got: {err}"
    );
    // バックアップが復元され、旧ファイルが無傷で残ること
    assert_eq!(fs::read(install.path().join("manga-viewer.exe")).unwrap(), b"OLD_EXE");
    assert!(!install.path().join("manga-viewer.exe.update_bak").exists());
    assert!(install.path().join("z_conflict").is_file());
}

#[test]
fn extract_portable_zip_safe_rejects_size_limit_missing_exe_and_unsafe_paths() {
    use std::io::Cursor;

    let stage = tempdir().unwrap();
    let make_zip = |entries: &[(&str, &[u8])]| -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            for &(name, data) in entries {
                writer.start_file(name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        buf.into_inner()
    };

    // 1. 展開上限超過（一時ファイルが残らないこと）
    let oversized = make_zip(&[("manga-viewer.exe", &[b'A'; 64])]);
    let err = extract_portable_zip_safe_from_reader_with_limit(
        Cursor::new(&oversized),
        stage.path(),
        32,
    )
    .unwrap_err();
    assert!(err.contains("exceeds maximum allowed extracted size"), "got: {err}");
    assert!(!stage.path().join("manga-viewer.exe").exists());

    // 2. manga-viewer.exe 欠落
    let no_exe = make_zip(&[("README.md", b"hello")]);
    let err = extract_portable_zip_safe_from_reader(Cursor::new(&no_exe), stage.path())
        .unwrap_err();
    assert!(err.contains("does not contain manga-viewer.exe"), "got: {err}");

    // 3. 危険パス拒否（バックスラッシュ traversal / 先頭 / / ドライブ文字 / ADS / NUL）
    for bad_name in [
        r"..\evil.exe",
        "/abs.exe",
        "C:/evil.exe",
        "foo.exe:stream",
        "bad\0name.exe",
    ] {
        let zip_bytes = make_zip(&[("manga-viewer.exe", b"EXE"), (bad_name, b"BAD")]);
        let err = extract_portable_zip_safe_from_reader(Cursor::new(&zip_bytes), stage.path())
            .unwrap_err();
        assert!(
            err.contains("Unsafe zip entry path rejected"),
            "expected unsafe path error for {bad_name:?}, got: {err}"
        );
    }
}

#[test]
fn apply_portable_files_removes_newly_created_files_on_rollback() {
    let stage = tempdir().unwrap();
    let install = tempdir().unwrap();

    fs::write(stage.path().join("a_new_file.txt"), b"NEW_ONLY").unwrap();
    fs::create_dir_all(stage.path().join("z_conflict/nested")).unwrap();
    fs::write(stage.path().join("z_conflict/nested/doc.md"), b"NEW").unwrap();
    fs::write(install.path().join("z_conflict"), b"BLOCKER").unwrap();

    assert!(apply_portable_files_with_rollback(stage.path(), install.path()).is_err());
    assert!(
        !install.path().join("a_new_file.txt").exists(),
        "ロールバック時は新規作成したファイルも削除されるべき"
    );
}

#[test]
fn path_url_and_checksum_security_boundaries() {
    // 兄弟ディレクトリプレフィックスバイパス拒否
    let parent = tempdir().unwrap();
    let root = parent.path().join("upd");
    let sibling = parent.path().join("upd_evil");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&sibling).unwrap();
    assert!(!is_path_strictly_within_root(&sibling, &root));
    assert!(is_path_strictly_within_root(&root.join("v2"), &root));

    // URL プレフィックスバイパス拒否
    assert!(!is_trusted_update_url(
        "https://api.github.com/repos/Kuromaro/manga-viewer-evil/releases/latest"
    ));
    assert!(!is_trusted_update_url(
        "https://github.com/Kuromaro/manga-viewer-evil/releases/download/v1.0.0/a.zip"
    ));
    assert!(!is_trusted_update_url(
        "http://github.com/Kuromaro/manga-viewer/releases/download/v1.0.0/a.zip"
    ));

    // SHA256SUMS のコメント・./ プレフィックス・不正長/非16進数拒否
    let valid_hash = "a".repeat(64);
    let text = format!(
        "# comment line\n\n{valid_hash}  ./manga-viewer-v2.0.0-windows-x64.zip\n{}  bad.zip\nabcd  short.zip\n",
        "z".repeat(64)
    );
    assert_eq!(
        parse_sha256sums(&text, "manga-viewer-v2.0.0-windows-x64.zip"),
        Some(valid_hash)
    );
    assert_eq!(parse_sha256sums(&text, "bad.zip"), None);
    assert_eq!(parse_sha256sums(&text, "short.zip"), None);

    // draft / prerelease / 信頼外 html_url フォールバック
    let draft_json = r#"{"tag_name":"v9.9.9","draft":true,"prerelease":false,"html_url":"https://github.com/Kuromaro/manga-viewer/releases/tag/v9.9.9","assets":[]}"#;
    let draft_err = parse_github_release_json(draft_json).unwrap_err();
    assert!(draft_err.to_ascii_lowercase().contains("draft"), "got: {draft_err}");
    let pre_json = r#"{"tag_name":"v9.9.9","draft":false,"prerelease":true,"html_url":"https://github.com/Kuromaro/manga-viewer/releases/tag/v9.9.9","assets":[]}"#;
    let pre_err = parse_github_release_json(pre_json).unwrap_err();
    assert!(pre_err.to_ascii_lowercase().contains("prerelease"), "got: {pre_err}");
    let bad_html = r#"{"tag_name":"v9.9.9","draft":false,"prerelease":false,"html_url":"https://evil.example/fake","assets":[
        {"name":"manga-viewer-v9.9.9-windows-x64.zip","browser_download_url":"https://github.com/Kuromaro/manga-viewer/releases/download/v9.9.9/manga-viewer-v9.9.9-windows-x64.zip","size":100},
        {"name":"SHA256SUMS.txt","browser_download_url":"https://github.com/Kuromaro/manga-viewer/releases/download/v9.9.9/SHA256SUMS.txt","size":64}
    ]}"#;
    let rel = parse_github_release_json(bad_html).unwrap();
    assert!(
        rel.html_url.starts_with("https://github.com/Kuromaro/manga-viewer/"),
        "信頼外 html_url は安全な既定 URL へフォールバックすべき: {}",
        rel.html_url
    );

    // ドットセグメント・空セグメント・パーセントエンコード区切り文字による URL バイパス拒否
    for evil_url in [
        "https://github.com/Kuromaro/manga-viewer/../other/evil/releases/download/v1/a.zip",
        "https://github.com/Kuromaro/manga-viewer/./releases/download/v1/a.zip",
        "https://github.com/Kuromaro/manga-viewer//releases/download/v1/a.zip",
        "https://github.com/Kuromaro/manga-viewer/%2e%2e/other/evil/a.zip",
        "https://github.com/Kuromaro/manga-viewer/%2Fother/evil/a.zip",
        "https://api.github.com/repos/Kuromaro/manga-viewer/../other/repo/releases/latest",
        "https://api.github.com/repos/Kuromaro/manga-viewer/%2E%2E/other/repo",
        "https://github.com/Kuromaro/manga-viewer/foo%5cbar",
    ] {
        assert!(
            !is_trusted_update_url(evil_url),
            "bypass URL should be rejected: {evil_url}"
        );
    }

    // NTFS 末尾ドット・スペース正規化による保護パス回避の拒否
    assert!(is_protected_portable_rel_path(Path::new("settings.toml.")));
    assert!(is_protected_portable_rel_path(Path::new("settings.toml ")));
    assert!(is_protected_portable_rel_path(Path::new("cache./data.redb")));
    assert!(is_protected_portable_rel_path(Path::new(".installed.")));
    assert!(is_protected_portable_rel_path(Path::new("MangaViewerCache ./a")));
    assert!(!is_protected_portable_rel_path(Path::new("manga-viewer.exe")));

    // 未作成 root + 末尾重複区切り文字は root 自身なので拒否
    let uncreated_root = parent.path().join("uncreated_root");
    let dup_sep_root = PathBuf::from(format!("{}\\\\", uncreated_root.display()));
    assert!(!is_path_strictly_within_root(&dup_sep_root, &uncreated_root));
    assert!(!is_path_strictly_within_root(&uncreated_root, &uncreated_root));
    assert!(is_path_strictly_within_root(
        &uncreated_root.join("v2"),
        &uncreated_root
    ));

    // asset_name の ADS 文字 ':' を拒否
    let bad_manifest = UpdateManifest {
        asset_name: "manga-viewer.zip:ads".to_string(),
        ..valid_manifest_for_test(&root)
    };
    assert!(bad_manifest.validate().is_err());
}

fn valid_manifest_for_test(work_dir: &Path) -> UpdateManifest {
    UpdateManifest {
        version: "2.21.1".to_string(),
        tag_name: "v2.21.1".to_string(),
        channel: UpdateChannelKind::Portable,
        asset_name: "manga-viewer-v2.21.1-windows-x64.zip".to_string(),
        asset_url: "https://github.com/Kuromaro/manga-viewer/releases/download/v2.21.1/manga-viewer-v2.21.1-windows-x64.zip".to_string(),
        asset_size: 100,
        checksums_url: "https://github.com/Kuromaro/manga-viewer/releases/download/v2.21.1/SHA256SUMS.txt".to_string(),
        html_url: "https://github.com/Kuromaro/manga-viewer/releases/tag/v2.21.1".to_string(),
        target_exe: work_dir.join("manga-viewer.exe"),
        parent_pid: 1,
        work_dir: work_dir.join("v2.21.1"),
        is_dark: true,
        locale_ja: true,
    }
}
