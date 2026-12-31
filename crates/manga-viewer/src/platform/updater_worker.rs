use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use manga_core::{
    apply_portable_files_with_rollback, compute_file_sha256, extract_portable_zip_safe,
    parse_sha256sums, UpdateChannelKind, UpdateManifest, MAX_CHECKSUMS_BYTES,
    MAX_UPDATE_ASSET_BYTES,
};

use super::updater::CURRENT_APP_VERSION;
use super::winhttp::download_to_file;

const WAIT_PARENT_TIMEOUT_MS: u32 = 30_000;

/// ワーカースレッドからアップデーター GPUI ウィンドウへ送信する状態イベント
#[derive(Debug, Clone)]
pub(super) enum WorkerEvent {
    WaitingForExit,
    Downloading {
        downloaded: u64,
        total: Option<u64>,
        speed_bps: f64,
    },
    Verifying,
    Applying,
    Succeeded,
    Cancelled,
    Failed(String),
}

#[cfg(windows)]
fn wait_for_process_exit(
    pid: u32,
    timeout_ms: u32,
    cancel_flag: &AtomicBool,
) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

    if pid == 0 || pid == std::process::id() {
        return Ok(());
    }
    // SAFETY: 対象 PID がすでに終了している場合は OpenProcess が Err を返すため正常終了扱いとする。
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return Ok(());
    };
    let start = Instant::now();
    let timeout = Duration::from_millis(timeout_ms as u64);
    let result = loop {
        if cancel_flag.load(Ordering::SeqCst) {
            break Err("Cancelled".to_string());
        }
        let wait_res = unsafe { WaitForSingleObject(handle, 200) };
        if wait_res == WAIT_OBJECT_0 {
            break Ok(());
        }
        if wait_res != WAIT_TIMEOUT {
            break Err("Failed while waiting for Manga Viewer to exit".to_string());
        }
        if start.elapsed() >= timeout {
            break Err(format!(
                "Timed out waiting for Manga Viewer (PID {pid}) to exit"
            ));
        }
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

#[cfg(not(windows))]
fn wait_for_process_exit(
    _pid: u32,
    _timeout_ms: u32,
    _cancel_flag: &AtomicBool,
) -> Result<(), String> {
    Ok(())
}

/// 元の `manga-viewer.exe` を起動する
pub(super) fn relaunch_main_app(target_exe: &Path) -> Result<(), String> {
    Command::new(target_exe)
        .spawn()
        .map_err(|e| format!("Failed to relaunch {}: {e}", target_exe.display()))?;
    Ok(())
}

fn write_error_log(work_dir: &Path, message: &str) {
    let _ = fs::create_dir_all(work_dir);
    let _ = fs::write(work_dir.join("update-error.log"), message);
}

/// マニフェストに従って待機・ダウンロード・検証・適用・再起動を実行する
pub(super) fn run_update_sequence(
    manifest: &UpdateManifest,
    cancel_flag: &AtomicBool,
    tx: &flume::Sender<WorkerEvent>,
) {
    let emit = |ev: WorkerEvent| {
        let _ = tx.try_send(ev);
    };

    if let Err(err) = manifest.validate() {
        write_error_log(&manifest.work_dir, &err);
        emit(WorkerEvent::Failed(err));
        return;
    }

    // 1. 本体アプリ終了待ち（即時キャンセル対応）
    emit(WorkerEvent::WaitingForExit);
    if let Err(err) =
        wait_for_process_exit(manifest.parent_pid, WAIT_PARENT_TIMEOUT_MS, cancel_flag)
    {
        if err == "Cancelled" {
            emit(WorkerEvent::Cancelled);
        } else {
            write_error_log(&manifest.work_dir, &err);
            emit(WorkerEvent::Failed(err));
        }
        return;
    }

    if let Err(err) = fs::create_dir_all(&manifest.work_dir) {
        let msg = format!("Failed to create work directory: {err}");
        write_error_log(&manifest.work_dir, &msg);
        emit(WorkerEvent::Failed(msg));
        return;
    }

    let user_agent = format!("MangaViewerUpdater/{CURRENT_APP_VERSION}");

    // 2. SHA256SUMS.txt 取得
    let initial_total = (manifest.asset_size > 0).then_some(manifest.asset_size);
    emit(WorkerEvent::Downloading {
        downloaded: 0,
        total: initial_total,
        speed_bps: 0.0,
    });
    let sums_path = manifest.work_dir.join("SHA256SUMS.txt");
    if let Err(err) = download_to_file(
        &user_agent,
        &manifest.checksums_url,
        &sums_path,
        MAX_CHECKSUMS_BYTES,
        cancel_flag,
        |_, _| {},
    ) {
        if err == "Cancelled" {
            emit(WorkerEvent::Cancelled);
        } else {
            write_error_log(&manifest.work_dir, &err);
            emit(WorkerEvent::Failed(err));
        }
        return;
    }
    let sums_text = match fs::read_to_string(&sums_path) {
        Ok(t) => t,
        Err(e) => {
            let msg = format!("Failed to read SHA256SUMS.txt: {e}");
            write_error_log(&manifest.work_dir, &msg);
            emit(WorkerEvent::Failed(msg));
            return;
        }
    };
    let expected_hash = match parse_sha256sums(&sums_text, &manifest.asset_name) {
        Some(h) => h,
        None => {
            let msg = format!("SHA-256 entry not found for {}", manifest.asset_name);
            write_error_log(&manifest.work_dir, &msg);
            emit(WorkerEvent::Failed(msg));
            return;
        }
    };

    // 3. 本体アセットをダウンロード（120ms スロットル + EMA 速度計算）
    let asset_path = manifest.work_dir.join(&manifest.asset_name);
    let mut last_tick = Instant::now();
    let mut last_bytes: u64 = 0;
    let mut ema_speed: f64 = 0.0;

    let dl_res = download_to_file(
        &user_agent,
        &manifest.asset_url,
        &asset_path,
        MAX_UPDATE_ASSET_BYTES,
        cancel_flag,
        |downloaded, content_len| {
            let total = content_len.or(initial_total);
            let now = Instant::now();
            let elapsed = now.duration_since(last_tick);
            let finished = total.is_some_and(|t| downloaded >= t);
            if finished || elapsed >= Duration::from_millis(120) {
                let dt = elapsed.as_secs_f64();
                if dt > 0.01 {
                    let delta = downloaded.saturating_sub(last_bytes) as f64;
                    let inst = delta / dt;
                    ema_speed = if ema_speed <= 0.0 {
                        inst
                    } else {
                        ema_speed * 0.7 + inst * 0.3
                    };
                }
                last_tick = now;
                last_bytes = downloaded;
                emit(WorkerEvent::Downloading {
                    downloaded,
                    total,
                    speed_bps: ema_speed,
                });
            }
        },
    );
    if let Err(err) = dl_res {
        if err == "Cancelled" {
            emit(WorkerEvent::Cancelled);
        } else {
            write_error_log(&manifest.work_dir, &err);
            emit(WorkerEvent::Failed(err));
        }
        return;
    }

    // 4. SHA-256 検証
    emit(WorkerEvent::Verifying);
    let actual_hash = match compute_file_sha256(&asset_path) {
        Ok(h) => h,
        Err(e) => {
            let msg = format!("Failed to compute SHA-256: {e}");
            write_error_log(&manifest.work_dir, &msg);
            emit(WorkerEvent::Failed(msg));
            return;
        }
    };
    if actual_hash != expected_hash {
        let _ = fs::remove_file(&asset_path);
        let msg = "SHA-256 verification failed. Downloaded file was discarded.".to_string();
        write_error_log(&manifest.work_dir, &msg);
        emit(WorkerEvent::Failed(msg));
        return;
    }

    // 5. 更新適用
    emit(WorkerEvent::Applying);
    let apply_res: Result<(), String> = match manifest.channel {
        UpdateChannelKind::Installer => apply_installer_silent(&asset_path),
        UpdateChannelKind::Portable => apply_portable_package(&asset_path, manifest),
    };
    if let Err(err) = apply_res {
        write_error_log(&manifest.work_dir, &err);
        emit(WorkerEvent::Failed(err));
        return;
    }

    // 6. 再起動
    if let Err(err) = relaunch_main_app(&manifest.target_exe) {
        write_error_log(&manifest.work_dir, &err);
        emit(WorkerEvent::Failed(err));
        return;
    }

    emit(WorkerEvent::Succeeded);
}

#[cfg(windows)]
fn apply_installer_silent(setup_exe: &Path) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn to_wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    let verb = to_wide_null(OsStr::new("open"));
    let file = to_wide_null(setup_exe.as_os_str());
    let params = to_wide_null(OsStr::new("/SILENT /CLOSEAPPLICATIONS /NORESTART"));

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    // ShellExecuteExW を使うことで、UAC 昇格が必要な場合も OS が適切にダイアログを提示する
    unsafe {
        ShellExecuteExW(&mut sei)
            .map_err(|e| format!("Failed to launch installer (or elevation cancelled): {e}"))?;
    }
    if sei.hProcess.is_invalid() {
        return Err("Installer process handle was invalid".to_string());
    }
    let wait_res = unsafe { WaitForSingleObject(sei.hProcess, INFINITE) };
    let mut exit_code: u32 = u32::MAX;
    let code_ok = unsafe { GetExitCodeProcess(sei.hProcess, &mut exit_code) };
    unsafe {
        let _ = CloseHandle(sei.hProcess);
    }
    if wait_res != WAIT_OBJECT_0 {
        return Err("Failed while waiting for installer to complete".to_string());
    }
    code_ok.map_err(|e| format!("Failed to read installer exit code: {e}"))?;
    if exit_code == 0 {
        Ok(())
    } else {
        Err(format!("Installer exited with code {exit_code}"))
    }
}

#[cfg(not(windows))]
fn apply_installer_silent(_setup_exe: &Path) -> Result<(), String> {
    Err("Installer execution is only supported on Windows".to_string())
}

fn apply_portable_package(zip_path: &Path, manifest: &UpdateManifest) -> Result<(), String> {
    let install_dir = manifest
        .target_exe
        .parent()
        .ok_or_else(|| "Target executable parent directory not found".to_string())?;
    let stage_dir = manifest.work_dir.join("staged");
    extract_portable_zip_safe(zip_path, &stage_dir)?;
    apply_portable_files_with_rollback(&stage_dir, install_dir)?;
    Ok(())
}
