//! What Vigil's desktop windows have in common: the ones it draws itself
//! (``native/shell.rs``: the compact dashboard and Settings) and the one
//! with the full dashboard (``window.rs``).
//!
//! None has a title bar from Windows. Each draws its own top bar and
//! leaves the rest of the frame to Windows: the resize borders at the
//! sides and bottom, the shadow and the rounded corners. Each also opens
//! where it was last closed.
//!
//! Everything here must be called on the thread that owns the window,
//! which is the tray thread.

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyIcon, GWL_EXSTYLE, GetClientRect, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowPlacement, GetWindowRect, HICON, HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG, ICON_SMALL,
    IsIconic, IsZoomed, LWA_ALPHA, MINMAXINFO, SM_CXICON, SM_CXPADDEDBORDER, SM_CXSIZEFRAME,
    SM_CXSMICON, SM_CYSIZEFRAME, SPI_GETWORKAREA, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED,
    SW_SHOWMINIMIZED, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPlacement, SetWindowPos, ShowWindow, SystemParametersInfoW, WINDOWPLACEMENT,
    WM_NCCALCSIZE, WM_SETICON, WPF_RESTORETOMAXIMIZED, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

use crate::config::WindowPlace;
use crate::tray::load_icon;

/// Fixed-height horizontal strip constraints (HUD mode), in logical pixels at
/// 100% scaling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripBounds {
    /// Fixed Slint client height (native side/bottom borders are added outside).
    pub client_height: i32,
    /// Minimum logical client width at which every currently enabled HUD
    /// segment fits without hiding optional readouts. Saved strips narrower
    /// than this are widened to the mode's default width.
    pub min_fit_width: i32,
}

/// Subtle DWM window border colours (Win32 ``COLORREF``, ``0x00BBGGRR``) so
/// Windows 11 frames blend smoothly with Vigil's graphite and light themes
/// instead of drawing a bright default accent/grey outline.
const DARK_BORDER_COLORREF: u32 = 0x0026_1f1f; // #1f1f26
const LIGHT_BORDER_COLORREF: u32 = 0x00e2_dcdc; // #dcdce2

/// Configures DWM immersive dark mode and a subtle outer window border colour
/// matching ``dark``. Fails silently on older Windows builds that do not
/// support these attributes.
pub fn apply_chrome(hwnd: HWND, dark: bool) {
    let use_dark: i32 = i32::from(dark);
    let border: u32 = if dark {
        DARK_BORDER_COLORREF
    } else {
        LIGHT_BORDER_COLORREF
    };
    // SAFETY: plain DWM attribute writes on this thread's own live window with
    // exact byte sizes for each attribute's documented value type.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const use_dark).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            (&raw const border).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Pins or unpins a live window above ordinary windows without stealing focus.
pub fn set_topmost(hwnd: HWND, on: bool) {
    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: plain z-order change on this thread's own window.
    unsafe {
        SetWindowPos(
            hwnd,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Enables or disables click-through (mouse pass-through) on the horizontal HUD
/// strip, applying a subtle 88% translucency visual cue while active and
/// restoring opaque interactive mode cleanly when disabled.
pub fn set_click_through(hwnd: HWND, on: bool) {
    const CLICK_THROUGH_ALPHA: u8 = 224;
    // SAFETY: extended window style & layered alpha update on this thread's own
    // live window handle.
    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let flags = WS_EX_LAYERED | WS_EX_TRANSPARENT;
        if on {
            let next = current | flags;
            if next != current {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as isize);
            }
            SetLayeredWindowAttributes(hwnd, 0, CLICK_THROUGH_ALPHA, LWA_ALPHA);
        } else if current & flags != 0 {
            if current & WS_EX_LAYERED != 0 {
                SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (current & !flags) as isize);
        } else {
            return;
        }
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Converts a desired client area (in logical pixels at 100% scaling) into
/// physical outer window dimensions for a frameless window whose top bar is
/// client area while its left, right, and bottom resize borders stay native.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
pub unsafe fn client_to_outer(hwnd: HWND, client: (i32, i32)) -> (i32, i32) {
    // SAFETY (caller): ``hwnd`` is live on this thread.
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let padded = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        let side = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + padded;
        let bottom = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + padded;
        (
            client.0 * dpi as i32 / 96 + side * 2,
            client.1 * dpi as i32 / 96 + bottom,
        )
    }
}

/// Work area of the monitor hosting ``hwnd``, falling back to the primary
/// monitor's work area.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
unsafe fn monitor_work_area(hwnd: HWND) -> Option<RECT> {
    // SAFETY (caller): ``hwnd`` is live; ``info`` is correctly sized.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if !monitor.is_null() {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info) != 0 {
                return Some(info.rcWork);
            }
        }
        let mut area = RECT::default();
        (SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) != 0).then_some(area)
    }
}

