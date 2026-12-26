//! Fills in the Settings layout and turns what is pressed on it into
//! requests.
//!
//! This is everything about the window that needs no Windows: what it
//! shows of the collector's state, the forms and their verdicts
//! (``form.rs``), the log (``log.rs``), and what each button asks for.
//! The asking itself is left to whoever holds the view (``host.rs``, or a
//! test): a ``Request`` goes out through the function given to ``new``,
//! and how a ``Job`` went comes back through ``finished``.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::form::{self, AlertFields, CheckRow, ThresholdFields};
use super::log::Log;
use crate::alerts::TestAlertRequest;
use crate::config::{
    self, AlertRules, CompactCardPrefs, FlyoutPrefs, HudPrefs, MAX_PROBES, Settings,
    TempThresholds, TempUnit as ConfigTempUnit, ThemeMode as ConfigThemeMode, UsageThresholds,
};
use crate::log::Line;
use crate::native::ui::{
    Check, Form, LogRow, Note, ServerVerdict, SettingsWindow, TempUnit as UiTempUnit,
    ThemeMode as UiThemeMode, Verdict,
};
use crate::server::control::{Changed, OpenTarget, ServerAction, StatusBody};
use crate::updater::{
    DownloadStage, EligibilityKind, SemVer, UpdatePhase, UpdateSnapshot, format_bytes,
    format_release_date, short_sha256,
};

/// How long "Saved." and the like stay beside a button.
const NOTE_FOR: Duration = Duration::from_secs(4);

const NOTE_OK: i32 = 1;
const NOTE_ERROR: i32 = 2;

/// The parts of Settings that each do one thing at a time and say how it
/// went: the page's sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Server = 0,
    Auth,
    Connections,
    Desktop,
    Logs,
    Checks,
    Thresholds,
    Alerts,
    About,
    Diagnostics,
}

/// Something for the collector to do.
#[derive(Debug, PartialEq)]
pub enum Work {
    /// Change these settings (a JSON object of the keys to change).
    Change(Value),
    Server(ServerAction),
    Open(OpenTarget),
    TestAlert(TestAlertRequest),
    Quit,
}

/// One press of a button that has the collector do something. The
/// section is busy until ``View::finished`` is told how it went.
#[derive(Debug, PartialEq)]
pub struct Job {
    pub section: Section,
    /// What to say beside the button if it works, if anything.
    pub done: &'static str,
    pub work: Work,
}

/// What the layout asks of whoever holds it.
#[derive(Debug, PartialEq)]
pub enum Request {
    Job(Job),
    /// Have the compact window follow the readings live, or stop.
    Live(bool),
    /// Change Vigil's theme mode (``Dark``, ``Light``, or ``Auto``).
    ThemeMode(ConfigThemeMode),
    /// Change Vigil's display temperature unit (``Celsius`` or ``Fahrenheit``).
    TempUnit(ConfigTempUnit),
    /// Persist updated HUD overlay and segment preferences.
    HudPrefs(HudPrefs),
    /// Live-preview a new HUD opacity while the slider is dragged (not persisted).
    PreviewHudOpacity(u8),
    /// Persist updated compact card visibility and auto-fit height preferences.
    CardPrefs(CompactCardPrefs),
    /// Persist updated anchored tray-flyout preferences.
    FlyoutPrefs(FlyoutPrefs),
    /// Add or remove Vigil from the Windows sign-in ``Run`` key.
    StartWithWindows(bool),
    /// Enable or disable the opt-in 8-step CPU/RAM tray meter icon.
    TrayMeter(bool),
    /// Enable or disable single-left-click toggling on the tray icon.
    TraySingleClick(bool),
    /// Register or clear the global show/hide hotkey chord.
    Hotkey(String),
    /// Register or clear the global Click-through HUD hotkey chord.
    ClickThroughHotkey(String),
    /// Mute or resume outbound alert notifications for the given minutes (0 = resume).
    SnoozeAlerts(u32),
    /// Copy a privacy-safe Markdown diagnostics summary to the clipboard.
    CopyDiagnostics,
    /// Self-updater requests.
    CheckUpdates,
    DownloadUpdate,
    CancelUpdate,
    InstallUpdate,
    SkipUpdate(String),
    CheckOnLaunch(bool),
    OpenUpdateFolder,
    /// Open a web address in the browser.
    Link(String),
    Minimize,
    Close,
}

/// How a job went, when it went well.
#[derive(Debug)]
pub enum Outcome {
    /// Settings were changed: what is saved now, and where things stand.
    Changed(Box<Changed>),
    /// The server was started or stopped: where things stand.
    Status(Box<StatusBody>),
    /// An action returned a dynamic confirmation message (e.g. test alert).
    Message(String),
    Done,
}

struct State {
    /// Where things stood when last asked.
    status: StatusBody,
    /// The settings as they were last saved.
    saved: Settings,
    /// When each section's note is to be taken away, if it is.
    notes_until: [Option<Instant>; 10],
}

/// What the layout's callbacks share.
struct Inner {
    state: RefCell<State>,
    log: RefCell<Log>,
    /// The rows of the service checks form, as typed.
    checks: Rc<VecModel<Check>>,
    send: Box<dyn Fn(Request)>,
}

/// The Settings layout, filled in and listening.
pub struct View {
    ui: SettingsWindow,
    inner: Rc<Inner>,
}

impl View {
    /// ``status`` and ``saved`` are where things stand and what is in the
    /// settings file as the window opens. ``send`` is called for
    /// everything the layout asks for.
    pub fn new(
        ui: SettingsWindow,
        status: StatusBody,
        saved: Settings,
        send: impl Fn(Request) + 'static,
    ) -> View {
        let inner = Rc::new(Inner {
            state: RefCell::new(State {
                status,
                saved,
                notes_until: [None; 10],
            }),
            log: RefCell::new(Log::default()),
            checks: Rc::new(VecModel::default()),
            send: Box::new(send),
        });
        ui.global::<Form>()
            .set_checks(ModelRc::from(inner.checks.clone()));
        inner.show_status(&ui);
        inner.show_saved(&ui);
        inner.fill_server_form(&ui);
        inner.fill_auth_form(&ui);
        inner.fill_connections_form(&ui);
        inner.fill_checks_form(&ui);
        inner.fill_thresholds_form(&ui);
        inner.fill_alerts_form(&ui);
        listen(&ui, &inner);
        View { ui, inner }
    }

    pub fn ui(&self) -> &SettingsWindow {
        &self.ui
    }

