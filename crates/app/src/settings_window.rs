use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use ai_usage_dock_core::storage::SecretStore;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND,
    D2D1_LINE_JOIN_ROUND, D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint,
    InvalidateRect, SetBkColor, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics,
    GetWindowTextLengthW, GetWindowTextW, LoadCursorW, PostMessageW, RegisterClassExW,
    SendMessageW, SetCursor, SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL, ES_PASSWORD, HMENU,
    HTCAPTION, HWND_TOPMOST, IDC_ARROW, IDC_HAND, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_SHOW, WINDOW_STYLE, WM_APP, WM_COMMAND, WM_CTLCOLOREDIT, WM_DPICHANGED,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCLBUTTONDOWN,
    WM_PAINT, WM_SETFONT, WM_SIZE, WNDCLASSEXW, WS_CHILD, WS_EX_TOPMOST, WS_POPUP, WS_TABSTOP,
    WS_VISIBLE,
};

use crate::d2d::{
    brush, draw_rounded_rect, draw_text, fill_rounded_rect, h_center, h_left, h_right, hex_color,
    rect_f, set_identity_transform, v_center, v_top, weight_bold, weight_medium, weight_normal,
    weight_semibold, D2dResources,
};
use crate::state::{AppState, WM_APP_SETTINGS_SAVED};
use crate::win32::{
    apply_rounded_dark_chrome, dpi_for_hwnd, dpi_scale_for_hwnd, get_taskbars, get_userdata,
    module_handle, select_taskbar, show_popup_menu, startup_is_enabled, startup_set_enabled,
    store_userdata, take_userdata, to_wide, MenuEntry,
};

pub const WM_APP_SETTINGS_CLOSED: u32 = WM_APP + 30;

const SETTINGS_CLASS: &str = "AiUsageDock.SettingsWindow";
const WIN_W_DIP: f32 = 456.0;
const WIN_H_DIP: f32 = 418.0;

const ID_EDIT_API_KEY: usize = 301;
const ID_EDIT_OFFSET_X: usize = 302;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HoverTarget {
    None,
    CloseX,
    ClearKey,
    CurrencyCombo,
    MonitorCombo,
    FullscreenCheck,
    StartupCheck,
    CancelBtn,
    SaveBtn,
}

struct SettingsState {
    hwnd: HWND,
    dock_hwnd: HWND,
    state: Arc<AppState>,
    d2d: Rc<D2dResources>,
    rt: Option<ID2D1HwndRenderTarget>,
    edit_key: HWND,
    edit_offset: HWND,
    edit_bg_brush: HBRUSH,
    edit_font: HFONT,
    focused_edit: usize,
    key_status: String,
    status_text: String,
    currencies: Vec<String>,
    currency_idx: usize,
    monitors: Vec<(String, String)>,
    monitor_idx: usize,
    hide_fullscreen: bool,
    start_with_windows: bool,
    hover: HoverTarget,
    tracking_leave: bool,
}

impl Drop for SettingsState {
    fn drop(&mut self) {
        unsafe {
            if !self.edit_bg_brush.is_invalid() {
                let _ = DeleteObject(self.edit_bg_brush);
            }
            if !self.edit_font.is_invalid() {
                let _ = DeleteObject(self.edit_font);
            }
        }
    }
}

pub fn register_settings_class() {
    let cls = to_wide(SETTINGS_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(settings_wndproc),
        hInstance: module_handle().into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }
}

