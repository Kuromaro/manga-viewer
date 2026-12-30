#[path = "../../common_winhttp.rs"]
mod common_winhttp;

use std::path::Path;
use std::sync::atomic::AtomicBool;

const UPDATER_USER_AGENT: &str = "MangaViewerUpdater/1.0";

pub fn download_to_file(
    url: &str,
    dest_path: &Path,
    max_bytes: u64,
    cancel_flag: &AtomicBool,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    common_winhttp::download_to_file(
        UPDATER_USER_AGENT,
        url,
        dest_path,
        max_bytes,
        cancel_flag,
        on_progress,
    )
}

pub use common_winhttp::open_url_in_browser;
