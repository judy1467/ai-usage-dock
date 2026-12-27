use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ai_usage_dock_core::antigravity::{format_pair, from_group, resolve_windows, QuotaWindowPair};
use ai_usage_dock_core::layout::DockRect;
use ai_usage_dock_core::models::{format_reset_time, ProviderHealth};
use chrono::{DateTime, Duration as ChronoDuration, Local, Utc};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, InvalidateRect, PAINTSTRUCT,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, LoadCursorW, PostMessageW,
    RegisterClassExW, SetCursor, SetForegroundWindow, SetWindowPos, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, IDC_HAND, SWP_NOACTIVATE, SW_SHOW, WA_INACTIVE,
    WM_ACTIVATE, WM_APP, WM_DPICHANGED, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCDESTROY, WM_PAINT, WM_SIZE, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::d2d::{
    draw_pill_progress, draw_rounded_rect, draw_sparkline, draw_text, fill_circle,
    fill_rounded_rect, h_center, h_left, h_right, hex_color, rect_f, set_identity_transform,
    v_center, v_top, weight_bold, weight_medium, weight_normal, weight_semibold, D2dResources,
};
use crate::state::{AppState, WM_APP_CLOSE_FLYOUT};
use crate::win32::{
    apply_rounded_dark_chrome, dpi_for_hwnd, dpi_scale_for_hwnd, get_taskbars, get_userdata,
    module_handle, select_taskbar, show_popup_menu, store_userdata, take_userdata, to_wide,
    MenuEntry,
};

pub const WM_APP_FLYOUT_SETTINGS: u32 = WM_APP + 20;
pub const WM_APP_FLYOUT_EXIT: u32 = WM_APP + 21;
pub const WM_APP_FLYOUT_CLOSED: u32 = WM_APP + 22;

const FLYOUT_CLASS: &str = "AiUsageDock.FlyoutWindow";
const FLYOUT_WIDTH_DIP: f32 = 436.0;
const FLYOUT_MAX_HEIGHT_DIP: f32 = 560.0;
const LIST_MAX_HEIGHT_DIP: f32 = 274.0;
const CARD_HEIGHT_DIP: f32 = 74.0;
const CARD_GAP_DIP: f32 = 7.0;

const CMD_MORE_SETTINGS: u32 = 2001;
const CMD_MORE_EXIT: u32 = 2002;

struct FlyoutRow {
    display_name: String,
    value_text: String,
    percent: f64,
    has_value: bool,
    reset_text: String,
}

struct FlyoutState {
    hwnd: HWND,
    dock_hwnd: HWND,
    dock_rect: DockRect,
    state: Arc<AppState>,
    d2d: Rc<D2dResources>,
    rt: Option<ID2D1HwndRenderTarget>,
    shown_at: Instant,
    ever_activated: bool,
    menu_open: bool,
    tracking_leave: bool,
    hover_refresh: bool,
    hover_more: bool,
    hover_row: Option<usize>,
    scroll_y: f32,
    max_scroll: f32,
    list_top_dip: f32,
    list_height_dip: f32,
    refresh_rect: D2D_RECT_F,
    more_rect: D2D_RECT_F,
    spark_values: Vec<f64>,
}

pub fn register_flyout_class() {
    let cls = to_wide(FLYOUT_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(flyout_wndproc),
        hInstance: module_handle().into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }
}

pub fn create_flyout_window(
    dock_hwnd: HWND,
    dock_rect: DockRect,
    state: Arc<AppState>,
    d2d: Rc<D2dResources>,
) -> Option<HWND> {
    let cls = to_wide(FLYOUT_CLASS);
    let title = to_wide("AI 사용량");

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            dock_rect.left,
            dock_rect.top,
            436,
            420,
            None,
            None,
            module_handle(),
            None,
        )
    }
    .ok()?;

    apply_rounded_dark_chrome(hwnd, true);

    let rc = Rc::new(RefCell::new(FlyoutState {
        hwnd,
        dock_hwnd,
        dock_rect,
        state,
        d2d,
        rt: None,
        shown_at: Instant::now(),
        ever_activated: false,
        menu_open: false,
        tracking_leave: false,
        hover_refresh: false,
        hover_more: false,
        hover_row: None,
        scroll_y: 0.0,
        max_scroll: 0.0,
        list_top_dip: 216.0,
        list_height_dip: 160.0,
        refresh_rect: rect_f(306.0, 12.0, 82.0, 26.0),
        more_rect: rect_f(392.0, 12.0, 28.0, 26.0),
        spark_values: Vec::new(),
    }));

    reload_sparkline(&rc);
    unsafe {
        store_userdata(hwnd, rc.clone());
    }
    sync_flyout_position(&rc);

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    Some(hwnd)
}