pub fn create_settings_window(
    dock_hwnd: HWND,
    state: Arc<AppState>,
    d2d: Rc<D2dResources>,
) -> Option<HWND> {
    let cls = to_wide(SETTINGS_CLASS);
    let title = to_wide("AI Usage Dock 설정");

    let settings = state.settings_store.load();
    let scale = dpi_scale_for_hwnd(dock_hwnd);
    let w_px = (WIN_W_DIP as f64 * scale).round() as i32;
    let h_px = (WIN_H_DIP as f64 * scale).round() as i32;

    let bars = get_taskbars();
    let (x, y) = if let Some(tb) = select_taskbar(&bars, Some(&settings.dock.monitor)) {
        let m = tb.monitor;
        (
            m.left + ((m.width - w_px) / 2).max(0),
            m.top + ((m.height - h_px) / 2).max(0),
        )
    } else {
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        (
            ((screen_w - w_px) / 2).max(0),
            ((screen_h - h_px) / 2).max(0),
        )
    };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            x,
            y,
            w_px,
            h_px,
            None,
            None,
            module_handle(),
            None,
        )
    }
    .ok()?;

    apply_rounded_dark_chrome(hwnd, true);

    let dpi = dpi_for_hwnd(hwnd) as i32;
    let scale_f = dpi as f32 / 96.0;

    let edit_font = create_ui_font(dpi);
    let edit_bg_brush = unsafe { CreateSolidBrush(COLORREF(0x002D_211C)) }; // RGB(0x1C, 0x21, 0x2D)

    let edit_cls = to_wide("EDIT");
    let edit_key = unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR::null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE((ES_PASSWORD | ES_AUTOHSCROLL) as u32),
            (164.0 * scale_f).round() as i32,
            (72.0 * scale_f).round() as i32,
            (264.0 * scale_f).round() as i32,
            (20.0 * scale_f).round() as i32,
            hwnd,
            HMENU(ID_EDIT_API_KEY as *mut _),
            module_handle(),
            None,
        )
        .unwrap_or_default()
    };

    let edit_offset = unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            (164.0 * scale_f).round() as i32,
            (184.0 * scale_f).round() as i32,
            (264.0 * scale_f).round() as i32,
            (20.0 * scale_f).round() as i32,
            hwnd,
            HMENU(ID_EDIT_OFFSET_X as *mut _),
            module_handle(),
            None,
        )
        .unwrap_or_default()
    };

    unsafe {
        SendMessageW(edit_key, WM_SETFONT, WPARAM(edit_font.0 as usize), LPARAM(1));
        SendMessageW(
            edit_offset,
            WM_SETFONT,
            WPARAM(edit_font.0 as usize),
            LPARAM(1),
        );
        let off_w = to_wide(&settings.dock.offset_x.to_string());
        let _ = SetWindowTextW(edit_offset, PCWSTR(off_w.as_ptr()));
    }

    let mut currencies = vec!["USD".to_string(), "CNY".to_string()];
    let cur = if settings.currency.trim().is_empty() {
        "USD".to_string()
    } else {
        settings.currency.clone()
    };
    if !currencies.iter().any(|c| c.eq_ignore_ascii_case(&cur)) {
        currencies.push(cur.clone());
    }
    let currency_idx = currencies
        .iter()
        .position(|c| c.eq_ignore_ascii_case(&cur))
        .unwrap_or(0);

    let mut monitors = vec![("primary".to_string(), "주 모니터".to_string())];
    for tb in bars.into_iter().filter(|t| !t.is_primary) {
        monitors.push((tb.monitor_device.clone(), tb.display_name()));
    }
    let cur_mon = settings.dock.monitor.clone();
    let monitor_idx = monitors
        .iter()
        .position(|(v, _)| v.eq_ignore_ascii_case(&cur_mon))
        .unwrap_or(0);

    let key_status = format_key_status(state.secret_store.as_ref());

    let rc = Rc::new(RefCell::new(SettingsState {
        hwnd,
        dock_hwnd,
        state,
        d2d,
        rt: None,
        edit_key,
        edit_offset,
        edit_bg_brush,
        edit_font,
        focused_edit: 0,
        key_status,
        status_text: String::new(),
        currencies,
        currency_idx,
        monitors,
        monitor_idx,
        hide_fullscreen: settings.dock.hide_on_fullscreen,
        start_with_windows: startup_is_enabled(),
        hover: HoverTarget::None,
        tracking_leave: false,
    }));

    unsafe {
        store_userdata(hwnd, rc);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    Some(hwnd)
}

