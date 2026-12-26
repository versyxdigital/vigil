//! Windows desktop helpers shared between the tray and native Settings:
//! global hotkey chord parsing, ``Start with Windows`` registry management,
//! live tray tooltips, and the opt-in 8-step CPU/RAM tray meter icon.
//!
//! Pure formatting, parsing, and pixel-rendering logic lives here without
//! Win32 dependencies so ``cargo test`` exercises it on every platform.

use std::path::Path;

use crate::alerts::AlertLevel;
use crate::config::TempUnit;
use crate::snapshot::Snapshot;

// Win32 ``RegisterHotKey`` modifier flags (winuser.h), mirrored here so the
// parser compiles and tests cleanly on non-Windows targets.
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

/// Status and meter colours matching ``web/BRANDING.md`` and ``ui/common.slint``.
pub const DOT_WARN_RGB: [u8; 3] = [0xea, 0xb5, 0x4f];
pub const DOT_CRIT_RGB: [u8; 3] = [0xf8, 0x71, 0x71];
const BADGE_RIM_RGB: [u8; 3] = [0x18, 0x18, 0x1e];
const METER_BG_RGB: [u8; 3] = [0x18, 0x18, 0x1e];
const METER_BORDER_RGB: [u8; 3] = [0x2c, 0x2c, 0x35];
const METER_TRACK_RGB: [u8; 3] = [0x27, 0x27, 0x31];
const METER_CPU_RGB: [u8; 3] = [0xa7, 0x8b, 0xfa];
const METER_MEM_RGB: [u8; 3] = [0x34, 0xd3, 0x99];

/// Parsed global hotkey chord for Win32 ``RegisterHotKey``.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
    pub canonical: String,
}

/// Parses a global hotkey specification such as ``"Ctrl+Shift+V"`` into Win32
/// modifier flags and virtual-key code. Empty, ``"off"``, or ``"none"``
/// returns ``Ok(None)``.
pub fn parse_hotkey(raw: &str) -> Result<Option<Hotkey>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("none")
    {
        return Ok(None);
    }

    let mut mods: u32 = 0;
    let mut key: Option<(u32, String)> = None;

    for token in trimmed.split('+') {
        let part = token.trim();
        if part.is_empty() {
            return Err("Invalid hotkey format.".into());
        }
        let upper = part.to_ascii_uppercase();
        let modifier = match upper.as_str() {
            "CTRL" | "CONTROL" => Some(MOD_CONTROL),
            "ALT" => Some(MOD_ALT),
            "SHIFT" => Some(MOD_SHIFT),
            "WIN" | "SUPER" | "META" => Some(MOD_WIN),
            _ => None,
        };
        if let Some(flag) = modifier {
            if mods & flag != 0 {
                return Err(format!("Duplicate modifier in hotkey: {part}."));
            }
            mods |= flag;
            continue;
        }
        if key.is_some() {
            return Err("A hotkey can only include one primary key.".into());
        }
        key = Some(parse_vk(&upper).ok_or_else(|| format!("Unsupported hotkey key: {part}."))?);
    }

    let Some((vk, key_label)) = key else {
        return Err("A hotkey must include a primary key (such as V).".into());
    };
    if mods & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 {
        return Err("A global hotkey must include Ctrl, Alt or Win.".into());
    }

    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if mods & MOD_CONTROL != 0 {
        parts.push("Ctrl");
    }
    if mods & MOD_ALT != 0 {
        parts.push("Alt");
    }
    if mods & MOD_SHIFT != 0 {
        parts.push("Shift");
    }
    if mods & MOD_WIN != 0 {
        parts.push("Win");
    }
    parts.push(&key_label);

    Ok(Some(Hotkey {
        mods: mods | MOD_NOREPEAT,
        vk,
        canonical: parts.join("+"),
    }))
}

