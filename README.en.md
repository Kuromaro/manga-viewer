# Manga Viewer

[日本語](README.md) | **English**

A fast, lightweight, low-overhead native manga and comic viewer optimized for Windows (supporting ZIP, CBZ, 7z, CB7, EPUB, PDF, MP4, M4V, and WebM).  
Built with **Rust + GPUI (DirectX 11)** and zero-copy archive processing, it launches instantly and runs smoothly even with large libraries and HDD storage.

<img src="docs/screenshot-shelf.jpg" width="600" alt="Manga Viewer shelf view">

---

## 🌟 Key Features

### 1. Fast, Low-Resource Design for Large Libraries & HDDs
- **Zero-copy memory mapping (`memmap2`), NAS-safe buffered reads, lazy indexing & instant release**  
  Opens large archives and PDFs quickly on local drives without exhausting memory. For ZIP files, only the Central Directory is parsed on open, and resources are released immediately in the background when returning to the shelf (`close_book`). On UNC paths and mapped network drives, it automatically switches to safe buffered reads (up to 512 MB) to prevent crashes during SMB disconnects.
- **On-demand viewport loading & progressive parallel thumbnails**  
  Uses a variable-column virtualized scrolling grid with fixed card width and centered alignment to handle tens of thousands of books while rendering only visible rows. Includes always-visible vertical overlay scrollbars (supporting drag and track click) across the shelf, settings modal, dropdowns, and dialogs. Uncached thumbnails are generated in a single pipeline reusing scanned metadata with a `Condvar` bounded queue, prioritizing visible and selected items (up to 64 books) with debouncing, displaying progress at the bottom-right, and updating progressively as they finish (with fallback cards on failure).
- **Bounded worker-pool prefetch & atomic book switching**  
  Prefetches adjacent pages using a bounded worker thread pool (4 workers, 6 pages ahead / 2 behind, automatic retry). When switching to the next/previous book, the previous view is kept on screen until the new cover is ready to prevent black-screen flicker.

### 2. Wide Format Support
- **ZIP (`.zip`) / CBZ (`.cbz`)**: Fast extraction with zero-copy mapping for standard comic archives.
- **7z (`.7z`) / CB7 (`.cb7`)**: Pure Rust extraction via `sevenz-rust2` (cover-first priority in solid archives, cancellation-friendly zapping, AES-256 / Bzip2 / PPMd support).
- **EPUB (`.epub`)**: Parses OPF manifests and spine order to display embedded images in the correct reading sequence.
- **PDF (`.pdf`)**: Pure Rust direct image stream extraction via `lopdf` (supports `/Rotate`, `/Indexed`, CMYK, `/SMask` alpha compositing, empty-password decryption, and two-pass low-memory thumbnail extraction for large PDFs).
- **Video files (`.mp4`, `.m4v`, `.webm`)**: Inline auto-loop playback (video-only; audio and seek bar UI are not yet supported) via Windows Media Foundation (WMF) for both standalone files and videos inside archives. Prefers D3D11VA hardware decoding with zero-copy shared textures for 4K/60fps and 10-bit HDR (PQ-to-SDR tone mapping) playback with high-resolution pacing and frame dropping, automatically falling back to software RGB32 playback when unavailable. Thumbnail generation prefers Pure Rust decoding (VP8 / VP9 / H.264) and falls back to WMF capture when needed.
- **pixiv Ugoira (`animation.json` / `ugoira.json`)**: Starts smooth auto-loop playback immediately with first-frame-first decoding, multithreaded parallel streaming, and GPU shared-texture rendering.

### 3. Smart Library Management, Search & Duplicate Detection
- **Windows natural sorting (`StrCmpLogicalW`) & per-folder preferences**: Matches Windows Explorer ordering and re-sorts immediately without rescanning. Shelf sort order and default view mode are remembered per folder with no history entry limit (defaulting to natural order and spread view for new folders).
- **Single-file KVS cache (`redb`) & portable-first storage**: Aggregates cache and metadata per folder into `<folder_hash>.redb`, with automatic cleanup of missing folders and protection for external drives. Defaults to portable mode (`settings.toml` / `cache/` beside the executable).
- **AND / NOT search, favorites, history & keyword extraction**: Supports space-separated AND and `-word` exclusion queries, favorites & search history dropdown, right-click keyword extraction (auto-copied to clipboard), and regex-capable excluded keywords.
- **Duplicate & similarity detection (`[Duplicate Check]`)**: Three-stage detection using file size, normalized title + author, and 64-bit cover dHash similarity, including a progress modal for batch thumbnail pre-generation.
- **Convenient file operations & multi-select**: Drag-and-drop import (move/copy) for all 9 supported formats, custom rename dialog (`F2`) with bracket suggestions (`[` / `(`), formatting helpers, and 64-step Undo/Redo, multi-selection (`Ctrl+Click` / `Shift+Click` / `Ctrl+A`) for batch renaming (replace, prefix/suffix, format all, common tag editing with live preview & two-phase conflict-free apply) and batch deletion, reveal in Explorer (`Ctrl+E`), and a delete confirmation dialog listing all target file names.