fn create_ui_font(dpi: i32) -> HFONT {
    let height = -(13 * dpi / 96).max(11);
    let face = to_wide("Segoe UI");
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}

fn format_key_status(store: &dyn SecretStore) -> String {
    match store.get_deepseek_api_key().ok().flatten() {
        Some(k) if !k.trim().is_empty() => {
            format!("저장됨: {} · 변경할 때만 입력", mask_key(k.trim()))
        }
        _ => "저장된 키 없음".to_string(),
    }
}

fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 10 {
        "••••••••".to_string()
    } else {
        let head: String = chars[..6].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}…{tail}")
    }
}

fn read_edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

fn rc_header() -> D2D_RECT_F {
    rect_f(0.0, 0.0, WIN_W_DIP - 48.0, 48.0)
}
fn rc_close_x() -> D2D_RECT_F {
    rect_f(WIN_W_DIP - 42.0, 12.0, 28.0, 26.0)
}
fn rc_key_box() -> D2D_RECT_F {
    rect_f(156.0, 65.0, 280.0, 34.0)
}
fn rc_clear_key() -> D2D_RECT_F {
    rect_f(378.0, 104.0, 58.0, 22.0)
}
fn rc_currency_combo() -> D2D_RECT_F {
    rect_f(156.0, 134.0, 280.0, 33.0)
}
fn rc_offset_box() -> D2D_RECT_F {
    rect_f(156.0, 177.0, 280.0, 34.0)
}
fn rc_monitor_combo() -> D2D_RECT_F {
    rect_f(156.0, 221.0, 280.0, 33.0)
}
fn rc_fullscreen_check() -> D2D_RECT_F {
    rect_f(156.0, 268.0, 276.0, 22.0)
}
fn rc_startup_check() -> D2D_RECT_F {
    rect_f(156.0, 298.0, 276.0, 22.0)
}
fn rc_cancel_btn() -> D2D_RECT_F {
    rect_f(292.0, 366.0, 68.0, 32.0)
}
fn rc_save_btn() -> D2D_RECT_F {
    rect_f(368.0, 366.0, 68.0, 32.0)
}

fn pt_in(x: f32, y: f32, r: D2D_RECT_F) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn hit_test_target(x: f32, y: f32) -> HoverTarget {
    if pt_in(x, y, rc_close_x()) {
        HoverTarget::CloseX
    } else if pt_in(x, y, rc_clear_key()) {
        HoverTarget::ClearKey
    } else if pt_in(x, y, rc_currency_combo()) {
        HoverTarget::CurrencyCombo
    } else if pt_in(x, y, rc_monitor_combo()) {
        HoverTarget::MonitorCombo
    } else if pt_in(x, y, rc_fullscreen_check()) {
        HoverTarget::FullscreenCheck
    } else if pt_in(x, y, rc_startup_check()) {
        HoverTarget::StartupCheck
    } else if pt_in(x, y, rc_cancel_btn()) {
        HoverTarget::CancelBtn
    } else if pt_in(x, y, rc_save_btn()) {
        HoverTarget::SaveBtn
    } else {
        HoverTarget::None
    }
}

