use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ai_usage_dock_core::layout::{compute_dock_layout, DockLayoutRequest, DockRect};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::{
    ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, IsWindow,
    IsWindowVisible, KillTimer, LoadCursorW, PostQuitMessage, PostThreadMessageW, RegisterClassExW,
    RegisterWindowMessageW, SetTimer, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW,
    HWND_TOPMOST, IDC_HAND, MA_NOACTIVATE, PBT_APMRESUMEAUTOMATIC, SWP_NOACTIVATE, SW_HIDE,
    SW_SHOWNA, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_POWERBROADCAST, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::d2d::{
    draw_pill_progress, draw_rounded_rect, draw_text, fill_circle, fill_rounded_rect, h_left,
    hex_color, rect_f, set_identity_transform, v_center, weight_bold, weight_medium, D2dResources,
};
use crate::flyout_window::{
    create_flyout_window, invalidate_flyout, WM_APP_FLYOUT_CLOSED, WM_APP_FLYOUT_EXIT,
    WM_APP_FLYOUT_SETTINGS,
};
use crate::settings_window::{create_settings_window, WM_APP_SETTINGS_CLOSED};
use crate::state::{
    AppState, DockViewModel, WM_APP_BALLOON, WM_APP_DATA_UPDATED, WM_APP_RECREATE_DOCK,
    WM_APP_SETTINGS_SAVED, WM_APP_TRAY,
};
use crate::tray::{
    TrayIconHost, CMD_TRAY_EXIT, CMD_TRAY_OPEN, CMD_TRAY_REFRESH, CMD_TRAY_SETTINGS,
};
use crate::win32::{
    apply_dock_styles, dpi_for_hwnd, dpi_scale_for_hwnd, ensure_topmost_above_taskbar,
    get_taskbars, get_userdata, is_covered_by_taskbar, is_fullscreen_foreground, module_handle,
    select_taskbar, set_window_opacity, set_window_owner, show_popup_menu, store_userdata,
    take_userdata, to_wide, MenuEntry,
};

const DOCK_CLASS: &str = "AiUsageDock.DockWindow";
const DOCK_HEIGHT_DIP: i32 = 44;
const TRAY_RESERVE_DIP: i32 = 110;
const MIN_ON_TASKBAR_HEIGHT_DIP: i32 = 30;

const TIMER_TICK: usize = 1;
const TIMER_AG: usize = 2;
const TIMER_DS: usize = 3;

const CMD_MENU_REFRESH: u32 = 1101;
const CMD_MENU_SETTINGS: u32 = 1102;
const CMD_MENU_EXIT: u32 = 1103;

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

struct DockState {
    hwnd: HWND,
    ui_thread_id: u32,
    state: Arc<AppState>,
    d2d: Rc<D2dResources>,
    rt: Option<ID2D1HwndRenderTarget>,
    tray: Option<Rc<TrayIconHost>>,
    flyout_hwnd: Option<HWND>,
    settings_hwnd: Option<HWND>,
    flyout_closed_at: Option<Instant>,
    owned_taskbar: HWND,
    last_dock_rect: DockRect,
    width_dip: i32,
    hidden_for_fullscreen: bool,
    hovered: bool,
    tracking_leave: bool,
    vm: DockViewModel,
    last_ds_timer_ms: u32,
}

struct DockPaintCtx {
    hwnd: HWND,
    d2d: Rc<D2dResources>,
    hovered: bool,
    vm: DockViewModel,
}

struct GeometryPlan {
    new_owner: Option<HWND>,
    new_rect: Option<DockRect>,
}

pub fn register_dock_class() {
    let cls = to_wide(DOCK_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(dock_wndproc),
        hInstance: module_handle().into(),
        hCursor: unsafe { LoadCursorW(None, IDC_HAND).unwrap_or_default() },
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }
}

pub fn create_dock_window(
    ui_thread_id: u32,
    state: Arc<AppState>,
    d2d: Rc<D2dResources>,
) -> Option<HWND> {
    let cls = to_wide(DOCK_CLASS);
    let title = to_wide("AI Usage Dock");

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            428,
            46,
            None,
            None,
            module_handle(),
            None,
        )
    }
    .ok()?;

    apply_dock_styles(hwnd);
    let settings = state.settings();
    set_window_opacity(hwnd, settings.dock.opacity);

    let tb_created_w = to_wide("TaskbarCreated");
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(tb_created_w.as_ptr())) };
    TASKBAR_CREATED_MSG.store(taskbar_created_msg, Ordering::Relaxed);

    let vm = state.build_dock_view_model();
    let width_dip = vm.target_width_dip;
    let ds_ms = state.deepseek_timer_ms();
    let ag_ms = state.antigravity_interval().as_millis() as u32;

    let tray = Rc::new(TrayIconHost::new(hwnd, &vm.tooltip));

    state.ui_hwnd.store(hwnd.0 as isize, Ordering::SeqCst);

    let rc = Rc::new(RefCell::new(DockState {
        hwnd,
        ui_thread_id,
        state: state.clone(),
        d2d,
        rt: None,
        tray: Some(tray),
        flyout_hwnd: None,
        settings_hwnd: None,
        flyout_closed_at: None,
        owned_taskbar: HWND::default(),
        last_dock_rect: DockRect::default(),
        width_dip,
        hidden_for_fullscreen: false,
        hovered: false,
        tracking_leave: false,
        vm,
        last_ds_timer_ms: ds_ms,
    }));

    unsafe {
        store_userdata(hwnd, rc.clone());
    }
    sync_dock_geometry(&rc);

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        ensure_topmost_above_taskbar(hwnd);
        SetTimer(hwnd, TIMER_TICK, 500, None);
        SetTimer(hwnd, TIMER_AG, ag_ms.max(5_000), None);
        SetTimer(hwnd, TIMER_DS, ds_ms.max(30_000), None);
    }

    state.spawn_refresh_all();
    Some(hwnd)
}

