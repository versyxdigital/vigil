//! Battery and AC power status on portable and UPS-backed hosts.
//!
//! - Windows uses ``GetSystemPowerStatus`` (no admin rights).
//! - Linux reads ``/sys/class/power_supply`` (plain sysfs files, skipping
//!   peripheral device batteries such as wireless mice).
//! - macOS reads IOKit's ``IOPSCopyPowerSourcesInfo`` directly without
//!   spawning external tools.
//!
//! Desktops without a battery return ``None``, so ``battery`` is omitted
//! from the wire payloads and UI. Called on the slow cadence (every 15 ticks).

use crate::snapshot::Battery;

#[cfg(windows)]
pub fn collect() -> Option<Battery> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS {
        ACLineStatus: 0,
        BatteryFlag: 0,
        BatteryLifePercent: 0,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    // SAFETY: ``status`` is a valid, properly aligned ``SYSTEM_POWER_STATUS``.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return None;
    }
    from_windows_status(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
        status.BatteryLifeTime,
    )
}

#[cfg(any(windows, test))]
fn from_windows_status(
    ac_line: u8,
    flag: u8,
    life_percent: u8,
    life_time_secs: u32,
) -> Option<Battery> {
    // 128 = No system battery; 255 = Unknown status.
    if flag == 255 || (flag & 128) != 0 || life_percent == 255 {
        return None;
    }
    let percent = f64::from(life_percent.min(100));
    let ac_plugged = ac_line == 1;
    let ac_unknown = ac_line == 255;
    let charging = (flag & 8) != 0;
    let state = if charging {
        "charging"
    } else if ac_unknown {
        "unknown"
    } else if !ac_plugged {
        "discharging"
    } else if life_percent >= 99 {
        "full"
    } else {
        "plugged"
    };
    let time_remaining_mins =
        if !ac_plugged && !ac_unknown && life_time_secs != u32::MAX && life_time_secs > 0 {
            Some((life_time_secs / 60).max(1))
        } else {
            None
        };
    Some(Battery {
        percent,
        state: state.to_string(),
        ac_plugged,
        time_remaining_mins,
    })
}

#[cfg(target_os = "linux")]
pub fn collect() -> Option<Battery> {
    read_linux_dir(std::path::Path::new("/sys/class/power_supply"))
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnergyUnit {
    Energy,
    Charge,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug)]
struct LinuxBattery {
    capacity: f64,
    status: String,
    unit: Option<EnergyUnit>,
    energy_now: Option<u64>,
    energy_full: Option<u64>,
    power_now: Option<u64>,
}