fn try_save_settings(rc: &Rc<RefCell<SettingsState>>) -> bool {
    let (edit_key, edit_offset, state, cur, mon_val, hide_fs, start_win, dock_hwnd) = {
        let st = rc.borrow();
        let c = st.currencies.get(st.currency_idx).cloned();
        let m = st.monitors.get(st.monitor_idx).map(|(v, _)| v.clone());
        (
            st.edit_key,
            st.edit_offset,
            st.state.clone(),
            c,
            m,
            st.hide_fullscreen,
            st.start_with_windows,
            st.dock_hwnd,
        )
    };

    let new_key = read_edit_text(edit_key);
    if !new_key.trim().is_empty() {
        if let Err(err) = state.secret_store.set_deepseek_api_key(Some(new_key.trim())) {
            rc.borrow_mut().status_text = format!("키 저장 오류: {err}");
            return false;
        }
    }

    let mut updated = state.settings_store.load();
    if let Some(c) = cur {
        updated.currency = c;
    }
    let offset_str = read_edit_text(edit_offset);
    if let Ok(parsed) = offset_str.trim().parse::<i32>() {
        updated.dock.offset_x = parsed;
    }
    if let Some(m) = mon_val {
        updated.dock.monitor = m;
    }
    updated.dock.hide_on_fullscreen = hide_fs;
    updated.start_with_windows = start_win;

    startup_set_enabled(start_win);

    if let Err(err) = state.settings_store.save(&updated) {
        rc.borrow_mut().status_text = format!("저장 오류: {err}");
        return false;
    }

    unsafe {
        let _ = PostMessageW(dock_hwnd, WM_APP_SETTINGS_SAVED, WPARAM(0), LPARAM(0));
    }
    true
}

struct SettingsPaintCtx {
    d2d: Rc<D2dResources>,
    focused_edit: usize,
    key_status: String,
    status_text: String,
    currencies: Vec<String>,
    currency_idx: usize,
    monitors: Vec<(String, String)>,
    monitor_idx: usize,
    hide_fullscreen: bool,
    start_with_windows: bool,
    hover: HoverTarget,
}

fn ensure_settings_rt(rc: &Rc<RefCell<SettingsState>>) -> Option<ID2D1HwndRenderTarget> {
    let (hwnd, d2d, existing) = {
        let st = rc.borrow();
        (st.hwnd, st.d2d.clone(), st.rt.clone())
    };
    if let Some(rt) = existing {
        return Some(rt);
    }
    let mut rect = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rect);
    }
    let w = (rect.right - rect.left).max(1) as u32;
    let h = (rect.bottom - rect.top).max(1) as u32;
    let dpi = dpi_for_hwnd(hwnd) as f32;
    let rt = d2d.create_hwnd_target(hwnd, w, h, dpi).ok()?;
    let prev = rc.borrow_mut().rt.replace(rt.clone());
    drop(prev);
    Some(rt)
}

fn paint_settings(rc: &Rc<RefCell<SettingsState>>) {
    let Some(rt) = ensure_settings_rt(rc) else {
        return;
    };
    let ctx = {
        let st = rc.borrow();
        SettingsPaintCtx {
            d2d: st.d2d.clone(),
            focused_edit: st.focused_edit,
            key_status: st.key_status.clone(),
            status_text: st.status_text.clone(),
            currencies: st.currencies.clone(),
            currency_idx: st.currency_idx,
            monitors: st.monitors.clone(),
            monitor_idx: st.monitor_idx,
            hide_fullscreen: st.hide_fullscreen,
            start_with_windows: st.start_with_windows,
            hover: st.hover,
        }
    };
    if !ctx.draw(&rt) {
        let old = rc.borrow_mut().rt.take();
        drop(old);
    }
}