pub fn invalidate_flyout(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        if let Some(rc) = get_userdata::<FlyoutState>(hwnd) {
            reload_sparkline(&rc);
            sync_flyout_position(&rc);
        }
        let _ = InvalidateRect(hwnd, None, false);
    }
}

fn reload_sparkline(rc: &Rc<RefCell<FlyoutState>>) {
    let state = rc.borrow().state.clone();
    let snap = state.usage_store.snapshot();
    let pref = state.preferred_currency();
    let active_currency = snap
        .last_good_deepseek
        .as_ref()
        .and_then(|ds| ds.get_by_currency(&pref))
        .map(|b| b.currency.clone())
        .unwrap_or(pref);

    let history = state
        .history_store
        .load_recent(Utc::now() - ChronoDuration::days(7));
    let mut pts: Vec<(DateTime<Utc>, f64)> = history
        .into_iter()
        .filter(|p| p.currency.eq_ignore_ascii_case(&active_currency))
        .filter_map(|p| p.total.to_string().parse::<f64>().ok().map(|v| (p.timestamp, v)))
        .collect();
    pts.sort_by_key(|(ts, _)| *ts);
    if pts.len() > 80 {
        pts.drain(0..pts.len() - 80);
    }
    let values: Vec<f64> = pts.into_iter().map(|(_, v)| v).collect();
    rc.borrow_mut().spark_values = values;
}

fn build_flyout_rows(state: &AppState) -> Vec<FlyoutRow> {
    let snap = state.usage_store.snapshot();
    let Some(ag) = snap.last_good_antigravity.as_ref() else {
        return Vec::new();
    };
    let now = Utc::now();

    if let Some(qgroups) = ag.quota_groups.as_deref().filter(|g| !g.is_empty()) {
        qgroups
            .iter()
            .map(|g| {
                let pair = from_group(Some(g));
                make_row(&g.display_name, &pair, None, None, now)
            })
            .collect()
    } else {
        ag.family_groups
            .iter()
            .map(|g| {
                let pair = resolve_windows(Some(ag), Some(&g.family));
                let fallback_reset = g.models.first().and_then(|m| m.reset_at);
                make_row(
                    &g.display_name,
                    &pair,
                    g.remaining_fraction,
                    fallback_reset,
                    now,
                )
            })
            .collect()
    }
}

fn active_monitor_rect(state: &AppState) -> DockRect {
    let mon = state.settings().dock.monitor;
    let bars = get_taskbars();
    if let Some(tb) = select_taskbar(&bars, Some(&mon)) {
        tb.monitor
    } else {
        DockRect::new(0, 0, 1920, 1080)
    }
}

fn sync_flyout_position(rc: &Rc<RefCell<FlyoutState>>) {
    let (hwnd, dock_hwnd, dock_rect, state) = {
        let st = rc.borrow();
        (st.hwnd, st.dock_hwnd, st.dock_rect, st.state.clone())
    };

    let rows = build_flyout_rows(&state);
    let content_h = if rows.is_empty() {
        44.0
    } else {
        rows.len() as f32 * CARD_HEIGHT_DIP
            + (rows.len().saturating_sub(1)) as f32 * CARD_GAP_DIP
    };
    let list_top_dip = 216.0;
    let list_height_dip = content_h.min(LIST_MAX_HEIGHT_DIP);
    let max_scroll = (content_h - list_height_dip).max(0.0);

    let total_h = (list_top_dip + list_height_dip + 42.0).min(FLYOUT_MAX_HEIGHT_DIP);

    let mut scale = dpi_scale_for_hwnd(hwnd);
    if scale <= 0.0 {
        scale = dpi_scale_for_hwnd(dock_hwnd);
    }
    let w_px = (FLYOUT_WIDTH_DIP as f64 * scale).round() as i32;
    let h_px = (total_h as f64 * scale).round() as i32;

    // Query monitor bounds outside any RefCell borrow (get_taskbars invokes SHAppBarMessage).
    let monitor = active_monitor_rect(&state);
    let margin = (8.0 * scale).round() as i32;
    let gap = (10.0 * scale).round() as i32;

    let min_left = monitor.left + margin;
    let max_left = (monitor.right() - w_px - margin).max(min_left);
    let left = (dock_rect.right() - w_px).clamp(min_left, max_left);

    let mut top = dock_rect.top - h_px - gap;
    if top < monitor.top + margin {
        top = dock_rect.bottom() + gap;
    }
    let min_top = monitor.top + margin;
    let max_top = (monitor.bottom() - h_px - margin).max(min_top);
    top = top.clamp(min_top, max_top);

    {
        let mut st = rc.borrow_mut();
        st.list_top_dip = list_top_dip;
        st.list_height_dip = list_height_dip;
        st.max_scroll = max_scroll;
        st.scroll_y = st.scroll_y.clamp(0.0, max_scroll);
    }

    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, left, top, w_px, h_px, SWP_NOACTIVATE);
    }
}