fn sync_dock_geometry(rc: &Rc<RefCell<DockState>>) {
    let (hwnd, width_dip, state) = {
        let st = rc.borrow();
        (st.hwnd, st.width_dip, st.state.clone())
    };

    // Perform Win32 / Shell IPC calls (SHAppBarMessage, EnumWindows, DPI query)
    // strictly outside any RefCell borrow so re-entrant WndProc messages never panic.
    let settings = state.settings();
    let bars = get_taskbars();
    let Some(tb) = select_taskbar(&bars, Some(&settings.dock.monitor)) else {
        return;
    };

    let scale = dpi_scale_for_hwnd(hwnd);
    let layout = compute_dock_layout(&DockLayoutRequest {
        taskbar: tb.rect,
        edge: tb.edge,
        auto_hide: tb.auto_hide,
        monitor: tb.monitor,
        dpi_scale: scale,
        width_dip,
        desired_height_dip: DOCK_HEIGHT_DIP,
        min_on_taskbar_height_dip: MIN_ON_TASKBAR_HEIGHT_DIP,
        offset_px: settings.dock.offset_x,
        tray_reserve_dip: TRAY_RESERVE_DIP,
        gap_dip: 4,
        prefer_on_taskbar: true,
    });

    let plan = {
        let mut st = rc.borrow_mut();
        if st.width_dip != width_dip {
            return;
        }
        let new_owner = if tb.handle != st.owned_taskbar {
            st.owned_taskbar = tb.handle;
            Some(tb.handle)
        } else {
            None
        };
        let new_rect = if layout.rect != st.last_dock_rect {
            st.last_dock_rect = layout.rect;
            Some(layout.rect)
        } else {
            None
        };
        GeometryPlan {
            new_owner,
            new_rect,
        }
    };

    if let Some(owner) = plan.new_owner {
        set_window_owner(hwnd, owner);
    }
    if let Some(rect) = plan.new_rect {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                rect.width,
                rect.height,
                SWP_NOACTIVATE,
            );
        }
    }
}