    /// Switches to the given tab index (``0`` Server … ``5`` About).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set_tab(&self, tab: i32) {
        self.ui.global::<Form>().set_tab(tab);
    }

    /// Mirrors ``snapshot`` into the native Updates panel on the About tab.
    pub fn show_update(&self, snapshot: &UpdateSnapshot) {
        let form = self.ui.global::<Form>();
        let phase_code = match snapshot.phase {
            UpdatePhase::Idle => 0,
            UpdatePhase::Checking => 1,
            UpdatePhase::UpToDate => 2,
            UpdatePhase::Available => 3,
            UpdatePhase::Downloading => 4,
            UpdatePhase::Ready => 5,
            UpdatePhase::Installing => 6,
            UpdatePhase::Error => 7,
        };
        form.set_update_phase(phase_code);
        form.set_update_check_on_launch(snapshot.check_on_launch);
        form.set_update_url(snapshot.releases_url.as_str().into());
        form.set_update_can_install(snapshot.eligibility == EligibilityKind::Supported);
        form.set_update_has_folder(snapshot.staged.is_some());
        form.set_update_badge(snapshot.has_actionable_update());

        let (pill, pill_kind) = match snapshot.phase {
            UpdatePhase::Idle => (String::new(), 0),
            UpdatePhase::Checking => ("CHECKING".into(), 0),
            UpdatePhase::UpToDate => ("UP TO DATE".into(), 1),
            UpdatePhase::Available => (
                snapshot
                    .release
                    .as_ref()
                    .map(|r| format!("v{} AVAILABLE", r.version))
                    .unwrap_or_else(|| "AVAILABLE".into()),
                2,
            ),
            UpdatePhase::Downloading => ("DOWNLOADING".into(), 2),
            UpdatePhase::Ready => ("READY".into(), 1),
            UpdatePhase::Installing => ("INSTALLING".into(), 2),
            UpdatePhase::Error => ("ERROR".into(), 4),
        };
        form.set_update_pill(pill.into());
        form.set_update_pill_kind(pill_kind);

        if let Some(release) = snapshot.release.as_ref() {
            form.set_update_version(release.version.as_str().into());
            let name = release.name.trim();
            let distinct_title = !name.is_empty()
                && !name.eq_ignore_ascii_case(&release.tag_name)
                && !name.eq_ignore_ascii_case(&release.version)
                && !name.eq_ignore_ascii_case(&format!("v{}", release.version))
                && !name.eq_ignore_ascii_case(&format!("Vigil v{}", release.version));
            form.set_update_title(if distinct_title { name } else { "" }.into());

            let mut meta = Vec::new();
            if let Some(date) = format_release_date(release.published_at.as_deref()) {
                meta.push(date);
            }
            if release.asset_size > 0 {
                meta.push(format_bytes(release.asset_size));
            }
            form.set_update_meta(meta.join(" · ").into());
            form.set_update_notes(tidy_release_notes(&release.body).into());
        } else {
            form.set_update_version(SharedString::default());
            form.set_update_title(SharedString::default());
            form.set_update_meta(SharedString::default());
            form.set_update_notes(SharedString::default());
        }

        if let Some(staged) = snapshot.staged.as_ref() {
            form.set_update_sha256(format!("sha256: {}", short_sha256(&staged.sha256_hex)).into());
            if form.get_update_meta().is_empty() {
                form.set_update_meta(format_bytes(staged.size_bytes).into());
            }
        } else {
            form.set_update_sha256(SharedString::default());
        }

        let (status_text, progress_ratio, progress_label) = match snapshot.phase {
            UpdatePhase::Idle => (
                "Checks GitHub Releases (versyxdigital/vigil) for newer stable builds.".into(),
                0.0,
                String::new(),
            ),
            UpdatePhase::UpToDate => (
                format!(
                    "Vigil v{} is up to date with the latest stable release.",
                    snapshot.current_version
                ),
                0.0,
                String::new(),
            ),
            UpdatePhase::Downloading => {
                let prog = snapshot.progress;
                let stage = prog
                    .map(|p| p.stage)
                    .unwrap_or(DownloadStage::FetchingChecksums);
                let label = match stage {
                    DownloadStage::FetchingChecksums => "Fetching SHA256SUMS.txt…",
                    DownloadStage::DownloadingBinary => "Downloading vigil.exe…",
                    DownloadStage::VerifyingChecksum => "Verifying Windows PE header & SHA-256…",
                    DownloadStage::ReadyToInstall => "Finalising verified executable…",
                };
                let (ratio, bytes_label) = match prog {
                    Some(p) => {
                        let ratio = match p.stage {
                            DownloadStage::FetchingChecksums => 0.06,
                            DownloadStage::VerifyingChecksum | DownloadStage::ReadyToInstall => 1.0,
                            DownloadStage::DownloadingBinary => match p.total_bytes {
                                Some(total) if total > 0 => {
                                    (p.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0)
                                        as f32
                                }
                                _ => 0.25,
                            },
                        };
                        let bytes = match p.total_bytes {
                            Some(total) if total > 0 => {
                                let pct = ((p.downloaded_bytes as f64 / total as f64) * 100.0)
                                    .clamp(0.0, 100.0);
                                format!(
                                    "{} / {} ({pct:.0}%)",
                                    format_bytes(p.downloaded_bytes),
                                    format_bytes(total)
                                )
                            }
                            _ if p.downloaded_bytes > 0 => {
                                format!("{} downloaded", format_bytes(p.downloaded_bytes))
                            }
                            _ => "Preparing download…".into(),
                        };
                        (ratio, bytes)
                    }
                    None => (0.05, "Preparing download…".into()),
                };
                (label.into(), ratio, bytes_label)
            }
            _ => (String::new(), 0.0, String::new()),
        };
        form.set_update_status_text(status_text.into());
        form.set_update_progress(progress_ratio);
        form.set_update_progress_label(progress_label.into());
        form.set_update_error(snapshot.error.as_deref().unwrap_or_default().into());

        let notice = match snapshot.phase {
            UpdatePhase::UpToDate => snapshot
                .latest_version
                .as_deref()
                .and_then(|lv| {
                    let cur = SemVer::parse(&snapshot.current_version)?;
                    let lat = SemVer::parse(lv)?;
                    (lat > cur).then(|| {
                        format!(
                            "Tag v{lv} exists on GitHub, but vigil.exe and SHA256SUMS.txt are still being published."
                        )
                    })
                })
                .unwrap_or_default(),
            UpdatePhase::Available | UpdatePhase::Ready => match snapshot.eligibility {
                EligibilityKind::Supported => String::new(),
                EligibilityKind::CargoCheckout => {
                    "Running from a Cargo development build: updates download and verify cleanly, then open the folder for manual replacement.".into()
                }
                EligibilityKind::ReadOnlyDirectory => {
                    "Vigil's folder is read-only: updates download and verify cleanly, then open the folder so you can copy vigil.exe in place.".into()
                }
                EligibilityKind::UnsupportedPlatform => {
                    "In-place self-updating is only available on Windows; open GitHub Releases to download builds for this platform.".into()
                }
            },
            _ => String::new(),
        };
        form.set_update_notice(notice.into());
    }

    /// Shows whether the compact window follows the readings live.
    pub fn show_live(&self, live: bool) {
        self.ui.global::<Form>().set_live(live);
    }

    /// Shows the selected theme mode and current OS dark-mode preference.
    pub fn show_theme(&self, mode: ConfigThemeMode, system_dark: bool) {
        let form = self.ui.global::<Form>();
        form.set_theme_mode(config_to_ui_theme_mode(mode));
        form.set_system_dark(system_dark);
    }

    /// Shows the active display temperature unit (``°C`` or ``°F``).
    pub fn show_temp_unit(&self, unit: ConfigTempUnit) {
        self.ui
            .global::<Form>()
            .set_temp_unit(config_to_ui_temp_unit(unit));
    }

    /// Shows the horizontal HUD strip display, overlay, and opacity preferences.
    pub fn show_hud_prefs(&self, prefs: HudPrefs) {
        self.show_hud_prefs_with_opacity(prefs, true);
    }

    /// Shows the horizontal HUD strip preferences, optionally leaving the
    /// opacity readout untouched while the user is actively dragging the
    /// opacity slider.
    pub fn show_hud_prefs_with_opacity(&self, prefs: HudPrefs, update_opacity: bool) {
        let form = self.ui.global::<Form>();
        form.set_hud_click_through(prefs.click_through);
        form.set_hud_hide_taskbar(prefs.hide_taskbar);
        if update_opacity {
            form.set_hud_opacity(i32::from(config::clamp_hud_opacity(prefs.opacity)));
        }
        form.set_hud_hover_brighten(prefs.hover_brighten);
        form.set_hud_show_temps(prefs.show_temps);
        form.set_hud_show_vram(prefs.show_vram);
        form.set_hud_show_net(prefs.show_net);
        form.set_hud_show_disk(prefs.show_disk);
        form.set_hud_show_battery(prefs.show_battery);
    }

    /// Shows the compact card visibility, secondary-drive grouping, and auto-fit preferences.
    pub fn show_card_prefs(&self, prefs: CompactCardPrefs) {
        let form = self.ui.global::<Form>();
        form.set_show_platform(prefs.show_platform);
        form.set_show_cpu(prefs.show_cpu);
        form.set_show_gpu(prefs.show_gpu);
        form.set_show_memory(prefs.show_memory);
        form.set_show_disks(prefs.show_disks);
        form.set_collapse_secondary_disks(prefs.collapse_secondary_disks);
        form.set_show_network(prefs.show_network);
        form.set_show_battery(prefs.show_battery);
        form.set_show_services(prefs.show_services);
        form.set_show_processes(prefs.show_processes);
        form.set_auto_fit_height(prefs.auto_fit_height);
    }

    /// Shows the anchored tray-flyout behaviour preferences.
    pub fn show_flyout_prefs(&self, prefs: FlyoutPrefs) {
        let form = self.ui.global::<Form>();
        form.set_tray_flyout(prefs.tray_flyout);
        form.set_flyout_dismiss_on_blur(prefs.dismiss_on_blur);
    }

    /// Shows the Windows desktop & tray preferences (startup, tray meter,
    /// single-click toggle, and hotkeys).
    #[allow(clippy::too_many_arguments)]
    pub fn show_desktop(
        &self,
        start_with_windows: bool,
        tray_meter: bool,
        tray_single_click: bool,
        hotkey: &str,
        hotkey_registered: bool,
        click_through_hotkey: &str,
        click_through_hotkey_registered: bool,
    ) {
        let form = self.ui.global::<Form>();
        form.set_start_with_windows(start_with_windows);
        form.set_tray_meter(tray_meter);
        form.set_tray_single_click(tray_single_click);
        form.set_hotkey(hotkey.into());
        form.set_hotkey_registered(hotkey_registered);
        form.set_click_through_hotkey(click_through_hotkey.into());
        form.set_click_through_hotkey_registered(click_through_hotkey_registered);
    }

    /// Shows the outcome of a desktop preference change beside the hotkey picker.
    pub fn desktop_result(&self, result: Result<&str, String>, now: Instant) {
        let form = self.ui.global::<Form>();
        match result {
            Ok(msg) => self.inner.say(&form, Section::Desktop, NOTE_OK, msg, now),
            Err(why) => self
                .inner
                .say(&form, Section::Desktop, NOTE_ERROR, &why, now),
        }
    }

    /// Shows the outcome of copying diagnostics beside the Copy Markdown button.
    pub fn diagnostics_result(&self, result: Result<&str, String>, now: Instant) {
        let form = self.ui.global::<Form>();
        match result {
            Ok(msg) => self
                .inner
                .say(&form, Section::Diagnostics, NOTE_OK, msg, now),
            Err(why) => self
                .inner
                .say(&form, Section::Diagnostics, NOTE_ERROR, &why, now),
        }
    }

    /// The number of the newest log line shown, to ask for those after.
    pub fn newest_log(&self) -> u64 {
        self.inner.log.borrow().newest()
    }

    /// Where things stand now. The tray menu can stop, start or move the
    /// server too, and the server form follows it unless it has an
    /// unsaved edit in it.
    pub fn show(&self, status: StatusBody) {
        let form = self.ui.global::<Form>();
        let before = {
            let mut state = self.inner.state.borrow_mut();
            std::mem::replace(&mut state.status, status).server
        };
        let now = self.inner.state.borrow().status.server.clone();
        self.inner.show_status(&self.ui);
        if now == before {
            return;
        }
        if now.address != before.address || now.port != before.port {
            let untouched = form::server(
                form.get_scope(),
                &form.get_custom(),
                &form.get_port(),
                &before,
            );
            if !untouched.dirty {
                self.inner.fill_server_form(&self.ui);
            }
        }
        revise(&form);
    }

    /// Takes log lines newer than those shown; ``newest`` is the number
    /// of the newest there is (see ``log::lines_after``).
    pub fn take_log(&self, lines: Vec<Line>, newest: u64) {
        let (changed, any) = {
            let mut log = self.inner.log.borrow_mut();
            (log.take(lines, newest), !log.is_empty())
        };
        let form = self.ui.global::<Form>();
        form.set_log_any(any);
        if changed {
            form.set_log_revision(form.get_log_revision().wrapping_add(1));
        }
    }

    /// A job came back: shows how it went beside its button, and what it
    /// changed.
    pub fn finished(
        &self,
        section: Section,
        done: &str,
        result: Result<Outcome, String>,
        now: Instant,
    ) {
        let form = self.ui.global::<Form>();
        set_busy(&form, section, false);
        match result {
            Ok(outcome) => {
                let mut dynamic_done = None;
                match outcome {
                    Outcome::Changed(changed) => {
                        {
                            let mut state = self.inner.state.borrow_mut();
                            state.saved = changed.settings;
                            state.status = changed.status;
                        }
                        self.inner.show_status(&self.ui);
                        self.inner.show_saved(&self.ui);
                        match section {
                            Section::Server => self.inner.fill_server_form(&self.ui),
                            Section::Auth => self.inner.fill_auth_form(&self.ui),
                            Section::Connections => self.inner.fill_connections_form(&self.ui),
                            Section::Checks => self.inner.fill_checks_form(&self.ui),
                            Section::Thresholds => self.inner.fill_thresholds_form(&self.ui),
                            Section::Alerts => self.inner.fill_alerts_form(&self.ui),
                            Section::Logs
                            | Section::Desktop
                            | Section::About
                            | Section::Diagnostics => {}
                        }
                        revise(&form);
                    }
                    Outcome::Status(status) => self.show(*status),
                    Outcome::Message(msg) => dynamic_done = Some(msg),
                    Outcome::Done => {}
                }
                let text = dynamic_done.as_deref().unwrap_or(done);
                if text.is_empty() {
                    self.inner.say(&form, section, 0, "", now);
                } else {
                    self.inner.say(&form, section, NOTE_OK, text, now);
                }
            }
            Err(why) => self.inner.say(&form, section, NOTE_ERROR, &why, now),
        }
    }

    /// Takes away the notes that have been up long enough.
    pub fn tidy(&self, now: Instant) {
        let form = self.ui.global::<Form>();
        let due: Vec<Section> = {
            let mut state = self.inner.state.borrow_mut();
            SECTIONS
                .into_iter()
                .filter(|section| {
                    let until = &mut state.notes_until[*section as usize];
                    let due = until.is_some_and(|until| now >= until);
                    if due {
                        *until = None;
                    }
                    due
                })
                .collect()
        };
        for section in due {
            set_note(&form, section, Note::default());
        }
    }
}

