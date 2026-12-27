use std::cell::Cell;
use std::ptr;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

use crate::state::WM_APP_TRAY;

pub const CMD_TRAY_OPEN: u32 = 1001;
pub const CMD_TRAY_REFRESH: u32 = 1002;
pub const CMD_TRAY_SETTINGS: u32 = 1003;
pub const CMD_TRAY_EXIT: u32 = 1004;

pub struct TrayIconHost {
    hwnd: HWND,
    icon: HICON,
    added: Cell<bool>,
}

impl TrayIconHost {
    pub fn new(hwnd: HWND, initial_tooltip: &str) -> Self {
        let icon = create_runtime_icon();
        let host = Self {
            hwnd,
            icon,
            added: Cell::new(false),
        };
        host.add(initial_tooltip);
        host
    }

    pub fn add(&self, tooltip: &str) {
        let mut nid = self.base_nid();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = self.icon;
        write_wide_slice(&mut nid.szTip, tooltip);
        unsafe {
            self.added.set(Shell_NotifyIconW(NIM_ADD, &nid).as_bool());
        }
    }

    pub fn set_tooltip(&self, text: &str) {
        if !self.added.get() {
            return;
        }
        let mut nid = self.base_nid();
        nid.uFlags = NIF_TIP;
        write_wide_slice(&mut nid.szTip, text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn show_balloon(&self, title: &str, text: &str) {
        if !self.added.get() {
            return;
        }
        let mut nid = self.base_nid();
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_WARNING;
        write_wide_slice(&mut nid.szInfoTitle, title);
        write_wide_slice(&mut nid.szInfo, text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn remove(&self) {
        if self.added.replace(false) {
            let nid = self.base_nid();
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
    }

    fn base_nid(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        }
    }
}

impl Drop for TrayIconHost {
    fn drop(&mut self) {
        self.remove();
        if !self.icon.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

fn write_wide_slice(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let max_chars = dst.len().saturating_sub(1);
    for (i, ch) in text.encode_utf16().take(max_chars).enumerate() {
        dst[i] = ch;
    }
}

/// Draws a crisp 32x32 ARGB tray icon matching the C# design (dark rounded square,
/// blue border, two green bars + one amber bar).
fn create_runtime_icon() -> HICON {
    const W: i32 = 32;
    const H: i32 = 32;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W,
            biHeight: -H, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut std::ffi::c_void = ptr::null_mut();
    let color_bmp: HBITMAP =
        unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) }
            .unwrap_or_default();

    if color_bmp.is_invalid() {
        return HICON::default();
    }
    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(color_bmp);
        }
        return HICON::default();
    }

    let pixels = unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (W * H) as usize) };
    pixels.fill(0);

    for y in 0..H {
        for x in 0..W {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dist = sd_rounded_box(fx - 16.0, fy - 16.0, 14.0, 14.0, 7.5);
            if dist <= 0.5 {
                let alpha = (0.5 - dist).clamp(0.0, 1.0);
                // Border band: -2.0..=0.5
                let px = if dist >= -2.0 {
                    premul_bgra(0x5A, 0x8C, 0xFF, alpha)
                } else {
                    premul_bgra(0x1E, 0x1E, 0x22, alpha)
                };
                pixels[(y * W + x) as usize] = px;
            }
        }
    }

    // 3 status bars
    fill_rect_bgra(pixels, W, 8, 16, 4, 9, premul_bgra(0x3F, 0xB9, 0x50, 1.0));
    fill_rect_bgra(pixels, W, 14, 11, 4, 14, premul_bgra(0x3F, 0xB9, 0x50, 1.0));
    fill_rect_bgra(pixels, W, 20, 7, 4, 18, premul_bgra(0xD2, 0x99, 0x22, 1.0));

    let mask_bmp = unsafe { CreateBitmap(W, H, 1, 1, None) };
    let icon_info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };

    let hicon = unsafe { CreateIconIndirect(&icon_info).unwrap_or_default() };
    unsafe {
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
    }
    hicon
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

fn premul_bgra(r: u8, g: u8, b: u8, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    let pr = ((r as f32) * alpha).round() as u32;
    let pg = ((g as f32) * alpha).round() as u32;
    let pb = ((b as f32) * alpha).round() as u32;
    (a << 24) | (pr << 16) | (pg << 8) | pb
}

fn fill_rect_bgra(pixels: &mut [u32], stride: i32, x0: i32, y0: i32, w: i32, h: i32, color: u32) {
    for y in y0..(y0 + h) {
        for x in x0..(x0 + w) {
            if x >= 0 && x < stride && y >= 0 && y < stride {
                pixels[(y * stride + x) as usize] = color;
            }
        }
    }
}