/// Returns the window's current logical client size ``(width, height)`` at
/// 100% scaling, accounting for minimised windows via their restored placement.
pub fn client_logical_size(hwnd: HWND) -> Option<(i32, i32)> {
    // SAFETY: plain Win32 queries on this thread's own live window.
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let (phys_w, phys_h) = if IsIconic(hwnd) != 0 {
            let place = placement(hwnd)?;
            let borders = client_to_outer(hwnd, (0, 0));
            (
                (place.width - borders.0).max(0),
                (place.height - borders.1).max(0),
            )
        } else {
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client) == 0 {
                return None;
            }
            (
                (client.right - client.left).max(0),
                (client.bottom - client.top).max(0),
            )
        };
        Some(((phys_w * 96 + dpi / 2) / dpi, (phys_h * 96 + dpi / 2) / dpi))
    }
}

/// Ensures a restored horizontal HUD strip is wide enough for
/// ``strip.min_fit_width`` (widening to ``default_width`` if not) and matches
/// ``strip.client_height`` at its target monitor's DPI.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
unsafe fn ensure_strip_fit(hwnd: HWND, default_width: i32, strip: StripBounds) {
    let Some((logical_w, logical_h)) = client_logical_size(hwnd) else {
        return;
    };
    // SAFETY (caller): ``hwnd`` is live on this thread.
    unsafe {
        if logical_w < strip.min_fit_width {
            resize_hud_width(hwnd, default_width, strip.client_height);
        } else if logical_h != strip.client_height {
            resize_hud_width(hwnd, logical_w, strip.client_height);
        }
    }
}