const SECTIONS: [Section; 10] = [
    Section::Server,
    Section::Auth,
    Section::Connections,
    Section::Desktop,
    Section::Logs,
    Section::Checks,
    Section::Thresholds,
    Section::Alerts,
    Section::About,
    Section::Diagnostics,
];

/// Has the forms' verdicts worked out again: what they are compared with
/// has changed.
fn revise(form: &Form) {
    form.set_revision(form.get_revision().wrapping_add(1));
}

fn set_busy(form: &Form, section: Section, busy: bool) {
    match section {
        Section::Server => form.set_server_busy(busy),
        Section::Auth => form.set_auth_busy(busy),
        Section::Connections => form.set_connections_busy(busy),
        Section::Desktop | Section::Diagnostics => {}
        Section::Logs => form.set_logs_busy(busy),
        Section::Checks => form.set_checks_busy(busy),
        Section::Thresholds => form.set_thresholds_busy(busy),
        Section::Alerts => form.set_alerts_busy(busy),
        Section::About => form.set_about_busy(busy),
    }
}

fn busy(form: &Form, section: Section) -> bool {
    match section {
        Section::Server => form.get_server_busy(),
        Section::Auth => form.get_auth_busy(),
        Section::Connections => form.get_connections_busy(),
        Section::Desktop | Section::Diagnostics => false,
        Section::Logs => form.get_logs_busy(),
        Section::Checks => form.get_checks_busy(),
        Section::Thresholds => form.get_thresholds_busy(),
        Section::Alerts => form.get_alerts_busy(),
        Section::About => form.get_about_busy(),
    }
}

