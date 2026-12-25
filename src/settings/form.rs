//! What Settings makes of what is typed into it: whether a form differs
//! from what is saved, what is wrong with it, and the changes to save.
//!
//! The rules and the wording are those of the Settings page of the web
//! dashboard (``web/src/views/SettingsView.vue``), which sends the same
//! changes to the same place (``server::control::Panel``).

use serde_json::{Map, Value, json};

use crate::config::{
    AlertRules, MAX_ALERT_COOLDOWN_SECS, MAX_ALERT_SUSTAIN_SECS, MAX_API_TOKEN_LEN,
    MAX_WEBHOOK_AUTH_LEN, MIN_ALERT_SUSTAIN_SECS, Probe, Settings, TempThreshold, TempThresholds,
    UsageThreshold, UsageThresholds, WEBHOOK_FORMATS, is_api_token_chars_valid, is_probe_address,
    is_web_address, is_webhook_auth_valid, normalise_expected_status, parse_expected_status,
    parse_tcp_target,
};
use crate::supervisor::Status;

/// The names for "this computer only"; the first is the default.
const LOOPBACK: [&str; 3] = ["localhost", "127.0.0.1", "::1"];
const EVERYWHERE: &str = "0.0.0.0";

/// Who can connect, as the form's three choices number them.
pub const LOCAL: i32 = 0;
pub const NETWORK: i32 = 1;
pub const CUSTOM: i32 = 2;

/// Which of the three choices an address is.
pub fn scope_of(address: &str) -> i32 {
    if LOOPBACK.contains(&address) {
        LOCAL
    } else if address == EVERYWHERE {
        NETWORK
    } else {
        CUSTOM
    }
}

/// The address the form stands for. ``current`` is the one in use:
/// whichever loopback name that is stays as it is.
pub fn address(scope: i32, custom: &str, current: &str) -> String {
    match scope {
        LOCAL if LOOPBACK.contains(&current) => current.into(),
        LOCAL => LOOPBACK[0].into(),
        NETWORK => EVERYWHERE.into(),
        _ => custom.trim().into(),
    }
}

/// A whole number typed into a field, if that is what it is.
fn whole(text: &str) -> Option<u64> {
    let number: f64 = text.trim().parse().ok()?;
    (number >= 0.0 && number.fract() == 0.0 && number <= 1e15).then_some(number as u64)
}

/// A number typed into a field, if that is what it is.
fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse()
        .ok()
        .filter(|number: &f64| number.is_finite())
}

/// A number as a field shows it: ``1`` rather than ``1.0``.
pub fn shown(number: f64) -> String {
    number.to_string()
}

fn port(text: &str) -> Option<u16> {
    whole(text)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port >= 1)
}

/// What the server form comes to.
#[derive(Debug, Default, PartialEq)]
pub struct Server {
    /// The settings to change, by their names in the settings file.
    pub changes: Map<String, Value>,
    /// The form differs from what is in use.
    pub dirty: bool,
    pub port_valid: bool,
    pub savable: bool,
}

pub fn server(scope: i32, custom: &str, port_text: &str, status: &Status) -> Server {
    let address = address(scope, custom, &status.address);
    let port = port(port_text);
    let mut changes = Map::new();
    if address != status.address {
        changes.insert("address".into(), json!(address));
    }
    if let Some(port) = port
        && port != status.port
    {
        changes.insert("port_number".into(), json!(port));
    }
    let dirty = !changes.is_empty() || port.is_none();
    Server {
        changes,
        dirty,
        port_valid: port.is_some(),
        savable: dirty && port.is_some() && !address.is_empty(),
    }
}

/// The flags Vigil was started with that decide the address or the port
/// instead of the settings file, as a sentence names them.
pub fn from_command_line(status: &Status) -> String {
    let mut flags = Vec::new();
    if status.address_from_cli {
        flags.push(format!("--address {}", status.address));
    }
    if status.port_from_cli {
        flags.push(format!("--port {}", status.port));
    }
    flags.join(" and ")
}

/// What one of the other forms comes to.
#[derive(Debug, Default, PartialEq)]
pub struct Form {
    pub changes: Map<String, Value>,
    pub dirty: bool,
    /// What is wrong with it, or nothing.
    pub problem: String,
}

