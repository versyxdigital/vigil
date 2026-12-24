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

/// Visual gap between an anchored tray flyout's visible frame and the Windows
/// taskbar or screen edge, in logical pixels at 100% scaling (96 DPI).
#[cfg_attr(not(windows), allow(dead_code))]
pub const FLYOUT_GAP_LOGICAL: i32 = 8;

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

/// Which monitor edge hosts the Windows taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum TaskbarEdge {
    Bottom,
    Top,
    Left,
    Right,
}

/// Scales ``SNAP_DISTANCE_LOGICAL`` to physical pixels for a monitor or window
/// DPI (clamped to ``96..=9_600`` DPI so arbitrary inputs never overflow).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn scaled_threshold(dpi: u32) -> i32 {
    let dpi = i64::from(dpi.clamp(96, 9_600));
    ((i64::from(SNAP_DISTANCE_LOGICAL) * dpi + 48) / 96) as i32
}

/// Scales ``FLYOUT_GAP_LOGICAL`` to physical pixels for a monitor or window
/// DPI (clamped to ``96..=9_600`` DPI so arbitrary inputs never overflow).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn scaled_flyout_gap(dpi: u32) -> i32 {
    let dpi = i64::from(dpi.clamp(96, 9_600));
    ((i64::from(FLYOUT_GAP_LOGICAL) * dpi + 48) / 96) as i32
}

/// Infers which monitor edge hosts the Windows taskbar by comparing the full
/// monitor bounds (``monitor``) against its work area (``work``), falling back
/// to the nearest monitor edge to ``icon`` when the taskbar is auto-hidden and
/// defaulting to ``TaskbarEdge::Bottom`` if neither is available.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn detect_taskbar_edge(monitor: Rect, work: Rect, icon: Option<Rect>) -> TaskbarEdge {
    let bottom = monitor.bottom.saturating_sub(work.bottom).max(0);
    let top = work.top.saturating_sub(monitor.top).max(0);
    let right = monitor.right.saturating_sub(work.right).max(0);
    let left = work.left.saturating_sub(monitor.left).max(0);
    let max_strip = bottom.max(top).max(right).max(left);
    if max_strip > 0 {
        if bottom == max_strip {
            return TaskbarEdge::Bottom;
        }
        if top == max_strip {
            return TaskbarEdge::Top;
        }
        if right == max_strip {
            return TaskbarEdge::Right;
        }
        return TaskbarEdge::Left;
    }

    if let Some(ic) = icon
        && ic.width() > 0
        && ic.height() > 0
        && monitor.width() > 0
        && monitor.height() > 0
    {
        let cx = ic.left.saturating_add(ic.width() / 2);
        let cy = ic.top.saturating_add(ic.height() / 2);
        let d_bottom = monitor.bottom.saturating_sub(cy).unsigned_abs();
        let d_top = cy.saturating_sub(monitor.top).unsigned_abs();
        let d_right = monitor.right.saturating_sub(cx).unsigned_abs();
        let d_left = cx.saturating_sub(monitor.left).unsigned_abs();
        let nearest = d_bottom.min(d_top).min(d_right).min(d_left);
        if d_bottom == nearest {
            return TaskbarEdge::Bottom;
        }
        if d_top == nearest {
            return TaskbarEdge::Top;
        }
        if d_right == nearest {
            return TaskbarEdge::Right;
        }
        return TaskbarEdge::Left;
    }

    TaskbarEdge::Bottom
}