fn parse_vk(upper: &str) -> Option<(u32, String)> {
    let bytes = upper.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphanumeric() {
        return Some((u32::from(bytes[0]), upper.to_string()));
    }
    if upper == "SPACE" {
        return Some((0x20, "Space".into()));
    }
    if let Some(rest) = upper.strip_prefix('F')
        && !rest.starts_with('0')
        && let Ok(num) = rest.parse::<u32>()
        && (1..=12).contains(&num)
    {
        return Some((0x6F + num, format!("F{num}")));
    }
    None
}

/// Compact telemetry summary forwarded to the tray tooltip and meter icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrayMetrics {
    pub cpu_pct: f64,
    pub cpu_temp: f64,
    pub mem_pct: f64,
    pub gpu_pct: Option<f64>,
    pub gpu_temp: Option<f64>,
}

impl TrayMetrics {
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        Self {
            cpu_pct: snapshot.cpu.usage,
            cpu_temp: snapshot.cpu.temp,
            mem_pct: snapshot.mem.percent,
            gpu_pct: snapshot.gpu.as_ref().map(|g| g.usage),
            gpu_temp: snapshot
                .gpu
                .as_ref()
                .map(|g| g.temp)
                .filter(|t| t.is_finite() && *t > 0.0),
        }
    }

    /// Quantised ``(cpu_bucket, mem_bucket)`` pair used to gate icon rebuilds.
    pub fn buckets(&self) -> (u8, u8) {
        (meter_bucket(self.cpu_pct), meter_bucket(self.mem_pct))
    }
}

/// Formats the tray hover tooltip: live CPU, RAM, and GPU readings on the
/// first line (once a snapshot exists), the server URL or stopped state on
/// the second, and any active alert count on the third. Kept concise so it
/// fits cleanly inside Windows' 127-character ``szTip`` limit.
pub fn live_tooltip(
    url: Option<&str>,
    metrics: Option<&TrayMetrics>,
    active_alerts: usize,
    temp_unit: TempUnit,
) -> String {
    let header = match metrics {
        Some(m) => {
            let cpu = clamp_pct(m.cpu_pct);
            let mem = clamp_pct(m.mem_pct);
            let mut line = format!("Vigil \u{b7} CPU {cpu:.0}%");
            if m.cpu_temp.is_finite() && m.cpu_temp > 0.0 {
                line.push(' ');
                line.push_str(&temp_unit.format_compact(m.cpu_temp));
            }
            line.push_str(&format!(" \u{b7} RAM {mem:.0}%"));
            if let Some(gpu_pct) = m.gpu_pct {
                let gpu = clamp_pct(gpu_pct);
                line.push_str(&format!(" \u{b7} GPU {gpu:.0}%"));
                if let Some(gpu_temp) = m.gpu_temp.filter(|t| t.is_finite() && *t > 0.0) {
                    line.push(' ');
                    line.push_str(&temp_unit.format_compact(gpu_temp));
                }
            }
            line
        }
        None => "Vigil".into(),
    };
    let where_line = url.unwrap_or("Stopped");
    let base = format!("{header}\n{where_line}");
    match active_alerts {
        0 => base,
        1 => format!("{base}\n1 active alert"),
        n => format!("{base}\n{n} active alerts"),
    }
}

