//! Windows 単一インスタンス制御と `WM_COPYDATA` 引数転送

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, EnumWindows, GetPropW, GetWindowLongPtrW, IsIconic,
    RemovePropW, SendMessageTimeoutW, SetForegroundWindow, SetPropW, SetWindowLongPtrW,
    ShowWindow, GWLP_WNDPROC, SMTO_ABORTIFHUNG, SMTO_NORMAL, SW_RESTORE, WM_COPYDATA,
    WM_NCDESTROY, WNDPROC,
};

use super::{find_own_main_window, to_wide_null, EnumSearchCtx};

const MUTEX_NAME: &str = "Local\\MangaViewerGpuiSingleInstance";
const INSTANCE_PROP_NAME: &str = "MangaViewerGpuiInstance";
const COPYDATA_MAGIC_PATH: usize = 0x4D56_4750;

static IPC_TX: OnceLock<flume::Sender<PathBuf>> = OnceLock::new();
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);

/// Windows の単一インスタンス制御ガード。
/// 既に起動中のインスタンスがある場合は既存ウィンドウを最前面へ復帰し、`None` を返す。
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    pub fn try_acquire(initial_arg: Option<&PathBuf>) -> Option<Self> {
        let wide_name = to_wide_null(MUTEX_NAME);
        // SAFETY: wide_name は NUL 終端された有効な UTF-16 スライス。
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide_name.as_ptr())) }.ok()?;
        // SAFETY: CreateMutexW 直後のエラーコードを確認するのみ。
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            notify_existing_instance(initial_arg);
            // SAFETY: 取得した重複ハンドルを閉じる。
            unsafe {
                let _ = CloseHandle(handle);
            }
            return None;
        }
        Some(Self { handle })
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: 所有しているミューテックスハンドルを解放する。
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

unsafe extern "system" fn enum_gpui_instance_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    static PROP_W: OnceLock<Vec<u16>> = OnceLock::new();
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumSearchCtx) };
    let prop_w = PROP_W.get_or_init(|| to_wide_null(INSTANCE_PROP_NAME));
    let prop = unsafe { GetPropW(hwnd, PCWSTR(prop_w.as_ptr())) };
    if !prop.is_invalid() && !prop.0.is_null() {
        ctx.found = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

fn find_existing_gpui_window() -> Option<HWND> {
    let mut ctx = EnumSearchCtx {
        target_pid: 0,
        found: HWND::default(),
    };
    // SAFETY: EnumWindows で GPUI プロパティを持つ既存ウィンドウのみを検索する。
    unsafe {
        let _ = EnumWindows(
            Some(enum_gpui_instance_proc),
            LPARAM(&mut ctx as *mut EnumSearchCtx as isize),
        );
    }
    if ctx.found == HWND::default() {
        None
    } else {
        Some(ctx.found)
    }
}

unsafe extern "system" fn copydata_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA && lparam.0 != 0 {
        // SAFETY: WM_COPYDATA の lparam は同期送信された有効な COPYDATASTRUCT ポインタ。
        let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
        if cds.dwData == COPYDATA_MAGIC_PATH
            && !cds.lpData.is_null()
            && cds.cbData > 0
            && cds.cbData <= 65536
            && cds.cbData % 2 == 0
        {
            let word_len = (cds.cbData as usize) / 2;
            let raw_bytes =
                unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) };
            let mut wide = Vec::with_capacity(word_len);
            for chunk in raw_bytes.as_chunks::<2>().0 {
                wide.push(u16::from_ne_bytes(*chunk));
            }
            while wide.last() == Some(&0) {
                wide.pop();
            }
            if !wide.is_empty() {
                let os = OsString::from_wide(&wide);
                if let Some(tx) = IPC_TX.get() {
                    let _ = tx.try_send(PathBuf::from(os));
                }
            }
            return LRESULT(1);
        }
    }
    if msg == WM_NCDESTROY {
        let prop_w = to_wide_null(INSTANCE_PROP_NAME);
        // SAFETY: ウィンドウ破棄時に設定済みプロパティを確実に解放する。
        unsafe {
            let _ = RemovePropW(hwnd, PCWSTR(prop_w.as_ptr()));
        }
    }
    let orig = ORIG_WNDPROC.load(Ordering::SeqCst);
    if orig != 0 {
        // SAFETY: 退避済みの元ウィンドウプロシージャ関数ポインタへ委譲する。
        let proc_fn: WNDPROC = unsafe { std::mem::transmute::<isize, WNDPROC>(orig) };
        unsafe { CallWindowProcW(proc_fn, hwnd, msg, wparam, lparam) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

/// 2 重起動インスタンスからの `WM_COPYDATA` 引数転送を受け取るウィンドウフックを登録する
pub fn install_second_instance_listener(tx: flume::Sender<PathBuf>) -> bool {
    let _ = IPC_TX.set(tx);
    let Some(hwnd) = find_own_main_window() else {
        return false;
    };
    let prop_w = to_wide_null(INSTANCE_PROP_NAME);
    // SAFETY: 自プロセス所有のメインウィンドウへ識別プロパティを設定する。
    unsafe {
        let _ = SetPropW(
            hwnd,
            PCWSTR(prop_w.as_ptr()),
            Some(HANDLE(std::ptr::dangling_mut::<c_void>())),
        );
    }
    if ORIG_WNDPROC.load(Ordering::SeqCst) == 0 {
        // SAFETY: サブクラス化前に現在の WNDPROC を退避し、再入メッセージでの委譲先を保証する。
        let current_proc = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
        if current_proc != 0 && current_proc != copydata_wndproc as *const () as isize {
            let _ = ORIG_WNDPROC.compare_exchange(
                0,
                current_proc,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            let prev = unsafe {
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_WNDPROC,
                    copydata_wndproc as *const () as isize,
                )
            };
            if prev == 0 {
                ORIG_WNDPROC.store(0, Ordering::SeqCst);
            }
        }
    }
    true
}

fn notify_existing_instance(initial_arg: Option<&PathBuf>) {
    // 同時起動直後に第1インスタンスの SetPropW 登録が完了するまで最大 4 秒待機する
    let mut hwnd_opt = find_existing_gpui_window();
    if hwnd_opt.is_none() {
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(50));
            hwnd_opt = find_existing_gpui_window();
            if hwnd_opt.is_some() {
                break;
            }
        }
    }
    let Some(hwnd) = hwnd_opt else {
        return;
    };

    // SAFETY: 最小化中の既存ウィンドウを復元し、最前面へフォーカスを戻す。
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }

    if let Some(arg) = initial_arg {
        let abs = std::path::absolute(arg).unwrap_or_else(|_| arg.clone());
        let wide: Vec<u16> = abs.as_os_str().encode_wide().collect();
        let byte_len = wide.len().saturating_mul(2);
        if byte_len == 0 || byte_len > 65536 {
            return;
        }
        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_MAGIC_PATH,
            cbData: byte_len as u32,
            lpData: wide.as_ptr() as *mut c_void,
        };
        let mut _result: usize = 0;
        // SAFETY: SendMessageTimeoutW は同期呼び出し＋3秒タイムアウト付きのため、
        // 応答停止中の第1インスタンスによるゾンビハングを防止し、バッファ生存を保証する。
        unsafe {
            let _ = SendMessageTimeoutW(
                hwnd,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const COPYDATASTRUCT as isize),
                SMTO_ABORTIFHUNG | SMTO_NORMAL,
                3000,
                Some(&mut _result),
            );
        }
    }
}