fn set_note(form: &Form, section: Section, note: Note) {
    match section {
        Section::Server => form.set_server_note(note),
        Section::Auth => form.set_auth_note(note),
        Section::Connections => form.set_connections_note(note),
        Section::Desktop => form.set_desktop_note(note),
        Section::Logs => form.set_logs_note(note),
        Section::Checks => form.set_checks_note(note),
        Section::Thresholds => form.set_thresholds_note(note),
        Section::Alerts => form.set_alerts_note(note),
        Section::About => form.set_about_note(note),
        Section::Diagnostics => form.set_diagnostics_note(note),
    }
}

impl Inner {
    /// Shows a note beside a section's buttons, or with no text takes it
    /// away. One that says something worked goes again by itself.
    fn say(&self, form: &Form, section: Section, kind: i32, text: &str, now: Instant) {
        self.state.borrow_mut().notes_until[section as usize] =
            (kind == NOTE_OK).then(|| now + NOTE_FOR);
        set_note(
            form,
            section,
            Note {
                kind,
                text: text.into(),
            },
        );
    }

    /// Starts a job, unless the section is still busy with the last one.
    fn job(&self, ui: &SettingsWindow, section: Section, done: &'static str, work: Work) {
        let form = ui.global::<Form>();
        if busy(&form, section) {
            return;
        }
        set_busy(&form, section, true);
        (self.send)(Request::Job(Job {
            section,
            done,
            work,
        }));
    }

    /// Shows where things stand (``State::status``).
    fn show_status(&self, ui: &SettingsWindow) {
        let state = self.state.borrow();
        let status = &state.status;
        let form = ui.global::<Form>();
        form.set_serving(status.server.serving);
        form.set_listen(status.server.listen.as_deref().unwrap_or_default().into());
        form.set_server_error(status.server.error.as_deref().unwrap_or_default().into());
        form.set_from_command_line(form::from_command_line(&status.server).into());
        form.set_connections_active(status.connections.active as i32);
        form.set_connections_max(status.connections.max as i32);
        form.set_log_level_locked(status.log_level_locked);
        form.set_version(status.version.into());
        form.set_uptime(form::uptime(status.uptime_secs).into());
        form.set_footprint(form::footprint(&status.footprint).into());
        form.set_settings_path(status.paths.settings.as_str().into());
        form.set_log_path(status.paths.log.as_str().into());
        let snooze_label = format_snooze_remaining(status.alerts_snoozed_until_ms);
        form.set_alerts_snoozed(snooze_label.is_some());
        form.set_alerts_snooze_label(snooze_label.unwrap_or_default().into());
    }

    /// Shows the settings that are changed with one press and have no
    /// form to fill in.
    fn show_saved(&self, ui: &SettingsWindow) {
        let state = self.state.borrow();
        let form = ui.global::<Form>();
        form.set_logging(state.saved.logging_enabled);
        form.set_log_level(form::level_shown(&state.saved.log_level).into());
        form.set_api_token_set(!state.saved.api_token.is_empty());
    }

    fn fill_auth_form(&self, ui: &SettingsWindow) {
        let token = self.state.borrow().saved.api_token.clone();
        let form = ui.global::<Form>();
        form.set_api_token(token.as_str().into());
        form.set_api_token_set(!token.is_empty());
    }

    fn fill_server_form(&self, ui: &SettingsWindow) {
        let (address, port) = {
            let state = self.state.borrow();
            (
                state.status.server.address.clone(),
                state.status.server.port,
            )
        };
        let scope = form::scope_of(&address);
        let form = ui.global::<Form>();
        form.set_scope(scope);
        form.set_custom(if scope == form::CUSTOM {
            address.into()
        } else {
            SharedString::default()
        });
        form.set_port(port.to_string().into());
    }

    fn fill_connections_form(&self, ui: &SettingsWindow) {
        let (limit, interval) = {
            let state = self.state.borrow();
            (state.saved.max_ws_connections, state.saved.ws_push_interval)
        };
        let form = ui.global::<Form>();
        form.set_limit(limit.to_string().into());
        form.set_interval(form::shown(interval).into());
    }