enum ClickAction {
    None,
    Refresh,
    OpenMoreMenu { anchor: POINT, dock_hwnd: HWND },
}

struct FlyoutPaintCtx {
    hwnd: HWND,
    state: Arc<AppState>,
    d2d: Rc<D2dResources>,
    hover_refresh: bool,
    hover_more: bool,
    hover_row: Option<usize>,
    scroll_y: f32,
    max_scroll: f32,
    list_top_dip: f32,
    list_height_dip: f32,
    refresh_rect: D2D_RECT_F,
    more_rect: D2D_RECT_F,
    spark_values: Vec<f64>,
}

fn ensure_flyout_rt(rc: &Rc<RefCell<FlyoutState>>) -> Option<ID2D1HwndRenderTarget> {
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

fn paint_flyout(rc: &Rc<RefCell<FlyoutState>>) {
    let Some(rt) = ensure_flyout_rt(rc) else {
        return;
    };
    let mut ctx = {
        let st = rc.borrow();
        FlyoutPaintCtx {
            hwnd: st.hwnd,
            state: st.state.clone(),
            d2d: st.d2d.clone(),
            hover_refresh: st.hover_refresh,
            hover_more: st.hover_more,
            hover_row: st.hover_row,
            scroll_y: st.scroll_y,
            max_scroll: st.max_scroll,
            list_top_dip: st.list_top_dip,
            list_height_dip: st.list_height_dip,
            refresh_rect: st.refresh_rect,
            more_rect: st.more_rect,
            spark_values: st.spark_values.clone(),
        }
    };
    let ok = ctx.draw(&rt);
    let old_rt = {
        let mut st = rc.borrow_mut();
        st.refresh_rect = ctx.refresh_rect;
        st.more_rect = ctx.more_rect;
        if ok { None } else { st.rt.take() }
    };
    drop(old_rt);
}

impl FlyoutPaintCtx {
    fn build_rows(&self) -> Vec<FlyoutRow> {
        build_flyout_rows(&self.state)
    }

    fn draw(&mut self, rt: &ID2D1HwndRenderTarget) -> bool {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let scale = dpi_scale_for_hwnd(self.hwnd) as f32;
        let w = (rc.right - rc.left) as f32 / scale;
        let h = (rc.bottom - rc.top) as f32 / scale;

        let snap = self.state.usage_store.snapshot();
        let pref_currency = self.state.preferred_currency();
        let rows = self.build_rows();
        let refreshing = self.state.is_refreshing();

        unsafe {
            rt.BeginDraw();
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            set_identity_transform(&rt);
            rt.Clear(Some(&hex_color(0x14171F)));
        }

        draw_rounded_rect(
            &rt,
            rect_f(0.5, 0.5, w - 1.0, h - 1.0),
            8.0,
            hex_color(0x323A4B),
            1.0,
        );

        // Header
        fill_rounded_rect(&rt, rect_f(16.0, 18.0, 4.0, 15.0), 2.0, hex_color(0x5B7FFF));
        if let Ok(fmt) = self
            .d2d
            .text_format(15.5, weight_bold(), h_left(), v_center(), false, false)
        {
            draw_text(
                &rt,
                &fmt,
                "AI 사용량",
                rect_f(28.0, 12.0, 180.0, 26.0),
                hex_color(0xF4F7FC),
            );
        }

        self.refresh_rect = rect_f(w - 130.0, 12.0, 82.0, 26.0);
        self.more_rect = rect_f(w - 44.0, 12.0, 28.0, 26.0);

        if self.hover_refresh {
            fill_rounded_rect(&rt, self.refresh_rect, 6.0, hex_color(0x232938));
        }
        if let Ok(fmt) = self
            .d2d
            .text_format(11.5, weight_medium(), h_center(), v_center(), false, false)
        {
            draw_text(
                &rt,
                &fmt,
                if refreshing { "갱신 중…" } else { "↻ 새로고침" },
                self.refresh_rect,
                if refreshing {
                    hex_color(0x7E8BA3)
                } else {
                    hex_color(0xD8E0EE)
                },
            );
        }

        if self.hover_more {
            fill_rounded_rect(&rt, self.more_rect, 6.0, hex_color(0x232938));
        }
        if let Ok(fmt) = self
            .d2d
            .text_format(15.0, weight_bold(), h_center(), v_center(), false, false)
        {
            draw_text(&rt, &fmt, "⋯", self.more_rect, hex_color(0xD8E0EE));
        }

        // DeepSeek card
        let ds_card = rect_f(16.0, 50.0, w - 32.0, 122.0);
        fill_rounded_rect(&rt, ds_card, 8.0, hex_color(0x1A1F2B));
        draw_rounded_rect(&rt, ds_card, 8.0, hex_color(0x272F40), 1.0);

        fill_circle(&rt, 33.0, 68.0, 3.0, hex_color(0x5B7FFF));
        if let Ok(fmt) = self
            .d2d
            .text_format(10.5, weight_bold(), h_left(), v_center(), false, false)
        {
            draw_text(
                &rt,
                &fmt,
                "DEEPSEEK API",
                rect_f(42.0, 60.0, 140.0, 16.0),
                hex_color(0x7E8BA3),
            );
        }

        let ds_health = snap
            .deepseek_result
            .as_ref()
            .map(|r| r.health)
            .unwrap_or(ProviderHealth::Ok);
        let (pill_bg, pill_border, pill_fg) = health_pill_colors(ds_health);
        let badge_text = if ds_health == ProviderHealth::Ok {
            "사용 가능"
        } else {
            health_text(ds_health)
        };
        let badge_rect = rect_f(w - 116.0, 58.0, 86.0, 20.0);
        fill_rounded_rect(&rt, badge_rect, 10.0, hex_color(pill_bg));
        draw_rounded_rect(&rt, badge_rect, 10.0, hex_color(pill_border), 1.0);
        fill_circle(
            &rt,
            badge_rect.left + 11.0,
            badge_rect.top + 10.0,
            2.75,
            hex_color(pill_fg),
        );
        if let Ok(fmt) = self
            .d2d
            .text_format(10.5, weight_semibold(), h_left(), v_center(), false, false)
        {
            draw_text(
                &rt,
                &fmt,
                badge_text,
                rect_f(badge_rect.left + 19.0, badge_rect.top, 64.0, 20.0),
                hex_color(pill_fg),
            );
        }

        let (bal_str, detail_str, spend_str) = if let Some(ds) = snap.last_good_deepseek.as_ref() {
            if let Some(p) = ds.get_by_currency(&pref_currency) {
                let spend = match ds.today_spend_estimate {
                    Some(sp) => format!("오늘 사용 ≈ {}{:.2} (추정)", p.symbol(), sp),
                    None => "오늘 사용 -".to_string(),
                };
                (
                    p.format_total(),
                    format!(
                        "충전 {}{:.2} · 보너스 {}{:.2} · {}",
                        p.symbol(),
                        p.topped_up,
                        p.symbol(),
                        p.granted,
                        p.currency
                    ),
                    spend,
                )
            } else {
                ("-".into(), "데이터 없음".into(), "오늘 사용 -".into())
            }
        } else {
            (
                "-".into(),
                snap.deepseek_result
                    .as_ref()
                    .and_then(|r| r.error_detail.clone())
                    .unwrap_or_else(|| "데이터 없음".into()),
                "오늘 사용 -".into(),
            )
        };

        let has_spark = self.spark_values.len() >= 2;
        let text_max_w = if has_spark { w - 208.0 } else { w - 60.0 };

        if let Ok(fmt) = self
            .d2d
            .text_format(27.0, weight_bold(), h_left(), v_top(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                &bal_str,
                rect_f(30.0, 82.0, text_max_w, 36.0),
                hex_color(0xF5F8FC),
            );
        }
        if let Ok(fmt) = self
            .d2d
            .text_format(11.0, weight_normal(), h_left(), v_top(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                &detail_str,
                rect_f(30.0, 122.0, text_max_w, 18.0),
                hex_color(0x94A0B4),
            );
        }
        if let Ok(fmt) = self
            .d2d
            .text_format(11.0, weight_medium(), h_left(), v_top(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                &spend_str,
                rect_f(30.0, 141.0, text_max_w, 18.0),
                hex_color(0xE3A028),
            );
        }

        if has_spark {
            let sp_box = rect_f(w - 172.0, 88.0, 142.0, 68.0);
            fill_rounded_rect(&rt, sp_box, 6.0, hex_color(0x151923));
            draw_rounded_rect(&rt, sp_box, 6.0, hex_color(0x232A39), 1.0);
            draw_sparkline(
                &self.d2d,
                &rt,
                sp_box.left + 6.0,
                sp_box.top + 5.0,
                130.0,
                42.0,
                &self.spark_values,
            );
            if let Ok(fmt) = self
                .d2d
                .text_format(9.5, weight_normal(), h_right(), v_top(), false, false)
            {
                draw_text(
                    &rt,
                    &fmt,
                    "최근 7일 잔액",
                    rect_f(sp_box.left + 4.0, sp_box.top + 49.0, 132.0, 14.0),
                    hex_color(0x6C788E),
                );
            }
        }

        // Antigravity header
        let ag_y = 186.0f32;
        fill_circle(&rt, 21.0, ag_y + 10.0, 3.0, hex_color(0x8B7CFF));
        if let Ok(fmt) = self
            .d2d
            .text_format(10.5, weight_bold(), h_left(), v_center(), false, false)
        {
            draw_text(
                &rt,
                &fmt,
                "ANTIGRAVITY",
                rect_f(30.0, ag_y, 92.0, 20.0),
                hex_color(0x7E8BA3),
            );
        }

        let plan_name = snap
            .last_good_antigravity
            .as_ref()
            .map(|a| a.plan_name.as_str())
            .unwrap_or("플랜 -");
        let plan_w = (plan_name.chars().count() as f32 * 7.5 + 16.0).clamp(36.0, 110.0);
        let plan_rect = rect_f(114.0, ag_y + 1.0, plan_w, 18.0);
        fill_rounded_rect(&rt, plan_rect, 5.0, hex_color(0x1B2740));
        draw_rounded_rect(&rt, plan_rect, 5.0, hex_color(0x2E4570), 1.0);
        if let Ok(fmt) = self
            .d2d
            .text_format(10.0, weight_semibold(), h_center(), v_center(), true, false)
        {
            draw_text(&rt, &fmt, plan_name, plan_rect, hex_color(0x73AEFF));
        }

        let ag_health = snap
            .antigravity_result
            .as_ref()
            .map(|r| r.health)
            .unwrap_or(ProviderHealth::Ok);
        let ag_status_str = match ag_health {
            ProviderHealth::Ok => "실행 중 · 30초 주기",
            ProviderHealth::Stale => "지연 · 재시도 중",
            ProviderHealth::AppDown => "앱 꺼짐",
            ProviderHealth::AuthFailed => "토큰 오류",
            ProviderHealth::ParseFailed => "업데이트 필요",
            ProviderHealth::NetworkFailed => "연결 오류",
        };
        let status_pill = rect_f(w - 150.0, ag_y, 132.0, 20.0);
        fill_rounded_rect(&rt, status_pill, 10.0, hex_color(0x191E2A));
        draw_rounded_rect(&rt, status_pill, 10.0, hex_color(0x272F40), 1.0);
        fill_circle(
            &rt,
            status_pill.left + 11.0,
            status_pill.top + 10.0,
            3.0,
            hex_color(health_color(ag_health)),
        );
        if let Ok(fmt) = self
            .d2d
            .text_format(10.0, weight_normal(), h_left(), v_center(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                ag_status_str,
                rect_f(status_pill.left + 19.0, status_pill.top, 108.0, 20.0),
                hex_color(0x9BA7BA),
            );
        }

        // Scrollable quota cards
        let clip_rect = rect_f(16.0, self.list_top_dip, w - 32.0, self.list_height_dip);
        unsafe {
            rt.PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }

        let card_w = if self.max_scroll > 0.0 {
            w - 42.0
        } else {
            w - 32.0
        };

        if rows.is_empty() {
            let empty_rc = rect_f(16.0, self.list_top_dip, card_w, 40.0);
            fill_rounded_rect(&rt, empty_rc, 7.0, hex_color(0x1A1F2B));
            draw_rounded_rect(&rt, empty_rc, 7.0, hex_color(0x272F40), 1.0);
            if let Ok(fmt) = self
                .d2d
                .text_format(12.0, weight_normal(), h_left(), v_center(), true, false)
            {
                let msg = snap
                    .antigravity_result
                    .as_ref()
                    .and_then(|r| r.error_detail.as_deref())
                    .unwrap_or("모델 정보 없음");
                draw_text(
                    &rt,
                    &fmt,
                    msg,
                    rect_f(28.0, self.list_top_dip, card_w - 24.0, 40.0),
                    hex_color(0x7F8CA3),
                );
            }
        } else {
            for (idx, row) in rows.iter().enumerate() {
                let ry = self.list_top_dip
                    + idx as f32 * (CARD_HEIGHT_DIP + CARD_GAP_DIP)
                    - self.scroll_y;
                if ry + CARD_HEIGHT_DIP < self.list_top_dip
                    || ry > self.list_top_dip + self.list_height_dip
                {
                    continue;
                }
                let card_rc = rect_f(16.0, ry, card_w, CARD_HEIGHT_DIP);
                let hovered = self.hover_row == Some(idx);
                fill_rounded_rect(
                    &rt,
                    card_rc,
                    7.0,
                    hex_color(if hovered { 0x1F2534 } else { 0x1A1F2B }),
                );
                draw_rounded_rect(
                    &rt,
                    card_rc,
                    7.0,
                    hex_color(if hovered { 0x343F57 } else { 0x272F40 }),
                    1.0,
                );

                if let Ok(fmt) = self
                    .d2d
                    .text_format(13.0, weight_semibold(), h_left(), v_center(), true, false)
                {
                    draw_text(
                        &rt,
                        &fmt,
                        &row.display_name,
                        rect_f(28.0, ry + 8.0, card_w - 116.0, 20.0),
                        hex_color(0xF0F4FA),
                    );
                }
                if let Ok(fmt) = self
                    .d2d
                    .text_format(13.0, weight_bold(), h_right(), v_center(), false, false)
                {
                    draw_text(
                        &rt,
                        &fmt,
                        &row.value_text,
                        rect_f(28.0 + card_w - 116.0, ry + 8.0, 92.0, 20.0),
                        hex_color(0xF0F4FA),
                    );
                }

                let bar_color = if !row.has_value {
                    0x7F8CA3
                } else if row.percent > 40.0 {
                    0x3FB950
                } else if row.percent > 15.0 {
                    0xE3A028
                } else {
                    0xF85149
                };
                draw_pill_progress(
                    &rt,
                    rect_f(28.0, ry + 36.0, card_w - 24.0, 5.0),
                    row.percent,
                    hex_color(bar_color),
                    hex_color(0x272E3E),
                );

                if let Ok(fmt) = self
                    .d2d
                    .text_format(10.5, weight_normal(), h_left(), v_center(), true, false)
                {
                    draw_text(
                        &rt,
                        &fmt,
                        &row.reset_text,
                        rect_f(28.0, ry + 48.0, card_w - 24.0, 16.0),
                        hex_color(0x7F8CA3),
                    );
                }
            }
        }

        if self.max_scroll > 0.0 {
            let content_h = self.list_height_dip + self.max_scroll;
            let thumb_h = (self.list_height_dip * self.list_height_dip / content_h).max(24.0);
            let thumb_y = self.list_top_dip
                + (self.scroll_y / self.max_scroll) * (self.list_height_dip - thumb_h);
            fill_rounded_rect(
                &rt,
                rect_f(w - 22.0, thumb_y, 4.0, thumb_h),
                2.0,
                hex_color(0x364056),
            );
        }

        unsafe {
            rt.PopAxisAlignedClip();
        }

        // Footer
        let foot_y = self.list_top_dip + self.list_height_dip + 10.0;
        fill_rounded_rect(
            &rt,
            rect_f(16.0, foot_y, w - 32.0, 1.0),
            0.5,
            hex_color(0x242B3A),
        );

        let (summary_text, footer_text) = if let Some(ag) = snap.last_good_antigravity.as_ref() {
            let summary = if let Some(qg) = ag.quota_groups.as_deref().filter(|g| !g.is_empty()) {
                format!(
                    "쿼터 그룹 {}개 · 모델 {}개 · 5시간 / 주간",
                    qg.len(),
                    ag.models.len()
                )
            } else {
                format!(
                    "모델 {}개 · 쿼터 풀 {}개 · 5시간 / 주간",
                    ag.models.len(),
                    ag.pool_count
                )
            };
            let local_ts: DateTime<Local> = ag.fetched_at.with_timezone(&Local);
            let foot = format!("최근 갱신 {} · 자동 30초/5분", local_ts.format("%H:%M:%S"));
            (summary, foot)
        } else {
            ("수집된 데이터가 없습니다.".into(), "자동 30초/5분".into())
        };

        if let Ok(fmt) = self
            .d2d
            .text_format(10.0, weight_normal(), h_left(), v_center(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                &summary_text,
                rect_f(16.0, foot_y + 7.0, 224.0, 18.0),
                hex_color(0x8E9AB0),
            );
        }
        if let Ok(fmt) = self
            .d2d
            .text_format(10.0, weight_normal(), h_right(), v_center(), true, false)
        {
            draw_text(
                &rt,
                &fmt,
                &footer_text,
                rect_f(236.0, foot_y + 7.0, w - 252.0, 18.0),
                hex_color(0x68748A),
            );
        }

        let end = unsafe { rt.EndDraw(None, None) };
        end.is_ok()
    }
}

impl FlyoutState {
    fn hit_test_dip(&self, x: f32, y: f32) -> (bool, bool, Option<usize>) {
        let on_refresh = pt_in_rect(x, y, self.refresh_rect);
        let on_more = pt_in_rect(x, y, self.more_rect);
        let mut row_hit = None;
        if (16.0..=FLYOUT_WIDTH_DIP - 16.0).contains(&x)
            && (self.list_top_dip..=self.list_top_dip + self.list_height_dip).contains(&y)
        {
            let rel_y = y - self.list_top_dip + self.scroll_y;
            let stride = CARD_HEIGHT_DIP + CARD_GAP_DIP;
            let idx = (rel_y / stride).floor() as isize;
            if idx >= 0 && (rel_y - idx as f32 * stride) <= CARD_HEIGHT_DIP {
                let count = build_flyout_rows(&self.state).len();
                if (idx as usize) < count {
                    row_hit = Some(idx as usize);
                }
            }
        }
        (on_refresh, on_more, row_hit)
    }

    fn resolve_click(&self, x: f32, y: f32, scale: f32) -> ClickAction {
        if pt_in_rect(x, y, self.refresh_rect) {
            return ClickAction::Refresh;
        }
        if pt_in_rect(x, y, self.more_rect) {
            let pt = POINT {
                x: (self.more_rect.left * scale).round() as i32,
                y: (self.more_rect.bottom * scale).round() as i32,
            };
            return ClickAction::OpenMoreMenu {
                anchor: pt,
                dock_hwnd: self.dock_hwnd,
            };
        }
        ClickAction::None
    }
}

fn make_row(
    display_name: &str,
    windows: &QuotaWindowPair,
    fallback_fraction: Option<f64>,
    fallback_reset: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> FlyoutRow {
    let primary = windows.session_primary().or(fallback_fraction);
    let percent = primary
        .map(|v| (v * 100.0).clamp(0.0, 100.0))
        .unwrap_or(0.0);
    let value_text = if windows.has_any() {
        format_pair(windows)
    } else if primary.is_some() {
        format!("{percent:.0}% / –")
    } else {
        "-".to_string()
    };

    let mut reset_parts = Vec::new();
    if let Some(s) = &windows.session {
        reset_parts.push(format!("5시간 한도: {}", s.format_reset_time(now)));
    }
    if let Some(w) = &windows.weekly {
        reset_parts.push(format!("주간 한도: {}", w.format_reset_time(now)));
    }
    if reset_parts.is_empty() && fallback_reset.is_some() {
        reset_parts.push(format_reset_time(fallback_reset, now));
    }
    let reset_text = if reset_parts.is_empty() {
        "-".to_string()
    } else {
        reset_parts.join(" · ")
    };

    FlyoutRow {
        display_name: display_name.to_string(),
        value_text,
        percent,
        has_value: primary.is_some(),
        reset_text,
    }
}

fn pt_in_rect(x: f32, y: f32, r: D2D_RECT_F) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn health_text(h: ProviderHealth) -> &'static str {
    match h {
        ProviderHealth::Ok => "정상",
        ProviderHealth::Stale => "지연",
        ProviderHealth::AppDown => "앱 중단",
        _ => "오류",
    }
}

fn health_color(h: ProviderHealth) -> u32 {
    match h {
        ProviderHealth::Ok => 0x3FB950,
        ProviderHealth::Stale => 0xE3A028,
        _ => 0xF85149,
    }
}

fn health_pill_colors(h: ProviderHealth) -> (u32, u32, u32) {
    match h {
        ProviderHealth::Ok => (0x132A1E, 0x1F4A32, 0x3FB950),
        ProviderHealth::Stale => (0x2C2211, 0x543E1B, 0xE3A028),
        _ => (0x2E171B, 0x5C272D, 0xF85149),
    }
}

unsafe extern "system" fn flyout_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        if let Some(rc) = take_userdata::<FlyoutState>(hwnd) {
            let dock = rc.borrow().dock_hwnd;
            let _ = PostMessageW(dock, WM_APP_FLYOUT_CLOSED, WPARAM(0), LPARAM(0));
        }
        return LRESULT(0);
    }

    let Some(rc) = get_userdata::<FlyoutState>(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_flyout(&rc);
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
            let old_rt = rc.borrow_mut().rt.take();
            drop(old_rt);
            sync_flyout_position(&rc);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u32;
            let should_close = {
                let mut st = rc.borrow_mut();
                if active != WA_INACTIVE {
                    st.ever_activated = true;
                    false
                } else {
                    st.ever_activated
                        && !st.menu_open
                        && st.shown_at.elapsed() > Duration::from_millis(250)
                }
            };
            if should_close {
                let _ = PostMessageW(hwnd, WM_APP_CLOSE_FLYOUT, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_APP_CLOSE_FLYOUT => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE.0 as usize {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let scale = dpi_scale_for_hwnd(hwnd) as f32;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            let (need_track, cursor_id, need_inv) = {
                let mut st = rc.borrow_mut();
                let track = !st.tracking_leave;
                if track {
                    st.tracking_leave = true;
                }
                let (hr, hm, hrow) = st.hit_test_dip(x, y);
                let cur = if hr || hm { IDC_HAND } else { IDC_ARROW };
                let changed = hr != st.hover_refresh || hm != st.hover_more || hrow != st.hover_row;
                if changed {
                    st.hover_refresh = hr;
                    st.hover_more = hm;
                    st.hover_row = hrow;
                }
                (track, cur, changed)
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
            if let Ok(cur) = LoadCursorW(None, cursor_id) {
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
                let changed = st.hover_refresh || st.hover_more || st.hover_row.is_some();
                st.hover_refresh = false;
                st.hover_more = false;
                st.hover_row = None;
                changed
            };
            if need_inv {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let need_inv = {
                let mut st = rc.borrow_mut();
                if st.max_scroll > 0.0 {
                    let delta = ((wparam.0 >> 16) as i16) as f32;
                    st.scroll_y = (st.scroll_y - delta / 120.0 * 32.0).clamp(0.0, st.max_scroll);
                    true
                } else {
                    false
                }
            };
            if need_inv {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let scale = dpi_scale_for_hwnd(hwnd) as f32;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            let action = rc.borrow().resolve_click(x, y, scale);
            match action {
                ClickAction::None => {}
                ClickAction::Refresh => {
                    let state = rc.borrow().state.clone();
                    if !state.is_refreshing() {
                        state.spawn_refresh_all();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                ClickAction::OpenMoreMenu {
                    mut anchor,
                    dock_hwnd,
                } => {
                    rc.borrow_mut().menu_open = true;
                    let _ = ClientToScreen(hwnd, &mut anchor);
                    let choice = show_popup_menu(
                        hwnd,
                        anchor.x,
                        anchor.y,
                        &[
                            MenuEntry::Item(CMD_MORE_SETTINGS, "설정..."),
                            MenuEntry::Separator,
                            MenuEntry::Item(CMD_MORE_EXIT, "종료"),
                        ],
                    );
                    rc.borrow_mut().menu_open = false;
                    match choice {
                        Some(CMD_MORE_SETTINGS) => {
                            let _ = PostMessageW(
                                dock_hwnd,
                                WM_APP_FLYOUT_SETTINGS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                            let _ = DestroyWindow(hwnd);
                        }
                        Some(CMD_MORE_EXIT) => {
                            let _ =
                                PostMessageW(dock_hwnd, WM_APP_FLYOUT_EXIT, WPARAM(0), LPARAM(0));
                            let _ = DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