/// Resizes a horizontal HUD strip to ``client_width`` by ``client_height``
/// (in logical pixels at 100% scaling), keeping it anchored on its current
/// monitor and clamped inside that monitor's work area.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
pub unsafe fn resize_hud_width(hwnd: HWND, client_width: i32, client_height: i32) {
    // SAFETY (caller): ``hwnd`` is live on this thread.
    unsafe {
        let (target_w, target_h) = client_to_outer(hwnd, (client_width, client_height));
        if IsIconic(hwnd) != 0 {
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(hwnd, &mut wp) == 0 {
                return;
            }
            let (left, width) = if let Some(area) = monitor_work_area(hwnd) {
                let width = target_w.min(area.right - area.left);
                let max_x = (area.right - width).max(area.left);
                (wp.rcNormalPosition.left.clamp(area.left, max_x), width)
            } else {
                (wp.rcNormalPosition.left, target_w)
            };
            wp.rcNormalPosition.left = left;
            wp.rcNormalPosition.right = left.saturating_add(width);
            wp.rcNormalPosition.bottom = wp.rcNormalPosition.top.saturating_add(target_h);
            SetWindowPlacement(hwnd, &wp);
            return;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return;
        }
        let (x, y, width) = if let Some(area) = monitor_work_area(hwnd) {
            let width = target_w.min(area.right - area.left);
            let max_x = (area.right - width).max(area.left);
            let max_y = (area.bottom - target_h).max(area.top);
            (
                rect.left.clamp(area.left, max_x),
                rect.top.clamp(area.top, max_y),
                width,
            )
        } else {
            (rect.left, rect.top, target_w)
        };
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            width,
            target_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Resizes and repositions a live, visible window when switching between its
/// standard compact card stack and the slim horizontal HUD strip. Uses
/// ``saved`` when valid (letting Windows clamp it onto a connected monitor);
/// otherwise keeps the current top-left corner on its current monitor and
/// applies ``default`` scaled to the window's DPI. When ``strip`` is set (HUD
/// strip), dimensions include native side/bottom border insets so the Slint
/// client area gets the full fixed height, and any saved strip too narrow for
/// ``strip.min_fit_width`` is widened to ``default.0`` on its target monitor.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
pub unsafe fn resize_for_mode(
    hwnd: HWND,
    saved: Option<WindowPlace>,
    default: (i32, i32),
    strip: Option<StripBounds>,
) {
    // SAFETY (caller): ``hwnd`` is live on this thread.
    unsafe {
        if let Some(mut saved) = saved
            && plausible(saved)
        {
            if let Some(strip) = strip {
                saved.height = client_to_outer(hwnd, (0, strip.client_height)).1;
            }
            let placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                showCmd: SW_SHOWNORMAL as u32,
                rcNormalPosition: RECT {
                    left: saved.x,
                    top: saved.y,
                    right: saved.x.saturating_add(saved.width),
                    bottom: saved.y.saturating_add(saved.height),
                },
                ..Default::default()
            };
            if SetWindowPlacement(hwnd, &placement) != 0 {
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                if let Some(strip) = strip {
                    ensure_strip_fit(hwnd, default.0, strip);
                }
                return;
            }
        }
        let (width, height) = if let Some(strip) = strip {
            client_to_outer(hwnd, (default.0, strip.client_height))
        } else {
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            (default.0 * dpi / 96, default.1 * dpi / 96)
        };
        let mut rect = RECT::default();
        let (x, y) = if GetWindowRect(hwnd, &mut rect) != 0 {
            if let Some(area) = monitor_work_area(hwnd) {
                let max_x = (area.right - width).max(area.left);
                let max_y = (area.bottom - height).max(area.top);
                (
                    rect.left.clamp(area.left, max_x),
                    rect.top.clamp(area.top, max_y),
                )
            } else {
                (rect.left, rect.top)
            }
        } else {
            (0, 0)
        };
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Shows the window, out of the taskbar if it was minimised, in front of
/// everything else.
pub fn bring_forward(hwnd: HWND) {
    // SAFETY: plain calls on this thread's own window.
    unsafe {
        let show = if IsIconic(hwnd) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        ShowWindow(hwnd, show);
        SetForegroundWindow(hwnd);
    }
}

/// Puts a window that is still hidden where it was when it was last
/// closed (``saved``). The first time, sizes it to ``default`` (pixels at
/// 100% scaling) for its display's scaling and centres it on the primary
/// display's work area (the screen less the taskbar). Returns whether it
/// was maximised when it was closed.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
pub unsafe fn place(hwnd: HWND, saved: Option<WindowPlace>, default: (i32, i32)) -> bool {
    // SAFETY (caller): forwards the same live ``hwnd``.
    unsafe { place_with_mode(hwnd, saved, default, None) }
}

/// Variant of ``place`` for fixed-height horizontal strips (HUD mode) where
/// ``strip`` ensures native side/bottom borders do not shrink the Slint client
/// height, normalises saved heights after DPI changes, and widens any saved
/// strip that is narrower than ``strip.min_fit_width`` to ``default.0``.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
pub unsafe fn place_with_mode(
    hwnd: HWND,
    saved: Option<WindowPlace>,
    default: (i32, i32),
    strip: Option<StripBounds>,
) -> bool {
    // SAFETY (caller): ``hwnd`` is live; ``area`` is a valid out-pointer.
    unsafe {
        if let Some(mut saved) = saved {
            if let Some(strip) = strip {
                saved.height = client_to_outer(hwnd, (0, strip.client_height)).1;
            }
            if restore(hwnd, saved) {
                if let Some(strip) = strip {
                    ensure_strip_fit(hwnd, default.0, strip);
                }
                return saved.maximized;
            }
        }
        let (mut width, mut height) = if let Some(strip) = strip {
            client_to_outer(hwnd, (default.0, strip.client_height))
        } else {
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            (default.0 * dpi / 96, default.1 * dpi / 96)
        };
        let mut area = RECT::default();
        let have_area = SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) != 0;
        if !have_area {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE | SWP_FRAMECHANGED,
            );
            return false;
        }
        width = width.min(area.right - area.left);
        height = height.min(area.bottom - area.top);
        let x = area.left + (area.right - area.left - width) / 2;
        let y = area.top + (area.bottom - area.top - height) / 2;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            width,
            height,
            // Has the frame worked out again, now without its title bar.
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        false
    }
}

/// Gives the window a remembered rectangle, still hidden. Windows moves it
/// back onto a screen if the display it was on has gone. False if the
/// rectangle isn't one a window could have had, or Windows won't take it.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
unsafe fn restore(hwnd: HWND, saved: WindowPlace) -> bool {
    if !plausible(saved) {
        return false;
    }
    let placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: SW_HIDE as u32,
        rcNormalPosition: RECT {
            left: saved.x,
            top: saved.y,
            right: saved.x.saturating_add(saved.width),
            bottom: saved.y.saturating_add(saved.height),
        },
        ..Default::default()
    };
    // SAFETY (caller): ``hwnd`` is live; ``placement`` is a whole,
    // correctly sized structure.
    unsafe {
        if SetWindowPlacement(hwnd, &placement) == 0 {
            return false;
        }
        // Has the frame worked out again, now without its title bar.
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
    true
}

/// Whether a remembered rectangle is one a window could have had. The
/// file it comes from can be edited by hand.
fn plausible(place: WindowPlace) -> bool {
    const LARGEST: i32 = 16_384;
    (1..=LARGEST).contains(&place.width) && (1..=LARGEST).contains(&place.height)
}

/// Where the window is, to remember for the next time it is opened: its
/// restored rectangle, and whether it is maximised. ``None`` if Windows
/// won't say.
pub fn placement(hwnd: HWND) -> Option<WindowPlace> {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: a query of this thread's own window into a correctly sized
    // structure.
    if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
        return None;
    }
    let rect = placement.rcNormalPosition;
    // A minimised window goes back to being maximised if that's what it
    // was before.
    let maximized = placement.showCmd == SW_SHOWMAXIMIZED as u32
        || (placement.showCmd == SW_SHOWMINIMIZED as u32
            && placement.flags & WPF_RESTORETOMAXIMIZED != 0);
    Some(WindowPlace {
        x: rect.left,
        y: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
        maximized,
    })
}

