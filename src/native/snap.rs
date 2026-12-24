//! Magnetic monitor-edge / corner snapping geometry and HUD opacity maths.
//!
//! Kept platform-neutral so edge snapping, DWM visible-frame inset handling,
//! negative multi-monitor coordinates, anchor placement, and opacity rounding
//! are tested thoroughly on every OS, while ``frame.rs`` feeds it Win32
//! rectangles from ``WM_MOVING`` and HUD context-menu snap actions.

use crate::config::clamp_hud_opacity;

/// Default magnetic snap distance from a monitor work-area edge or centre,
/// in logical pixels at 100% scaling (96 DPI).
#[cfg_attr(not(windows), allow(dead_code))]
pub const SNAP_DISTANCE_LOGICAL: i32 = 12;

/// Screen-space rectangle with signed pixel coordinates (displays left of or
/// above the primary display have negative coordinates).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(self) -> i32 {
        let w = self.right.saturating_sub(self.left);
        if w < 0 { 0 } else { w }
    }

    pub const fn height(self) -> i32 {
        let h = self.bottom.saturating_sub(self.top);
        if h < 0 { 0 } else { h }
    }

    pub const fn shifted(self, dx: i32, dy: i32) -> Self {
        Self {
            left: self.left.saturating_add(dx),
            top: self.top.saturating_add(dy),
            right: self.right.saturating_add(dx),
            bottom: self.bottom.saturating_add(dy),
        }
    }
}

/// Non-negative pixel insets between a window's outer ``GetWindowRect`` bounds
/// and its visible DWM frame (``DWMWA_EXTENDED_FRAME_BOUNDS``), so snapping
/// aligns the visible border flush against monitor edges rather than leaving
/// an invisible ~7 px resize-frame gap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Insets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Insets {
    pub const ZERO: Self = Self {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    /// Computes non-negative insets from ``outer`` (``GetWindowRect``) and
    /// ``visible`` (``DWMWA_EXTENDED_FRAME_BOUNDS``).
    pub const fn between(outer: Rect, visible: Rect) -> Self {
        const fn non_neg(v: i32) -> i32 {
            if v < 0 { 0 } else { v }
        }
        Self {
            left: non_neg(visible.left.saturating_sub(outer.left)),
            top: non_neg(visible.top.saturating_sub(outer.top)),
            right: non_neg(outer.right.saturating_sub(visible.right)),
            bottom: non_neg(outer.bottom.saturating_sub(visible.bottom)),
        }
    }
}

/// Preset monitor work-area positions offered by the HUD strip context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum SnapAnchor {
    TopLeft,
    TopCentre,
    TopRight,
    BottomLeft,
    BottomCentre,
    BottomRight,
}

/// Scales ``SNAP_DISTANCE_LOGICAL`` to physical pixels for a monitor or window
/// DPI (clamped to ``96..=9_600`` DPI so arbitrary inputs never overflow).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn scaled_threshold(dpi: u32) -> i32 {
    let dpi = i64::from(dpi.clamp(96, 9_600));
    ((i64::from(SNAP_DISTANCE_LOGICAL) * dpi + 48) / 96) as i32
}