### 4. Comfortable Reading UI & Layout
- **Seamless center-gutter spread stage & front-matter detection**: Automatically displays covers, final pages, and landscape pages centered singly, and pads narrow right-side pages on the right edge. Supports `S` (advance 1 page), `V` (toggle spread / single page), and `T` (set current page as cover), saved per book.
- **Floating island pill HUD**: Top header bar unified with the shelf header (with fullscreen and close buttons) and bottom floating pill HUD (monospace page counter, RTL seek bar, settings flyout, tooltips with shortcuts), auto-hiding cursor while reading, and fast 85ms key-repeat page turning.
- **D3D11 shared-texture video/ugoira & O(1) Mitchell downsampling for still images (512 MiB budget)**: Renders D3D11VA video and ugoira via D3D11 shared textures (`PaintSurface`), while downscaling still images in their native `RGB8`/`L8` format to the physical stage size via SIMD Mitchell filtering before converting to `BGRA` for predictable O(1) memory and low peak RAM. Combined with lock-free Stored/Deflated ZIP caching, SIMD CRC32 (`crc32fast`) verification, single-pass decoding (`zune-jpeg` / `into_decoder()`), direct PDF decoding without PNG round-trips, zero-copy 7z decoding, and chunked dimension scanning, rapid page flipping and book switching stay responsive even on high-resolution manga (page cache limit: 24 pages / estimated 512 MiB).

### 5. Customization, About & Security
- **Native Windows 11 look (Mica / Mica Alt & integrated custom titlebar)**: Integrates the titlebar into the shelf header with native window dragging, Snap Layouts, and caption buttons. Choose between **Mica**, **Mica Alt**, or **Solid** backgrounds for the shelf, and customize the reader background color via presets (Black / Dark Gray / Gray / White) or a custom HEX value.
- **Instant-apply two-column settings modal**: Changes apply and persist immediately without a Save button (language, theme, window material, controls, excluded keywords), while cache directory changes ask for confirmation before clearing old caches. Supports switching display language between **System (auto-detect)**, **日本語 (Japanese)**, and **English** instantly, direct capture for keyboard/mouse/wheel bindings, theme selection (system-sync / dark / light), and an About / license viewer displaying dual and third-party OSS licenses.
- **Single-instance launch & CLI arguments**: Supports opening a folder or book directly via launch arguments, and forwards paths to the existing window (`WM_COPYDATA`) on duplicate launch.
- **Layered security hardening**: Zip bomb limits (200 MB for images/videos, 10 MB for metadata), path traversal and symlink prevention, strict extension allowlisting, and linear-time regex (`regex` crate) to prevent ReDoS.

---

## 📥 Download / Installation

Download either package from the GitHub **Releases** page:

### Installer (Recommended)
1. Download and run the latest `manga-viewer-v*-windows-x64-setup.exe`.
2. Choose **Current user only** (`%LOCALAPPDATA%\Programs`) or **All users** (`Program Files`) during setup.
   - Settings (`settings.toml`) and cache (`cache/`) are stored in `%LOCALAPPDATA%\MangaViewer`.
   - No file associations or shell context-menu entries are registered. Settings and cache are preserved on uninstall.

### Portable Archive
1. Download the latest `manga-viewer-v*-windows-x64.zip`.
2. Extract it to any folder and run `manga-viewer.exe`.
   - Settings (`settings.toml`) and cache (`cache/`) are stored next to the executable (falling back to `%LOCALAPPDATA%\MangaViewer` if the folder is not writable).

- **Windows SmartScreen notice**: Because release binaries are unsigned, Windows may show a "Windows protected your PC" prompt on first launch. After verifying the SHA-256 checksum (`SHA256SUMS.txt`), click **More info** → **Run anyway**.

### System Requirements
- Windows 10 / 11 (64-bit)
- [Microsoft Visual C++ Redistributable (x64)](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist) (required if you see a missing `VCRUNTIME140.dll` error on launch)

---

## 🎮 Controls (Default)

> You can customize all keyboard and mouse bindings directly in **Settings (⚙️) → Controls**.

### Keyboard (Reader)

| Key | Action |
| :--- | :--- |
| `←` / `Space` | **Next page** (Japanese right-to-left manga order) |
| `→` | **Previous page** |
| `S` | **Advance 1 page** (shifts spread pairing by one page) |
| `V` | **Toggle layout** (Spread ⇄ Single page; landscape images always display full-width) |
| `T` | **Set current page as cover thumbnail** |
| `↓` / `PageDown` | **Next book** |
| `↑` / `PageUp` | **Previous book** |
| `Home` / `End` | Jump to first / last page |
| `F11` | Toggle **Fullscreen** |
| `Esc` | **Return to shelf** |

### Keyboard (Shelf)

