use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::PCWSTR;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::win32::to_wide;

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct FormatKey {
    size_bits: u32,
    weight: i32,
    h_align: i32,
    v_align: i32,
    ellipsis: bool,
    wrap: bool,
}

pub struct D2dResources {
    pub d2d_factory: ID2D1Factory,
    pub dwrite_factory: IDWriteFactory,
    format_cache: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
}

impl D2dResources {
    pub fn new() -> windows::core::Result<Self> {
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        Ok(Self {
            d2d_factory,
            dwrite_factory,
            format_cache: RefCell::new(HashMap::new()),
        })
    }

    pub fn create_hwnd_target(
        &self,
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
        dpi: f32,
    ) -> windows::core::Result<ID2D1HwndRenderTarget> {
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            ..Default::default()
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: width_px.max(1),
                height: height_px.max(1),
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        unsafe {
            let rt = self
                .d2d_factory
                .CreateHwndRenderTarget(&rt_props, &hwnd_props)?;
            rt.SetDpi(dpi, dpi);
            Ok(rt)
        }
    }

    pub fn text_format(
        &self,
        size_dip: f32,
        weight: DWRITE_FONT_WEIGHT,
        h_align: DWRITE_TEXT_ALIGNMENT,
        v_align: DWRITE_PARAGRAPH_ALIGNMENT,
        ellipsis: bool,
        wrap: bool,
    ) -> windows::core::Result<IDWriteTextFormat> {
        let key = FormatKey {
            size_bits: size_dip.to_bits(),
            weight: weight.0,
            h_align: h_align.0,
            v_align: v_align.0,
            ellipsis,
            wrap,
        };
        if let Some(cached) = self.format_cache.borrow().get(&key) {
            return Ok(cached.clone());
        }

        let font = to_wide("Segoe UI");
        let locale = to_wide("ko-KR");
        let fmt = unsafe {
            let fmt = self.dwrite_factory.CreateTextFormat(
                PCWSTR(font.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size_dip,
                PCWSTR(locale.as_ptr()),
            )?;
            fmt.SetTextAlignment(h_align)?;
            fmt.SetParagraphAlignment(v_align)?;
            fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            if ellipsis {
                let sign = self.dwrite_factory.CreateEllipsisTrimmingSign(&fmt)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                fmt.SetTrimming(&trimming, &sign)?;
            }
            fmt
        };
        self.format_cache.borrow_mut().insert(key, fmt.clone());
        Ok(fmt)
    }
}

pub const fn hex_color(rgb: u32) -> D2D1_COLOR_F {
    hex_alpha(rgb, 1.0)
}

pub const fn hex_alpha(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a,
    }
}

pub fn brush(
    rt: &ID2D1HwndRenderTarget,
    color: D2D1_COLOR_F,
) -> windows::core::Result<ID2D1SolidColorBrush> {
    unsafe { rt.CreateSolidColorBrush(&color, None) }
}

