use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::rc::Rc;

use ai_usage_dock_core::layout::{DockEdge, DockRect};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_BORDER_COLOR,
    DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    SHAppBarMessage, SHQueryUserNotificationState, ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, EnumWindows, FindWindowW, GetAncestor,
    GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, MessageBoxW,
    PostMessageW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, TrackPopupMenuEx, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GWL_STYLE,
    GWLP_HWNDPARENT, GWLP_USERDATA, HWND_TOPMOST, LWA_ALPHA, MB_ICONINFORMATION, MB_OK,
    MF_SEPARATOR, MF_STRING, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, WM_NULL, WS_CAPTION, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_MAXIMIZE,
};

pub const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn from_wide_null(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

pub fn local_app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("AiUsageDock")
}

pub fn module_handle() -> windows::Win32::Foundation::HMODULE {
    unsafe { GetModuleHandleW(None).unwrap_or_default() }
}

pub fn show_info_message(title: &str, text: &str) {
    let t = to_wide(title);
    let m = to_wide(text);
    unsafe {
        MessageBoxW(
            HWND::default(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Enables native Windows 11 Dark Mode for Win32 popup menus (`TrackPopupMenuEx`).
pub fn enable_dark_mode_menus() {
    unsafe {
        let name = to_wide("uxtheme.dll");
        let Ok(hmod) = LoadLibraryW(PCWSTR(name.as_ptr())) else {
            return;
        };
        // Ordinal 135: SetPreferredAppMode(AllowDark = 1)
        if let Some(proc) = GetProcAddress(hmod, windows::core::PCSTR(135usize as *const u8)) {
            let set_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(proc);
            let _ = set_mode(1); // AllowDark
        }
        // Ordinal 136: FlushMenuThemes()
        if let Some(proc) = GetProcAddress(hmod, windows::core::PCSTR(136usize as *const u8)) {
            let flush: extern "system" fn() = std::mem::transmute(proc);
            flush();
        }
    }
}

pub fn apply_dock_styles(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let new_ex = ex
            | (WS_EX_TOOLWINDOW.0 as isize)
            | (WS_EX_NOACTIVATE.0 as isize)
            | (WS_EX_TOPMOST.0 as isize)
            | (WS_EX_LAYERED.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
    }
    apply_rounded_dark_chrome(hwnd, true);
}

pub fn set_window_opacity(hwnd: HWND, opacity: f64) {
    if hwnd.is_invalid() {
        return;
    }
    let clamped = opacity.clamp(0.4, 1.0);
    let alpha = (clamped * 255.0).round() as u8;
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
    }
}

pub fn apply_rounded_dark_chrome(hwnd: HWND, suppress_system_border: bool) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );

        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );

        if suppress_system_border {
            let border = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

pub fn set_window_owner(hwnd: HWND, owner: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
    }
}

pub fn ensure_topmost_above_taskbar(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn dpi_for_hwnd(hwnd: HWND) -> u32 {
    if hwnd.is_invalid() {
        return 96;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

pub fn dpi_scale_for_hwnd(hwnd: HWND) -> f64 {
    dpi_for_hwnd(hwnd) as f64 / 96.0
}

pub fn get_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

pub fn is_covered_by_taskbar(hwnd: HWND, rect: DockRect) -> bool {
    if hwnd.is_invalid() || rect.width <= 0 || rect.height <= 0 {
        return false;
    }
    let pt = POINT {
        x: rect.left + rect.width / 2,
        y: rect.top + rect.height / 2,
    };
    let top = unsafe { WindowFromPoint(pt) };
    if top.is_invalid() || top == hwnd {
        return false;
    }
    let root = unsafe { GetAncestor(top, GA_ROOT) };
    let target = if root.is_invalid() { top } else { root };
    let cls = get_class_name(target);
    cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd"
}

/// Stores an `Rc<RefCell<T>>` in `GWLP_USERDATA` for re-entrancy-safe `WndProc` access.
pub unsafe fn store_userdata<T>(hwnd: HWND, state: Rc<RefCell<T>>) {
    let raw = Rc::into_raw(state);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
}

/// Increments strong count and returns a cloned `Rc<RefCell<T>>` so the state stays alive
/// even if a nested `DestroyWindow` triggers `WM_NCDESTROY` before the outer frame returns.
pub unsafe fn get_userdata<T>(hwnd: HWND) -> Option<Rc<RefCell<T>>> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<T>;
    if ptr.is_null() {
        None
    } else {
        Rc::increment_strong_count(ptr);
        Some(Rc::from_raw(ptr))
    }
}

/// Clears `GWLP_USERDATA` and reclaims the window's stored `Rc<RefCell<T>>` reference.
pub unsafe fn take_userdata<T>(hwnd: HWND) -> Option<Rc<RefCell<T>>> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<T>;
    if ptr.is_null() {
        None
    } else {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        Some(Rc::from_raw(ptr))
    }
}

pub fn is_fullscreen_foreground(dock_hwnd: HWND) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || fg == dock_hwnd {
        return false;
    }

    if let Ok(state) = unsafe { SHQueryUserNotificationState() } {
        if state == QUNS_RUNNING_D3D_FULL_SCREEN {
            return true;
        }
    }

    let cls = get_class_name(fg);
    if matches!(
        cls.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "ApplicationFrameWindow"
    ) {
        return false;
    }

    // Standard maximized windows with a title bar are NOT fullscreen games/videos
    // (critical when taskbar auto-hide is enabled and rcWork == rcMonitor).
    let style = unsafe { GetWindowLongPtrW(fg, GWL_STYLE) as u32 };
    if (style & WS_MAXIMIZE.0) != 0 && (style & WS_CAPTION.0) == WS_CAPTION.0 {
        return false;
    }

    let mut wr = RECT::default();
    let got_dwm = unsafe {
        DwmGetWindowAttribute(
            fg,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut wr as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if !got_dwm && unsafe { GetWindowRect(fg, &mut wr) }.is_err() {
        return false;
    }

    let hmon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo) }.as_bool() {
        return false;
    }

    let rc = mi.monitorInfo.rcMonitor;
    wr.left <= rc.left + 1
        && wr.top <= rc.top + 1
        && wr.right >= rc.right - 1
        && wr.bottom >= rc.bottom - 1
}

// -----------------------------------------------------------------------------
// Taskbar Locator
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TaskbarInfo {
    pub handle: HWND,
    pub rect: DockRect,
    pub edge: DockEdge,
    pub auto_hide: bool,
    pub monitor: DockRect,
    pub monitor_device: String,
    pub is_primary: bool,
}

impl TaskbarInfo {
    pub fn display_name(&self) -> String {
        if self.is_primary {
            format!("주 모니터 ({})", self.monitor_device)
        } else {
            format!("보조 모니터 ({})", self.monitor_device)
        }
    }
}

pub fn get_taskbars() -> Vec<TaskbarInfo> {
    let auto_hide = is_taskbar_auto_hide();
    let mut list = Vec::new();

    let primary_cls = to_wide("Shell_TrayWnd");
    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR(primary_cls.as_ptr()), PCWSTR::null()) } {
        add_taskbar(hwnd, auto_hide, true, &mut list);
    }

    struct EnumCtx {
        auto_hide: bool,
        list: Vec<TaskbarInfo>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        if get_class_name(hwnd) == "Shell_SecondaryTrayWnd" {
            add_taskbar(hwnd, ctx.auto_hide, false, &mut ctx.list);
        }
        BOOL(1)
    }

    let mut ctx = EnumCtx {
        auto_hide,
        list,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }
    ctx.list
}