/// Gently snaps a dragged window's ``proposed`` outer rectangle to ``work``
/// (the target monitor's work area) whenever a visible edge comes within
/// ``threshold`` physical pixels. Preserves the window's exact width and
/// height. When snapped to the top or bottom edge and not snapped to left or
/// right, also snaps the horizontal centre to the work area's horizontal
/// midpoint for effortless top-centre / bottom-centre placement.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn snap_moving(proposed: Rect, work: Rect, insets: Insets, threshold: i32) -> Rect {
    if threshold <= 0 || work.width() <= 0 || work.height() <= 0 {
        return proposed;
    }
    let insets = Insets {
        left: insets.left.max(0),
        top: insets.top.max(0),
        right: insets.right.max(0),
        bottom: insets.bottom.max(0),
    };
    let vis_left = proposed.left.saturating_add(insets.left);
    let vis_top = proposed.top.saturating_add(insets.top);
    let vis_right = proposed.right.saturating_sub(insets.right);
    let vis_bottom = proposed.bottom.saturating_sub(insets.bottom);

    let d_top = work.top.saturating_sub(vis_top);
    let d_bottom = work.bottom.saturating_sub(vis_bottom);
    let dy = pick_delta(d_top, d_bottom, threshold);
    let snapped_v =
        d_top.unsigned_abs() <= threshold as u32 || d_bottom.unsigned_abs() <= threshold as u32;

    let d_left = work.left.saturating_sub(vis_left);
    let d_right = work.right.saturating_sub(vis_right);
    let mut dx = pick_delta(d_left, d_right, threshold);
    let snapped_h =
        d_left.unsigned_abs() <= threshold as u32 || d_right.unsigned_abs() <= threshold as u32;

    if snapped_v && !snapped_h {
        let vis_w = vis_right.saturating_sub(vis_left).max(0);
        let centre_vis_left = work
            .left
            .saturating_add(work.width().saturating_sub(vis_w) / 2);
        let centre_delta = centre_vis_left.saturating_sub(vis_left);
        if centre_delta.unsigned_abs() <= threshold as u32 {
            dx = centre_delta;
        }
    }

    proposed.shifted(dx, dy)
}

/// Picks the smaller-magnitude edge adjustment within ``threshold`` (tying in
/// favour of ``first``, i.e. top or left), or ``0`` if neither edge is close.
fn pick_delta(first: i32, second: i32, threshold: i32) -> i32 {
    let limit = threshold as u32;
    let first_abs = first.unsigned_abs();
    let second_abs = second.unsigned_abs();
    match (first_abs <= limit, second_abs <= limit) {
        (true, true) => {
            if first_abs <= second_abs {
                first
            } else {
                second
            }
        }
        (true, false) => first,
        (false, true) => second,
        (false, false) => 0,
    }
}

/// Computes the outer window rectangle that docks a window of ``outer_size``
/// (with invisible DWM frame ``insets``) flush to ``anchor`` inside ``work``.
/// Clamps the visible dimensions to ``work`` if the window is wider or taller
/// than the monitor's work area.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn anchored_rect(
    anchor: SnapAnchor,
    outer_size: (i32, i32),
    work: Rect,
    insets: Insets,
) -> Rect {
    let insets = Insets {
        left: insets.left.max(0),
        top: insets.top.max(0),
        right: insets.right.max(0),
        bottom: insets.bottom.max(0),
    };
    let outer_w = outer_size.0.max(0);
    let outer_h = outer_size.1.max(0);
    let h_insets = insets.left.saturating_add(insets.right);
    let v_insets = insets.top.saturating_add(insets.bottom);
    let vis_w = outer_w.saturating_sub(h_insets).max(0).min(work.width());
    let vis_h = outer_h.saturating_sub(v_insets).max(0).min(work.height());
    let final_outer_w = vis_w.saturating_add(h_insets);
    let final_outer_h = vis_h.saturating_add(v_insets);

    let vis_x = match anchor {
        SnapAnchor::TopLeft | SnapAnchor::BottomLeft => work.left,
        SnapAnchor::TopCentre | SnapAnchor::BottomCentre => {
            work.left.saturating_add((work.width() - vis_w) / 2)
        }
        SnapAnchor::TopRight | SnapAnchor::BottomRight => work.right.saturating_sub(vis_w),
    };
    let vis_y = match anchor {
        SnapAnchor::TopLeft | SnapAnchor::TopCentre | SnapAnchor::TopRight => work.top,
        SnapAnchor::BottomLeft | SnapAnchor::BottomCentre | SnapAnchor::BottomRight => {
            work.bottom.saturating_sub(vis_h)
        }
    };

    let left = vis_x.saturating_sub(insets.left);
    let top = vis_y.saturating_sub(insets.top);
    Rect {
        left,
        top,
        right: left.saturating_add(final_outer_w),
        bottom: top.saturating_add(final_outer_h),
    }
}

