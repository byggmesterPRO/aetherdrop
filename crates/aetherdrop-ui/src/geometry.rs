use std::f32::consts::PI;

use aetherdrop_infrastructure::WheelSize;
use aetherdrop_windows::MonitorInfo;

/// Dwell delay (ms) before resting on a group header opens it (or resting on hub goes back).
pub const DWELL_MS: u64 = 380;

/// Exact AetherDrop radial wheel geometry in base logical units.
pub struct WheelGeometry;

impl WheelGeometry {
    pub const DISC: f32 = 300.0;
    pub const MARGIN: f32 = 28.0;
    pub const EXTENT: f32 = 356.0; // DISC + 2 * MARGIN
    pub const DISC_R: f32 = 150.0;
    pub const OUTER_R: f32 = 140.0;
    pub const INNER_R: f32 = 66.0;
    pub const HUB_R: f32 = 56.0;
    pub const GAP: f32 = 6.0;
    pub const CORNER: f32 = 10.0;
    pub const LABEL_R: f32 = 103.0;
    pub const HOVER_LIFT: f32 = 3.0;
    pub const MAX_DENSITY: f32 = 1.55;

    /// Density multiplier so busy wheels (>6 slices) expand cleanly without crowding.
    pub fn density_for(count: usize) -> f32 {
        if count <= 6 {
            1.0
        } else {
            (1.0 + 0.08 * (count - 6) as f32).min(Self::MAX_DENSITY)
        }
    }

    /// Hit-tests a point `(dx, dy)` in base logical units relative to the wheel center.
    pub fn hit_test(dx: f32, dy: f32, count: usize) -> HitResult {
        let dist = (dx * dx + dy * dy).sqrt();
        if dist > Self::DISC_R {
            return HitResult::Outside;
        }
        if dist < Self::INNER_R - Self::GAP / 2.0 || count == 0 {
            return HitResult::Hub;
        }
        let step = 360.0 / count as f32;
        let deg = dy.atan2(dx) * 180.0 / PI;
        let rel = ((deg + 90.0 + step / 2.0) % 360.0 + 360.0) % 360.0;
        let idx = ((rel / step).floor() as usize).min(count - 1);
        HitResult::Segment(idx)
    }

    /// Computes physical pixel placement centered on `(cursor_x, cursor_y)` and clamped
    /// inside `monitor.work_area`.
    pub fn place(
        cursor_x: i32,
        cursor_y: i32,
        monitor: MonitorInfo,
        size: WheelSize,
        busiest_count: usize,
    ) -> WheelPlacement {
        let density = Self::density_for(busiest_count);
        let total_scale = monitor.scale * size.scale_factor() * density;
        let size_px = (Self::EXTENT * total_scale).round() as i32;
        let half = size_px / 2;
        let pad = (4.0 * monitor.scale).round() as i32;

        let min_x = monitor.work_area.left + pad;
        let min_y = monitor.work_area.top + pad;
        let max_x = (monitor.work_area.right - pad - size_px).max(min_x);
        let max_y = (monitor.work_area.bottom - pad - size_px).max(min_y);

        let left = (cursor_x - half).clamp(min_x, max_x);
        let top = (cursor_y - half).clamp(min_y, max_y);

        WheelPlacement {
            left,
            top,
            size_px,
            total_scale,
            density,
        }
    }

    /// Returns `(start_rad, end_rad, mid_rad)` for slice `index` of `count` (12 o'clock = -PI/2).
    pub fn slice_angles(index: usize, count: usize) -> (f32, f32, f32) {
        let step = 2.0 * PI / (count.max(1) as f32);
        let mid = -PI / 2.0 + (index as f32) * step;
        (mid - step / 2.0, mid + step / 2.0, mid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitResult {
    Outside,
    Hub,
    Segment(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct WheelPlacement {
    pub left: i32,
    pub top: i32,
    pub size_px: i32,
    pub total_scale: f32,
    pub density: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_tests_hub_segments_and_outside() {
        assert_eq!(WheelGeometry::hit_test(0.0, 0.0, 6), HitResult::Hub);
        assert_eq!(WheelGeometry::hit_test(0.0, -100.0, 6), HitResult::Segment(0)); // 12 o'clock
        assert_eq!(WheelGeometry::hit_test(0.0, 100.0, 6), HitResult::Segment(3)); // 6 o'clock
        assert_eq!(WheelGeometry::hit_test(200.0, 0.0, 6), HitResult::Outside);
    }

    #[test]
    fn density_scales_above_six_slices() {
        assert_eq!(WheelGeometry::density_for(4), 1.0);
        assert_eq!(WheelGeometry::density_for(6), 1.0);
        assert!(WheelGeometry::density_for(10) > 1.3);
        assert_eq!(WheelGeometry::density_for(20), WheelGeometry::MAX_DENSITY);
    }

    #[test]
    fn wheel_size_scales_placement_monotonically() {
        let mon = MonitorInfo {
            bounds: aetherdrop_windows::RectPx {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            work_area: aetherdrop_windows::RectPx {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            scale: 1.0,
        };
        let s = WheelGeometry::place(960, 520, mon, WheelSize::Small, 6);
        let c = WheelGeometry::place(960, 520, mon, WheelSize::Compact, 6);
        let d = WheelGeometry::place(960, 520, mon, WheelSize::Standard, 6);
        let l = WheelGeometry::place(960, 520, mon, WheelSize::Large, 6);
        assert!(s.size_px < c.size_px && c.size_px < d.size_px && d.size_px < l.size_px);
        assert!(s.total_scale < c.total_scale && d.total_scale < l.total_scale);
    }
}
