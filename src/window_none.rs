//! Stands in for ``window.rs`` in Windows builds without the full
//! dashboard's window (MinGW, unless the ``window-on-mingw`` feature is
//! on). ``show`` always fails, so the full dashboard opens in the browser,
//! as it does where WebView2 is missing. The compact window and Settings
//! are in these builds like any other.

pub fn show(_origin: &str, _token: &str) -> Result<(), String> {
    Err("this build doesn't include it".into())
}

pub fn close() {}

pub fn set_theme(_mode: crate::config::ThemeMode, _resolved_dark: bool) {}

pub fn system_theme_changed(_system_dark: bool) {}

pub fn set_temp_unit(_unit: crate::config::TempUnit) {}