fn clamp_pct(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Quantises a utilisation percentage (0..=100) into 8 discrete steps (0..=7)
/// so the opt-in tray meter icon only redraws on meaningful utilisation shifts.
pub fn meter_bucket(percent: f64) -> u8 {
    if !percent.is_finite() || percent <= 0.0 {
        return 0;
    }
    ((percent.clamp(0.0, 100.0) / 100.0) * 7.0).round() as u8
}

/// Renders an opt-in side-by-side CPU (left) and RAM (right) vertical bar
/// icon as straight BGRA pixels at ``size`` pixels square, with an optional
/// corner alert dot when alerts are active.
pub fn meter_icon_pixels(
    size: usize,
    cpu_bucket: u8,
    mem_bucket: u8,
    alert_level: AlertLevel,
) -> Vec<u32> {
    if size == 0 {
        return Vec::new();
    }
    let mut pixels = vec![0u32; size * size];
    if size < 4 {
        pixels.fill(pack_bgra(0xff, METER_BG_RGB));
        return pixels;
    }
    let bg = pack_bgra(0xff, METER_BG_RGB);
    let border = pack_bgra(0xff, METER_BORDER_RGB);
    let track = pack_bgra(0xff, METER_TRACK_RGB);

    let cpu_rgb = match cpu_bucket {
        7 => DOT_CRIT_RGB,
        6 => DOT_WARN_RGB,
        _ => METER_CPU_RGB,
    };
    let mem_rgb = match mem_bucket {
        7 => DOT_CRIT_RGB,
        6 => DOT_WARN_RGB,
        _ => METER_MEM_RGB,
    };
    let cpu_px = pack_bgra(0xff, cpu_rgb);
    let mem_px = pack_bgra(0xff, mem_rgb);

    // Draw a crisp dark graphite tile with 1 px cut corners so it sits cleanly
    // on both dark and light taskbars.
    let corner = if size >= 24 { 2 } else { 1 };
    for y in 0..size {
        for x in 0..size {
            let in_corner = (x < corner && y < corner)
                || (x >= size - corner && y < corner)
                || (x < corner && y >= size - corner)
                || (x >= size - corner && y >= size - corner);
            if in_corner {
                continue;
            }
            let is_edge = x == 0
                || y == 0
                || x + 1 == size
                || y + 1 == size
                || (x == corner && (y < corner || y >= size - corner))
                || (y == corner && (x < corner || x >= size - corner))
                || (x + 1 == size - corner && (y < corner || y >= size - corner))
                || (y + 1 == size - corner && (x < corner || x >= size - corner));
            pixels[y * size + x] = if is_edge { border } else { bg };
        }
    }

    // Two vertical bars inside the tile.
    let pad_x = (size / 6).max(2);
    let pad_y = (size / 6).max(2);
    let gap = (size / 8).max(2);
    let inner_w = size.saturating_sub(pad_x * 2 + gap);
    let bar_w = (inner_w / 2).max(1);
    let left_x0 = pad_x;
    let right_x0 = (left_x0 + bar_w + gap).min(size.saturating_sub(bar_w + 1));
    let top_y = pad_y;
    let bottom_y = size.saturating_sub(pad_y).max(top_y + 1);
    let bar_h = bottom_y - top_y;

    let fill_height = |bucket: u8| -> usize {
        let clamped = usize::from(bucket.min(7));
        let h = (bar_h * (clamped + 1)).div_ceil(8);
        h.clamp(1, bar_h)
    };
    let cpu_h = fill_height(cpu_bucket);
    let mem_h = fill_height(mem_bucket);

    for y in top_y..bottom_y {
        let from_bottom = bottom_y - y;
        let cpu_colour = if from_bottom <= cpu_h { cpu_px } else { track };
        let mem_colour = if from_bottom <= mem_h { mem_px } else { track };
        for dx in 0..bar_w {
            if left_x0 + dx < size {
                pixels[y * size + left_x0 + dx] = cpu_colour;
            }
            if right_x0 + dx < size {
                pixels[y * size + right_x0 + dx] = mem_colour;
            }
        }
    }

    match alert_level {
        AlertLevel::Warning => overlay_badge(&mut pixels, size, DOT_WARN_RGB),
        AlertLevel::Critical => overlay_badge(&mut pixels, size, DOT_CRIT_RGB),
        AlertLevel::Ok => {}
    }

    pixels
}

/// Draws a supersampled circular alert badge with a dark rim into the
/// bottom-right corner of a straight-BGRA icon buffer.
pub fn overlay_badge(pixels: &mut [u32], size: usize, rgb: [u8; 3]) {
    const SAMPLES: usize = 4;
    if pixels.len() != size * size || size == 0 {
        return;
    }
    let centre = size as f32 * 0.72;
    let inner_r = size as f32 * 0.21;
    let outer_r = inner_r + (size as f32 * 0.06).max(1.0);
    let inner_r2 = inner_r * inner_r;
    let outer_r2 = outer_r * outer_r;
    let total = (SAMPLES * SAMPLES) as f32;

    for y in 0..size {
        for x in 0..size {
            let mut inner_hits = 0u32;
            let mut outer_hits = 0u32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let dx = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32 - centre;
                    let dy = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32 - centre;
                    let d2 = dx * dx + dy * dy;
                    if d2 <= outer_r2 {
                        outer_hits += 1;
                        if d2 <= inner_r2 {
                            inner_hits += 1;
                        }
                    }
                }
            }
            if outer_hits == 0 {
                continue;
            }
            let src_a = outer_hits as f32 / total;
            let fill_ratio = inner_hits as f32 / outer_hits as f32;
            let sr = rgb[0] as f32 * fill_ratio + BADGE_RIM_RGB[0] as f32 * (1.0 - fill_ratio);
            let sg = rgb[1] as f32 * fill_ratio + BADGE_RIM_RGB[1] as f32 * (1.0 - fill_ratio);
            let sb = rgb[2] as f32 * fill_ratio + BADGE_RIM_RGB[2] as f32 * (1.0 - fill_ratio);

            let dst = pixels[y * size + x];
            let dst_a = ((dst >> 24) & 0xff) as f32 / 255.0;
            let dr = ((dst >> 16) & 0xff) as f32;
            let dg = ((dst >> 8) & 0xff) as f32;
            let db = (dst & 0xff) as f32;

            let out_a = src_a + dst_a * (1.0 - src_a);
            if out_a <= 0.0 {
                continue;
            }
            let blend = |s: f32, d: f32| -> u32 {
                ((s * src_a + d * dst_a * (1.0 - src_a)) / out_a)
                    .round()
                    .clamp(0.0, 255.0) as u32
            };
            let a = (out_a * 255.0).round().clamp(0.0, 255.0) as u32;
            pixels[y * size + x] =
                a << 24 | blend(sr, dr) << 16 | blend(sg, dg) << 8 | blend(sb, db);
        }
    }
}