    fn fill_checks_form(&self, ui: &SettingsWindow) {
        let (probes, timeout) = {
            let state = self.state.borrow();
            (state.saved.probes.clone(), state.saved.probe_timeout)
        };
        let rows: Vec<Check> = probes
            .iter()
            .map(|probe| Check {
                name: probe.name.as_str().into(),
                url: probe.url.as_str().into(),
                expected_status: probe.expected_status.as_deref().unwrap_or_default().into(),
            })
            .collect();
        // Left alone when it already says the same, so a field being
        // typed in isn't made again under the cursor.
        if self.checks.iter().ne(rows.iter().cloned()) {
            self.checks.set_vec(rows);
            // The pointer may have been over a field that is now gone.
            ui.invoke_forget_pointer();
        }
        let form = ui.global::<Form>();
        form.set_timeout(form::shown(timeout).into());
        form.set_checks_edits(form.get_checks_edits().wrapping_add(1));
    }

    /// The service checks as typed.
    fn check_rows(&self) -> Vec<CheckRow> {
        self.checks
            .iter()
            .map(|check| CheckRow {
                name: check.name.to_string(),
                url: check.url.to_string(),
                expected_status: check.expected_status.to_string(),
            })
            .collect()
    }

    fn fill_thresholds_values(
        &self,
        ui: &SettingsWindow,
        usage: UsageThresholds,
        temp: TempThresholds,
    ) {
        let form = ui.global::<Form>();
        form.set_u_cpu_w(form::shown(usage.cpu.warning).into());
        form.set_u_cpu_c(form::shown(usage.cpu.critical).into());
        form.set_u_gpu_w(form::shown(usage.gpu.warning).into());
        form.set_u_gpu_c(form::shown(usage.gpu.critical).into());
        form.set_u_mem_w(form::shown(usage.memory.warning).into());
        form.set_u_mem_c(form::shown(usage.memory.critical).into());
        form.set_u_disk_w(form::shown(usage.disk.warning).into());
        form.set_u_disk_c(form::shown(usage.disk.critical).into());
        form.set_t_cpu_w(form::shown(temp.cpu.warning).into());
        form.set_t_cpu_c(form::shown(temp.cpu.critical).into());
        form.set_t_gpu_w(form::shown(temp.gpu.warning).into());
        form.set_t_gpu_c(form::shown(temp.gpu.critical).into());
        form.set_t_disk_w(form::shown(temp.disk.warning).into());
        form.set_t_disk_c(form::shown(temp.disk.critical).into());
        form.set_thresholds_edits(form.get_thresholds_edits().wrapping_add(1));
    }

    fn fill_thresholds_form(&self, ui: &SettingsWindow) {
        let (usage, temp) = {
            let state = self.state.borrow();
            (state.saved.usage_thresholds, state.saved.temp_thresholds)
        };
        self.fill_thresholds_values(ui, usage, temp);
    }

    fn fill_alerts_form(&self, ui: &SettingsWindow) {
        let alerts = self.state.borrow().saved.alerts.clone();
        let form = ui.global::<Form>();
        form.set_alerts_enabled(alerts.enabled);
        form.set_alerts_desktop(alerts.desktop_notifications);
        form.set_alerts_sustain(alerts.sustain_seconds.to_string().into());
        form.set_alerts_cooldown(alerts.cooldown_seconds.to_string().into());
        form.set_alerts_webhook_url(alerts.webhook_url.as_str().into());
        form.set_alerts_webhook_format(alerts.webhook_format.as_str().into());
        form.set_alerts_webhook_auth(alerts.webhook_authorization.as_str().into());
        form.set_rule_cpu(alerts.rules.cpu);
        form.set_rule_cpu_temp(alerts.rules.cpu_temp);
        form.set_rule_gpu(alerts.rules.gpu);
        form.set_rule_gpu_temp(alerts.rules.gpu_temp);
        form.set_rule_memory(alerts.rules.memory);
        form.set_rule_swap(alerts.rules.swap);
        form.set_rule_disk(alerts.rules.disk);
        form.set_rule_disk_temp(alerts.rules.disk_temp);
        form.set_rule_disk_growth(alerts.rules.disk_growth);
        form.set_rule_battery(alerts.rules.battery);
        form.set_rule_pressure(alerts.rules.pressure);
        form.set_rule_net_errors(alerts.rules.net_errors);
        form.set_rule_probe(alerts.rules.probe);
        form.set_rule_probe_slow(alerts.rules.probe_slow);
        form.set_rule_probe_tls(alerts.rules.probe_tls);
        form.set_alerts_edits(form.get_alerts_edits().wrapping_add(1));
    }
}

fn read_thresholds(form: &Form) -> ThresholdFields {
    ThresholdFields {
        u_cpu: (form.get_u_cpu_w().into(), form.get_u_cpu_c().into()),
        u_gpu: (form.get_u_gpu_w().into(), form.get_u_gpu_c().into()),
        u_mem: (form.get_u_mem_w().into(), form.get_u_mem_c().into()),
        u_disk: (form.get_u_disk_w().into(), form.get_u_disk_c().into()),
        t_cpu: (form.get_t_cpu_w().into(), form.get_t_cpu_c().into()),
        t_gpu: (form.get_t_gpu_w().into(), form.get_t_gpu_c().into()),
        t_disk: (form.get_t_disk_w().into(), form.get_t_disk_c().into()),
    }
}

fn read_alerts(form: &Form) -> AlertFields {
    AlertFields {
        enabled: form.get_alerts_enabled(),
        desktop_notifications: form.get_alerts_desktop(),
        sustain: form.get_alerts_sustain().into(),
        cooldown: form.get_alerts_cooldown().into(),
        webhook_url: form.get_alerts_webhook_url().into(),
        webhook_format: form.get_alerts_webhook_format().into(),
        webhook_authorization: form.get_alerts_webhook_auth().into(),
        rules: AlertRules {
            cpu: form.get_rule_cpu(),
            cpu_temp: form.get_rule_cpu_temp(),
            gpu: form.get_rule_gpu(),
            gpu_temp: form.get_rule_gpu_temp(),
            memory: form.get_rule_memory(),
            swap: form.get_rule_swap(),
            disk: form.get_rule_disk(),
            disk_temp: form.get_rule_disk_temp(),
            disk_growth: form.get_rule_disk_growth(),
            battery: form.get_rule_battery(),
            pressure: form.get_rule_pressure(),
            net_errors: form.get_rule_net_errors(),
            probe: form.get_rule_probe(),
            probe_slow: form.get_rule_probe_slow(),
            probe_tls: form.get_rule_probe_tls(),
        },
    }
}

fn read_hud_prefs(form: &Form) -> HudPrefs {
    HudPrefs {
        click_through: form.get_hud_click_through(),
        hide_taskbar: form.get_hud_hide_taskbar(),
        opacity: config::clamp_hud_opacity(form.get_hud_opacity().clamp(0, 255) as u8),
        hover_brighten: form.get_hud_hover_brighten(),
        show_temps: form.get_hud_show_temps(),
        show_vram: form.get_hud_show_vram(),
        show_net: form.get_hud_show_net(),
        show_disk: form.get_hud_show_disk(),
        show_battery: form.get_hud_show_battery(),
    }
}

