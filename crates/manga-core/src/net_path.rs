//! ネットワークパス（UNC パス / リモートドライブ）の判定ユーティリティ。

use std::path::Path;

/// 指定されたパスが UNC 形式（`\\server\share` または `//server/share`）かどうかを判定する。
///
/// 拡張長パス（`\\?\UNC\server\share`）も UNC パスとして扱う。
pub fn is_unc_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("\\\\") || s.starts_with("//")
}

/// 指定されたパスがネットワーク共有（UNC パスまたはマップ済みリモートドライブ）上にあるか判定する。
///
/// Windows ではドライブレター（例: `Z:\`）に対して `GetDriveTypeW` を呼び出し、
/// `DRIVE_REMOTE` (4) の場合に `true` を返す。
pub fn is_network_path(path: &Path) -> bool {
    if is_unc_path(path) {
        return true;
    }

    #[cfg(target_os = "windows")]
    {
        is_remote_drive_letter(path)
    }

    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg(target_os = "windows")]
fn is_remote_drive_letter(path: &Path) -> bool {
    use std::path::{Component, Prefix};

    const DRIVE_REMOTE: u32 = 4;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }

    for component in path.components() {
        if let Component::Prefix(prefix_comp) = component {
            let letter = match prefix_comp.kind() {
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) => return true,
                Prefix::Disk(l) | Prefix::VerbatimDisk(l) => l,
                _ => return false,
            };
            let root: [u16; 4] = [letter.to_ascii_uppercase() as u16, b':' as u16, b'\\' as u16, 0];
            // SAFETY: `root` は NULL 終端された有効な UTF-16 文字列であり、関数呼び出し中生存している。
            let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
            return drive_type == DRIVE_REMOTE;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_unc_paths() {
        assert!(is_unc_path(Path::new(r"\\nas\share\books")));
        assert!(is_unc_path(Path::new("//nas/share/books")));
        assert!(is_unc_path(Path::new(r"\\?\UNC\nas\share\books")));
        assert!(!is_unc_path(Path::new(r"C:\Users\test\books")));
        assert!(!is_unc_path(Path::new("relative/path")));
    }

    #[test]
    fn network_path_matches_unc() {
        assert!(is_network_path(Path::new(r"\\nas\share\book.zip")));
        assert!(is_network_path(Path::new("//nas/share/book.cbz")));
    }
}