fn pack_bgra(alpha: u8, rgb: [u8; 3]) -> u32 {
    u32::from(alpha) << 24 | u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2])
}

/// Formats the executable path stored under ``HKCU\...\Run\Vigil``, quoting it
/// so paths with spaces launch cleanly.
pub fn format_run_value(exe: &Path) -> Result<String, String> {
    let raw = exe
        .to_str()
        .ok_or_else(|| "Vigil's executable path isn't valid UTF-8.".to_string())?
        .trim();
    if raw.is_empty() {
        return Err("Couldn't locate Vigil's executable path.".into());
    }
    if raw.contains(['"', '\0', '\r', '\n']) {
        return Err("Vigil's executable path contains an unsupported character.".into());
    }
    Ok(format!("\"{raw}\""))
}

/// Converts Windows' ``AppsUseLightTheme`` registry ``REG_DWORD`` into whether
/// apps should render Vigil's dark palette (``0`` = dark, non-zero = light,
/// missing or unreadable = dark fallback ``true``).
pub fn parse_apps_use_light_theme(value: Option<u32>) -> bool {
    !matches!(value, Some(v) if v != 0)
}

/// Returns ``true`` when a ``WM_SETTINGCHANGE`` parameter string signals a
/// Windows colour/theme preference update (``"ImmersiveColorSet"``,
/// case-insensitive).
pub fn is_immersive_color_set(area: &str) -> bool {
    area.trim().eq_ignore_ascii_case("ImmersiveColorSet")
}