/// Computes the outer window rectangle that anchors a compact flyout window of
/// ``outer_size`` (with invisible DWM frame ``insets``) neatly above or beside
/// the Windows notification area inside ``work``, separated by ``gap``
/// physical pixels from the taskbar and screen edges.
///
/// Centres the flyout on ``icon`` along the taskbar axis whenever Explorer
/// supplies a non-degenerate icon rectangle, clamped cleanly inside ``work``;
/// falls back to the notification-area corner when ``icon`` is ``None`` (such
/// as when hidden inside Explorer's overflow chevron).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn flyout_rect(
    outer_size: (i32, i32),
    monitor: Rect,
    work: Rect,
    icon: Option<Rect>,
    insets: Insets,
    gap: i32,
) -> Rect {
    let insets = Insets {
        left: insets.left.max(0),
        top: insets.top.max(0),
        right: insets.right.max(0),
        bottom: insets.bottom.max(0),
    };
    let gap = gap.max(0);
    let outer_w = outer_size.0.max(0);
    let outer_h = outer_size.1.max(0);
    let h_insets = insets.left.saturating_add(insets.right);
    let v_insets = insets.top.saturating_add(insets.bottom);
    let vis_w = outer_w.saturating_sub(h_insets).max(0).min(work.width());
    let vis_h = outer_h.saturating_sub(v_insets).max(0).min(work.height());
    let final_outer_w = vis_w.saturating_add(h_insets);
    let final_outer_h = vis_h.saturating_add(v_insets);

    let margin_x = gap.min(work.width().saturating_sub(vis_w) / 2);
    let margin_y = gap.min(work.height().saturating_sub(vis_h) / 2);
    let min_vis_x = work.left.saturating_add(margin_x);
    let max_vis_x = work.right.saturating_sub(margin_x).saturating_sub(vis_w);
    let min_vis_y = work.top.saturating_add(margin_y);
    let max_vis_y = work.bottom.saturating_sub(margin_y).saturating_sub(vis_h);

    let usable_icon = icon.filter(|ic| ic.width() > 0 && ic.height() > 0);
    let edge = detect_taskbar_edge(monitor, work, usable_icon);

    let (vis_x, vis_y) = match edge {
        TaskbarEdge::Bottom => {
            let x = match usable_icon {
                Some(ic) => ic
                    .left
                    .saturating_add(ic.width() / 2)
                    .saturating_sub(vis_w / 2)
                    .clamp(min_vis_x, max_vis_x),
                None => max_vis_x,
            };
            (x, max_vis_y)
        }
        TaskbarEdge::Top => {
            let x = match usable_icon {
                Some(ic) => ic
                    .left
                    .saturating_add(ic.width() / 2)
                    .saturating_sub(vis_w / 2)
                    .clamp(min_vis_x, max_vis_x),
                None => max_vis_x,
            };
            (x, min_vis_y)
        }
        TaskbarEdge::Right => {
            let y = match usable_icon {
                Some(ic) => ic
                    .top
                    .saturating_add(ic.height() / 2)
                    .saturating_sub(vis_h / 2)
                    .clamp(min_vis_y, max_vis_y),
                None => max_vis_y,
            };
            (max_vis_x, y)
        }
        TaskbarEdge::Left => {
            let y = match usable_icon {
                Some(ic) => ic
                    .top
                    .saturating_add(ic.height() / 2)
                    .saturating_sub(vis_h / 2)
                    .clamp(min_vis_y, max_vis_y),
                None => max_vis_y,
            };
            (min_vis_x, y)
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

/// Computes the outer window rectangle when auto-fitting a window's client
/// height to ``desired_client_h`` (in physical pixels) inside ``work``.
///
/// Preserves horizontal position and width verbatim. Clamps visible height to
/// ``work.height()`` (and never below ``min_client_h`` unless ``work`` itself
/// is shorter). When ``anchor_bottom`` is ``true`` (for example, a bottom-
/// docked or tray-flyout window above a bottom taskbar), keeps the visible
/// bottom edge pinned and grows/shrinks upward; otherwise keeps the top edge
/// fixed and pushes upward only when growing downward would exceed
/// ``work.bottom``.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn fit_height_rect(
    current_outer: Rect,
    desired_client_h: i32,
    min_client_h: i32,
    border_v: i32,
    work: Rect,
    insets: Insets,
    anchor_bottom: bool,
) -> Rect {
    if work.height() <= 0 || current_outer.width() <= 0 {
        return current_outer;
    }
    let insets = Insets {
        left: insets.left.max(0),
        top: insets.top.max(0),
        right: insets.right.max(0),
        bottom: insets.bottom.max(0),
    };
    let border_v = border_v.max(0);
    let v_insets = insets.top.saturating_add(insets.bottom);
    let max_outer_h = work.height().saturating_add(v_insets);
    let min_outer_h = min_client_h
        .max(0)
        .saturating_add(border_v)
        .min(max_outer_h);
    let desired_outer_h = desired_client_h.max(0).saturating_add(border_v);
    let target_outer_h = desired_outer_h.clamp(min_outer_h, max_outer_h);
    let target_vis_h = target_outer_h.saturating_sub(v_insets).max(0);

    let vis_top = current_outer.top.saturating_add(insets.top);
    let vis_bottom = current_outer.bottom.saturating_sub(insets.bottom);

    let new_vis_top = if anchor_bottom {
        let clamped_bottom = vis_bottom.clamp(work.top.saturating_add(target_vis_h), work.bottom);
        clamped_bottom.saturating_sub(target_vis_h)
    } else {
        let max_top = work.bottom.saturating_sub(target_vis_h);
        vis_top.clamp(work.top, max_top)
    };
    let new_top = new_vis_top.saturating_sub(insets.top);
    Rect {
        left: current_outer.left,
        top: new_top,
        right: current_outer.right,
        bottom: new_top.saturating_add(target_outer_h),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Insets, Rect, SnapAnchor, TaskbarEdge, anchored_rect, detect_taskbar_edge, fit_height_rect,
        flyout_rect, opacity_to_alpha, scaled_flyout_gap, scaled_threshold, snap_moving,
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

    #[test]
    fn fit_height_rect_grows_shrinks_and_clamps_for_top_and_bottom_anchors() {
        // Outer width 434 (420 client + 14 borders), border_v = 8 (1 px visible bottom + 7 px DWM inset).
        let outer = Rect::new(200, 100, 634, 608);
        // Growing downward keeps top fixed when room exists below.
        let grown = fit_height_rect(outer, 700, 300, 8, WORK, DWM, false);
        assert_eq!((grown.left, grown.right), (200, 634));
        assert_eq!(grown.top, 100);
        assert_eq!(grown.height(), 708);

        // Shrinking below minimum clamps cleanly to min_client_h + border_v.
        let shrunk = fit_height_rect(outer, 120, 300, 8, WORK, DWM, false);
        assert_eq!(shrunk.top, 100);
        assert_eq!(shrunk.height(), 308);

        // Growing past work.bottom pushes the top edge upward so the visible bottom stays inside work.
        let near_bottom = Rect::new(200, 600, 634, 1008);
        let pushed = fit_height_rect(near_bottom, 600, 300, 8, WORK, DWM, false);
        assert_eq!(pushed.height(), 608);
        assert_eq!(pushed.bottom - DWM.bottom, WORK.bottom);

        // Oversized content clamps to the monitor's visible work height.
        let capped = fit_height_rect(outer, 2000, 300, 8, WORK, DWM, false);
        assert_eq!(capped.top + DWM.top, WORK.top);
        assert_eq!(capped.bottom - DWM.bottom, WORK.bottom);

        // Bottom-anchored window (e.g. docked 8 px above taskbar at vis_bottom = 1032)
        // pins its visible bottom edge and grows/shrinks upward.
        let docked = Rect::new(1492, 531, 1926, 1039); // vis_bottom = 1032
        let taller = fit_height_rect(docked, 650, 300, 8, WORK, DWM, true);
        assert_eq!(taller.bottom - DWM.bottom, 1032);
        assert_eq!(taller.height(), 658);
        assert_eq!(taller.top, 1039 - 658);

        let shorter = fit_height_rect(taller, 420, 300, 8, WORK, DWM, true);
        assert_eq!(shorter.bottom - DWM.bottom, 1032);
        assert_eq!(shorter.height(), 428);

        // Negative-coordinate secondary monitor works identically.
        let left_work = Rect::new(-1920, -100, 0, 940);
        let neg = Rect::new(-500, 400, -66, 947); // vis_bottom = 940
        let neg_grown = fit_height_rect(neg, 700, 300, 8, left_work, DWM, true);
        assert_eq!(neg_grown.bottom - DWM.bottom, left_work.bottom);
        assert_eq!(neg_grown.height(), 708);
    }

    #[test]
    fn flyout_rect_anchors_across_all_taskbar_edges_auto_hide_overflow_and_negative_monitors() {
        let mon = Rect::new(0, 0, 1920, 1080);
        let outer = (434, 587); // 420x580 visible + DWM (7, 0, 7, 7)
        let vis = |r: Rect| {
            Rect::new(
                r.left + DWM.left,
                r.top + DWM.top,
                r.right - DWM.right,
                r.bottom - DWM.bottom,
            )
        };

        assert_eq!(scaled_flyout_gap(96), 8);
        assert_eq!(scaled_flyout_gap(144), 12);
        assert_eq!(scaled_flyout_gap(192), 16);

        // 1) Bottom taskbar with icon near right edge -> clamps 8 px inside right & bottom.
        let work_bottom = Rect::new(0, 0, 1920, 1040);
        let icon_br = Rect::new(1790, 1048, 1814, 1072);
        assert_eq!(
            detect_taskbar_edge(mon, work_bottom, Some(icon_br)),
            TaskbarEdge::Bottom
        );
        let br = vis(flyout_rect(outer, mon, work_bottom, Some(icon_br), DWM, 8));
        assert_eq!(br, Rect::new(1492, 452, 1912, 1032));

        // 2) Bottom taskbar with icon further left -> centres horizontally over icon.
        let icon_mid = Rect::new(1200, 1048, 1224, 1072); // centre x = 1212
        let mid = vis(flyout_rect(outer, mon, work_bottom, Some(icon_mid), DWM, 8));
        assert_eq!(mid, Rect::new(1002, 452, 1422, 1032));

        // 3) Overflow tray (icon = None) falls back cleanly to bottom-right corner.
        let overflow = vis(flyout_rect(outer, mon, work_bottom, None, DWM, 8));
        assert_eq!(overflow, Rect::new(1492, 452, 1912, 1032));

        // 4) Top taskbar.
        let work_top = Rect::new(0, 40, 1920, 1080);
        let icon_top = Rect::new(1600, 8, 1624, 32);
        assert_eq!(
            detect_taskbar_edge(mon, work_top, Some(icon_top)),
            TaskbarEdge::Top
        );
        let top = vis(flyout_rect(outer, mon, work_top, Some(icon_top), DWM, 8));
        assert_eq!(top, Rect::new(1402, 48, 1822, 628));

        // 5) Right taskbar.
        let work_right = Rect::new(0, 0, 1858, 1080);
        let icon_right = Rect::new(1868, 920, 1892, 944);
        assert_eq!(
            detect_taskbar_edge(mon, work_right, Some(icon_right)),
            TaskbarEdge::Right
        );
        let right = vis(flyout_rect(
            outer,
            mon,
            work_right,
            Some(icon_right),
            DWM,
            8,
        ));
        assert_eq!(right, Rect::new(1430, 492, 1850, 1072));

        // 6) Left taskbar with icon centred vertically.
        let work_left = Rect::new(62, 0, 1920, 1080);
        let icon_left = Rect::new(16, 480, 40, 504); // centre y = 492
        assert_eq!(
            detect_taskbar_edge(mon, work_left, Some(icon_left)),
            TaskbarEdge::Left
        );
        let left = vis(flyout_rect(outer, mon, work_left, Some(icon_left), DWM, 8));
        assert_eq!(left, Rect::new(70, 202, 490, 782));

        // 7) Auto-hide taskbar (work == monitor) infers edge from icon position or defaults Bottom.
        assert_eq!(
            detect_taskbar_edge(mon, mon, Some(Rect::new(1780, 6, 1804, 30))),
            TaskbarEdge::Top
        );
        assert_eq!(detect_taskbar_edge(mon, mon, None), TaskbarEdge::Bottom);
        let autohide_top = vis(flyout_rect(
            outer,
            mon,
            mon,
            Some(Rect::new(1780, 6, 1804, 30)),
            DWM,
            8,
        ));
        assert_eq!(autohide_top, Rect::new(1492, 8, 1912, 588));

        // 8) Negative-coordinate secondary monitor with bottom taskbar.
        let neg_mon = Rect::new(-1920, -100, 0, 980);
        let neg_work = Rect::new(-1920, -100, 0, 940);
        let neg_icon = Rect::new(-120, 948, -96, 972);
        let neg = vis(flyout_rect(
            outer,
            neg_mon,
            neg_work,
            Some(neg_icon),
            DWM,
            8,
        ));
        assert_eq!(neg, Rect::new(-428, 352, -8, 932));
    }
}