| Key | Action |
| :--- | :--- |
| `Arrow keys` / `PageUp` / `PageDown` / `Home` / `End` | Move card selection (hold `Shift` to extend range) |
| `Ctrl+A` | Select all visible books (`Esc` to clear multi-selection) |
| `Enter` / `Space` | Open selected book (while focused in search box, `Enter` confirms search and focuses the shelf) |
| `/` or `Ctrl+F` | Focus search box (select all) |
| `↓` / `↑` (in search box) | Show / navigate favorites & search history dropdown |
| `Esc` (in search box) | Close dropdown / clear query / unfocus |
| `F2` | Rename selected book (opens Batch Rename modal when multiple books are selected) |
| `Ctrl+E` | Show selected book in Windows Explorer |
| `Delete` | Delete selected book (opens batch delete confirmation when multiple books are selected) |
| `F5` | Rescan shelf (manual safety net; normally kept in sync automatically) |

### Keyboard (Dialogs)

| Key | Action |
| :--- | :--- |
| `Tab` / `Shift+Tab` / `Arrow keys` | Move focus across buttons, radio options, and text inputs (while rename suggestions are open, selects/applies a suggestion) |
| `Enter` / `Space` | Activate focused button or toggle radio option (`Enter` submits while focused in a text input) |
| `Esc` | Cancel / close modal (cancels generation during duplicate pre-generation) |

### Mouse (Default)

| Input | Action |
| :--- | :--- |
| `Left click` | Select book (shelf) / turn page on left/right 40% area (reader) |
| `Double click` | Open book (shelf) |
| `Right click` | Context menu (shelf; `Ctrl+Click` appends filter with AND) / **Return to shelf** (reader) |
| `Wheel down / up` | **Next / Previous page** (reader) |
| `Middle click` | Toggle **Fullscreen** (reader) |
| `Side button 1 (Back)` | **Previous book** (reader) |
| `Side button 2 (Forward)` | **Next book** (reader) |
| `Hover top / bottom edge` | Show header bar / floating pill HUD (reader) |

---

## 🛠️ Tech Stack

- **UI Framework**: `gpui 0.3.0` (fork: `Kuromaro/gpui`) / `gpui_renderer_d3d11` / `gpui_platform` (native DirectX 11 / shared-texture `PaintSurface` / DirectWrite rendering)
- **Core Engine (Rust / `manga-core`)**:
  - `redb` / `sha2`: Pure Rust embedded KVS for single-file cache, settings, and metadata persistence
  - `memmap2`: Zero-copy virtual memory mapping
  - `zip` (`deflate-flate2` / `flate2`) / `crc32fast`: ZIP / CBZ / EPUB archive parsing, low-contention fast extraction, and SIMD CRC32 verification
  - `sevenz-rust2`: Pure Rust 7z / CB7 archive parsing and extraction (AES-256 / Bzip2 / PPMd)
  - `lopdf`: Pure Rust PDF embedded image extraction and empty-password decryption
  - `image` / `fast_image_resize` / `zune-jpeg`: Image decoding, fast resizing, and JPEG encoding
  - `media` / `rust_h264` / `rvp9-decoder` / `windows` (Media Foundation): Video container parsing, frame decoding, and inline playback
  - `notify` / `notify-debouncer-mini`: Debounced filesystem watching
  - `Shlwapi.dll` (`StrCmpLogicalW`): Windows natural sorting

---

## 🚀 Development & Build

### Prerequisites
- Windows 10 / 11 (64-bit)
- [Rust](https://rustup.rs/) (latest stable toolchain)

### Run in Development
```powershell
cargo run -p manga-viewer
```

### Run Tests
```powershell
cargo test --workspace --locked
```
This runs unit and integration tests for `manga-core` as well as headless GPUI E2E tests for `manga-viewer` (`e2e_shelf`, `e2e_reader`, `e2e_settings`, `e2e_ui_components`). To run only the E2E suites:
```powershell
cargo test -p manga-viewer --tests --locked
```

### Build Release Binary (Portable Single `.exe`)
```powershell
cargo build --release -p manga-viewer --locked
```
After the build completes, the standalone executable with embedded icon is generated at `target/release/manga-viewer.exe`.

---

## 🤝 Contributing Policy
- **Pull Requests**: This repository does not currently accept external pull requests.
- **Issues**: Only **bug reports** are accepted. When reporting an issue, please include reproduction steps and environment details (such as Windows version and file format) if possible.
- **Forks & Modifications**: Since this project is dual-licensed under MIT OR Apache-2.0, you are free to fork, modify, and redistribute it in accordance with the license terms.

---

## 📄 License

This project is dual-licensed under either of:

- **MIT License** ([LICENSE-MIT](LICENSE-MIT) or https://opensource.org/licenses/MIT)
- **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE) or https://opensource.org/licenses/LICENSE-2.0)

Copyright (c) 2026 Kuromaro

### Third-Party Assets
- **UI Icons**: [Lucide](https://lucide.dev/) (ISC License; portions derived from [Feather](https://feathericons.com/), MIT License)
  - Copyright (c) for portions of Lucide are held by Cole Bemis 2013-2023 as part of Feather (MIT).
  - All other copyright (c) for Lucide are held by Lucide Contributors 2026.