#[cfg(windows)]
mod startup_windows {
    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, LPARAM,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };

    use super::{format_run_value, is_immersive_color_set, parse_apps_use_light_theme};
    use crate::tray::wide;

    const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "Vigil";
    const PERSONALIZE_SUBKEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const APPS_USE_LIGHT_THEME: &str = "AppsUseLightTheme";

    struct RegKey(HKEY);

    impl Drop for RegKey {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: handle opened by ``RegOpenKeyExW`` / ``RegCreateKeyExW``
                // and closed exactly once.
                unsafe { RegCloseKey(self.0) };
            }
        }
    }

    /// Returns whether Vigil is registered under the current user's Windows
    /// sign-in ``Run`` key.
    pub fn is_startup_enabled() -> bool {
        let subkey = wide(RUN_SUBKEY);
        let value = wide(VALUE_NAME);
        let mut hkey: HKEY = std::ptr::null_mut();
        // SAFETY: NUL-terminated subkey; handle wrapped in RAII ``RegKey``.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if opened != ERROR_SUCCESS || hkey.is_null() {
            return false;
        }
        let key = RegKey(hkey);
        let mut kind = 0u32;
        let mut bytes = 0u32;
        // SAFETY: querying required byte length only (null data pointer).
        let queried = unsafe {
            RegQueryValueExW(
                key.0,
                value.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                std::ptr::null_mut(),
                &mut bytes,
            )
        };
        // A non-empty NUL-terminated UTF-16 ``REG_SZ`` or ``REG_EXPAND_SZ`` is strictly > 2 bytes.
        (queried == ERROR_SUCCESS || queried == ERROR_MORE_DATA)
            && (kind == REG_SZ || kind == REG_EXPAND_SZ)
            && bytes > 2
    }

    /// Adds or removes Vigil from the current user's Windows sign-in ``Run``
    /// key (no administrator rights required).
    pub fn set_startup_enabled(enabled: bool) -> Result<(), String> {
        let subkey = wide(RUN_SUBKEY);
        let value = wide(VALUE_NAME);
        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("Couldn't locate Vigil's executable: {e}"))?;
            let command = format_run_value(&exe)?;
            let encoded = wide(command);
            let byte_len = u32::try_from(encoded.len().saturating_mul(2))
                .map_err(|_| "Executable path is too long for Windows startup.".to_string())?;
            let mut hkey: HKEY = std::ptr::null_mut();
            // SAFETY: NUL-terminated subkey; opened/created handle wrapped in RAII.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    std::ptr::null(),
                    &mut hkey,
                    std::ptr::null_mut(),
                )
            };
            if status != ERROR_SUCCESS || hkey.is_null() {
                return Err(format!(
                    "Couldn't open the Windows startup registry key (error {status})."
                ));
            }
            let key = RegKey(hkey);
            // SAFETY: ``encoded`` is NUL-terminated UTF-16 and ``byte_len``
            // matches its byte length.
            let written = unsafe {
                RegSetValueExW(
                    key.0,
                    value.as_ptr(),
                    0,
                    REG_SZ,
                    encoded.as_ptr().cast(),
                    byte_len,
                )
            };
            if written != ERROR_SUCCESS {
                return Err(format!(
                    "Couldn't update Windows startup entry (error {written})."
                ));
            }
            Ok(())
        } else {
            let mut hkey: HKEY = std::ptr::null_mut();
            // SAFETY: NUL-terminated subkey; handle wrapped in RAII.
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut hkey,
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if status != ERROR_SUCCESS || hkey.is_null() {
                return Err(format!(
                    "Couldn't open the Windows startup registry key (error {status})."
                ));
            }
            let key = RegKey(hkey);
            // SAFETY: NUL-terminated value name on open key.
            let deleted = unsafe { RegDeleteValueW(key.0, value.as_ptr()) };
            if deleted != ERROR_SUCCESS && deleted != ERROR_FILE_NOT_FOUND {
                return Err(format!(
                    "Couldn't remove Windows startup entry (error {deleted})."
                ));
            }
            Ok(())
        }
    }

    /// Reads Windows' current app theme preference from
    /// ``HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme``,
    /// returning ``true`` for dark mode (and falling back safely to dark if
    /// the key or value is missing or unreadable).
    pub fn system_prefers_dark() -> bool {
        let subkey = wide(PERSONALIZE_SUBKEY);
        let value = wide(APPS_USE_LIGHT_THEME);
        let mut hkey: HKEY = std::ptr::null_mut();
        // SAFETY: NUL-terminated subkey; opened handle closed by RAII ``RegKey``.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if opened != ERROR_SUCCESS || hkey.is_null() {
            return parse_apps_use_light_theme(None);
        }
        let key = RegKey(hkey);
        let mut kind = 0u32;
        let mut raw = 0u32;
        let mut bytes = std::mem::size_of::<u32>() as u32;
        // SAFETY: ``raw`` holds 4 bytes matching ``bytes`` for a ``REG_DWORD`` read.
        let queried = unsafe {
            RegQueryValueExW(
                key.0,
                value.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                (&raw mut raw).cast(),
                &mut bytes,
            )
        };
        let parsed = (queried == ERROR_SUCCESS && kind == REG_DWORD && bytes == 4).then_some(raw);
        parse_apps_use_light_theme(parsed)
    }

    /// Returns ``true`` when a ``WM_SETTINGCHANGE`` ``lparam`` signals a
    /// Windows colour/theme change (either null for a broad refresh or the
    /// UTF-16 string ``"ImmersiveColorSet"``).
    ///
    /// # Safety
    /// Call only while handling ``WM_SETTINGCHANGE`` with the message's own
    /// ``lparam`` (either ``0`` or a valid NUL-terminated UTF-16 pointer).
    pub unsafe fn setting_change_is_theme(lparam: LPARAM) -> bool {
        if lparam == 0 {
            return true;
        }
        let ptr = lparam as *const u16;
        // Bounded scan: "ImmersiveColorSet" is 17 UTF-16 code units.
        const MAX_UNITS: usize = 64;
        let mut buf = [0u16; MAX_UNITS];
        let mut len = 0usize;
        // SAFETY (caller): ``ptr`` is a NUL-terminated UTF-16 string supplied
        // by Windows for ``WM_SETTINGCHANGE``.
        unsafe {
            while len < MAX_UNITS {
                let unit = *ptr.add(len);
                if unit == 0 {
                    break;
                }
                buf[len] = unit;
                len += 1;
            }
        }
        let area = String::from_utf16_lossy(&buf[..len]);
        is_immersive_color_set(&area)
    }
}