/// Answers ``WM_NCCALCSIZE`` for a window with no title bar. Windows works
/// out the client area as usual, which leaves the resize borders at the
/// sides and bottom, and then the top goes back to the window's top edge.
/// ``lparam`` points at the window's rectangle either way (the first of
/// three when ``wparam`` is set).
///
/// # Safety
/// Call only from the window procedure of ``hwnd``, with that message's
/// own ``wparam`` and ``lparam``.
pub unsafe fn without_title_bar(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY (caller): ``lparam`` is the message's pointer, valid for the
    // length of the call.
    unsafe {
        let rect = lparam as *mut RECT;
        if rect.is_null() {
            return DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam);
        }
        let top = (*rect).top;
        let result = DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam);
        // A maximised window hangs over every edge of the screen by its
        // border, top included.
        let overhang = if IsZoomed(hwnd) != 0 {
            let dpi = GetDpiForWindow(hwnd).max(96);
            GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
                + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
        } else {
            0
        };
        (*rect).top = top + overhang;
        result
    }
}

/// Answers ``WM_GETMINMAXINFO``: the window can't be dragged smaller than
/// ``smallest``, and when ``fixed_client_height`` is set (HUD strip mode)
/// adds native side/bottom border insets so the Slint client area keeps the
/// requested minimum width and exact fixed height at any DPI.
///
/// # Safety
/// Call only from the window procedure of ``hwnd``, with that message's
/// own ``lparam``.
pub unsafe fn track_bounds(
    hwnd: HWND,
    lparam: LPARAM,
    smallest: (i32, i32),
    fixed_client_height: Option<i32>,
) {
    let info = lparam as *mut MINMAXINFO;
    if info.is_null() {
        return;
    }
    // SAFETY (caller): ``lparam`` is the message's pointer.
    unsafe {
        if let Some(client_h) = fixed_client_height {
            let (min_w, outer_h) = client_to_outer(hwnd, (smallest.0, client_h));
            (*info).ptMinTrackSize = POINT {
                x: min_w,
                y: outer_h,
            };
            (*info).ptMaxTrackSize.y = outer_h;
        } else {
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            (*info).ptMinTrackSize = POINT {
                x: smallest.0 * dpi / 96,
                y: smallest.1 * dpi / 96,
            };
        }
    }
}

