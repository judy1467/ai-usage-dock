#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockEdge {
    Left = 0,
    Top = 1,
    Right = 2,
    Bottom = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DockRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl DockRect {
    pub const fn new(left: i32, top: i32, width: i32, height: i32) -> Self {
        Self {
            left,
            top,
            width,
            height,
        }
    }

    pub const fn right(&self) -> i32 {
        self.left + self.width
    }

    pub const fn bottom(&self) -> i32 {
        self.top + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockLayoutRequest {
    pub taskbar: DockRect,
    pub edge: DockEdge,
    pub auto_hide: bool,
    pub monitor: DockRect,
    pub dpi_scale: f64,
    pub width_dip: i32,
    pub desired_height_dip: i32,
    pub min_on_taskbar_height_dip: i32,
    pub offset_px: i32,
    pub tray_reserve_dip: i32,
    pub gap_dip: i32,
    pub prefer_on_taskbar: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockLayoutResult {
    pub rect: DockRect,
    pub height_dip: f64,
    pub on_taskbar: bool,
}

pub const HIDDEN_TASKBAR_THRESHOLD_PX: i32 = 12;

pub fn compute_dock_layout(req: &DockLayoutRequest) -> DockLayoutResult {
    let scale = if !req.dpi_scale.is_finite() || req.dpi_scale <= 0.0 {
        1.0
    } else {
        req.dpi_scale
    };
    let gap = (req.gap_dip as f64 * scale).round() as i32;
    let width = (req.width_dip as f64 * scale).round() as i32;
    let desired_height = (req.desired_height_dip as f64 * scale).round() as i32;
    let min_on_taskbar = (req.min_on_taskbar_height_dip as f64 * scale).round() as i32;
    let tray = (req.tray_reserve_dip as f64 * scale).round() as i32;

    let taskbar = req.taskbar;
    let monitor = req.monitor;

    let auto_hidden = matches!(req.edge, DockEdge::Bottom | DockEdge::Top)
        && req.auto_hide
        && taskbar.height <= HIDDEN_TASKBAR_THRESHOLD_PX;

    let inner_height = taskbar.height - 2 * gap;
    let mut on_taskbar = req.prefer_on_taskbar
        && !auto_hidden
        && inner_height >= min_on_taskbar
        && inner_height > 0;

    let (height, mut top) = match req.edge {
        DockEdge::Top => {
            let h = if on_taskbar {
                inner_height
            } else {
                desired_height
            };
            let t = if on_taskbar {
                taskbar.top + gap
            } else {
                taskbar.bottom() + gap
            };
            (h, t)
        }
        DockEdge::Left | DockEdge::Right => {
            on_taskbar = false;
            let h = desired_height;
            let t = monitor.bottom() - h - gap;
            (h, t)
        }
        DockEdge::Bottom => {
            let h = if on_taskbar {
                inner_height
            } else {
                desired_height
            };
            let t = if on_taskbar {
                taskbar.top + gap
            } else {
                taskbar.top - h - gap
            };
            (h, t)
        }
    };

    let mut left = match req.edge {
        DockEdge::Left => taskbar.right() + gap,
        DockEdge::Right => taskbar.left - width - gap,
        DockEdge::Top | DockEdge::Bottom => taskbar.right() - tray - width + req.offset_px,
    };

    let min_left = monitor.left + gap;
    let max_left = (monitor.right() - width - gap).max(min_left);
    left = left.clamp(min_left, max_left);

    let min_top = monitor.top + gap;
    let max_top = (monitor.bottom() - height - gap).max(min_top);
    top = top.clamp(min_top, max_top);

    DockLayoutResult {
        rect: DockRect::new(left, top, width, height),
        height_dip: height as f64 / scale,
        on_taskbar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bottom_request(
        taskbar_height: i32,
        auto_hide: bool,
        scale: f64,
        offset_px: i32,
    ) -> DockLayoutRequest {
        DockLayoutRequest {
            taskbar: DockRect::new(0, 2160 - taskbar_height, 3840, taskbar_height),
            edge: DockEdge::Bottom,
            auto_hide,
            monitor: DockRect::new(0, 0, 3840, 2160),
            dpi_scale: scale,
            width_dip: 428,
            desired_height_dip: 46,
            min_on_taskbar_height_dip: 30,
            offset_px,
            tray_reserve_dip: 110,
            gap_dip: 4,
            prefer_on_taskbar: true,
        }
    }

    #[test]
    fn bottom_tall_taskbar_parks_inside_taskbar() {
        let result = compute_dock_layout(&bottom_request(72, false, 1.5, 0));
        assert!(result.on_taskbar);
        assert_eq!(result.rect.height, 60);
        assert!((result.height_dip - 40.0).abs() < 1e-3);
        assert_eq!(result.rect.top, 2160 - 72 + 6);
        assert_eq!(result.rect.width, 642);
        assert_eq!(result.rect.left, 3840 - 165 - 642);
    }

    #[test]
    fn bottom_prefer_above_taskbar_parks_above() {
        let mut req = bottom_request(72, false, 1.5, 0);
        req.prefer_on_taskbar = false;
        let result = compute_dock_layout(&req);
        assert!(!result.on_taskbar);
        assert_eq!(result.rect.height, 69);
        assert_eq!(result.rect.top, 2160 - 72 - 69 - 6);
    }

    #[test]
    fn bottom_auto_hidden_taskbar_sits_above_reveal_strip() {
        let result = compute_dock_layout(&bottom_request(2, true, 1.5, 0));
        assert!(!result.on_taskbar);
        assert_eq!(result.rect.height, 69);
        assert_eq!(result.rect.top, 2160 - 2 - 69 - 6);
    }

    #[test]
    fn bottom_auto_hide_but_revealed_parks_inside_taskbar() {
        let result = compute_dock_layout(&bottom_request(72, true, 1.5, 0));
        assert!(result.on_taskbar);
        assert_eq!(result.rect.top, 2160 - 72 + 6);
    }

    #[test]
    fn bottom_normal_offset_shifts_left() {
        let normal = compute_dock_layout(&bottom_request(72, false, 1.5, 0));
        let shifted = compute_dock_layout(&bottom_request(72, false, 1.5, -200));
        assert_eq!(normal.rect.left - 200, shifted.rect.left);
    }

    #[test]
    fn bottom_large_positive_offset_is_clamped_to_monitor() {
        let result = compute_dock_layout(&bottom_request(72, false, 1.5, 100_000));
        assert_eq!(result.rect.left, 3840 - result.rect.width - 6);
    }

    #[test]
    fn top_edge_taskbar_parks_inside() {
        let req = DockLayoutRequest {
            taskbar: DockRect::new(0, 0, 3840, 72),
            edge: DockEdge::Top,
            auto_hide: false,
            monitor: DockRect::new(0, 0, 3840, 2160),
            dpi_scale: 1.5,
            width_dip: 428,
            desired_height_dip: 46,
            min_on_taskbar_height_dip: 30,
            offset_px: 0,
            tray_reserve_dip: 110,
            gap_dip: 4,
            prefer_on_taskbar: true,
        };
        let result = compute_dock_layout(&req);
        assert!(result.on_taskbar);
        assert_eq!(result.rect.top, 6);
    }

    #[test]
    fn left_edge_parks_beside_vertical_taskbar() {
        let req = DockLayoutRequest {
            taskbar: DockRect::new(0, 0, 72, 2160),
            edge: DockEdge::Left,
            auto_hide: false,
            monitor: DockRect::new(0, 0, 3840, 2160),
            dpi_scale: 1.5,
            width_dip: 428,
            desired_height_dip: 46,
            min_on_taskbar_height_dip: 30,
            offset_px: 0,
            tray_reserve_dip: 110,
            gap_dip: 4,
            prefer_on_taskbar: true,
        };
        let result = compute_dock_layout(&req);
        assert!(!result.on_taskbar);
        assert_eq!(result.rect.left, 72 + 6);
        assert_eq!(result.rect.top, 2160 - 69 - 6);
    }
}