fn read_card_prefs(form: &Form) -> CompactCardPrefs {
    CompactCardPrefs {
        show_platform: form.get_show_platform(),
        show_cpu: form.get_show_cpu(),
        show_gpu: form.get_show_gpu(),
        show_memory: form.get_show_memory(),
        show_disks: form.get_show_disks(),
        collapse_secondary_disks: form.get_collapse_secondary_disks(),
        show_network: form.get_show_network(),
        show_battery: form.get_show_battery(),
        show_services: form.get_show_services(),
        show_processes: form.get_show_processes(),
        auto_fit_height: form.get_auto_fit_height(),
    }
}

fn read_flyout_prefs(form: &Form) -> FlyoutPrefs {
    FlyoutPrefs {
        tray_flyout: form.get_tray_flyout(),
        dismiss_on_blur: form.get_flyout_dismiss_on_blur(),
    }
}

pub(super) fn config_to_ui_theme_mode(mode: ConfigThemeMode) -> UiThemeMode {
    match mode {
        ConfigThemeMode::Dark => UiThemeMode::Dark,
        ConfigThemeMode::Light => UiThemeMode::Light,
        ConfigThemeMode::Auto => UiThemeMode::Auto,
    }
}

pub(super) fn ui_to_config_theme_mode(mode: UiThemeMode) -> ConfigThemeMode {
    match mode {
        UiThemeMode::Dark => ConfigThemeMode::Dark,
        UiThemeMode::Light => ConfigThemeMode::Light,
        UiThemeMode::Auto => ConfigThemeMode::Auto,
    }
}

pub(super) fn config_to_ui_temp_unit(unit: ConfigTempUnit) -> UiTempUnit {
    match unit {
        ConfigTempUnit::Celsius => UiTempUnit::Celsius,
        ConfigTempUnit::Fahrenheit => UiTempUnit::Fahrenheit,
    }
}

pub(super) fn ui_to_config_temp_unit(unit: UiTempUnit) -> ConfigTempUnit {
    match unit {
        UiTempUnit::Celsius => ConfigTempUnit::Celsius,
        UiTempUnit::Fahrenheit => ConfigTempUnit::Fahrenheit,
    }
}