pub fn rect_f(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

pub fn fill_rounded_rect(
    rt: &ID2D1HwndRenderTarget,
    rect: D2D_RECT_F,
    radius: f32,
    color: D2D1_COLOR_F,
) {
    if let Ok(b) = brush(rt, color) {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { rt.FillRoundedRectangle(&rr, &b) };
    }
}

pub fn draw_rounded_rect(
    rt: &ID2D1HwndRenderTarget,
    rect: D2D_RECT_F,
    radius: f32,
    color: D2D1_COLOR_F,
    stroke_width: f32,
) {
    if let Ok(b) = brush(rt, color) {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { rt.DrawRoundedRectangle(&rr, &b, stroke_width, None) };
    }
}

pub fn fill_circle(
    rt: &ID2D1HwndRenderTarget,
    cx: f32,
    cy: f32,
    radius: f32,
    color: D2D1_COLOR_F,
) {
    if let Ok(b) = brush(rt, color) {
        let el = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { rt.FillEllipse(&el, &b) };
    }
}

pub fn draw_pill_progress(
    rt: &ID2D1HwndRenderTarget,
    rect: D2D_RECT_F,
    percent: f64,
    fill_color: D2D1_COLOR_F,
    track_color: D2D1_COLOR_F,
) {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    let radius = h * 0.5;
    fill_rounded_rect(rt, rect, radius, track_color);
    let clamped = percent.clamp(0.0, 100.0) as f32 / 100.0;
    let fill_w = w * clamped;
    if fill_w > 0.5 {
        fill_rounded_rect(
            rt,
            rect_f(rect.left, rect.top, fill_w.max(h), h),
            radius,
            fill_color,
        );
    }
}

pub fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    if let Ok(b) = brush(rt, color) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            rt.DrawText(
                &wide,
                fmt,
                &rect,
                &b,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

pub fn draw_sparkline(
    d2d: &D2dResources,
    rt: &ID2D1HwndRenderTarget,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    values: &[f64],
) {
    if values.len() < 2 {
        return;
    }

    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let range = max - min;
    let pad = 4.0f32;

    let mut pts = Vec::with_capacity(values.len());
    for (i, &val) in values.iter().enumerate() {
        let px = x + pad + (w - 2.0 * pad) * (i as f32) / ((values.len() - 1) as f32);
        let norm = if range <= 0.0 {
            0.5
        } else {
            (val - min) / range
        };
        let py = y + pad + (h - 2.0 * pad) * (1.0 - norm as f32);
        pts.push(D2D_POINT_2F { x: px, y: py });
    }

    unsafe {
        // Area gradient fill
        if let Ok(area_geo) = d2d.d2d_factory.CreatePathGeometry() {
            if let Ok(sink) = area_geo.Open() {
                sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
                for &p in &pts[1..] {
                    sink.AddLine(p);
                }
                sink.AddLine(D2D_POINT_2F {
                    x: x + w - pad,
                    y: y + h - pad,
                });
                sink.AddLine(D2D_POINT_2F {
                    x: x + pad,
                    y: y + h - pad,
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                if sink.Close().is_ok() {
                    let stops = [
                        D2D1_GRADIENT_STOP {
                            position: 0.0,
                            color: hex_alpha(0x6E8CFF, 0.30),
                        },
                        D2D1_GRADIENT_STOP {
                            position: 1.0,
                            color: hex_alpha(0x6E8CFF, 0.02),
                        },
                    ];
                    if let Ok(stop_col) =
                        rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                    {
                        let lg_props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                            startPoint: D2D_POINT_2F { x, y },
                            endPoint: D2D_POINT_2F { x, y: y + h },
                        };
                        if let Ok(lg) = rt.CreateLinearGradientBrush(&lg_props, None, &stop_col) {
                            rt.FillGeometry(&area_geo, &lg, None);
                        }
                    }
                }
            }
        }

        // Line stroke
        if let Ok(line_geo) = d2d.d2d_factory.CreatePathGeometry() {
            if let Ok(sink) = line_geo.Open() {
                sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_HOLLOW);
                for &p in &pts[1..] {
                    sink.AddLine(p);
                }
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                if sink.Close().is_ok() {
                    let style_props = D2D1_STROKE_STYLE_PROPERTIES {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        ..Default::default()
                    };
                    let stroke_style = d2d.d2d_factory.CreateStrokeStyle(&style_props, None).ok();
                    if let Ok(line_brush) = brush(rt, hex_color(0x88A4FF)) {
                        rt.DrawGeometry(&line_geo, &line_brush, 1.7, stroke_style.as_ref());
                    }
                }
            }
        }
    }

    // Last point halo + core
    if let Some(&last) = pts.last() {
        fill_circle(rt, last.x, last.y, 4.5, hex_alpha(0x88A4FF, 0.27));
        fill_circle(rt, last.x, last.y, 2.1, hex_color(0xD8E3FF));
    }
}

pub fn set_identity_transform(rt: &ID2D1HwndRenderTarget) {
    unsafe {
        rt.SetTransform(&Matrix3x2::identity());
    }
}

pub fn weight_normal() -> DWRITE_FONT_WEIGHT {
    DWRITE_FONT_WEIGHT_NORMAL
}
pub fn weight_medium() -> DWRITE_FONT_WEIGHT {
    DWRITE_FONT_WEIGHT_MEDIUM
}
pub fn weight_semibold() -> DWRITE_FONT_WEIGHT {
    DWRITE_FONT_WEIGHT_SEMI_BOLD
}
pub fn weight_bold() -> DWRITE_FONT_WEIGHT {
    DWRITE_FONT_WEIGHT_BOLD
}
pub fn h_left() -> DWRITE_TEXT_ALIGNMENT {
    DWRITE_TEXT_ALIGNMENT_LEADING
}
pub fn h_center() -> DWRITE_TEXT_ALIGNMENT {
    DWRITE_TEXT_ALIGNMENT_CENTER
}
pub fn h_right() -> DWRITE_TEXT_ALIGNMENT {
    DWRITE_TEXT_ALIGNMENT_TRAILING
}
pub fn v_top() -> DWRITE_PARAGRAPH_ALIGNMENT {
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR
}
pub fn v_center() -> DWRITE_PARAGRAPH_ALIGNMENT {
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER
}