#[cfg(any(target_os = "linux", test))]
fn read_linux_dir(root: &std::path::Path) -> Option<Battery> {
    let entries = std::fs::read_dir(root).ok()?;
    let mut batteries = Vec::new();
    let mut mains_online: Option<bool> = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(kind) = std::fs::read_to_string(dir.join("type")) else {
            continue;
        };
        match kind.trim() {
            "Mains" => {
                if let Ok(raw) = std::fs::read_to_string(dir.join("online")) {
                    let online = raw.trim() == "1";
                    mains_online = Some(mains_online.unwrap_or(false) || online);
                }
            }
            "Battery" | "UPS" => {
                // Skip peripheral device batteries (wireless mice, keyboards, headsets).
                if let Ok(scope) = std::fs::read_to_string(dir.join("scope"))
                    && scope.trim().eq_ignore_ascii_case("Device")
                {
                    continue;
                }
                if let Ok(present) = std::fs::read_to_string(dir.join("present"))
                    && present.trim() == "0"
                {
                    continue;
                }
                let read_u64 = |file: &str| {
                    std::fs::read_to_string(dir.join(file))
                        .ok()
                        .and_then(|s| s.trim().parse::<u64>().ok())
                };
                // Linux power_supply permits negative signed current/power during discharge.
                let read_abs_u64 = |file: &str| {
                    std::fs::read_to_string(dir.join(file))
                        .ok()
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .map(i64::unsigned_abs)
                };
                let (unit, energy_now, energy_full, power_now) =
                    match (read_u64("energy_now"), read_u64("energy_full")) {
                        (Some(now), Some(full)) => (
                            Some(EnergyUnit::Energy),
                            Some(now),
                            Some(full),
                            read_abs_u64("power_now"),
                        ),
                        _ => match (read_u64("charge_now"), read_u64("charge_full")) {
                            (Some(now), Some(full)) => (
                                Some(EnergyUnit::Charge),
                                Some(now),
                                Some(full),
                                read_abs_u64("current_now"),
                            ),
                            _ => (None, None, None, None),
                        },
                    };
                let capacity = match read_u64("capacity") {
                    Some(c) => c.min(100) as f64,
                    None => match (energy_now, energy_full) {
                        (Some(now), Some(full)) if full > 0 => {
                            super::round1((now as f64 / full as f64 * 100.0).clamp(0.0, 100.0))
                        }
                        _ => continue,
                    },
                };
                let status = std::fs::read_to_string(dir.join("status"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                batteries.push(LinuxBattery {
                    capacity,
                    status,
                    unit,
                    energy_now,
                    energy_full,
                    power_now,
                });
            }
            _ => {}
        }
    }

    combine_linux_batteries(&batteries, mains_online)
}

#[cfg(any(target_os = "linux", test))]
fn combine_linux_batteries(
    batteries: &[LinuxBattery],
    mains_online: Option<bool>,
) -> Option<Battery> {
    if batteries.is_empty() {
        return None;
    }

    // Weight multi-battery capacity and compute ETA only when every cell
    // reports the same physical unit (µWh or µAh) to avoid mixing units.
    let shared_unit = batteries[0].unit;
    let total_full: u64 = batteries
        .iter()
        .filter_map(|b| b.energy_full)
        .fold(0u64, u64::saturating_add);
    let all_same_energy = shared_unit.is_some()
        && total_full > 0
        && batteries
            .iter()
            .all(|b| b.unit == shared_unit && b.energy_now.is_some() && b.energy_full.is_some());

    let percent = if all_same_energy {
        let total_now: u64 = batteries
            .iter()
            .filter_map(|b| b.energy_now)
            .fold(0u64, u64::saturating_add);
        super::round1((total_now as f64 / total_full as f64 * 100.0).clamp(0.0, 100.0))
    } else {
        let sum: f64 = batteries.iter().map(|b| b.capacity).sum();
        super::round1((sum / batteries.len() as f64).clamp(0.0, 100.0))
    };

    let any_charging = batteries
        .iter()
        .any(|b| b.status.eq_ignore_ascii_case("Charging"));
    let any_discharging = batteries
        .iter()
        .any(|b| b.status.eq_ignore_ascii_case("Discharging"));
    let all_full = batteries
        .iter()
        .all(|b| b.status.eq_ignore_ascii_case("Full"));

    let ac_plugged = mains_online.unwrap_or(!any_discharging);
    let state = if any_charging {
        "charging"
    } else if any_discharging {
        "discharging"
    } else if all_full || (ac_plugged && percent >= 99.0) {
        "full"
    } else if ac_plugged {
        "plugged"
    } else {
        "unknown"
    };

    let time_remaining_mins = {
        let total_power: u64 = batteries
            .iter()
            .filter_map(|b| b.power_now)
            .fold(0u64, u64::saturating_add);
        if total_power > 0 && all_same_energy {
            let total_now: u64 = batteries
                .iter()
                .filter_map(|b| b.energy_now)
                .fold(0u64, u64::saturating_add);
            if any_discharging {
                let mins = (total_now as f64 / total_power as f64 * 60.0).round();
                (mins.is_finite() && mins >= 1.0 && mins <= f64::from(u32::MAX))
                    .then_some(mins as u32)
            } else if any_charging && total_full > total_now {
                let mins = ((total_full - total_now) as f64 / total_power as f64 * 60.0).round();
                (mins.is_finite() && mins >= 1.0 && mins <= f64::from(u32::MAX))
                    .then_some(mins as u32)
            } else {
                None
            }
        } else {
            None
        }
    };

    Some(Battery {
        percent,
        state: state.to_string(),
        ac_plugged,
        time_remaining_mins,
    })
}

#[cfg(target_os = "macos")]
pub fn collect() -> Option<Battery> {
    macos::collect()
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, CString, c_char, c_void};

    use crate::snapshot::Battery;

    type CFTypeRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type CFIndex = isize;
    type CFTypeID = usize;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    // ``CFNumberType`` is ``CF_ENUM(CFIndex, CFNumberType)`` in CoreFoundation.
    const K_CF_NUMBER_SINT64_TYPE: CFIndex = 4;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
        fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFArrayRef;
        fn IOPSGetPowerSourceDescription(blob: CFTypeRef, ps: CFTypeRef) -> CFDictionaryRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFNumberGetTypeID() -> CFTypeID;
        fn CFBooleanGetTypeID() -> CFTypeID;
        fn CFStringGetTypeID() -> CFTypeID;
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
        fn CFStringCreateWithCString(
            alloc: CFTypeRef,
            c_str: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFNumberGetValue(number: CFNumberRef, the_type: CFIndex, value_ptr: *mut c_void) -> u8;
        fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;
    }

    struct CfGuard(CFTypeRef);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: ``self.0`` is a CoreFoundation object we own.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn cf_key(key: &str) -> Option<CfGuard> {
        let cstr = CString::new(key).ok()?;
        // SAFETY: ``cstr`` is a valid NUL-terminated UTF-8 string.
        let s = unsafe {
            CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        };
        (!s.is_null()).then_some(CfGuard(s))
    }

    fn dict_i64(dict: CFDictionaryRef, key: &str) -> Option<i64> {
        let k = cf_key(key)?;
        // SAFETY: ``dict`` is a valid CFDictionaryRef and ``k.0`` is a CFStringRef.
        let val = unsafe { CFDictionaryGetValue(dict, k.0) };
        if val.is_null() || unsafe { CFGetTypeID(val) != CFNumberGetTypeID() } {
            return None;
        }
        let mut out: i64 = 0;
        // SAFETY: ``val`` was verified to be a CFNumberRef and ``out`` is a
        // valid i64 slot matching ``K_CF_NUMBER_SINT64_TYPE``.
        let ok = unsafe {
            CFNumberGetValue(
                val,
                K_CF_NUMBER_SINT64_TYPE,
                (&mut out as *mut i64).cast::<c_void>(),
            )
        };
        (ok != 0).then_some(out)
    }

    fn dict_bool(dict: CFDictionaryRef, key: &str) -> Option<bool> {
        let k = cf_key(key)?;
        // SAFETY: ``dict`` is a valid CFDictionaryRef and ``k.0`` is a CFStringRef.
        let val = unsafe { CFDictionaryGetValue(dict, k.0) };
        if val.is_null() || unsafe { CFGetTypeID(val) != CFBooleanGetTypeID() } {
            return None;
        }
        // SAFETY: ``val`` was verified to be a CFBooleanRef.
        Some(unsafe { CFBooleanGetValue(val) } != 0)
    }

    fn dict_str(dict: CFDictionaryRef, key: &str) -> Option<String> {
        let k = cf_key(key)?;
        // SAFETY: ``dict`` is a valid CFDictionaryRef and ``k.0`` is a CFStringRef.
        let val = unsafe { CFDictionaryGetValue(dict, k.0) };
        if val.is_null() || unsafe { CFGetTypeID(val) != CFStringGetTypeID() } {
            return None;
        }
        let mut buf = [0u8; 128];
        // SAFETY: ``val`` was verified to be a CFStringRef and ``buf`` has
        // length 128 for the NUL-terminated UTF-8 output.
        let ok = unsafe {
            CFStringGetCString(
                val,
                buf.as_mut_ptr().cast::<c_char>(),
                buf.len() as CFIndex,
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        if ok == 0 {
            return None;
        }
        // SAFETY: CFStringGetCString NUL-terminates ``buf`` when returning non-zero.
        let cstr = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) };
        Some(cstr.to_string_lossy().into_owned())
    }

    pub fn collect() -> Option<Battery> {
        // SAFETY: standard IOKit power-source snapshot; released via ``CfGuard``.
        let info = unsafe { IOPSCopyPowerSourcesInfo() };
        if info.is_null() {
            return None;
        }
        let _info_guard = CfGuard(info);

        // SAFETY: ``info`` is non-null; returned array is released via ``CfGuard``.
        let list = unsafe { IOPSCopyPowerSourcesList(info) };
        if list.is_null() {
            return None;
        }
        let _list_guard = CfGuard(list);

        // SAFETY: ``list`` is a valid CFArrayRef.
        let count = unsafe { CFArrayGetCount(list) };
        for i in 0..count {
            // SAFETY: ``i`` is in ``0..count``.
            let ps = unsafe { CFArrayGetValueAtIndex(list, i) };
            if ps.is_null() {
                continue;
            }
            // SAFETY: borrowed dictionary valid for the lifetime of ``_info_guard``.
            let desc = unsafe { IOPSGetPowerSourceDescription(info, ps) };
            if desc.is_null() {
                continue;
            }
            let kind = dict_str(desc, "Type").unwrap_or_default();
            if kind != "InternalBattery" && kind != "UPS" {
                continue;
            }
            let Some(current) = dict_i64(desc, "Current Capacity") else {
                continue;
            };
            let Some(max) = dict_i64(desc, "Max Capacity").filter(|&m| m > 0) else {
                continue;
            };
            let percent =
                super::super::round1((current as f64 / max as f64 * 100.0).clamp(0.0, 100.0));
            let ac_plugged = dict_str(desc, "Power Source State").is_some_and(|s| s == "AC Power");
            let charging = dict_bool(desc, "Is Charging").unwrap_or(false);
            let charged = dict_bool(desc, "Is Charged").unwrap_or(false);
            let state = if charging {
                "charging"
            } else if !ac_plugged {
                "discharging"
            } else if charged || percent >= 99.0 {
                "full"
            } else {
                "plugged"
            };
            let mins_key = if charging {
                Some("Time to Full Charge")
            } else if !ac_plugged {
                Some("Time to Empty")
            } else {
                None
            };
            let time_remaining_mins = mins_key
                .and_then(|key| dict_i64(desc, key))
                .filter(|&m| m > 0 && m <= i64::from(u32::MAX))
                .map(|m| m as u32);
            return Some(Battery {
                percent,
                state: state.to_string(),
                ac_plugged,
                time_remaining_mins,
            });
        }
        None
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn collect() -> Option<Battery> {
    None
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{from_windows_status, read_linux_dir};

    #[test]
    fn windows_status_omits_desktops_and_maps_laptop_states() {
        // Desktop with no battery (flag 128).
        assert_eq!(from_windows_status(1, 128, 255, u32::MAX), None);
        // Unknown status.
        assert_eq!(from_windows_status(255, 255, 255, u32::MAX), None);
        // Unknown AC line status while battery is present and not charging.
        let unknown = from_windows_status(255, 1, 50, 3600).unwrap();
        assert_eq!(unknown.state, "unknown");
        assert_eq!(unknown.time_remaining_mins, None);

        // Discharging laptop with 2h 30m remaining.
        let discharging = from_windows_status(0, 1, 64, 9000).unwrap();
        assert_eq!(discharging.percent, 64.0);
        assert_eq!(discharging.state, "discharging");
        assert!(!discharging.ac_plugged);
        assert_eq!(discharging.time_remaining_mins, Some(150));

        // Charging laptop on AC.
        let charging = from_windows_status(1, 9, 80, u32::MAX).unwrap();
        assert_eq!(charging.state, "charging");
        assert!(charging.ac_plugged);
        assert_eq!(charging.time_remaining_mins, None);

        // Charge-limited laptop sitting at 80% on AC without charging.
        let plugged = from_windows_status(1, 1, 80, u32::MAX).unwrap();
        assert_eq!(plugged.state, "plugged");
        assert!(plugged.ac_plugged);

        // Full battery on AC.
        let full = from_windows_status(1, 1, 100, u32::MAX).unwrap();
        assert_eq!(full.state, "full");
    }

    #[test]
    fn linux_sysfs_reads_system_batteries_signed_currents_ups_and_skips_peripherals() {
        let root = std::env::temp_dir().join(format!("vigil-battery-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let write = |rel: &str, body: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        };

        // Wireless mouse battery must be ignored.
        write("hidpp_battery_0/type", "Battery\n");
        write("hidpp_battery_0/scope", "Device\n");
        write("hidpp_battery_0/capacity", "15\n");
        write("hidpp_battery_0/status", "Discharging\n");

        assert_eq!(read_linux_dir(&root), None);

        // Charge-based battery without a capacity file and with negative current_now.
        write("AC/type", "Mains\n");
        write("AC/online", "0\n");
        write("BAT0/type", "Battery\n");
        write("BAT0/present", "1\n");
        write("BAT0/status", "Discharging\n");
        write("BAT0/charge_now", "2000000\n");
        write("BAT0/charge_full", "4000000\n");
        write("BAT0/current_now", "-1000000\n");

        let bat = read_linux_dir(&root).unwrap();
        assert_eq!(bat.percent, 50.0);
        assert_eq!(bat.state, "discharging");
        assert!(!bat.ac_plugged);
        assert_eq!(bat.time_remaining_mins, Some(120));

        // Adding a UPS with energy_* (different unit from BAT0's charge_*)
        // falls back to averaging capacity rather than mixing µWh with µAh.
        write("UPS0/type", "UPS\n");
        write("UPS0/capacity", "100\n");
        write("UPS0/status", "Full\n");
        write("UPS0/energy_now", "50000000\n");
        write("UPS0/energy_full", "50000000\n");

        let combined = read_linux_dir(&root).unwrap();
        assert_eq!(combined.percent, 75.0);
        assert_eq!(combined.time_remaining_mins, None);

        let _ = fs::remove_dir_all(&root);
    }
}