/// Optional public API token validation, matching ``Settings::validate``.
pub fn auth(token_text: &str, saved: &Settings) -> Form {
    let token = token_text.trim();
    let mut changes = Map::new();
    if token != saved.api_token {
        changes.insert("api_token".into(), json!(token));
    }
    let problem = if token.len() > MAX_API_TOKEN_LEN {
        "The API token can't be longer than 256 characters."
    } else if !is_api_token_chars_valid(token) {
        "Use printable ASCII without spaces, quotes, commas, semicolons or backslashes."
    } else {
        ""
    };
    Form {
        dirty: !changes.is_empty(),
        changes,
        problem: problem.into(),
    }
}

pub fn connections(limit_text: &str, interval_text: &str, saved: &Settings) -> Form {
    let limit = whole(limit_text);
    let interval = number(interval_text);
    let mut changes = Map::new();
    if let Some(limit) = limit
        && limit != saved.max_ws_connections as u64
    {
        changes.insert("max_ws_connections".into(), json!(limit));
    }
    if let Some(interval) = interval
        && interval != saved.ws_push_interval
    {
        changes.insert("ws_push_interval".into(), json!(interval));
    }
    let valid = limit.is_some_and(|limit| limit <= 10_000)
        && interval.is_some_and(|interval| (0.1..=3600.0).contains(&interval));
    Form {
        dirty: !changes.is_empty() || limit.is_none() || interval.is_none(),
        changes,
        problem: if valid {
            String::new()
        } else {
            "The limit is 0 to 10000 and the interval 0.1 to 3600 seconds.".into()
        },
    }
}

/// One service check row as currently typed in the Settings form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRow {
    pub name: String,
    pub url: String,
    pub expected_status: String,
}

/// ``rows`` are the checks as typed: a name, an address, and an optional
/// expected HTTP status specification each.
pub fn checks(rows: &[CheckRow], timeout_text: &str, saved: &Settings) -> Form {
    let probes: Vec<Probe> = rows
        .iter()
        .map(|row| Probe {
            name: row.name.trim().into(),
            url: row.url.trim().into(),
            expected_status: normalise_expected_status(Some(&row.expected_status)),
        })
        .collect();
    let timeout = number(timeout_text);
    let mut changes = Map::new();
    if probes != saved.probes {
        changes.insert("probes".into(), json!(probes));
    }
    if let Some(timeout) = timeout
        && timeout != saved.probe_timeout
    {
        changes.insert("probe_timeout".into(), json!(timeout));
    }
    let problem = if probes.iter().any(|probe| probe.name.is_empty()) {
        "Every check needs a name.".into()
    } else if probes.iter().any(|probe| !is_probe_address(&probe.url)) {
        "Every address must start with http://, https:// or tcp://host:port.".into()
    } else if let Some(err) = probes.iter().find_map(|probe| {
        let expected = probe.expected_status.as_deref()?;
        if parse_tcp_target(&probe.url).is_some() {
            Some("Expected status codes only apply to http:// and https:// checks.".into())
        } else {
            parse_expected_status(expected).err()
        }
    }) {
        err
    } else if !timeout.is_some_and(|timeout| (0.1..=120.0).contains(&timeout)) {
        "The timeout must be between 0.1 and 120 seconds.".into()
    } else {
        String::new()
    };
    Form {
        dirty: !changes.is_empty() || timeout.is_none(),
        changes,
        problem,
    }
}

/// Raw text values currently typed into the Thresholds panel.
pub struct ThresholdFields {
    pub u_cpu: (String, String),
    pub u_gpu: (String, String),
    pub u_mem: (String, String),
    pub u_disk: (String, String),
    pub t_cpu: (String, String),
    pub t_gpu: (String, String),
    pub t_disk: (String, String),
}

