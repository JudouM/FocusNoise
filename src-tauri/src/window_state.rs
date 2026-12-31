use crate::settings::{WindowBounds, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH};
use tauri::{PhysicalPosition, PhysicalSize, WebviewWindow, WindowEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub is_primary: bool,
}

/// Port of server.py's `clamp_window_rect`.
/// Keeps the window where it is if its title-bar band overlaps any monitor's
/// work area by at least min(80, width) x 24 px (preserving negative coords on
/// left monitors); otherwise clamps onto the primary monitor's work area.
pub fn clamp_window_rect(bounds: &WindowBounds, work_areas: &[WorkArea]) -> WindowBounds {
    if work_areas.is_empty() {
        return bounds.clone();
    }

    let x = bounds.x;
    let y = bounds.y;
    let w = bounds.width as i64;
    let h = bounds.height as i64;
    let min_overlap_x = 80_i64.min(w);
    let min_overlap_y = 24_i64;

    for area in work_areas {
        let left = area.left as i64;
        let top = area.top as i64;
        let right = area.right as i64;
        let bottom = area.bottom as i64;

        let ix = (x as i64 + w).min(right) - (x as i64).max(left);
        let iy = (y as i64 + 40).min(bottom) - (y as i64).max(top);
        if ix >= min_overlap_x && iy >= min_overlap_y {
            return bounds.clone();
        }
    }

    let primary = work_areas
        .iter()
        .find(|a| a.is_primary)
        .unwrap_or(&work_areas[0]);

    let p_left = primary.left as i64;
    let p_top = primary.top as i64;
    let p_right = primary.right as i64;
    let p_bottom = primary.bottom as i64;
    let p_w = (p_right - p_left).max(1);
    let p_h = (p_bottom - p_top).max(1);

    let clamped_w = w.min(p_w).max(MIN_WINDOW_WIDTH.min(p_w as u32) as i64);
    let clamped_h = h.min(p_h).max(MIN_WINDOW_HEIGHT.min(p_h as u32) as i64);
    let clamped_x = (x as i64).clamp(p_left, p_right - clamped_w);
    let clamped_y = (y as i64).clamp(p_top, p_bottom - clamped_h);

    WindowBounds {
        x: clamped_x as i32,
        y: clamped_y as i32,
        width: clamped_w as u32,
        height: clamped_h as u32,
        maximized: bounds.maximized,
    }
}

pub fn collect_work_areas(window: &WebviewWindow) -> Vec<WorkArea> {
    let monitors = match window.available_monitors() {
        Ok(m) => m,
        Err(_) => return Vec::new(),
    };
    let primary_pos = window
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| *m.position());

    monitors
        .into_iter()
        .map(|m| {
            let wa = m.work_area();
            let is_primary = primary_pos.map(|p| p == *m.position()).unwrap_or(false);
            WorkArea {
                left: wa.position.x,
                top: wa.position.y,
                right: wa.position.x + wa.size.width as i32,
                bottom: wa.position.y + wa.size.height as i32,
                is_primary,
            }
        })
        .collect()
}

pub fn restore_window(window: &WebviewWindow, saved: Option<&WindowBounds>) {
    if let Some(bounds) = saved.and_then(WindowBounds::sanitized) {
        let areas = collect_work_areas(window);
        let target = clamp_window_rect(&bounds, &areas);

        // Set position first so target monitor DPI is established, then apply physical size.
        let _ = window.set_position(PhysicalPosition::new(target.x, target.y));
        let _ = window.set_size(PhysicalSize::new(target.width, target.height));
        if target.maximized {
            let _ = window.maximize();
        }
    }
    let _ = window.show();
}

pub fn snapshot_window_bounds(
    window: &WebviewWindow,
    last_normal: Option<&WindowBounds>,
) -> Option<WindowBounds> {
    if window.is_minimized().unwrap_or(false) {
        return None;
    }

    if window.is_maximized().unwrap_or(false) {
        if let Some(prev) = last_normal {
            let mut updated = prev.clone();
            updated.maximized = true;
            return Some(updated);
        }
        return None;
    }

    let pos = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    WindowBounds {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
        maximized: false,
    }
    .sanitized()
}

pub fn is_geometry_event(event: &WindowEvent) -> bool {
    matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_negative_x_on_left_monitor() {
        let areas = vec![
            WorkArea {
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1040,
                is_primary: false,
            },
            WorkArea {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
                is_primary: true,
            },
        ];
        let bounds = WindowBounds {
            x: -570,
            y: 247,
            width: 517,
            height: 611,
            maximized: false,
        };
        assert_eq!(clamp_window_rect(&bounds, &areas), bounds);
    }

    #[test]
    fn clamps_to_primary_when_left_monitor_disconnected() {
        let areas = vec![WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
            is_primary: true,
        }];
        let bounds = WindowBounds {
            x: -570,
            y: 247,
            width: 517,
            height: 611,
            maximized: false,
        };
        let clamped = clamp_window_rect(&bounds, &areas);
        assert_eq!(clamped.x, 0);
        assert_eq!(clamped.y, 247);
        assert_eq!(clamped.width, 517);
        assert_eq!(clamped.height, 611);
    }

    #[test]
    fn clamps_oversized_window_to_primary_work_area() {
        let areas = vec![WorkArea {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
            is_primary: true,
        }];
        let bounds = WindowBounds {
            x: 1500,
            y: 900,
            width: 1600,
            height: 900,
            maximized: true,
        };
        let clamped = clamp_window_rect(&bounds, &areas);
        assert_eq!(clamped.x, 0);
        assert_eq!(clamped.y, 0);
        assert_eq!(clamped.width, 1280);
        assert_eq!(clamped.height, 720);
        assert!(clamped.maximized);
    }
}
