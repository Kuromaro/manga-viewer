//! ネットワークパス（UNC パス / リモートドライブ）の判定ユーティリティ。

use std::path::Path;

/// 指定されたパスが UNC 形式（`\\server\share` または `//server/share`）かどうかを判定する。
///
/// 拡張長パス（`\\?\UNC\server\share`）も UNC パスとして扱い、
/// ローカル拡張長パス（`\\?\C:\...`）やデバイス名前空間（`\\.\...`）は `false` を返す。
pub fn is_unc_path(path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix_comp)) = path.components().next() {
            return match prefix_comp.kind() {
                Prefix::VerbatimUNC(server, share) => !server.is_empty() && !share.is_empty(),
                Prefix::UNC(server, share) => {
                    let server_s = server.to_string_lossy();
                    let share_s = share.to_string_lossy();
                    if server_s == "." || share_s.is_empty() {
                        false
                    } else if server_s == "?" {
                        if !share_s.eq_ignore_ascii_case("UNC") {
                            false
                        } else {
                            let normalized = path.to_string_lossy().replace('\\', "/");
                            let Some(rest) = normalized.strip_prefix("//") else {
                                return false;
                            };
                            if rest.starts_with('/') {
                                return false;
                            }
                            let mut parts = rest.split('/').filter(|p| !p.is_empty());
                            // "?", "UNC", server, share の 4 要素以上が必要
                            parts.nth(3).is_some()
                        }
                    } else {
                        true
                    }
                }
                Prefix::Verbatim(v) => {
                    if v.to_string_lossy().eq_ignore_ascii_case("UNC") {
                        let normalized = path.to_string_lossy().replace('\\', "/");
                        let Some(rest) = normalized.strip_prefix("//") else {
                            return false;
                        };
                        if rest.starts_with('/') {
                            return false;
                        }
                        is_unc_body(rest, '/')
                    } else {
                        false
                    }
                }
                Prefix::VerbatimDisk(_) | Prefix::DeviceNS(_) | Prefix::Disk(_) => false,
            };
        }
    }

    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix("//") {
        // "///" 以降で始まる POSIX ルートパスは UNC ではない
        if rest.starts_with('/') {
            return false;
        }
        return is_unc_body(rest, '/');
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(rest) = s.strip_prefix(r"\\") {
            if rest.starts_with('\\') {
                return false;
            }
            return is_unc_body(rest, '\\');
        }
    }

    false
}

fn is_unc_body(rest: &str, sep: char) -> bool {
    let mut parts = rest.split(sep).filter(|p| !p.is_empty());
    let (Some(server), Some(share)) = (parts.next(), parts.next()) else {
        return false;
    };
    if server == "?" {
        // "\\?\UNC\server\share" のように server と share の両方が必要
        return share.eq_ignore_ascii_case("UNC")
            && parts.next().is_some()
            && parts.next().is_some();
    }
    server != "."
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
        assert!(is_unc_path(Path::new(r"\\?\unc\nas\share\books")));
        assert!(is_unc_path(Path::new("//?/UNC/nas/share/books")));
        assert!(is_unc_path(Path::new("//?/unc/nas/share/books")));
        assert!(!is_unc_path(Path::new(r"\\?\UNC\nas")));
        assert!(!is_unc_path(Path::new("//?/UNC/nas")));
        assert!(!is_unc_path(Path::new("///nas/share/books")));
        assert!(!is_unc_path(Path::new(r"\\?\C:\Users\test\books")));
        assert!(!is_unc_path(Path::new("//?/C:/Users/test/books")));
        assert!(!is_unc_path(Path::new(r"\\.\pipe\manga_viewer")));
        assert!(!is_unc_path(Path::new("//./pipe/manga_viewer")));
        assert!(!is_unc_path(Path::new("//nas")));
        assert!(!is_unc_path(Path::new(r"C:\Users\test\books")));
        assert!(!is_unc_path(Path::new("relative/path")));
        assert!(!is_unc_body("?/UNC/nas", '/'));
        assert!(is_unc_body("?/unc/nas/share/book", '/'));
        assert!(!is_unc_body("?/C:/Users/test", '/'));
        assert!(!is_unc_body("./pipe/test", '/'));
        assert!(!is_unc_body("nas", '/'));
    }

    #[test]
    fn network_path_matches_unc() {
        assert!(is_network_path(Path::new(r"\\nas\share\book.zip")));
        assert!(is_network_path(Path::new("//nas/share/book.cbz")));
    }
}