pub fn thresholds(fields: &ThresholdFields, saved: &Settings) -> Form {
    let parse_usage = |(w, c): &(String, String)| -> Option<UsageThreshold> {
        Some(UsageThreshold {
            warning: number(w)?,
            critical: number(c)?,
        })
    };
    let parse_temp = |(w, c): &(String, String)| -> Option<TempThreshold> {
        Some(TempThreshold {
            warning: number(w)?,
            critical: number(c)?,
        })
    };

    let u_cpu = parse_usage(&fields.u_cpu);
    let u_gpu = parse_usage(&fields.u_gpu);
    let u_mem = parse_usage(&fields.u_mem);
    let u_disk = parse_usage(&fields.u_disk);
    let t_cpu = parse_temp(&fields.t_cpu);
    let t_gpu = parse_temp(&fields.t_gpu);
    let t_disk = parse_temp(&fields.t_disk);

    let all_usage = [u_cpu, u_gpu, u_mem, u_disk];
    let all_temp = [t_cpu, t_gpu, t_disk];
    let usage_ok = all_usage.iter().all(|pair| pair.is_some_and(|p| p.valid()));
    let temp_ok = all_temp.iter().all(|pair| pair.is_some_and(|p| p.valid()));

    let mut changes = Map::new();
    let mut dirty = !usage_ok || !temp_ok;

    if let (Some(cpu), Some(gpu), Some(memory), Some(disk)) = (u_cpu, u_gpu, u_mem, u_disk) {
        let next = UsageThresholds {
            cpu,
            gpu,
            memory,
            disk,
        };
        if next != saved.usage_thresholds {
            changes.insert("usage_thresholds".into(), json!(next));
            dirty = true;
        }
    }
    if let (Some(cpu), Some(gpu), Some(disk)) = (t_cpu, t_gpu, t_disk) {
        let next = TempThresholds { cpu, gpu, disk };
        if next != saved.temp_thresholds {
            changes.insert("temp_thresholds".into(), json!(next));
            dirty = true;
        }
    }

    let problem = if !usage_ok {
        "Utilisation warning must be above 0%, below critical, and at most 100%."
    } else if !temp_ok {
        "Temperature warning must be above 0 °C, below critical, and at most 150 °C."
    } else {
        ""
    };

    Form {
        dirty,
        changes,
        problem: problem.into(),
    }
}

/// Raw values currently typed into the Alerts & Notifications panel.
pub struct AlertFields {
    pub enabled: bool,
    pub desktop_notifications: bool,
    pub sustain: String,
    pub cooldown: String,
    pub webhook_url: String,
    pub webhook_format: String,
    pub webhook_authorization: String,
    pub rules: AlertRules,
}

pub fn alerts(fields: &AlertFields, saved: &Settings) -> Form {
    let sustain = whole(&fields.sustain);
    let cooldown = whole(&fields.cooldown);
    let url = fields.webhook_url.trim().to_string();
    let format = fields.webhook_format.trim().to_ascii_lowercase();
    let auth = fields.webhook_authorization.trim_matches(' ').to_string();

    let sustain_ok =
        sustain.is_some_and(|s| (MIN_ALERT_SUSTAIN_SECS..=MAX_ALERT_SUSTAIN_SECS).contains(&s));
    let cooldown_ok = cooldown.is_some_and(|c| c <= MAX_ALERT_COOLDOWN_SECS);
    let url_ok = url.is_empty() || is_web_address(&url);
    let format_ok = WEBHOOK_FORMATS.contains(&format.as_str());
    let auth_len_ok = auth.len() <= MAX_WEBHOOK_AUTH_LEN;
    let auth_chars_ok = auth.is_empty() || is_webhook_auth_valid(&auth);

    let mut diff = Map::new();
    if fields.enabled != saved.alerts.enabled {
        diff.insert("enabled".into(), json!(fields.enabled));
    }
    if fields.desktop_notifications != saved.alerts.desktop_notifications {
        diff.insert(
            "desktop_notifications".into(),
            json!(fields.desktop_notifications),
        );
    }
    if let Some(s) = sustain
        && s != saved.alerts.sustain_seconds
    {
        diff.insert("sustain_seconds".into(), json!(s));
    }
    if let Some(c) = cooldown
        && c != saved.alerts.cooldown_seconds
    {
        diff.insert("cooldown_seconds".into(), json!(c));
    }
    if url != saved.alerts.webhook_url {
        diff.insert("webhook_url".into(), json!(url));
    }
    if format != saved.alerts.webhook_format {
        diff.insert("webhook_format".into(), json!(format));
    }
    if auth != saved.alerts.webhook_authorization {
        diff.insert("webhook_authorization".into(), json!(auth));
    }

    let mut rules_diff = Map::new();
    let r = fields.rules;
    let sr = saved.alerts.rules;
    for (key, next, prev) in [
        ("cpu", r.cpu, sr.cpu),
        ("cpu_temp", r.cpu_temp, sr.cpu_temp),
        ("gpu", r.gpu, sr.gpu),
        ("gpu_temp", r.gpu_temp, sr.gpu_temp),
        ("memory", r.memory, sr.memory),
        ("swap", r.swap, sr.swap),
        ("disk", r.disk, sr.disk),
        ("disk_temp", r.disk_temp, sr.disk_temp),
        ("disk_growth", r.disk_growth, sr.disk_growth),
        ("battery", r.battery, sr.battery),
        ("pressure", r.pressure, sr.pressure),
        ("net_errors", r.net_errors, sr.net_errors),
        ("probe", r.probe, sr.probe),
        ("probe_slow", r.probe_slow, sr.probe_slow),
        ("probe_tls", r.probe_tls, sr.probe_tls),
    ] {
        if next != prev {
            rules_diff.insert(key.into(), json!(next));
        }
    }
    if !rules_diff.is_empty() {
        diff.insert("rules".into(), Value::Object(rules_diff));
    }

    let mut changes = Map::new();
    let dirty = !diff.is_empty() || sustain.is_none() || cooldown.is_none();
    if !diff.is_empty() {
        changes.insert("alerts".into(), Value::Object(diff));
    }

    let problem = if !sustain_ok {
        "The sustain window must be between 1 and 3600 seconds."
    } else if !cooldown_ok {
        "The cooldown must be between 0 and 86400 seconds."
    } else if !url_ok {
        "The webhook address must start with http:// or https://."
    } else if !format_ok {
        "The webhook format must be auto, generic, ntfy, discord or slack."
    } else if !auth_len_ok {
        "The webhook authorisation header can't be longer than 1024 characters."
    } else if !auth_chars_ok {
        "The webhook authorisation header must use printable ASCII characters without line breaks."
    } else {
        ""
    };

    Form {
        dirty,
        changes,
        problem: problem.into(),
    }
}