#[cfg(windows)]
pub use startup_windows::{
    is_startup_enabled, set_startup_enabled, setting_change_is_theme, system_prefers_dark,
};

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        DOT_CRIT_RGB, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, TrayMetrics,
        format_run_value, live_tooltip, meter_bucket, meter_icon_pixels, overlay_badge,
        parse_hotkey,
    };
    use crate::alerts::AlertLevel;
    use crate::config::TempUnit;

    #[test]
    fn parses_valid_hotkeys_and_canonicalises_order() {
        assert_eq!(parse_hotkey("").unwrap(), None);
        assert_eq!(parse_hotkey("  off ").unwrap(), None);
        assert_eq!(parse_hotkey("None").unwrap(), None);

        let hk = parse_hotkey("shift + ctrl + v").unwrap().unwrap();
        assert_eq!(hk.mods, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT);
        assert_eq!(hk.vk, u32::from(b'V'));
        assert_eq!(hk.canonical, "Ctrl+Shift+V");

        let hk = parse_hotkey("alt+win+f9").unwrap().unwrap();
        assert_eq!(hk.mods, MOD_ALT | MOD_WIN | MOD_NOREPEAT);
        assert_eq!(hk.vk, 0x78);
        assert_eq!(hk.canonical, "Alt+Win+F9");

        let hk = parse_hotkey("Ctrl+Space").unwrap().unwrap();
        assert_eq!(hk.vk, 0x20);
        assert_eq!(hk.canonical, "Ctrl+Space");
    }

    #[test]
    fn rejects_unsafe_or_malformed_hotkeys() {
        for bad in [
            "V",
            "Shift+V",
            "Ctrl+",
            "Ctrl+Ctrl+V",
            "Ctrl+A+B",
            "Ctrl+F01",
            "Ctrl+F13",
            "Ctrl+Banana",
            "Ctrl",
            "Ctrl+\u{00E9}",
        ] {
            assert!(parse_hotkey(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn formats_startup_run_command_safely() {
        assert_eq!(
            format_run_value(Path::new(r"C:\Program Files\Vigil\vigil.exe")).unwrap(),
            r#""C:\Program Files\Vigil\vigil.exe""#
        );
        assert!(format_run_value(Path::new("")).is_err());
        assert!(format_run_value(Path::new("bad\"path.exe")).is_err());
        assert!(format_run_value(Path::new("bad\0path.exe")).is_err());
        assert!(format_run_value(Path::new("bad\npath.exe")).is_err());
        assert!(format_run_value(Path::new("bad\rpath.exe")).is_err());
    }

    #[test]
    fn tray_metrics_extracts_snapshot_fields_and_quantises_buckets() {
        let mut snap = crate::snapshot::Snapshot::default();
        snap.cpu.usage = 42.0;
        snap.cpu.temp = 55.0;
        snap.mem.percent = 86.0;
        snap.gpu = Some(crate::snapshot::Gpu {
            usage: 18.0,
            temp: 0.0,
            ..Default::default()
        });
        let m = TrayMetrics::from_snapshot(&snap);
        assert_eq!(m.cpu_pct, 42.0);
        assert_eq!(m.mem_pct, 86.0);
        assert_eq!(m.gpu_pct, Some(18.0));
        assert_eq!(m.gpu_temp, None);
        assert_eq!(m.buckets(), (3, 6));

        snap.gpu = Some(crate::snapshot::Gpu {
            usage: 50.0,
            temp: 63.0,
            ..Default::default()
        });
        assert_eq!(TrayMetrics::from_snapshot(&snap).gpu_temp, Some(63.0));
    }

    #[test]
    fn live_tooltip_stays_concise_and_handles_all_states() {
        assert_eq!(
            live_tooltip(Some("http://127.0.0.1:4500"), None, 0, TempUnit::Celsius),
            "Vigil\nhttp://127.0.0.1:4500"
        );
        assert_eq!(
            live_tooltip(None, None, 2, TempUnit::Celsius),
            "Vigil\nStopped\n2 active alerts"
        );

        let metrics = TrayMetrics {
            cpu_pct: 14.4,
            cpu_temp: 47.2,
            mem_pct: 45.1,
            gpu_pct: Some(22.8),
            gpu_temp: Some(54.0),
        };
        let tip = live_tooltip(
            Some("http://127.0.0.1:4500"),
            Some(&metrics),
            1,
            TempUnit::Celsius,
        );
        assert_eq!(
            tip,
            "Vigil \u{b7} CPU 14% 47\u{b0}C \u{b7} RAM 45% \u{b7} GPU 23% 54\u{b0}C\nhttp://127.0.0.1:4500\n1 active alert"
        );
        assert!(tip.encode_utf16().count() < 127);

        let tip_f = live_tooltip(
            Some("http://127.0.0.1:4500"),
            Some(&metrics),
            1,
            TempUnit::Fahrenheit,
        );
        assert_eq!(
            tip_f,
            "Vigil \u{b7} CPU 14% 117\u{b0}F \u{b7} RAM 45% \u{b7} GPU 23% 129\u{b0}F\nhttp://127.0.0.1:4500\n1 active alert"
        );
        assert!(tip_f.encode_utf16().count() < 127);

        let non_finite = TrayMetrics {
            cpu_pct: f64::NAN,
            cpu_temp: f64::INFINITY,
            mem_pct: f64::NEG_INFINITY,
            gpu_pct: Some(f64::NAN),
            gpu_temp: Some(f64::NAN),
        };
        assert_eq!(
            live_tooltip(
                Some("http://localhost:4500"),
                Some(&non_finite),
                0,
                TempUnit::Celsius
            ),
            "Vigil \u{b7} CPU 0% \u{b7} RAM 0% \u{b7} GPU 0%\nhttp://localhost:4500"
        );

        let no_gpu = TrayMetrics {
            cpu_pct: 100.0,
            cpu_temp: 0.0,
            mem_pct: 50.0,
            gpu_pct: None,
            gpu_temp: None,
        };
        assert_eq!(
            live_tooltip(
                Some("http://localhost:4500"),
                Some(&no_gpu),
                0,
                TempUnit::Celsius
            ),
            "Vigil \u{b7} CPU 100% \u{b7} RAM 50%\nhttp://localhost:4500"
        );
    }

    #[test]
    fn quantises_meter_into_eight_buckets_and_renders_bars() {
        assert_eq!(meter_bucket(-5.0), 0);
        assert_eq!(meter_bucket(f64::NAN), 0);
        assert_eq!(meter_bucket(0.0), 0);
        assert_eq!(meter_bucket(50.0), 4);
        assert_eq!(meter_bucket(100.0), 7);
        assert_eq!(meter_bucket(150.0), 7);

        // Degenerate tiny sizes never panic.
        assert!(meter_icon_pixels(0, 3, 3, AlertLevel::Ok).is_empty());
        assert_eq!(meter_icon_pixels(1, 3, 3, AlertLevel::Ok).len(), 1);
        assert_eq!(meter_icon_pixels(2, 3, 3, AlertLevel::Ok).len(), 4);
        assert_eq!(meter_icon_pixels(3, 3, 3, AlertLevel::Ok).len(), 9);
        assert_eq!(
            meter_icon_pixels(24, 6, 4, AlertLevel::Warning).len(),
            24 * 24
        );

        let pixels = meter_icon_pixels(16, 7, 2, AlertLevel::Ok);
        assert_eq!(pixels.len(), 16 * 16);
        // Cut outer corner stays transparent.
        assert_eq!(pixels[0], 0);
        // CPU bar at bucket 7 turns critical red near top of interior.
        let top_cpu = pixels[3 * 16 + 3];
        assert_eq!(top_cpu >> 24, 0xff);
        assert_eq!((top_cpu >> 16) & 0xff, u32::from(DOT_CRIT_RGB[0]));

        let with_alert = meter_icon_pixels(16, 2, 2, AlertLevel::Critical);
        let badge = with_alert[12 * 16 + 12];
        assert_eq!(badge >> 24, 0xff);
        assert_eq!((badge >> 16) & 0xff, u32::from(DOT_CRIT_RGB[0]));
    }

    #[test]
    fn badge_overlay_paints_bottom_right_corner() {
        let size = 16;
        let mut pixels = vec![0u32; size * size];
        overlay_badge(&mut pixels, size, DOT_CRIT_RGB);
        assert_eq!(pixels[0], 0);
        let badge = pixels[12 * size + 12];
        assert_eq!(badge >> 24, 0xff);
        assert_eq!((badge >> 16) & 0xff, u32::from(DOT_CRIT_RGB[0]));
        assert_eq!((badge >> 8) & 0xff, u32::from(DOT_CRIT_RGB[1]));
        assert_eq!(badge & 0xff, u32::from(DOT_CRIT_RGB[2]));
    }

    #[test]
    fn parses_windows_system_theme_and_immersive_color_set_broadcasts() {
        use super::{is_immersive_color_set, parse_apps_use_light_theme};

        assert!(parse_apps_use_light_theme(None));
        assert!(parse_apps_use_light_theme(Some(0)));
        assert!(!parse_apps_use_light_theme(Some(1)));
        assert!(!parse_apps_use_light_theme(Some(2)));

        assert!(is_immersive_color_set("ImmersiveColorSet"));
        assert!(is_immersive_color_set("immersivecolorset"));
        assert!(is_immersive_color_set("  IMMERSIVECOLORSET  "));
        assert!(!is_immersive_color_set("Environment"));
        assert!(!is_immersive_color_set(""));
    }
}