fn refresh_ui(rc: &Rc<RefCell<DockState>>) {
    let state = rc.borrow().state.clone();
    state.update_queued.store(false, Ordering::SeqCst);
    let vm = state.build_dock_view_model();
    let tip = vm.tooltip.clone();
    let ds_ms = state.deepseek_timer_ms();

    let (hwnd, tray, geometry_changed, new_ds_timer, flyout_to_invalidate) = {
        let mut st = rc.borrow_mut();
        st.vm = vm;
        let mut geom_changed = false;
        if st.width_dip != st.vm.target_width_dip {
            st.width_dip = st.vm.target_width_dip;
            geom_changed = true;
        }
        let timer_update = if ds_ms != st.last_ds_timer_ms {
            st.last_ds_timer_ms = ds_ms;
            Some(ds_ms.max(30_000))
        } else {
            None
        };
        (
            st.hwnd,
            st.tray.clone(),
            geom_changed,
            timer_update,
            st.flyout_hwnd,
        )
    };

    if let Some(tray) = tray {
        tray.set_tooltip(&tip);
    }
    if geometry_changed {
        sync_dock_geometry(rc);
    }
    if let Some(ms) = new_ds_timer {
        unsafe {
            SetTimer(hwnd, TIMER_DS, ms, None);
        }
    }
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
    if let Some(fh) = flyout_to_invalidate {
        if unsafe { IsWindow(fh).as_bool() } {
            invalidate_flyout(fh);
        }
    }
}

fn handle_tick(rc: &Rc<RefCell<DockState>>) {
    let (hwnd, flyout_hwnd, settings_hwnd, state, was_hidden) = {
        let st = rc.borrow();
        (
            st.hwnd,
            st.flyout_hwnd,
            st.settings_hwnd,
            st.state.clone(),
            st.hidden_for_fullscreen,
        )
    };

    let flyout_open = flyout_hwnd
        .is_some_and(|h| unsafe { IsWindow(h).as_bool() && IsWindowVisible(h).as_bool() });
    let settings_open = settings_hwnd.is_some_and(|h| unsafe { IsWindow(h).as_bool() });
    if flyout_open || settings_open {
        return;
    }

    let hide_on_fs = state.settings().dock.hide_on_fullscreen;
    let fullscreen = hide_on_fs && is_fullscreen_foreground(hwnd);
    if fullscreen != was_hidden {
        rc.borrow_mut().hidden_for_fullscreen = fullscreen;
        unsafe {
            let _ = ShowWindow(hwnd, if fullscreen { SW_HIDE } else { SW_SHOWNA });
        }
    }
    if fullscreen {
        return;
    }

    sync_dock_geometry(rc);
    let last_rect = rc.borrow().last_dock_rect;
    if is_covered_by_taskbar(hwnd, last_rect) {
        ensure_topmost_above_taskbar(hwnd);
    }
}

fn toggle_flyout(rc: &Rc<RefCell<DockState>>) {
    let existing = rc.borrow_mut().flyout_hwnd.take();
    if let Some(fh) = existing {
        if unsafe { IsWindow(fh).as_bool() } {
            unsafe {
                let _ = DestroyWindow(fh);
            }
            return;
        }
    }

    let (hwnd, dock_rect, state, d2d, recently_closed) = {
        let st = rc.borrow();
        let recent = st
            .flyout_closed_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        (
            st.hwnd,
            st.last_dock_rect,
            st.state.clone(),
            st.d2d.clone(),
            recent,
        )
    };
    if recently_closed {
        return;
    }

    let created = create_flyout_window(hwnd, dock_rect, state, d2d);
    rc.borrow_mut().flyout_hwnd = created;
}

fn open_settings(rc: &Rc<RefCell<DockState>>) {
    let (existing_settings, hwnd, state, d2d) = {
        let st = rc.borrow();
        (st.settings_hwnd, st.hwnd, st.state.clone(), st.d2d.clone())
    };
    if existing_settings.is_some_and(|h| unsafe { IsWindow(h).as_bool() }) {
        return;
    }
    let old_flyout = rc.borrow_mut().flyout_hwnd.take();
    if let Some(fh) = old_flyout {
        if unsafe { IsWindow(fh).as_bool() } {
            unsafe {
                let _ = DestroyWindow(fh);
            }
        }
    }
    let created = create_settings_window(hwnd, state, d2d);
    rc.borrow_mut().settings_hwnd = created;
}