impl SettingsPaintCtx {
    fn draw(&self, rt: &ID2D1HwndRenderTarget) -> bool {
        unsafe {
            rt.BeginDraw();
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            set_identity_transform(&rt);
            rt.Clear(Some(&hex_color(0x14171F)));
        }

        draw_rounded_rect(
            &rt,
            rect_f(0.5, 0.5, WIN_W_DIP - 1.0, WIN_H_DIP - 1.0),
            8.0,
            hex_color(0x323A4B),
            1.0,
        );

        fill_rounded_rect(&rt, rect_f(20.0, 17.0, 4.0, 15.0), 2.0, hex_color(0x5B7FFF));
        if let Ok(fmt) = self
            .d2d
            .text_format(15.0, weight_bold(), h_left(), v_center(), false, false)
        {
            draw_text(
                &rt,
                &fmt,
                "AI Usage Dock 설정",
                rect_f(32.0, 11.0, 240.0, 26.0),
                hex_color(0xF4F7FC),
            );
        }

        let close_r = rc_close_x();
        if self.hover == HoverTarget::CloseX {
            fill_rounded_rect(&rt, close_r, 6.0, hex_color(0x232938));
        }
        if let Ok(fmt) = self
            .d2d
            .text_format(13.0, weight_normal(), h_center(), v_center(), false, false)
        {
            draw_text(&rt, &fmt, "✕", close_r, hex_color(0xD8E0EE));
        }

        fill_rounded_rect(
            &rt,
            rect_f(20.0, 49.0, WIN_W_DIP - 40.0, 1.0),
            0.5,
            hex_color(0x232A38),
        );

        if let Ok(lbl_fmt) = self
            .d2d
            .text_format(13.0, weight_normal(), h_left(), v_center(), false, false)
        {
            draw_text(
                &rt,
                &lbl_fmt,
                "DeepSeek API 키",
                rect_f(20.0, 65.0, 130.0, 34.0),
                hex_color(0xDCE3EE),
            );
            draw_text(
                &rt,
                &lbl_fmt,
                "표시 통화",
                rect_f(20.0, 134.0, 130.0, 33.0),
                hex_color(0xDCE3EE),
            );
            draw_text(
                &rt,
                &lbl_fmt,
                "가로 오프셋 (px)",
                rect_f(20.0, 177.0, 130.0, 34.0),
                hex_color(0xDCE3EE),
            );
            draw_text(
                &rt,
                &lbl_fmt,
                "표시할 작업표시줄",
                rect_f(20.0, 221.0, 130.0, 33.0),
                hex_color(0xDCE3EE),
            );
        }

        let key_rc = rc_key_box();
        fill_rounded_rect(&rt, key_rc, 6.0, hex_color(0x1C212D));
        draw_rounded_rect(
            &rt,
            key_rc,
            6.0,
            hex_color(if self.focused_edit == ID_EDIT_API_KEY {
                0x5B7FFF
            } else {
                0x2F374A
            }),
            1.0,
        );

        if let Ok(fmt) = self
            .d2d
            .text_format(11.0, weight_normal(), h_left(), v_center(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                &self.key_status,
                rect_f(158.0, 104.0, 214.0, 22.0),
                hex_color(0x8895AB),
            );
        }
        let clr_r = rc_clear_key();
        fill_rounded_rect(
            &rt,
            clr_r,
            6.0,
            hex_color(if self.hover == HoverTarget::ClearKey {
                0x2A3244
            } else {
                0x212736
            }),
        );
        draw_rounded_rect(&rt, clr_r, 6.0, hex_color(0x343D52), 1.0);
        if let Ok(fmt) = self
            .d2d
            .text_format(11.0, weight_medium(), h_center(), v_center(), false, false)
        {
            draw_text(&rt, &fmt, "키 삭제", clr_r, hex_color(0xDCE3EE));
        }

        let cur_r = rc_currency_combo();
        let cur_label = self
            .currencies
            .get(self.currency_idx)
            .map(String::as_str)
            .unwrap_or("USD");
        self.draw_dropdown(
            &rt,
            cur_r,
            cur_label,
            self.hover == HoverTarget::CurrencyCombo,
        );

        let off_rc = rc_offset_box();
        fill_rounded_rect(&rt, off_rc, 6.0, hex_color(0x1C212D));
        draw_rounded_rect(
            &rt,
            off_rc,
            6.0,
            hex_color(if self.focused_edit == ID_EDIT_OFFSET_X {
                0x5B7FFF
            } else {
                0x2F374A
            }),
            1.0,
        );

        let mon_r = rc_monitor_combo();
        let mon_label = self
            .monitors
            .get(self.monitor_idx)
            .map(|(_, l)| l.as_str())
            .unwrap_or("주 모니터");
        self.draw_dropdown(
            &rt,
            mon_r,
            mon_label,
            self.hover == HoverTarget::MonitorCombo,
        );

        self.draw_checkbox(
            &rt,
            rc_fullscreen_check(),
            "전체화면 앱 실행 중에는 독 숨기기",
            self.hide_fullscreen,
            self.hover == HoverTarget::FullscreenCheck,
        );
        self.draw_checkbox(
            &rt,
            rc_startup_check(),
            "Windows 시작 시 자동 실행",
            self.start_with_windows,
            self.hover == HoverTarget::StartupCheck,
        );

        if !self.status_text.is_empty() {
            if let Ok(fmt) = self
                .d2d
                .text_format(11.5, weight_normal(), h_left(), v_top(), false, true)
            {
                draw_text(
                    &rt,
                    &fmt,
                    &self.status_text,
                    rect_f(20.0, 330.0, WIN_W_DIP - 40.0, 30.0),
                    hex_color(0x8E9AB0),
                );
            }
        }

        let can_r = rc_cancel_btn();
        fill_rounded_rect(
            &rt,
            can_r,
            6.0,
            hex_color(if self.hover == HoverTarget::CancelBtn {
                0x2A3244
            } else {
                0x212736
            }),
        );
        draw_rounded_rect(&rt, can_r, 6.0, hex_color(0x343D52), 1.0);
        if let Ok(fmt) = self
            .d2d
            .text_format(12.5, weight_semibold(), h_center(), v_center(), false, false)
        {
            draw_text(&rt, &fmt, "닫기", can_r, hex_color(0xDCE3EE));
        }

        let sav_r = rc_save_btn();
        fill_rounded_rect(
            &rt,
            sav_r,
            6.0,
            hex_color(if self.hover == HoverTarget::SaveBtn {
                0x5D7DFF
            } else {
                0x4C6FFF
            }),
        );
        if let Ok(fmt) = self
            .d2d
            .text_format(12.5, weight_semibold(), h_center(), v_center(), false, false)
        {
            draw_text(&rt, &fmt, "저장", sav_r, hex_color(0xFFFFFF));
        }

        let end = unsafe { rt.EndDraw(None, None) };
        end.is_ok()
    }

