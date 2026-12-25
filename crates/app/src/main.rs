#![windows_subsystem = "windows"]

mod d2d;
mod dock_window;
mod flyout_window;
mod settings_window;
mod state;
mod tray;
mod win32;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::Local;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PostQuitMessage, TranslateMessage, MSG,
};

use crate::d2d::D2dResources;
use crate::dock_window::{create_dock_window, register_dock_class};
use crate::flyout_window::register_flyout_class;
use crate::settings_window::register_settings_class;
use crate::state::{AppState, WM_APP_RECREATE_DOCK};
use crate::win32::{enable_dark_mode_menus, local_app_data_dir, show_info_message, to_wide};

enum MutexOutcome {
    Acquired(SingleInstanceMutex),
    AlreadyRunning,
    Failed(String),
}

struct SingleInstanceMutex(HANDLE);

impl SingleInstanceMutex {
    fn acquire() -> MutexOutcome {
        let name = to_wide(r"Local\AiUsageDock.SingleInstance");
        let handle = match unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) } {
            Ok(h) => h,
            Err(e) => return MutexOutcome::Failed(e.to_string()),
        };
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return MutexOutcome::AlreadyRunning;
        }
        MutexOutcome::Acquired(Self(handle))
    }
}

impl Drop for SingleInstanceMutex {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn log_startup_error(msg: &str) {
    let dir = local_app_data_dir();
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("startup.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {}", Local::now().to_rfc3339(), msg);
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_startup_error(&format!("PANIC: {info}"));
    }));

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let _mutex = match SingleInstanceMutex::acquire() {
        MutexOutcome::Acquired(m) => m,
        MutexOutcome::AlreadyRunning => {
            show_info_message(
                "AI Usage Dock",
                "AI Usage Dock이 이미 실행 중입니다.\n작업표시줄 오른쪽의 독을 확인하세요.",
            );
            unsafe { CoUninitialize() };
            return;
        }
        MutexOutcome::Failed(err) => {
            log_startup_error(&format!("CreateMutexW failed: {err}"));
            unsafe { CoUninitialize() };
            return;
        }
    };

    enable_dark_mode_menus();

    let d2d = match D2dResources::new() {
        Ok(res) => Rc::new(res),
        Err(err) => {
            log_startup_error(&format!("Direct2D init failed: {err}"));
            unsafe { CoUninitialize() };
            return;
        }
    };

    register_dock_class();
    register_flyout_class();
    register_settings_class();

    let app_dir = local_app_data_dir();
    let state = AppState::new(app_dir);
    state.restore_cached_snapshots();
    state.spawn_prune_history();

    let ui_thread_id = unsafe { GetCurrentThreadId() };
    if create_dock_window(ui_thread_id, state.clone(), d2d.clone()).is_none() {
        log_startup_error("Failed to create main dock window.");
        unsafe { CoUninitialize() };
        return;
    }

    let mut restart_window = Instant::now();
    let mut restarts: u32 = 0;

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() && msg.message == WM_APP_RECREATE_DOCK {
                if state.exiting.load(Ordering::SeqCst) {
                    PostQuitMessage(0);
                    continue;
                }
                if restart_window.elapsed() > Duration::from_secs(60) {
                    restart_window = Instant::now();
                    restarts = 0;
                }
                restarts += 1;
                if restarts > 5 {
                    state.exiting.store(true, Ordering::SeqCst);
                    PostQuitMessage(0);
                    continue;
                }
                std::thread::sleep(Duration::from_millis(800));
                if !state.exiting.load(Ordering::SeqCst) {
                    let _ = create_dock_window(ui_thread_id, state.clone(), d2d.clone());
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        CoUninitialize();
    }
}
