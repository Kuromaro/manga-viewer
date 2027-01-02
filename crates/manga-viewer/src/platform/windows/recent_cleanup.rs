//! 履歴フォルダの欠落検出とクリーンアップ

use std::path::{Path, PathBuf};

use manga_core::{normalize_folder_path, ConfigManager, LibraryManager};

/// 指定パスのドライブまたは UNC 共有がマウントされているか判定する
pub fn is_drive_available(path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::path::{Component, Prefix};
        for c in path.components() {
            if let Component::Prefix(prefix_comp) = c {
                match prefix_comp.kind() {
                    Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                        let root = format!("{}:\\", letter as char);
                        return Path::new(&root).exists();
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        let root = format!(
                            r"\\{}\{}",
                            server.to_string_lossy(),
                            share.to_string_lossy()
                        );
                        return Path::new(&root).exists();
                    }
                    _ => {}
                }
            }
        }
    }
    true
}

/// 履歴フォルダ群から削除済み（かつドライブ接続中）のパスを抽出する（UNC・リモートドライブはタイムアウト回避のため先行除外）
pub fn find_missing_recent_folders(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    for path in paths {
        if manga_core::is_network_path(path) {
            continue;
        }
        if !is_drive_available(path) {
            continue;
        }
        if !path.is_dir() {
            missing.push(path.clone());
        }
    }
    missing
}

/// 検出された欠落フォルダを履歴から除外し、削除すべきキャッシュ DB パス一覧を返す（ディスク I/O なし）
pub fn apply_missing_recent_folders_cleanup_memory(
    config_manager: &mut ConfigManager,
    missing: &[PathBuf],
) -> Option<Vec<PathBuf>> {
    if missing.is_empty() {
        return None;
    }
    let cache_dir = config_manager.effective_cache_dir();
    let missing_keys: Vec<String> = missing.iter().map(|p| normalize_folder_path(p)).collect();

    let cfg = config_manager.config_mut();
    let before = cfg.recent_folders.len();
    cfg.recent_folders.retain(|entry| {
        let key = normalize_folder_path(&entry.path);
        !missing_keys.contains(&key)
    });
    if cfg.recent_folders.len() == before {
        return None;
    }

    if let Some(ref last) = cfg.last_opened_folder {
        let last_key = normalize_folder_path(last);
        if missing_keys.contains(&last_key) {
            cfg.last_opened_folder = cfg.recent_folders.first().map(|e| e.path.clone());
        }
    }

    let db_paths = missing
        .iter()
        .map(|path| LibraryManager::get_folder_cache_file(&cache_dir, path))
        .collect();
    Some(db_paths)
}