/// Connects the layout's callbacks.
fn listen(ui: &SettingsWindow, inner: &Rc<Inner>) {
    let form = ui.global::<Form>();

    // What the forms come to, worked out again whenever one changes.
    form.on_server_verdict({
        let inner = inner.clone();
        move |scope, custom, port, _revision| {
            let state = inner.state.borrow();
            let verdict = form::server(scope, &custom, &port, &state.status.server);
            ServerVerdict {
                dirty: verdict.dirty,
                savable: verdict.savable,
                port_valid: verdict.port_valid,
            }
        }
    });
    form.on_auth_verdict({
        let inner = inner.clone();
        move |token, _revision| {
            let state = inner.state.borrow();
            let verdict = form::auth(&token, &state.saved);
            Verdict {
                dirty: verdict.dirty,
                problem: verdict.problem.into(),
            }
        }
    });
    form.on_connections_verdict({
        let inner = inner.clone();
        move |limit, interval, _revision| {
            let state = inner.state.borrow();
            let verdict = form::connections(&limit, &interval, &state.saved);
            Verdict {
                dirty: verdict.dirty,
                problem: verdict.problem.into(),
            }
        }
    });
    form.on_checks_verdict({
        let inner = inner.clone();
        move |timeout, _edits, _revision| {
            let rows = inner.check_rows();
            let state = inner.state.borrow();
            let verdict = form::checks(&rows, &timeout, &state.saved);
            Verdict {
                dirty: verdict.dirty,
                problem: verdict.problem.into(),
            }
        }
    });
    form.on_is_tcp_probe(|url| {
        url.trim()
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("tcp://"))
    });
    form.on_thresholds_verdict({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |_edits, _revision| {
            let Some(ui) = ui.upgrade() else {
                return Verdict::default();
            };
            let fields = read_thresholds(&ui.global::<Form>());
            let state = inner.state.borrow();
            let verdict = form::thresholds(&fields, &state.saved);
            Verdict {
                dirty: verdict.dirty,
                problem: verdict.problem.into(),
            }
        }
    });
    form.on_alerts_verdict({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |_edits, _revision| {
            let Some(ui) = ui.upgrade() else {
                return Verdict::default();
            };
            let fields = read_alerts(&ui.global::<Form>());
            let state = inner.state.borrow();
            let verdict = form::alerts(&fields, &state.saved);
            Verdict {
                dirty: verdict.dirty,
                problem: verdict.problem.into(),
            }
        }
    });

    // The log, a row at a time.
    form.on_log_rows({
        let inner = inner.clone();
        move |columns, filter, _revision| {
            inner
                .log
                .borrow_mut()
                .rows(columns.max(1) as usize, &filter) as i32
        }
    });
    form.on_log_row({
        let inner = inner.clone();
        move |row, columns, filter, _revision| {
            let mut log = inner.log.borrow_mut();
            usize::try_from(row)
                .ok()
                .and_then(|row| log.row(row, columns.max(1) as usize, &filter))
                .map(|(text, level)| LogRow {
                    text: text.into(),
                    level,
                })
                .unwrap_or_default()
        }
    });

    // The buttons. Each gets the layout and what the callbacks share.
    let with = |act: fn(&SettingsWindow, &Inner)| {
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move || {
            if let Some(ui) = ui.upgrade() {
                act(&ui, &inner);
            }
        }
    };

    form.on_start(with(|ui, inner| {
        let work = Work::Server(ServerAction::Start);
        inner.job(ui, Section::Server, "Serving again.", work);
    }));
    form.on_stop(with(|ui, inner| {
        let work = Work::Server(ServerAction::Stop);
        inner.job(ui, Section::Server, "Stopped serving.", work);
    }));
    form.on_restart(with(|ui, inner| {
        let work = Work::Server(ServerAction::Restart);
        inner.job(ui, Section::Server, "Restarted.", work);
    }));
    form.on_open_browser(with(|ui, inner| {
        inner.job(ui, Section::Server, "", Work::Open(OpenTarget::Browser));
    }));
    form.on_save_server(with(|ui, inner| {
        let form = ui.global::<Form>();
        let (verdict, serving) = {
            let state = inner.state.borrow();
            let server = &state.status.server;
            (
                form::server(
                    form.get_scope(),
                    &form.get_custom(),
                    &form.get_port(),
                    server,
                ),
                server.serving,
            )
        };
        if verdict.savable {
            let done = if serving {
                "Saved. Vigil is now serving on the new address."
            } else {
                "Saved."
            };
            let work = Work::Change(Value::Object(verdict.changes));
            inner.job(ui, Section::Server, done, work);
        }
    }));
    form.on_reset_server(with(|ui, inner| inner.fill_server_form(ui)));

    form.on_generate_auth(with(|ui, _| {
        let form = ui.global::<Form>();
        form.set_api_token(crate::server::worker::generate_id().into());
        form.set_api_token_reveal(true);
    }));
    form.on_save_auth(with(|ui, inner| {
        let form = ui.global::<Form>();
        let verdict = form::auth(&form.get_api_token(), &inner.state.borrow().saved);
        if verdict.dirty && verdict.problem.is_empty() {
            let cleared = verdict
                .changes
                .get("api_token")
                .and_then(|v| v.as_str())
                .is_some_and(str::is_empty);
            let done = if cleared {
                "Token cleared. Public endpoints are now open."
            } else {
                "Token saved and active."
            };
            let work = Work::Change(Value::Object(verdict.changes));
            inner.job(ui, Section::Auth, done, work);
        }
    }));
    form.on_reset_auth(with(|ui, inner| inner.fill_auth_form(ui)));
    form.on_clear_auth(with(|ui, inner| {
        let work = Work::Change(json!({ "api_token": "" }));
        inner.job(
            ui,
            Section::Auth,
            "Token cleared. Public endpoints are now open.",
            work,
        );
    }));

    form.on_save_connections(with(|ui, inner| {
        let form = ui.global::<Form>();
        let verdict = form::connections(
            &form.get_limit(),
            &form.get_interval(),
            &inner.state.borrow().saved,
        );
        if verdict.dirty && verdict.problem.is_empty() {
            let work = Work::Change(Value::Object(verdict.changes));
            inner.job(ui, Section::Connections, "Saved.", work);
        }
    }));

    // Nothing to wait for or save to the settings file: it is the
    // compact window's own, and takes effect as it is pressed.
    form.on_set_live({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |live| {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Form>().set_live(live);
                (inner.send)(Request::Live(live));
            }
        }
    });
    form.on_set_theme_mode({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |mode| {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Form>().set_theme_mode(mode);
                (inner.send)(Request::ThemeMode(ui_to_config_theme_mode(mode)));
            }
        }
    });
    form.on_set_temp_unit({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |unit| {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Form>().set_temp_unit(unit);
                (inner.send)(Request::TempUnit(ui_to_config_temp_unit(unit)));
            }
        }
    });
    form.on_set_hud_click_through({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |on| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_hud_click_through(on);
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    form.on_set_hud_hide_taskbar({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |on| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_hud_hide_taskbar(on);
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    form.on_preview_hud_opacity({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |raw| {
            if let Some(ui) = ui.upgrade() {
                let clamped = config::clamp_hud_opacity(raw.clamp(0, 255) as u8);
                ui.global::<Form>().set_hud_opacity(i32::from(clamped));
                (inner.send)(Request::PreviewHudOpacity(clamped));
            }
        }
    });
    form.on_set_hud_opacity({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |raw| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                let clamped = config::clamp_hud_opacity(raw.clamp(0, 255) as u8);
                form.set_hud_opacity(i32::from(clamped));
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    form.on_set_hud_hover_brighten({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |on| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_hud_hover_brighten(on);
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    form.on_set_hud_show_temps({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |temps| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_hud_show_temps(temps);
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    form.on_set_hud_show_vram({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |vram| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_hud_show_vram(vram);
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    form.on_set_hud_show_net({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |net| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_hud_show_net(net);
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    form.on_set_hud_show_disk({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |disk| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_hud_show_disk(disk);
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    form.on_set_hud_show_battery({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |battery| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_hud_show_battery(battery);
                (inner.send)(Request::HudPrefs(read_hud_prefs(&form)));
            }
        }
    });
    macro_rules! bind_card_toggle {
        ($on_fn:ident, $set_fn:ident) => {
            form.$on_fn({
                let (ui, inner) = (ui.as_weak(), inner.clone());
                move |value| {
                    if let Some(ui) = ui.upgrade() {
                        let form = ui.global::<Form>();
                        form.$set_fn(value);
                        (inner.send)(Request::CardPrefs(read_card_prefs(&form)));
                    }
                }
            });
        };
    }
    bind_card_toggle!(on_set_show_platform, set_show_platform);
    bind_card_toggle!(on_set_show_cpu, set_show_cpu);
    bind_card_toggle!(on_set_show_gpu, set_show_gpu);
    bind_card_toggle!(on_set_show_memory, set_show_memory);
    bind_card_toggle!(on_set_show_disks, set_show_disks);
    bind_card_toggle!(
        on_set_collapse_secondary_disks,
        set_collapse_secondary_disks
    );
    bind_card_toggle!(on_set_show_network, set_show_network);
    bind_card_toggle!(on_set_show_battery, set_show_battery);
    bind_card_toggle!(on_set_show_services, set_show_services);
    bind_card_toggle!(on_set_show_processes, set_show_processes);
    bind_card_toggle!(on_set_auto_fit_height, set_auto_fit_height);
    form.on_set_start_with_windows({
        let inner = inner.clone();
        move |on| (inner.send)(Request::StartWithWindows(on))
    });
    form.on_set_tray_meter({
        let inner = inner.clone();
        move |on| (inner.send)(Request::TrayMeter(on))
    });
    form.on_set_tray_single_click({
        let inner = inner.clone();
        move |on| (inner.send)(Request::TraySingleClick(on))
    });
    form.on_set_tray_flyout({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |on| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_tray_flyout(on);
                (inner.send)(Request::FlyoutPrefs(read_flyout_prefs(&form)));
            }
        }
    });
    form.on_set_flyout_dismiss_on_blur({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |on| {
            if let Some(ui) = ui.upgrade() {
                let form = ui.global::<Form>();
                form.set_flyout_dismiss_on_blur(on);
                (inner.send)(Request::FlyoutPrefs(read_flyout_prefs(&form)));
            }
        }
    });
    form.on_set_hotkey({
        let inner = inner.clone();
        move |chord| (inner.send)(Request::Hotkey(chord.into()))
    });
    form.on_set_click_through_hotkey({
        let inner = inner.clone();
        move |chord| (inner.send)(Request::ClickThroughHotkey(chord.into()))
    });

    form.on_set_logging({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |on| {
            if let Some(ui) = ui.upgrade() {
                let work = Work::Change(json!({ "logging_enabled": on }));
                inner.job(&ui, Section::Logs, "Saved.", work);
            }
        }
    });
    form.on_set_log_level({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |level| {
            if let Some(ui) = ui.upgrade() {
                let work = Work::Change(json!({ "log_level": level.as_str() }));
                inner.job(&ui, Section::Logs, "Saved.", work);
            }
        }
    });
    form.on_open_logs(with(|ui, inner| {
        inner.job(ui, Section::Logs, "", Work::Open(OpenTarget::Logs));
    }));

    form.on_add_check(with(|ui, inner| {
        if inner.checks.row_count() < MAX_PROBES {
            inner.checks.push(Check {
                name: SharedString::default(),
                url: "https://".into(),
                expected_status: SharedString::default(),
            });
            let form = ui.global::<Form>();
            form.set_checks_edits(form.get_checks_edits().wrapping_add(1));
        }
    }));
    form.on_remove_check({
        let (ui, inner) = (ui.as_weak(), inner.clone());
        move |index| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            if let Ok(index) = usize::try_from(index)
                && index < inner.checks.row_count()
            {
                inner.checks.remove(index);
                ui.invoke_forget_pointer();
                let form = ui.global::<Form>();
                form.set_checks_edits(form.get_checks_edits().wrapping_add(1));
            }
        }
    });
    form.on_save_checks(with(|ui, inner| {
        let form = ui.global::<Form>();
        let verdict = form::checks(
            &inner.check_rows(),
            &form.get_timeout(),
            &inner.state.borrow().saved,
        );
        if verdict.dirty && verdict.problem.is_empty() {
            let work = Work::Change(Value::Object(verdict.changes));
            inner.job(
                ui,
                Section::Checks,
                "Saved. The dashboard uses the new list from its next check.",
                work,
            );
        }
    }));
    form.on_reset_checks(with(|ui, inner| inner.fill_checks_form(ui)));

    form.on_save_thresholds(with(|ui, inner| {
        let fields = read_thresholds(&ui.global::<Form>());
        let verdict = form::thresholds(&fields, &inner.state.borrow().saved);
        if verdict.dirty && verdict.problem.is_empty() {
            let work = Work::Change(Value::Object(verdict.changes));
            inner.job(ui, Section::Thresholds, "Saved.", work);
        }
    }));
    form.on_reset_thresholds(with(|ui, inner| inner.fill_thresholds_form(ui)));
    form.on_default_thresholds(with(|ui, inner| {
        inner.fill_thresholds_values(ui, UsageThresholds::default(), TempThresholds::default());
    }));

    form.on_save_alerts(with(|ui, inner| {
        let fields = read_alerts(&ui.global::<Form>());
        let verdict = form::alerts(&fields, &inner.state.borrow().saved);
        if verdict.dirty && verdict.problem.is_empty() {
            let work = Work::Change(Value::Object(verdict.changes));
            inner.job(ui, Section::Alerts, "Saved.", work);
        }
    }));
    form.on_reset_alerts(with(|ui, inner| inner.fill_alerts_form(ui)));
    form.on_enable_all_alert_rules(with(|ui, _| {
        let form = ui.global::<Form>();
        form.set_rule_cpu(true);
        form.set_rule_cpu_temp(true);
        form.set_rule_gpu(true);
        form.set_rule_gpu_temp(true);
        form.set_rule_memory(true);
        form.set_rule_swap(true);
        form.set_rule_disk(true);
        form.set_rule_disk_temp(true);
        form.set_rule_disk_growth(true);
        form.set_rule_battery(true);
        form.set_rule_pressure(true);
        form.set_rule_net_errors(true);
        form.set_rule_probe(true);
        form.set_rule_probe_slow(true);
        form.set_rule_probe_tls(true);
        form.set_alerts_edits(form.get_alerts_edits().wrapping_add(1));
    }));
    form.on_test_alert(with(|ui, inner| {
        let fields = read_alerts(&ui.global::<Form>());
        let verdict = form::alerts(&fields, &inner.state.borrow().saved);
        if verdict.problem.is_empty() {
            let work = Work::TestAlert(TestAlertRequest {
                desktop_notifications: Some(fields.desktop_notifications),
                webhook_url: Some(fields.webhook_url.trim().to_string()),
                webhook_format: Some(fields.webhook_format.trim().to_ascii_lowercase()),
                webhook_authorization: Some(
                    fields.webhook_authorization.trim_matches(' ').to_string(),
                ),
            });
            inner.job(ui, Section::Alerts, "", work);
        }
    }));
    form.on_snooze_alerts({
        let inner = inner.clone();
        move |minutes| (inner.send)(Request::SnoozeAlerts(minutes.max(0) as u32))
    });

    form.on_open_settings_file(with(|ui, inner| {
        inner.job(ui, Section::About, "", Work::Open(OpenTarget::Settings));
    }));
    form.on_copy_diagnostics(with(|_, inner| (inner.send)(Request::CopyDiagnostics)));
    form.on_check_updates(with(|_, inner| (inner.send)(Request::CheckUpdates)));
    form.on_download_update(with(|_, inner| (inner.send)(Request::DownloadUpdate)));
    form.on_cancel_update(with(|_, inner| (inner.send)(Request::CancelUpdate)));
    form.on_install_update(with(|_, inner| (inner.send)(Request::InstallUpdate)));
    form.on_skip_update(with(|ui, inner| {
        let ver = ui.global::<Form>().get_update_version().to_string();
        if !ver.is_empty() {
            (inner.send)(Request::SkipUpdate(ver));
        }
    }));
    form.on_set_check_on_launch({
        let inner = inner.clone();
        move |on| (inner.send)(Request::CheckOnLaunch(on))
    });
    form.on_open_update_folder(with(|_, inner| (inner.send)(Request::OpenUpdateFolder)));
    form.on_open_link({
        let inner = inner.clone();
        move |address| (inner.send)(Request::Link(address.to_string()))
    });
    form.on_quit(with(|ui, inner| {
        inner.job(ui, Section::About, "", Work::Quit);
    }));

    form.on_minimize(with(|_, inner| (inner.send)(Request::Minimize)));
    form.on_close(with(|_, inner| (inner.send)(Request::Close)));
}

/// Formats remaining alert snooze duration for the Alerts panel.
fn format_snooze_remaining(until_ms: Option<u64>) -> Option<String> {
    let until = until_ms?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64);
    if until <= now {
        return None;
    }
    let rem_mins = until.saturating_sub(now).div_ceil(60_000).max(1);
    if rem_mins >= 60 {
        let h = rem_mins / 60;
        let m = rem_mins % 60;
        if m == 0 {
            Some(format!("Muted for {h}h"))
        } else {
            Some(format!("Muted for {h}h {m}m"))
        }
    } else {
        Some(format!("Muted for {rem_mins} min"))
    }
}

/// Condenses Markdown release notes into clean, readable plain text for the
/// compact native Slint Updates panel (up to ~650 characters).
fn tidy_release_notes(raw: &str) -> String {
    let mut lines = Vec::new();
    let mut total = 0usize;
    const LIMIT: usize = 650;
    let mut truncated = false;

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed == "---" || trimmed == "***" {
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches('#')
            .trim()
            .replace("**", "")
            .replace('`', "");
        if cleaned.is_empty() {
            continue;
        }
        let next_len = total + cleaned.len() + usize::from(!lines.is_empty());
        if next_len > LIMIT && !lines.is_empty() {
            truncated = true;
            break;
        }
        total = next_len;
        lines.push(cleaned);
    }

    if truncated {
        lines.push("… Open Release notes for the full changelog.".into());
    }
    lines.join("\n")
}
