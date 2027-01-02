//! Windows 標準 WinHTTP ヘルパーモジュール（アップデート確認・ダウンロード・ブラウザ起動）。

use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::sync::atomic::AtomicBool;

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{append_part_suffix, resolve_redirect_url};

    use manga_core::{is_trusted_update_url, parse_trusted_https_url};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_CUSTOM,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    const MAX_REDIRECTS: usize = 5;
    const MAX_HEADER_BYTES: u32 = 32 * 1024;

    struct WinHttpHandle(*mut c_void);

    impl WinHttpHandle {
        fn is_null(&self) -> bool {
            self.0.is_null()
        }
    }

    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: 有効な HINTERNET ハンドルを 1 度だけ解放する。
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    use crate::platform::windows::to_wide_null;

    fn query_status_code(request: *mut c_void) -> Result<u32, String> {
        let mut status: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut size,
                std::ptr::null_mut(),
            )
            .map_err(|e| format!("WinHttpQueryHeaders(status) failed: {e}"))?;
        }
        Ok(status)
    }

    /// 任意のヘッダー文字列を動的バッファ拡張（`ERROR_INSUFFICIENT_BUFFER` 対応）付きで取得する
    fn query_header_string(
        request: *mut c_void,
        info_level: u32,
        name: Option<&str>,
    ) -> Option<String> {
        let name_wide = name.map(to_wide_null);
        let name_ptr = match &name_wide {
            Some(w) => PCWSTR(w.as_ptr()),
            None => PCWSTR::null(),
        };

        let mut byte_len: u32 = 512;
        for _ in 0..3 {
            let u16_cap = (byte_len as usize).div_ceil(2).max(1);
            let mut buf = vec![0u16; u16_cap];
            let mut actual_bytes = (buf.len() * 2) as u32;
            let res = unsafe {
                WinHttpQueryHeaders(
                    request,
                    info_level,
                    name_ptr,
                    Some(buf.as_mut_ptr() as *mut c_void),
                    &mut actual_bytes,
                    std::ptr::null_mut(),
                )
            };
            match res {
                Ok(()) => {
                    let u16_len = ((actual_bytes as usize) / 2).min(buf.len());
                    let s = String::from_utf16_lossy(&buf[..u16_len])
                        .trim_end_matches('\0')
                        .trim()
                        .to_string();
                    return (!s.is_empty()).then_some(s);
                }
                Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() => {
                    if actual_bytes == 0 || actual_bytes > MAX_HEADER_BYTES {
                        return None;
                    }
                    byte_len = actual_bytes.saturating_add(2);
                }
                Err(_) => return None,
            }
        }
        None
    }

    fn query_content_length(request: *mut c_void) -> Option<u64> {
        query_header_string(request, WINHTTP_QUERY_CONTENT_LENGTH, None)?
            .parse::<u64>()
            .ok()
    }

    pub struct HttpResponse {
        pub status: u32,
        pub etag: Option<String>,
        pub content_length: Option<u64>,
        // Drop 順を request -> connect -> session にする（WinHTTP 推奨の解放順）
        request: WinHttpHandle,
        _connect: WinHttpHandle,
        _session: WinHttpHandle,
    }

    pub fn open_https_get(
        user_agent: &str,
        initial_url: &str,
        extra_headers: &str,
    ) -> Result<HttpResponse, String> {
        let ua_w = to_wide_null(user_agent);
        let session = WinHttpHandle(unsafe {
            WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        });
        if session.is_null() {
            return Err("Failed to initialize WinHTTP session".to_string());
        }
        unsafe {
            let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
        }

        let mut current_url = initial_url.to_string();
        let initial_host = parse_trusted_https_url(initial_url)
            .ok()
            .map(|(h, _, _)| h.to_ascii_lowercase());
        let headers_w = if extra_headers.is_empty() {
            None
        } else {
            Some(to_wide_null(extra_headers))
        };

        for _ in 0..=MAX_REDIRECTS {
            let (host, port, path) = parse_trusted_https_url(&current_url)?;
            let is_same_origin = initial_host
                .as_deref()
                .is_some_and(|orig| orig == host.to_ascii_lowercase());
            let host_w = to_wide_null(&host);
            let path_w = to_wide_null(&path);
            let verb_w = to_wide_null("GET");

            let connect = WinHttpHandle(unsafe {
                WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0)
            });
            if connect.is_null() {
                return Err(format!("Failed to connect to {host}"));
            }

            let request = WinHttpHandle(unsafe {
                WinHttpOpenRequest(
                    connect.0,
                    PCWSTR(verb_w.as_ptr()),
                    PCWSTR(path_w.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                )
            });
            if request.is_null() {
                return Err("Failed to open HTTPS request".to_string());
            }

            // リダイレクト先を毎回ホワイトリスト検証するため自動リダイレクトを無効化する
            let disable_feature: u32 = WINHTTP_DISABLE_REDIRECTS;
            unsafe {
                WinHttpSetOption(
                    Some(request.0),
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    Some(std::slice::from_raw_parts(
                        &disable_feature as *const u32 as *const u8,
                        std::mem::size_of::<u32>(),
                    )),
                )
                .map_err(|e| format!("Failed to disable automatic HTTP redirects: {e}"))?;
            }

            // 別ホストへのリダイレクト時は追加ヘッダー（将来の認証ヘッダー等）を送らない
            let headers_slice = if is_same_origin {
                headers_w.as_deref()
            } else {
                None
            };
            unsafe {
                WinHttpSendRequest(
                    request.0,
                    headers_slice.map(|h| &h[..h.len().saturating_sub(1)]),
                    None,
                    0,
                    0,
                    0,
                )
                .map_err(|e| format!("HTTPS request failed: {e}"))?;
                WinHttpReceiveResponse(request.0, std::ptr::null_mut())
                    .map_err(|e| format!("Failed to receive HTTPS response: {e}"))?;
            }

            let status = query_status_code(request.0)?;
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let raw_location = query_header_string(request.0, WINHTTP_QUERY_LOCATION, None)
                    .ok_or_else(|| "Redirect response missing Location header".to_string())?;
                let next_url = resolve_redirect_url(&host, &raw_location)?;
                if !is_trusted_update_url(&next_url) {
                    return Err(format!("Blocked redirect to untrusted URL: {next_url}"));
                }
                current_url = next_url;
                continue;
            }

            let etag = query_header_string(request.0, WINHTTP_QUERY_CUSTOM, Some("ETag"));
            let content_length = query_content_length(request.0);
            return Ok(HttpResponse {
                status,
                etag,
                content_length,
                request,
                _connect: connect,
                _session: session,
            });
        }

        Err("Too many redirects while contacting update server".to_string())
    }

    pub fn read_response_to_vec(resp: &HttpResponse, max_bytes: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let mut available: u32 = 0;
            unsafe {
                WinHttpQueryDataAvailable(resp.request.0, &mut available)
                    .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
            }
            if available == 0 {
                break;
            }
            let to_read = (available as usize).min(64 * 1024);
            if out.len().saturating_add(to_read) > max_bytes {
                return Err("Response exceeded maximum allowed size".to_string());
            }
            let start = out.len();
            out.resize(start + to_read, 0);
            let mut read_bytes: u32 = 0;
            unsafe {
                WinHttpReadData(
                    resp.request.0,
                    out[start..].as_mut_ptr() as *mut c_void,
                    to_read as u32,
                    &mut read_bytes,
                )
                .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
            }
            out.truncate(start + read_bytes as usize);
            if read_bytes == 0 {
                break;
            }
        }
        Ok(out)
    }

    pub fn download_to_file(
        user_agent: &str,
        url: &str,
        dest_path: &Path,
        max_bytes: u64,
        cancel_flag: &AtomicBool,
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<(), String> {
        let resp = open_https_get(user_agent, url, "")?;
        if resp.status != 200 {
            return Err(format!("Download failed with HTTP {}", resp.status));
        }
        if let Some(len) = resp.content_length {
            if len > max_bytes {
                return Err("Update file exceeds maximum allowed size".to_string());
            }
        }
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create directory: {e}"))?;
        }
        let part_path = append_part_suffix(dest_path);
        let mut file = File::create(&part_path)
            .map_err(|e| format!("Failed to create temp file: {e}"))?;
        let mut downloaded: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];

        let copy_res: Result<(), String> = (|| {
            loop {
                if cancel_flag.load(Ordering::SeqCst) {
                    return Err("Cancelled".to_string());
                }
                let mut available: u32 = 0;
                unsafe {
                    WinHttpQueryDataAvailable(resp.request.0, &mut available)
                        .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
                }
                if available == 0 {
                    break;
                }
                let to_read = (available as usize).min(buf.len());
                let mut read_bytes: u32 = 0;
                unsafe {
                    WinHttpReadData(
                        resp.request.0,
                        buf.as_mut_ptr() as *mut c_void,
                        to_read as u32,
                        &mut read_bytes,
                    )
                    .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
                }
                if read_bytes == 0 {
                    break;
                }
                let next_total = downloaded.saturating_add(read_bytes as u64);
                if next_total > max_bytes {
                    return Err("Update file exceeded maximum allowed size".to_string());
                }
                file.write_all(&buf[..read_bytes as usize])
                    .map_err(|e| format!("Failed to write update file: {e}"))?;
                downloaded = next_total;
                on_progress(downloaded, resp.content_length);
            }
            file.flush()
                .map_err(|e| format!("Failed to flush update file: {e}"))?;
            Ok(())
        })();

        drop(file);
        if let Err(err) = copy_res {
            let _ = fs::remove_file(&part_path);
            return Err(err);
        }
        if dest_path.exists() {
            let _ = fs::remove_file(dest_path);
        }
        fs::rename(&part_path, dest_path)
            .map_err(|e| format!("Failed to finalize downloaded file: {e}"))?;
        Ok(())
    }

    pub fn open_url_in_browser(url: &str) -> Result<(), String> {
        if !is_trusted_update_url(url) {
            return Err(format!("Blocked untrusted URL: {url}"));
        }
        let op = to_wide_null("open");
        let url_w = to_wide_null(url);
        let res = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(op.as_ptr()),
                PCWSTR(url_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res.0 as isize) <= 32 {
            Err("Failed to open browser".to_string())
        } else {
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod win_impl {
    use super::*;

    pub struct HttpResponse {
        pub status: u32,
        pub etag: Option<String>,
        pub content_length: Option<u64>,
    }

    pub fn open_https_get(
        _user_agent: &str,
        _initial_url: &str,
        _extra_headers: &str,
    ) -> Result<HttpResponse, String> {
        Err("Updates are only supported on Windows".to_string())
    }

    pub fn read_response_to_vec(_resp: &HttpResponse, _max_bytes: usize) -> Result<Vec<u8>, String> {
        Err("Updates are only supported on Windows".to_string())
    }

    pub fn download_to_file(
        _user_agent: &str,
        _url: &str,
        _dest_path: &Path,
        _max_bytes: u64,
        _cancel_flag: &AtomicBool,
        _on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<(), String> {
        Err("Updates are only supported on Windows".to_string())
    }

    pub fn open_url_in_browser(_url: &str) -> Result<(), String> {
        Err("Opening browser is only supported on Windows".to_string())
    }
}

pub use win_impl::{download_to_file, open_https_get, open_url_in_browser, read_response_to_vec};

fn resolve_redirect_url(current_host: &str, raw_location: &str) -> Result<String, String> {
    if raw_location.starts_with("//") {
        return Err(format!(
            "Rejected protocol-relative redirect Location: {raw_location}"
        ));
    }
    if raw_location.starts_with('/') {
        Ok(format!("https://{current_host}{raw_location}"))
    } else {
        Ok(raw_location.to_string())
    }
}

fn append_part_suffix(dest_path: &Path) -> PathBuf {
    let mut os = dest_path.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_redirect_url_rejects_protocol_relative_and_keeps_host() {
        assert_eq!(
            resolve_redirect_url("github.com", "/Kuromaro/manga-viewer/releases").unwrap(),
            "https://github.com/Kuromaro/manga-viewer/releases"
        );
        assert!(resolve_redirect_url("github.com", "//evil.example.com/x").is_err());
        assert_eq!(
            resolve_redirect_url("github.com", "https://objects.githubusercontent.com/abc").unwrap(),
            "https://objects.githubusercontent.com/abc"
        );
        for bad in [
            "http://github.com/Kuromaro/manga-viewer/releases/download/v1/a.zip",
            "javascript:alert(1)",
            "file:///C:/Windows/System32/cmd.exe",
            "https://evil.example.com/a.zip",
            "https://github.com/Kuromaro/manga-viewer-evil/releases/download/v1/a.zip",
        ] {
            let resolved = resolve_redirect_url("github.com", bad).unwrap();
            assert!(
                !manga_core::is_trusted_update_url(&resolved),
                "untrusted redirect URL must be rejected: {resolved}"
            );
        }
    }

    #[test]
    fn append_part_suffix_preserves_original_extension() {
        assert_eq!(
            append_part_suffix(Path::new("app.exe")),
            PathBuf::from("app.exe.part")
        );
        assert_eq!(
            append_part_suffix(Path::new("app.zip")),
            PathBuf::from("app.zip.part")
        );
        assert_ne!(
            append_part_suffix(Path::new("app.exe")),
            append_part_suffix(Path::new("app.zip"))
        );
    }
}