/// Answers ``WM_GETMINMAXINFO``: the window can't be dragged smaller than
/// ``smallest``, in pixels at 100% scaling.
///
/// # Safety
/// Call only from the window procedure of ``hwnd``, with that message's
/// own ``lparam``.
// Only used by ``window.rs``, which MinGW builds without ``window-on-mingw`` omit.
#[allow(dead_code)]
pub unsafe fn no_smaller_than(hwnd: HWND, lparam: LPARAM, smallest: (i32, i32)) {
    // SAFETY (caller): forwards the same ``hwnd`` and ``lparam``.
    unsafe { track_bounds(hwnd, lparam, smallest, None) };
}

/// Answers ``WM_DPICHANGED``, sent when the window is dragged to a display
/// with different scaling: takes the size Windows suggests, which keeps
/// the window the same size to the eye.
///
/// # Safety
/// Call only from the window procedure of ``hwnd``, with that message's
/// own ``lparam``.
pub unsafe fn follow_scaling(hwnd: HWND, lparam: LPARAM) {
    let rect = lparam as *const RECT;
    if rect.is_null() {
        return;
    }
    // SAFETY (caller): ``lparam`` is the message's pointer.
    unsafe {
        let r = *rect;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Gives the window the pictures the taskbar and Alt-Tab show for it, the
/// same as the tray's. Hand them to ``destroy_icons`` once the window has
/// gone.
///
/// # Safety
/// ``hwnd`` must be a live window of this thread.
pub unsafe fn set_icons(hwnd: HWND) -> [HICON; 2] {
    // SAFETY (caller): plain calls on this thread's own window.
    unsafe {
        let icons = [
            load_icon(GetSystemMetrics(SM_CXICON).max(32)),
            load_icon(GetSystemMetrics(SM_CXSMICON).max(16)),
        ];
        for (kind, icon) in [(ICON_BIG, icons[0]), (ICON_SMALL, icons[1])] {
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, kind as WPARAM, icon as LPARAM);
            }
        }
        icons
    }
}

/// # Safety
/// The icons must not be in use by a live window.
pub unsafe fn destroy_icons(icons: [HICON; 2]) {
    for icon in icons {
        if !icon.is_null() {
            // SAFETY (caller): made by ``load_icon`` and no longer used.
            unsafe { DestroyIcon(icon) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{WindowPlace, plausible};

    #[test]
    fn a_remembered_place_must_have_a_size() {
        let place = |width, height| WindowPlace {
            x: -1200,
            y: 40,
            width,
            height,
            maximized: false,
        };
        assert!(plausible(place(420, 580)));
        assert!(!plausible(place(0, 580)));
        assert!(!plausible(place(420, -3)));
        assert!(!plausible(place(1_000_000, 580)));
    }
}