    fn draw_dropdown(&self, rt: &ID2D1HwndRenderTarget, r: D2D_RECT_F, text: &str, hovered: bool) {
        fill_rounded_rect(rt, r, 6.0, hex_color(0x1C212D));
        draw_rounded_rect(
            rt,
            r,
            6.0,
            hex_color(if hovered { 0x434F69 } else { 0x2F374A }),
            1.0,
        );
        if let Ok(fmt) = self
            .d2d
            .text_format(12.5, weight_normal(), h_left(), v_center(), true, false)
        {
            draw_text(
                rt,
                &fmt,
                text,
                rect_f(
                    r.left + 10.0,
                    r.top,
                    (r.right - r.left) - 32.0,
                    r.bottom - r.top,
                ),
                hex_color(0xF0F4F8),
            );
        }
        if let Ok(fmt) = self
            .d2d
            .text_format(10.0, weight_normal(), h_right(), v_center(), false, false)
        {
            draw_text(
                rt,
                &fmt,
                "▾",
                rect_f(r.right - 26.0, r.top, 16.0, r.bottom - r.top),
                hex_color(0x8E9AB0),
            );
        }
    }

    fn draw_checkbox(
        &self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        label: &str,
        checked: bool,
        hovered: bool,
    ) {
        let bx = r.left;
        let by = r.top + 2.5;
        let box_r = rect_f(bx, by, 17.0, 17.0);
        fill_rounded_rect(
            rt,
            box_r,
            4.5,
            hex_color(if checked { 0x4C6FFF } else { 0x1C212D }),
        );
        draw_rounded_rect(
            rt,
            box_r,
            4.5,
            hex_color(if checked {
                0x4C6FFF
            } else if hovered {
                0x5B7FFF
            } else {
                0x364056
            }),
            1.0,
        );

        if checked {
            if let Ok(b) = brush(rt, hex_color(0xFFFFFF)) {
                let style_props = D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                };
                let style =
                    unsafe { self.d2d.d2d_factory.CreateStrokeStyle(&style_props, None).ok() };
                unsafe {
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: bx + 4.0,
                            y: by + 8.8,
                        },
                        D2D_POINT_2F {
                            x: bx + 7.2,
                            y: by + 12.0,
                        },
                        &b,
                        1.8,
                        style.as_ref(),
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: bx + 7.2,
                            y: by + 12.0,
                        },
                        D2D_POINT_2F {
                            x: bx + 13.0,
                            y: by + 5.2,
                        },
                        &b,
                        1.8,
                        style.as_ref(),
                    );
                }
            }
        }

        if let Ok(fmt) = self
            .d2d
            .text_format(12.5, weight_normal(), h_left(), v_center(), false, false)
        {
            draw_text(
                rt,
                &fmt,
                label,
                rect_f(bx + 26.0, r.top, (r.right - r.left) - 26.0, 22.0),
                hex_color(0xDCE3EE),
            );
        }
    }
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        if let Some(rc) = take_userdata::<SettingsState>(hwnd) {
            let dock = rc.borrow().dock_hwnd;
            let _ = PostMessageW(dock, WM_APP_SETTINGS_CLOSED, WPARAM(0), LPARAM(0));
        }
        return LRESULT(0);
    }

    let Some(rc) = get_userdata::<SettingsState>(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_settings(&rc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            let rt = rc.borrow().rt.clone();
            if let Some(rt) = rt {
                let _ = rt.Resize(&D2D_SIZE_U {
                    width: w.max(1),
                    height: h.max(1),
                });
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as i32;
            let scale_f = new_dpi.max(96) as f32 / 96.0;
            let suggested = *(lparam.0 as *const RECT);
            let new_font = create_ui_font(new_dpi.max(96));

            let (old_rt, old_font, edit_key, edit_offset) = {
                let mut st = rc.borrow_mut();
                let old_rt = st.rt.take();
                let old = st.edit_font;
                st.edit_font = new_font;
                (old_rt, old, st.edit_key, st.edit_offset)
            };
            drop(old_rt);

            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(
                edit_key,
                None,
                (164.0 * scale_f).round() as i32,
                (72.0 * scale_f).round() as i32,
                (264.0 * scale_f).round() as i32,
                (20.0 * scale_f).round() as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(
                edit_offset,
                None,
                (164.0 * scale_f).round() as i32,
                (184.0 * scale_f).round() as i32,
                (264.0 * scale_f).round() as i32,
                (20.0 * scale_f).round() as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            SendMessageW(edit_key, WM_SETFONT, WPARAM(new_font.0 as usize), LPARAM(1));
            SendMessageW(
                edit_offset,
                WM_SETFONT,
                WPARAM(new_font.0 as usize),
                LPARAM(1),
            );
            if !old_font.is_invalid() {
                let _ = DeleteObject(old_font);
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            SetTextColor(hdc, COLORREF(0x00F8_F4F0));
            SetBkColor(hdc, COLORREF(0x002D_211C));
            let bg = rc.borrow().edit_bg_brush;
            LRESULT(bg.0 as isize)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            let changed = {
                let mut st = rc.borrow_mut();
                if code == EN_SETFOCUS && st.focused_edit != id {
                    st.focused_edit = id;
                    true
                } else if code == EN_KILLFOCUS && st.focused_edit == id {
                    st.focused_edit = 0;
                    true
                } else {
                    false
                }
            };
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let scale = dpi_scale_for_hwnd(hwnd) as f32;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            let target = hit_test_target(x, y);
            let (need_track, need_inv) = {
                let mut st = rc.borrow_mut();
                let track = !st.tracking_leave;
                if track {
                    st.tracking_leave = true;
                }
                let inv = target != st.hover;
                if inv {
                    st.hover = target;
                }
                (track, inv)
            };
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            let cur_id = if target != HoverTarget::None {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            if let Ok(cur) = LoadCursorW(None, cur_id) {
                let _ = SetCursor(cur);
            }
            if need_inv {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let need_inv = {
                let mut st = rc.borrow_mut();
                st.tracking_leave = false;
                let changed = st.hover != HoverTarget::None;
                st.hover = HoverTarget::None;
                changed
            };
            if need_inv {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let scale = dpi_scale_for_hwnd(hwnd) as f32;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            if pt_in(x, y, rc_header()) {
                let _ = ReleaseCapture();
                SendMessageW(
                    hwnd,
                    WM_NCLBUTTONDOWN,
                    WPARAM(HTCAPTION as usize),
                    LPARAM(0),
                );
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let scale = dpi_scale_for_hwnd(hwnd) as f32;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            match hit_test_target(x, y) {
                HoverTarget::CloseX | HoverTarget::CancelBtn => {
                    let _ = DestroyWindow(hwnd);
                }
                HoverTarget::ClearKey => {
                    let (edit_key, state) = {
                        let st = rc.borrow();
                        (st.edit_key, st.state.clone())
                    };
                    state.secret_store.clear();
                    let empty = to_wide("");
                    let _ = SetWindowTextW(edit_key, PCWSTR(empty.as_ptr()));
                    {
                        let mut st = rc.borrow_mut();
                        st.key_status = format_key_status(state.secret_store.as_ref());
                        st.status_text =
                            "저장된 키를 삭제했습니다. 새 키를 입력하고 저장하세요.".into();
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HoverTarget::CurrencyCombo => {
                    let items = rc.borrow().currencies.clone();
                    let entries: Vec<MenuEntry<'_>> = items
                        .iter()
                        .enumerate()
                        .map(|(i, s)| MenuEntry::Item((i + 1) as u32, s.as_str()))
                        .collect();
                    let r = rc_currency_combo();
                    let mut pt = POINT {
                        x: (r.left * scale).round() as i32,
                        y: (r.bottom * scale).round() as i32,
                    };
                    let _ = ClientToScreen(hwnd, &mut pt);
                    if let Some(id) = show_popup_menu(hwnd, pt.x, pt.y, &entries) {
                        rc.borrow_mut().currency_idx = (id as usize).saturating_sub(1);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                HoverTarget::MonitorCombo => {
                    let items = rc.borrow().monitors.clone();
                    let entries: Vec<MenuEntry<'_>> = items
                        .iter()
                        .enumerate()
                        .map(|(i, (_, lbl))| MenuEntry::Item((i + 1) as u32, lbl.as_str()))
                        .collect();
                    let r = rc_monitor_combo();
                    let mut pt = POINT {
                        x: (r.left * scale).round() as i32,
                        y: (r.bottom * scale).round() as i32,
                    };
                    let _ = ClientToScreen(hwnd, &mut pt);
                    if let Some(id) = show_popup_menu(hwnd, pt.x, pt.y, &entries) {
                        rc.borrow_mut().monitor_idx = (id as usize).saturating_sub(1);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                HoverTarget::FullscreenCheck => {
                    {
                        let mut st = rc.borrow_mut();
                        st.hide_fullscreen = !st.hide_fullscreen;
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HoverTarget::StartupCheck => {
                    {
                        let mut st = rc.borrow_mut();
                        st.start_with_windows = !st.start_with_windows;
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HoverTarget::SaveBtn => {
                    if try_save_settings(&rc) {
                        let _ = DestroyWindow(hwnd);
                    } else {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                HoverTarget::None => {
                    if pt_in(x, y, rc_key_box()) {
                        let edit_key = rc.borrow().edit_key;
                        let _ = SetFocus(edit_key);
                    } else if pt_in(x, y, rc_offset_box()) {
                        let edit_offset = rc.borrow().edit_offset;
                        let _ = SetFocus(edit_offset);
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE.0 as usize {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if wparam.0 == VK_RETURN.0 as usize {
                if try_save_settings(&rc) {
                    let _ = DestroyWindow(hwnd);
                } else {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