/// The log level as the choice of four shows it: the settings file may
/// say ``WARN`` or use small letters.
pub fn level_shown(level: &str) -> String {
    match level.to_uppercase().as_str() {
        "WARN" => "WARNING".into(),
        other => other.into(),
    }
}

/// How long Vigil has been running, to the minute.
pub fn uptime(seconds: u64) -> String {
    let (days, hours, minutes) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
    );
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        "Less than a minute".into()
    }
}

/// Formats Vigil's own sampler tick duration, memory and CPU share for
/// the About tab, matching the web Settings page.
pub fn footprint(fp: &crate::sampler::Footprint) -> String {
    let avg = if fp.avg_tick_ms.is_finite() && fp.avg_tick_ms > 0.0 {
        fp.avg_tick_ms
    } else if fp.last_tick_ms.is_finite() && fp.last_tick_ms > 0.0 {
        fp.last_tick_ms
    } else {
        0.0
    };
    let rss = if fp.rss_mib.is_finite() && fp.rss_mib > 0.0 {
        fp.rss_mib
    } else {
        0.0
    };
    let cpu = if fp.cpu_percent.is_finite() && fp.cpu_percent >= 0.0 {
        fp.cpu_percent
    } else {
        0.0
    };
    if avg == 0.0 && rss == 0.0 {
        return "—".into();
    }
    if rss > 0.0 {
        format!("{avg:.1} ms tick · {rss:.1} MiB RAM · {cpu:.2}% CPU")
    } else {
        format!("{avg:.1} ms tick")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        CUSTOM, CheckRow, LOCAL, NETWORK, address, checks, connections, from_command_line,
        level_shown, scope_of, server, shown, uptime,
    };
    use crate::config::Settings;
    use crate::supervisor::Status;

    fn status(address: &str, port: u16) -> Status {
        Status {
            serving: true,
            listen: Some(format!("{address}:{port}")),
            url: Some(format!("http://{address}:{port}")),
            address: address.into(),
            port,
            address_from_cli: false,
            port_from_cli: false,
            error: None,
        }
    }

    #[test]
    fn an_address_is_one_of_three_choices() {
        assert_eq!(scope_of("localhost"), LOCAL);
        assert_eq!(scope_of("127.0.0.1"), LOCAL);
        assert_eq!(scope_of("::1"), LOCAL);
        assert_eq!(scope_of("0.0.0.0"), NETWORK);
        assert_eq!(scope_of("192.168.1.20"), CUSTOM);
    }

    #[test]
    fn this_computer_only_keeps_the_loopback_name_in_use() {
        assert_eq!(address(LOCAL, "", "127.0.0.1"), "127.0.0.1");
        assert_eq!(address(LOCAL, "", "0.0.0.0"), "localhost");
        assert_eq!(address(NETWORK, "", "localhost"), "0.0.0.0");
        assert_eq!(address(CUSTOM, " 10.0.0.4 ", "localhost"), "10.0.0.4");
    }

    #[test]
    fn an_untouched_server_form_has_nothing_to_save() {
        let form = server(LOCAL, "", "4500", &status("localhost", 4500));
        assert!(!form.dirty && !form.savable && form.port_valid);
        assert!(form.changes.is_empty());
    }

    #[test]
    fn only_what_differs_is_sent() {
        let now = status("localhost", 4500);
        let form = server(NETWORK, "", "4500", &now);
        assert_eq!(
            serde_json::Value::Object(form.changes),
            json!({"address": "0.0.0.0"})
        );
        let form = server(LOCAL, "", " 8080 ", &now);
        assert!(form.savable);
        assert_eq!(
            serde_json::Value::Object(form.changes),
            json!({"port_number": 8080})
        );
    }

    #[test]
    fn a_bad_port_or_no_address_can_not_be_saved() {
        let now = status("localhost", 4500);
        for port in ["", "0", "65536", "45.5", "port", "-1"] {
            let form = server(LOCAL, "", port, &now);
            assert!(form.dirty && !form.port_valid && !form.savable, "{port:?}");
        }
        assert!(server(LOCAL, "", "65535", &now).port_valid);
        let form = server(CUSTOM, "  ", "4500", &now);
        assert!(form.dirty && form.port_valid && !form.savable);
    }

    #[test]
    fn start_up_flags_are_named() {
        let mut now = status("0.0.0.0", 9000);
        assert_eq!(from_command_line(&now), "");
        now.port_from_cli = true;
        assert_eq!(from_command_line(&now), "--port 9000");
        now.address_from_cli = true;
        assert_eq!(from_command_line(&now), "--address 0.0.0.0 and --port 9000");
    }

    #[test]
    fn the_connections_form_is_checked_as_the_page_checks_it() {
        let saved = Settings::default();
        let untouched = connections("20", "1", &saved);
        assert!(!untouched.dirty && untouched.problem.is_empty());

        let changed = connections("50", "0.5", &saved);
        assert!(changed.dirty && changed.problem.is_empty());
        assert_eq!(
            serde_json::Value::Object(changed.changes),
            json!({"max_ws_connections": 50, "ws_push_interval": 0.5})
        );

        for (limit, interval) in [("10001", "1"), ("20", "0.05"), ("20", "3601"), ("", "1")] {
            let form = connections(limit, interval, &saved);
            assert!(form.dirty, "{limit:?} {interval:?}");
            assert_eq!(
                form.problem,
                "The limit is 0 to 10000 and the interval 0.1 to 3600 seconds."
            );
        }
        assert!(connections("0", "3600", &saved).problem.is_empty());
    }

    fn saved_with_probes() -> Settings {
        Settings {
            probes: vec![
                crate::config::Probe {
                    name: "Example".into(),
                    url: "https://example.com".into(),
                    expected_status: None,
                },
                crate::config::Probe {
                    name: "API".into(),
                    url: "https://api.example.com".into(),
                    expected_status: Some("200, 204".into()),
                },
            ],
            ..Settings::default()
        }
    }

    fn rows(saved: &Settings) -> Vec<CheckRow> {
        saved
            .probes
            .iter()
            .map(|probe| CheckRow {
                name: probe.name.clone(),
                url: probe.url.clone(),
                expected_status: probe.expected_status.clone().unwrap_or_default(),
            })
            .collect()
    }

    #[test]
    fn the_checks_are_trimmed_and_compared_with_what_is_saved() {
        let saved = saved_with_probes();
        let mut typed = rows(&saved);
        assert!(!checks(&typed, "5", &saved).dirty);
        // Spaces around a name or expected status are not a change.
        typed[0].name = format!("  {} ", typed[0].name);
        typed[0].expected_status = "   ".into();
        typed[1].expected_status = "  200, 204  ".into();
        assert!(!checks(&typed, "5", &saved).dirty);

        typed.push(CheckRow {
            name: " Router ".into(),
            url: " http://192.168.1.1/ ".into(),
            expected_status: " 200-299, 401 ".into(),
        });
        let form = checks(&typed, "2.5", &saved);
        assert!(form.dirty && form.problem.is_empty());
        let probes = form.changes["probes"].as_array().expect("a list");
        assert_eq!(
            probes.last(),
            Some(&json!({
                "name": "Router",
                "url": "http://192.168.1.1/",
                "expected_status": "200-299, 401"
            }))
        );
        assert_eq!(form.changes["probe_timeout"], json!(2.5));

        // Clearing an existing expected_status marks the form dirty and omits the key.
        let mut cleared = rows(&saved);
        cleared[1].expected_status.clear();
        let form = checks(&cleared, "5", &saved);
        assert!(form.dirty && form.problem.is_empty());
        let probes = form.changes["probes"].as_array().expect("a list");
        assert!(probes[1].get("expected_status").is_none());
    }

    #[test]
    fn what_is_wrong_with_the_checks_is_said_in_the_pages_words() {
        let saved = saved_with_probes();
        let mut typed = rows(&saved);
        typed.push(CheckRow {
            name: String::new(),
            url: "https://".into(),
            expected_status: String::new(),
        });
        assert_eq!(
            checks(&typed, "5", &saved).problem,
            "Every check needs a name."
        );
        typed.last_mut().expect("a row").name = "Router".into();
        typed.last_mut().expect("a row").url = "192.168.1.1".into();
        assert_eq!(
            checks(&typed, "5", &saved).problem,
            "Every address must start with http://, https:// or tcp://host:port."
        );
        typed.last_mut().expect("a row").url = "tcp://192.168.1.1:445".into();
        assert_eq!(checks(&typed, "5", &saved).problem, "");
        typed.last_mut().expect("a row").expected_status = "200".into();
        assert_eq!(
            checks(&typed, "5", &saved).problem,
            "Expected status codes only apply to http:// and https:// checks."
        );
        typed.last_mut().expect("a row").url = "HTTP://192.168.1.1".into();
        assert_eq!(checks(&typed, "5", &saved).problem, "");
        typed.last_mut().expect("a row").expected_status = "300-200".into();
        assert_eq!(
            checks(&typed, "5", &saved).problem,
            "Expected status range start must not exceed its end (e.g. 200-299)."
        );
        typed.last_mut().expect("a row").expected_status = "200, 204, 2xx".into();
        assert_eq!(checks(&typed, "5", &saved).problem, "");
        for timeout in ["0", "121", "", "soon"] {
            assert_eq!(
                checks(&typed, timeout, &saved).problem,
                "The timeout must be between 0.1 and 120 seconds.",
                "{timeout:?}"
            );
        }
    }

    #[test]
    fn numbers_and_levels_are_shown_plainly() {
        assert_eq!(shown(1.0), "1");
        assert_eq!(shown(0.5), "0.5");
        assert_eq!(shown(3600.0), "3600");
        assert_eq!(level_shown("warn"), "WARNING");
        assert_eq!(level_shown("info"), "INFO");
    }

    #[test]
    fn uptime_is_said_to_the_minute() {
        assert_eq!(uptime(12), "Less than a minute");
        assert_eq!(uptime(60 * 7 + 3), "7m");
        assert_eq!(uptime(3600 * 2 + 60 * 5), "2h 5m");
        assert_eq!(uptime(86_400 * 3 + 3600 * 4 + 60), "3d 4h 1m");
    }

    #[test]
    fn footprint_formats_tick_memory_and_cpu() {
        use super::footprint;
        use crate::sampler::Footprint;

        assert_eq!(footprint(&Footprint::default()), "—");
        assert_eq!(
            footprint(&Footprint {
                last_tick_ms: 2.4,
                avg_tick_ms: 0.0,
                rss_mib: 0.0,
                cpu_percent: 0.0,
            }),
            "2.4 ms tick"
        );
        assert_eq!(
            footprint(&Footprint {
                last_tick_ms: 2.1,
                avg_tick_ms: 1.8,
                rss_mib: 18.4,
                cpu_percent: 0.23,
            }),
            "1.8 ms tick · 18.4 MiB RAM · 0.23% CPU"
        );
    }

    #[test]
    fn thresholds_and_alerts_forms_check_ranges_and_diff_changes() {
        use super::{AlertFields, ThresholdFields, alerts, thresholds};
        let saved = Settings::default();
        let default_t = ThresholdFields {
            u_cpu: ("80".into(), "95".into()),
            u_gpu: ("85".into(), "95".into()),
            u_mem: ("80".into(), "95".into()),
            u_disk: ("80".into(), "95".into()),
            t_cpu: ("75".into(), "90".into()),
            t_gpu: ("80".into(), "92".into()),
            t_disk: ("55".into(), "65".into()),
        };
        assert!(!thresholds(&default_t, &saved).dirty);

        let mut edited_t = default_t;
        edited_t.u_cpu = ("70".into(), "90".into());
        let verdict = thresholds(&edited_t, &saved);
        assert!(verdict.dirty && verdict.problem.is_empty());
        assert!(verdict.changes.contains_key("usage_thresholds"));
        assert!(!verdict.changes.contains_key("temp_thresholds"));

        edited_t.t_cpu = ("95".into(), "90".into());
        assert!(thresholds(&edited_t, &saved).problem.contains("150 °C"));

        let default_a = AlertFields {
            enabled: true,
            desktop_notifications: true,
            sustain: "10".into(),
            cooldown: "300".into(),
            webhook_url: String::new(),
            webhook_format: "auto".into(),
            webhook_authorization: String::new(),
            rules: crate::config::AlertRules::default(),
        };
        assert!(!alerts(&default_a, &saved).dirty);

        let mut edited_a = default_a;
        edited_a.sustain = "15".into();
        edited_a.webhook_url = " https://ntfy.sh/vigil ".into();
        edited_a.webhook_authorization = "  Bearer tk_123  ".into();
        edited_a.rules.swap = false;
        edited_a.rules.probe_tls = false;
        let verdict = alerts(&edited_a, &saved);
        assert!(verdict.dirty && verdict.problem.is_empty());
        assert_eq!(verdict.changes["alerts"]["sustain_seconds"], json!(15));
        assert_eq!(
            verdict.changes["alerts"]["webhook_url"],
            json!("https://ntfy.sh/vigil")
        );
        assert_eq!(
            verdict.changes["alerts"]["webhook_authorization"],
            json!("Bearer tk_123")
        );
        assert_eq!(
            verdict.changes["alerts"]["rules"],
            json!({ "swap": false, "probe_tls": false })
        );

        edited_a.webhook_authorization = "Bearer bad\r\nheader".into();
        let bad_chars_problem = alerts(&edited_a, &saved).problem;
        let mut bad_chars_settings = saved.clone();
        bad_chars_settings.alerts.webhook_authorization = edited_a.webhook_authorization.clone();
        assert_eq!(
            bad_chars_problem,
            bad_chars_settings.validate().unwrap_err()
        );

        edited_a.webhook_authorization = "x".repeat(1025);
        let overlong_problem = alerts(&edited_a, &saved).problem;
        let mut overlong_settings = saved.clone();
        overlong_settings.alerts.webhook_authorization = edited_a.webhook_authorization.clone();
        assert_eq!(overlong_problem, overlong_settings.validate().unwrap_err());
        edited_a.webhook_authorization = String::new();

        edited_a.webhook_url = "ftp://bad".into();
        assert!(alerts(&edited_a, &saved).problem.contains("http://"));
    }

    #[test]
    fn auth_form_validates_and_diffs_api_token() {
        use super::auth;
        let saved = Settings::default();
        assert!(!auth("", &saved).dirty);
        assert!(!auth("   ", &saved).dirty);

        let set = auth("  my-secret_token!  ", &saved);
        assert!(set.dirty && set.problem.is_empty());
        assert_eq!(set.changes["api_token"], json!("my-secret_token!"));

        assert!(!auth("has space", &saved).problem.is_empty());
        assert!(!auth("semi;colon", &saved).problem.is_empty());
        assert!(!auth("with\"quote", &saved).problem.is_empty());
        assert!(!auth("with,comma", &saved).problem.is_empty());
        assert!(!auth("with\\slash", &saved).problem.is_empty());
        assert!(!auth(&"x".repeat(257), &saved).problem.is_empty());
    }
}