/// Converts a HUD opacity percentage (clamped to ``60..=100``) into a Win32
/// ``SetLayeredWindowAttributes`` ``LWA_ALPHA`` byte (``153..=255``).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn opacity_to_alpha(percent: u8) -> u8 {
    let clamped = u16::from(clamp_hud_opacity(percent));
    ((clamped * 255 + 50) / 100) as u8
}

#[cfg(test)]
mod tests {
    use super::{
        Insets, Rect, SnapAnchor, anchored_rect, opacity_to_alpha, scaled_threshold, snap_moving,
    };

    const WORK: Rect = Rect::new(0, 0, 1920, 1040);
    const DWM: Insets = Insets {
        left: 7,
        top: 0,
        right: 7,
        bottom: 7,
    };

    #[test]
    fn snaps_to_all_four_edges_and_corners_with_dwm_insets() {
        // 540x36 visible HUD has outer size 554x43 with 7 px side/bottom insets.
        let make = |vis_x: i32, vis_y: i32| {
            Rect::new(
                vis_x - DWM.left,
                vis_y - DWM.top,
                vis_x + 540 + DWM.right,
                vis_y + 36 + DWM.bottom,
            )
        };

        // Top-left within 12 px snaps flush to (0, 0) visible -> (-7, 0) outer.
        let tl = snap_moving(make(9, 11), WORK, DWM, 12);
        assert_eq!(tl, make(0, 0));
        assert_eq!((tl.width(), tl.height()), (554, 43));

        // Top-right snaps flush to vis_right == 1920 -> vis_x == 1380.
        let tr = snap_moving(make(1370, 5), WORK, DWM, 12);
        assert_eq!(tr, make(1380, 0));

        // Bottom-right snaps flush above the taskbar (vis_bottom == 1040 -> vis_y == 1004).
        let br = snap_moving(make(1390, 995), WORK, DWM, 12);
        assert_eq!(br, make(1380, 1004));

        // Bottom-left snaps cleanly.
        let bl = snap_moving(make(-10, 1012), WORK, DWM, 12);
        assert_eq!(bl, make(0, 1004));

        // Outside threshold stays untouched.
        let free = make(200, 300);
        assert_eq!(snap_moving(free, WORK, DWM, 12), free);
        let just_outside = make(13, 13);
        assert_eq!(snap_moving(just_outside, WORK, DWM, 12), just_outside);
    }

    #[test]
    fn snaps_horizontally_to_top_and_bottom_centre_only_when_vertically_docked() {
        let make = |vis_x: i32, vis_y: i32| {
            Rect::new(
                vis_x - DWM.left,
                vis_y,
                vis_x + 540 + DWM.right,
                vis_y + 36 + DWM.bottom,
            )
        };
        // Exact centre for width 540 in 1920 is vis_x = 690.
        assert_eq!(snap_moving(make(698, 6), WORK, DWM, 12), make(690, 0));
        assert_eq!(snap_moving(make(680, 1000), WORK, DWM, 12), make(690, 1004));
        // Mid-screen near horizontal centre does NOT unexpectedly pull horizontally.
        assert_eq!(snap_moving(make(695, 500), WORK, DWM, 12), make(695, 500));

        // Odd-width negative-coordinate secondary monitor matches ``anchored_rect`` exactly.
        let odd_left = Rect::new(-1367, 0, 0, 768);
        let anchored = anchored_rect(SnapAnchor::TopCentre, (554, 43), odd_left, DWM);
        assert_eq!(
            snap_moving(anchored.shifted(5, 4), odd_left, DWM, 12),
            anchored
        );
    }