pub fn select_taskbar<'a>(
    taskbars: &'a [TaskbarInfo],
    monitor: Option<&str>,
) -> Option<&'a TaskbarInfo> {
    if taskbars.is_empty() {
        return None;
    }

    if let Some(mon) = monitor.map(str::trim).filter(|s| !s.is_empty()) {
        if !mon.eq_ignore_ascii_case("primary") {
            let mon_lower = mon.to_ascii_lowercase();
            if let Some(found) = taskbars.iter().find(|t| {
                let dev = t.monitor_device.to_ascii_lowercase();
                dev == mon_lower || dev.ends_with(&mon_lower)
            }) {
                return Some(found);
            }
        }
    }

    taskbars
        .iter()
        .find(|t| t.is_primary)
        .or_else(|| taskbars.first())
}

fn add_taskbar(hwnd: HWND, auto_hide: bool, is_primary: bool, target: &mut Vec<TaskbarInfo>) {
    if hwnd.is_invalid() {
        return;
    }
    let mut wr = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wr) }.is_err() {
        return;
    }

    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo) }.as_bool() {
        return;
    }

    let taskbar_rect = DockRect::new(wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);
    let rc = mi.monitorInfo.rcMonitor;
    let monitor_rect = DockRect::new(rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top);
    let dev = from_wide_null(&mi.szDevice);
    let monitor_device = if dev.trim().is_empty() {
        "unknown".to_string()
    } else {
        dev
    };

    target.push(TaskbarInfo {
        handle: hwnd,
        rect: taskbar_rect,
        edge: infer_edge(taskbar_rect, monitor_rect),
        auto_hide,
        monitor: monitor_rect,
        monitor_device,
        is_primary,
    });
}