fn request_exit(rc: &Rc<RefCell<DockState>>) {
    let hwnd = {
        let st = rc.borrow();
        st.state.exiting.store(true, Ordering::SeqCst);
        st.state.ui_hwnd.store(0, Ordering::SeqCst);
        st.hwnd
    };
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

fn apply_saved_settings(rc: &Rc<RefCell<DockState>>) {
    let (hwnd, state) = {
        let st = rc.borrow();
        (st.hwnd, st.state.clone())
    };
    let s = state.reload_settings();
    let ag_ms = state.antigravity_interval().as_millis() as u32;
    let ds_ms = state.deepseek_timer_ms();
    {
        let mut st = rc.borrow_mut();
        st.last_ds_timer_ms = ds_ms;
        st.last_dock_rect = DockRect::default();
    }
    set_window_opacity(hwnd, s.dock.opacity);
    unsafe {
        SetTimer(hwnd, TIMER_AG, ag_ms.max(5_000), None);
        SetTimer(hwnd, TIMER_DS, ds_ms.max(30_000), None);
    }
    sync_dock_geometry(rc);
    refresh_ui(rc);
    state.spawn_refresh_all();
}

fn ensure_dock_rt(rc: &Rc<RefCell<DockState>>) -> Option<ID2D1HwndRenderTarget> {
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

fn paint_dock(rc: &Rc<RefCell<DockState>>) {
    let Some(rt) = ensure_dock_rt(rc) else {
        return;
    };
    let ctx = {
        let st = rc.borrow();
        DockPaintCtx {
            hwnd: st.hwnd,
            d2d: st.d2d.clone(),
            hovered: st.hovered,
            vm: st.vm.clone(),
        }
    };
    if !ctx.draw(&rt) {
        let old = rc.borrow_mut().rt.take();
        drop(old);
    }
}

impl DockPaintCtx {
    fn draw(&self, rt: &ID2D1HwndRenderTarget) -> bool {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let scale = dpi_scale_for_hwnd(self.hwnd) as f32;
        let w = (rc.right - rc.left) as f32 / scale;
        let h = (rc.bottom - rc.top) as f32 / scale;

        let bg = if self.hovered { 0x1C212E } else { 0x151821 };
        let border = if self.vm.has_error_border {
            0xF85149
        } else if self.hovered {
            0x434F68
        } else {
            0x30384A
        };

        unsafe {
            rt.BeginDraw();
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            set_identity_transform(&rt);
            rt.Clear(Some(&hex_color(bg)));
        }

        fill_rounded_rect(&rt, rect_f(0.5, 0.5, w - 1.0, h - 1.0), 8.0, hex_color(bg));
        draw_rounded_rect(
            &rt,
            rect_f(0.5, 0.5, w - 1.0, h - 1.0),
            8.0,
            hex_color(border),
            1.0,
        );

        let pad_x = 9.0f32;
        let cy = h * 0.5;

        // Column 0: DeepSeek (width 92)
        fill_circle(&rt, pad_x + 2.75, cy - 8.0, 2.75, hex_color(0x5B7FFF));
        if let Ok(fmt) = self
            .d2d
            .text_format(9.5, weight_medium(), h_left(), v_center(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                "DeepSeek",
                rect_f(pad_x + 10.0, cy - 14.5, 80.0, 13.0),
                hex_color(0x8E9AB0),
            );
        }
        if let Ok(fmt) = self
            .d2d
            .text_format(12.5, weight_bold(), h_left(), v_center(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                &self.vm.deepseek_text,
                rect_f(pad_x, cy - 1.0, 90.0, 16.0),
                hex_color(0xF2F6FC),
            );
        }

        // Columns 1..=visible_tiles: Antigravity quota tiles (98 DIP each)
        let label_fmt = self
            .d2d
            .text_format(9.5, weight_medium(), h_left(), v_center(), true, false)
            .ok();
        let val_fmt = self
            .d2d
            .text_format(11.5, weight_bold(), h_left(), v_center(), true, false)
            .ok();

        for idx in 0..self.vm.visible_tiles {
            let x = pad_x + 92.0 + (idx as f32) * 98.0;
            fill_rounded_rect(&rt, rect_f(x, 6.0, 1.0, h - 12.0), 0.5, hex_color(0x272E3D));

            let tile = &self.vm.tiles[idx];
            let tx = x + 8.0;
            let tw = 87.0;

            if let Some(fmt) = &label_fmt {
                draw_text(
                    &rt,
                    fmt,
                    &tile.label,
                    rect_f(tx, cy - 16.5, tw, 12.0),
                    hex_color(0x8E9AB0),
                );
            }
            if let Some(fmt) = &val_fmt {
                draw_text(
                    &rt,
                    fmt,
                    &tile.value,
                    rect_f(tx, cy - 4.0, tw, 15.0),
                    hex_color(0xF2F6FC),
                );
            }
            draw_pill_progress(
                &rt,
                rect_f(tx, cy + 12.0, tw, 3.0),
                tile.percent,
                hex_color(tile.bar_color_rgb),
                hex_color(0x272E3E),
            );
        }

        let status_x = pad_x + 92.0 + (self.vm.visible_tiles as f32) * 98.0;
        let status_w = (w - pad_x - status_x).max(10.0);

        if self.vm.has_error_border {
            if let Ok(fmt) = self
                .d2d
                .text_format(10.5, weight_bold(), h_left(), v_center(), false, false)
            {
                draw_text(
                    &rt,
                    &fmt,
                    "!",
                    rect_f(status_x + 1.0, cy - 7.0, 10.0, 14.0),
                    hex_color(0xF85149),
                );
            }
        }

        fill_circle(
            &rt,
            status_x + status_w * 0.5,
            8.25,
            3.25,
            hex_color(self.vm.status_dot_rgb),
        );

        let end = unsafe { rt.EndDraw(None, None) };
        end.is_ok()
    }
}

unsafe extern "system" fn dock_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = take_userdata::<DockState>(hwnd);
        return LRESULT(0);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }

    let Some(rc) = get_userdata::<DockState>(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb_msg != 0 && msg == tb_msg {
        let (tray, tip) = {
            let mut st = rc.borrow_mut();
            st.owned_taskbar = HWND::default();
            st.last_dock_rect = DockRect::default();
            (st.tray.clone(), st.vm.tooltip.clone())
        };
        if let Some(tray) = tray {
            tray.add(&tip);
        }
        sync_dock_geometry(&rc);
        return LRESULT(0);
    }

    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_dock(&rc);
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
            let old_rt = {
                let mut st = rc.borrow_mut();
                st.last_dock_rect = DockRect::default();
                st.rt.take()
            };
            drop(old_rt);
            sync_dock_geometry(&rc);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            rc.borrow_mut().last_dock_rect = DockRect::default();
            sync_dock_geometry(&rc);
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            if wparam.0 == PBT_APMRESUMEAUTOMATIC as usize {
                let state = rc.borrow().state.clone();
                state.spawn_refresh_all();
            }
            LRESULT(1)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_TICK => handle_tick(&rc),
                TIMER_AG => {
                    let state = rc.borrow().state.clone();
                    state.spawn_refresh_antigravity();
                }
                TIMER_DS => {
                    let state = rc.borrow().state.clone();
                    state.spawn_refresh_deepseek();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (need_track, need_invalidate) = {
                let mut st = rc.borrow_mut();
                let track = !st.tracking_leave;
                if track {
                    st.tracking_leave = true;
                }
                let inv = !st.hovered;
                if inv {
                    st.hovered = true;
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
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let need_invalidate = {
                let mut st = rc.borrow_mut();
                st.tracking_leave = false;
                let was = st.hovered;
                st.hovered = false;
                was
            };
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            toggle_flyout(&rc);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let choice = show_popup_menu(
                hwnd,
                pt.x,
                pt.y,
                &[
                    MenuEntry::Item(CMD_MENU_REFRESH, "새로고침"),
                    MenuEntry::Item(CMD_MENU_SETTINGS, "설정..."),
                    MenuEntry::Separator,
                    MenuEntry::Item(CMD_MENU_EXIT, "종료"),
                ],
            );
            match choice {
                Some(CMD_MENU_REFRESH) => {
                    let state = rc.borrow().state.clone();
                    state.spawn_refresh_all();
                }
                Some(CMD_MENU_SETTINGS) => open_settings(&rc),
                Some(CMD_MENU_EXIT) => request_exit(&rc),
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_DATA_UPDATED => {
            refresh_ui(&rc);
            LRESULT(0)
        }
        WM_APP_BALLOON => {
            let (state, tray) = {
                let st = rc.borrow();
                (st.state.clone(), st.tray.clone())
            };
            let items = state.drain_balloons();
            if let Some(tray) = tray {
                for (title, body) in items {
                    tray.show_balloon(&title, &body);
                }
            }
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            let cmd = if ev == WM_LBUTTONUP {
                Some(CMD_TRAY_OPEN)
            } else if ev == WM_RBUTTONUP {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                show_popup_menu(
                    hwnd,
                    pt.x,
                    pt.y,
                    &[
                        MenuEntry::Item(CMD_TRAY_OPEN, "열기"),
                        MenuEntry::Item(CMD_TRAY_REFRESH, "새로고침"),
                        MenuEntry::Separator,
                        MenuEntry::Item(CMD_TRAY_SETTINGS, "설정..."),
                        MenuEntry::Item(CMD_TRAY_EXIT, "종료"),
                    ],
                )
            } else {
                None
            };
            match cmd {
                Some(CMD_TRAY_OPEN) => toggle_flyout(&rc),
                Some(CMD_TRAY_REFRESH) => {
                    let state = rc.borrow().state.clone();
                    state.spawn_refresh_all();
                }
                Some(CMD_TRAY_SETTINGS) => open_settings(&rc),
                Some(CMD_TRAY_EXIT) => request_exit(&rc),
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_FLYOUT_SETTINGS => {
            open_settings(&rc);
            LRESULT(0)
        }
        WM_APP_FLYOUT_EXIT => {
            request_exit(&rc);
            LRESULT(0)
        }
        WM_APP_FLYOUT_CLOSED => {
            let mut st = rc.borrow_mut();
            st.flyout_hwnd = None;
            st.flyout_closed_at = Some(Instant::now());
            LRESULT(0)
        }
        WM_APP_SETTINGS_SAVED => {
            apply_saved_settings(&rc);
            LRESULT(0)
        }
        WM_APP_SETTINGS_CLOSED => {
            rc.borrow_mut().settings_hwnd = None;
            LRESULT(0)
        }
        WM_CLOSE => {
            request_exit(&rc);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_TICK);
            let _ = KillTimer(hwnd, TIMER_AG);
            let _ = KillTimer(hwnd, TIMER_DS);
            let (old_tray, old_rt, old_flyout, old_settings, exiting, ui_thread_id) = {
                let mut st = rc.borrow_mut();
                st.state.ui_hwnd.store(0, Ordering::SeqCst);
                (
                    st.tray.take(),
                    st.rt.take(),
                    st.flyout_hwnd.take(),
                    st.settings_hwnd.take(),
                    st.state.exiting.load(Ordering::SeqCst),
                    st.ui_thread_id,
                )
            };
            if let Some(tray) = old_tray {
                tray.remove();
            }
            drop(old_rt);
            if let Some(fh) = old_flyout {
                if IsWindow(fh).as_bool() {
                    let _ = DestroyWindow(fh);
                }
            }
            if let Some(sh) = old_settings {
                if IsWindow(sh).as_bool() {
                    let _ = DestroyWindow(sh);
                }
            }
            if exiting {
                PostQuitMessage(0);
            } else {
                let _ = PostThreadMessageW(
                    ui_thread_id,
                    WM_APP_RECREATE_DOCK,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