    #[test]
    fn handles_negative_secondary_monitor_coordinates_and_degenerate_inputs() {
        let left_monitor = Rect::new(-2560, -200, 0, 1240);
        let make = |vis_x: i32, vis_y: i32| {
            Rect::new(
                vis_x - DWM.left,
                vis_y,
                vis_x + 420 + DWM.right,
                vis_y + 580 + DWM.bottom,
            )
        };
        assert_eq!(
            snap_moving(make(-2552, -192), left_monitor, DWM, 12),
            make(-2560, -200)
        );
        assert_eq!(
            snap_moving(make(-430, 652), left_monitor, DWM, 12),
            make(-420, 660)
        );
        // Zero threshold or empty work area is a safe no-op.
        let r = make(-1000, 100);
        assert_eq!(snap_moving(r, left_monitor, DWM, 0), r);
        assert_eq!(snap_moving(r, Rect::default(), DWM, 12), r);
    }

    #[test]
    fn anchored_rect_places_all_six_anchors_flush_and_clamps_oversized_windows() {
        let outer = (554, 43); // 540x36 visible + DWM insets
        let vis = |r: Rect| {
            Rect::new(
                r.left + DWM.left,
                r.top + DWM.top,
                r.right - DWM.right,
                r.bottom - DWM.bottom,
            )
        };
        assert_eq!(
            vis(anchored_rect(SnapAnchor::TopLeft, outer, WORK, DWM)),
            Rect::new(0, 0, 540, 36)
        );
        assert_eq!(
            vis(anchored_rect(SnapAnchor::TopCentre, outer, WORK, DWM)),
            Rect::new(690, 0, 1230, 36)
        );
        assert_eq!(
            vis(anchored_rect(SnapAnchor::TopRight, outer, WORK, DWM)),
            Rect::new(1380, 0, 1920, 36)
        );
        assert_eq!(
            vis(anchored_rect(SnapAnchor::BottomLeft, outer, WORK, DWM)),
            Rect::new(0, 1004, 540, 1040)
        );
        assert_eq!(
            vis(anchored_rect(SnapAnchor::BottomCentre, outer, WORK, DWM)),
            Rect::new(690, 1004, 1230, 1040)
        );
        assert_eq!(
            vis(anchored_rect(SnapAnchor::BottomRight, outer, WORK, DWM)),
            Rect::new(1380, 1004, 1920, 1040)
        );

        // Oversized window clamps cleanly to a tiny monitor work area.
        let tiny = Rect::new(100, 50, 500, 450);
        assert_eq!(
            vis(anchored_rect(SnapAnchor::TopRight, (900, 600), tiny, DWM)),
            tiny
        );
    }

    #[test]
    fn insets_between_clamps_negative_values_and_thresholds_scale_with_dpi() {
        let outer = Rect::new(100, 50, 654, 93);
        let visible = Rect::new(107, 50, 647, 86);
        assert_eq!(Insets::between(outer, visible), DWM);
        // Inverted visible rect never yields negative insets.
        assert_eq!(Insets::between(visible, outer), Insets::ZERO);

        assert_eq!(scaled_threshold(0), 12);
        assert_eq!(scaled_threshold(96), 12);
        assert_eq!(scaled_threshold(144), 18);
        assert_eq!(scaled_threshold(192), 24);
        assert_eq!(scaled_threshold(u32::MAX), 1200);
    }

    #[test]
    fn opacity_to_alpha_clamps_and_rounds_cleanly() {
        assert_eq!(opacity_to_alpha(0), 153);
        assert_eq!(opacity_to_alpha(59), 153);
        assert_eq!(opacity_to_alpha(60), 153);
        assert_eq!(opacity_to_alpha(70), 179);
        assert_eq!(opacity_to_alpha(80), 204);
        assert_eq!(opacity_to_alpha(88), 224);
        assert_eq!(opacity_to_alpha(90), 230);
        assert_eq!(opacity_to_alpha(100), 255);
        assert_eq!(opacity_to_alpha(250), 255);
    }
}