fn infer_edge(taskbar: DockRect, monitor: DockRect) -> DockEdge {
    let top = (taskbar.top - monitor.top).abs();
    let bottom = (monitor.bottom() - taskbar.bottom()).abs();
    let left = (taskbar.left - monitor.left).abs();
    let right = (monitor.right() - taskbar.right()).abs();

    if bottom <= top && bottom <= left && bottom <= right {
        DockEdge::Bottom
    } else if top <= left && top <= right {
        DockEdge::Top
    } else if left <= right {
        DockEdge::Left
    } else {
        DockEdge::Right
    }
}

fn is_taskbar_auto_hide() -> bool {
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    let res = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) };
    res != 0 && ((data.lParam.0 as u32) & ABS_AUTOHIDE) != 0
}

// -----------------------------------------------------------------------------
// Popup Menu Helper
// -----------------------------------------------------------------------------

pub enum MenuEntry<'a> {
    Item(u32, &'a str),
    Separator,
}

pub fn show_popup_menu(
    owner: HWND,
    screen_x: i32,
    screen_y: i32,
    entries: &[MenuEntry<'_>],
) -> Option<u32> {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return None;
        };
        for entry in entries {
            match entry {
                MenuEntry::Item(id, text) => {
                    let w = to_wide(text);
                    let _ = AppendMenuW(hmenu, MF_STRING, *id as usize, PCWSTR(w.as_ptr()));
                }
                MenuEntry::Separator => {
                    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
                }
            }
        }
        let _ = SetForegroundWindow(owner);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            screen_x,
            screen_y,
            owner,
            None,
        );
        let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
        if cmd.0 > 0 {
            Some(cmd.0 as u32)
        } else {
            None
        }
    }
}

// -----------------------------------------------------------------------------
// Startup Registry (HKCU\...\Run)
// -----------------------------------------------------------------------------

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "AiUsageDock";

pub fn startup_is_enabled() -> bool {
    let subkey = to_wide(RUN_KEY);
    let value = to_wide(RUN_VALUE);
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if res.is_err() {
        return false;
    }

    let mut data_len: u32 = 0;
    let q = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value.as_ptr()),
            None,
            None,
            None,
            Some(&mut data_len),
        )
    };
    let enabled = q.is_ok() && data_len > 2;
    unsafe {
        let _ = windows::Win32::System::Registry::RegCloseKey(hkey);
    }
    enabled
}

pub fn startup_set_enabled(enabled: bool) -> bool {
    let subkey = to_wide(RUN_KEY);
    let value = to_wide(RUN_VALUE);
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            PWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if res.is_err() {
        return false;
    }

    let ok = if enabled {
        if let Ok(exe) = std::env::current_exe() {
            if exe.exists() {
                let cmd = format!("\"{}\"", exe.display());
                let w = to_wide(&cmd);
                let bytes =
                    unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2) };
                unsafe { RegSetValueExW(hkey, PCWSTR(value.as_ptr()), 0, REG_SZ, Some(bytes)) }
                    .is_ok()
            } else {
                false
            }
        } else {
            false
        }
    } else {
        let _ = unsafe { RegDeleteValueW(hkey, PCWSTR(value.as_ptr())) };
        true
    };

    unsafe {
        let _ = windows::Win32::System::Registry::RegCloseKey(hkey);
    }
    ok
}
