//! The compact window on Windows: one of Vigil's own windows
//! (``native/shell.rs``) showing ``ui/compact.slint``.
//!
//! Slint only paints when something on it changed, which while the window
//! just sits there is once per set of readings. Minimised, nothing is
//! laid out or painted at all.
//!
//! It lives on the tray thread, and everything here must be called on
//! that thread. The readings come from the collector's own thread: a
//! small task there posts this window a message for each new set, and the
//! window then reads the newest one. The service checks run on that
//! thread too and come back the same way.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use slint::ComponentHandle;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, HTCLIENT, IDC_HAND, IsIconic, IsWindowVisible, LoadCursorW, PostMessageW,
    SW_MINIMIZE, SetCursor, SetTimer, ShowWindow, WM_APP, WM_CLOSE, WM_DPICHANGED, WM_KEYDOWN,
    WM_SETCURSOR, WM_SIZE, WM_TIMER, WS_MAXIMIZEBOX, WS_OVERLAPPEDWINDOW,
};

use super::spark::HISTORY;
use super::view::{self, History};
use crate::alerts::AlertEngine;
use crate::config::{self, WindowKind, WindowLook, WindowPlace, is_web_address};
use crate::frame;
use crate::history::HistoryStore;
use crate::native::shell::{self, FIRST_OWN_TIMER, Make, Shell};
use crate::native::surface;
use crate::native::ui::{Charts, CompactWindow, Host, Theme};
use crate::sampler::SamplerDemand;
use crate::server::probes::{ProbeResult, ProbeRunner};
use crate::snapshot::Snapshot;
use crate::tray::open_external;
use crate::updater::UpdateManager;

const CLASS_NAME: &str = "VigilCompactWindow";
/// The window's first size and its smallest, in pixels at 100% scaling.
/// At the first, everything fits without scrolling.
const DEFAULT_SIZE: (i32, i32) = (420, 580);
const MIN_SIZE: (i32, i32) = (360, 300);
/// Default and minimum dimensions for the slim horizontal HUD strip (at 100% DPI).
/// All segment widths are multiples of 4 px for crisp scaling at 100/125/150/175/200% DPI.
const HUD_HEIGHT: i32 = 36;
const HUD_MIN_SIZE: (i32, i32) = (320, HUD_HEIGHT);
/// Comfortable client width for logo + CPU + RAM + right controls + breathing room.
const HUD_BASE_WIDTH: i32 = 288;
const HUD_GPU_WIDTH: i32 = 80;
const HUD_TEMP_WIDTH: i32 = 32;
const HUD_NET_WIDTH: i32 = 108;
const HUD_DISK_WIDTH: i32 = 88;
/// How much taller the first size is on a machine with a graphics card,
/// which has a card more to fit: the card and the gap under it.
const GPU_CARD_HEIGHT: i32 = 46 + 6;
/// And for each disk after the first, which has a card of its own with a
/// bar along the bottom. No more than this many are made room for: with
/// more, the window scrolls rather than outgrow the screen.
const DISK_CARD_HEIGHT: i32 = 55 + 6;
const DISK_CARDS_FITTED: usize = 4;
/// Extra height for the optional Battery card on laptops and UPS-backed hosts.
const BATTERY_CARD_HEIGHT: i32 = 55 + 6;

/// Posted by the collector's thread: there are new readings.
const WM_READINGS: u32 = WM_APP + 1;
/// Posted by the collector's thread: the service checks have come back.
const WM_SERVICES: u32 = WM_APP + 2;
/// Posted by the layout's own buttons, with an ``Ask`` in ``wparam``.
/// Posted rather than acted on at once because the press arrives while
/// Slint is in the middle of handling the mouse, which is no time to
/// minimise the window under it or open another.
const WM_ASKED: u32 = WM_APP + 3;
/// Posted when the shared ``UpdateManager`` changes state or download progress.
const WM_UPDATE: u32 = WM_APP + 4;
/// Posted when the shared ``AlertEngine`` opens, escalates, resolves, or
/// snoozes alerts.
const WM_ALERTS: u32 = WM_APP + 5;
const SERVICES_TIMER: usize = FIRST_OWN_TIMER;
/// Brings the readings up to date now and then while they aren't being
/// followed live.
const PAUSED_TIMER: usize = FIRST_OWN_TIMER + 1;

/// Virtual key codes used for the Spacebar live/freeze shortcut.
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_SPACE: WPARAM = 0x20;

/// How often the services are checked, and how often paused readings are
/// brought up to date: the web dashboard's own intervals.
const SERVICES_EVERY_MS: u32 = 30_000;
const PAUSED_EVERY_MS: u32 = 30_000;

/// What the layout's buttons can ask of the window.
#[derive(Clone, Copy)]
#[repr(usize)]
enum Ask {
    Minimize = 1,
    /// Open the full dashboard, in its own window.
    Full,
    /// Open Settings, in its own window.
    Settings,
    /// Open the address waiting in ``Open::link`` in the browser.
    Link,
    /// The theme was changed here: paint the page behind the cards in it,
    /// and tell the full dashboard, if it is open.
    Theme,
    /// Toggle always-on-top z-order and persist it.
    Pin,
    /// Collapse into the slim horizontal HUD strip.
    EnterHud,
    /// Expand back from the HUD strip to the vertical compact card stack.
    LeaveHud,
    /// Persist compact UI panel state (Services / Top Processes expansion).
    SaveLook,
    /// Open Settings directly on the About / Updates tab.
    Updates,
    /// Toggle following live readings vs paused freeze.
    Live,
    /// Populate the alerts drawer right after it expands or collapses.
    AlertsOpen,
    /// Mute outbound alert notifications for 30 minutes.
    Snooze30m,
    /// Mute outbound alert notifications for 2 hours.
    Snooze2h,
    /// Resume outbound alert notifications immediately.
    SnoozeResume,
}

impl Ask {
    fn from_wparam(wparam: WPARAM) -> Option<Ask> {
        [
            Ask::Minimize,
            Ask::Full,
            Ask::Settings,
            Ask::Link,
            Ask::Theme,
            Ask::Pin,
            Ask::EnterHud,
            Ask::LeaveHud,
            Ask::SaveLook,
            Ask::Updates,
            Ask::Live,
            Ask::AlertsOpen,
            Ask::Snooze30m,
            Ask::Snooze2h,
            Ask::SnoozeResume,
        ]
        .into_iter()
        .find(|ask| *ask as usize == wparam)
    }
}

/// What the window is fed from, handed over by ``main``: the collector's
/// readings, its shared history ring, and the means to run the service
/// checks on its thread.
#[derive(Clone)]
pub struct Feed {
    readings: watch::Receiver<Arc<Snapshot>>,
    history: Arc<HistoryStore>,
    alerts: Arc<AlertEngine>,
    probes: Arc<ProbeRunner>,
    updater: Arc<UpdateManager>,
    demand: Arc<SamplerDemand>,
    runtime: tokio::runtime::Handle,
}

impl Feed {
    /// Call on the collector's thread, inside its runtime.
    pub fn new(
        readings: watch::Receiver<Arc<Snapshot>>,
        history: Arc<HistoryStore>,
        alerts: Arc<AlertEngine>,
        probes: Arc<ProbeRunner>,
        updater: Arc<UpdateManager>,
        demand: Arc<SamplerDemand>,
    ) -> Feed {
        Feed {
            readings,
            history,
            alerts,
            probes,
            updater,
            demand,
            runtime: tokio::runtime::Handle::current(),
        }
    }

    /// The collector's thread, for work that has to wait on it.
    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }
}

/// The window while it is open.
struct Open {
    shell: Shell,
    ui: CompactWindow,
    history: Rc<RefCell<History>>,
    feed: Feed,
    /// The task that posts ``WM_READINGS``.
    forward: JoinHandle<()>,
    /// The task that posts ``WM_UPDATE`` when updater state changes.
    updater_forward: JoinHandle<()>,
    /// The task that posts ``WM_ALERTS`` when alert incidents or snooze change.
    alerts_forward: JoinHandle<()>,
    /// Where finished service checks arrive, and the end handed to each
    /// run of them.
    checked: std_mpsc::Receiver<Vec<ProbeResult>>,
    report: std_mpsc::Sender<Vec<ProbeResult>>,
    /// Whether a run of checks is out, so a slow one isn't doubled up.
    checking: Cell<bool>,
    /// Whether readings arrived while the window was minimised and still need
    /// to be painted on restore.
    stale: Cell<bool>,
    /// The address a pressed link wants opened (see ``Ask::Link``).
    link: Rc<RefCell<Option<String>>>,
}

thread_local! {
    static OPEN: RefCell<Option<Rc<Open>>> = const { RefCell::new(None) };
    /// True while ``Shell::create`` is constructing a window in HUD mode so
    /// the synchronous ``WM_GETMINMAXINFO`` during ``CreateWindowExW`` uses
    /// HUD track bounds before ``OPEN`` is populated.
    static CREATING_HUD: Cell<bool> = const { Cell::new(false) };
}

/// The open window, if there is one. A clone, so nothing stays borrowed
/// while the window is used: much of what is done to a window comes
/// straight back in through its window procedure.
fn open() -> Option<Rc<Open>> {
    OPEN.with_borrow(|open| open.clone())
}

/// Shows the compact window, creating it if it isn't open, and brings it
/// to the front. An error means there is no window to show.
pub fn show(feed: &Feed) -> Result<(), String> {
    if let Some(open) = open() {
        frame::bring_forward(open.shell.hwnd);
        return Ok(());
    }
    let look = config::window_look();
    let kind = if look.hud {
        WindowKind::Hud
    } else {
        WindowKind::Compact
    };
    let open = raise(feed, look, config::window_place(kind))?;
    open.check_services();
    // SAFETY: a plain call on this thread's own window.
    unsafe { SetTimer(open.shell.hwnd, SERVICES_TIMER, SERVICES_EVERY_MS, None) };
    Ok(())
}

/// Shows the compact card stack with the incident drawer expanded (leaving HUD
/// mode if currently collapsed into the horizontal strip), used when clicking
/// a Windows alert notification balloon.
pub fn show_alerts(feed: &Feed) -> Result<(), String> {
    show(feed)?;
    if let Some(open) = open() {
        if open.ui.get_hud() {
            open.set_hud_mode(false);
        }
        open.ui.set_alerts_open(true);
        open.ui.set_scroll_y(0.0);
        open.show_alerts();
        frame::bring_forward(open.shell.hwnd);
    }
    Ok(())
}

/// Toggles the compact/HUD window for the global shortcut: hides (closes) it
/// if it is currently visible and not minimised, otherwise opens or restores
/// and brings it forward.
pub fn toggle(feed: &Feed) -> Result<(), String> {
    if let Some(open) = open() {
        let hwnd = open.shell.hwnd;
        // SAFETY: plain queries on this thread's own live window.
        let visible = unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
        drop(open);
        if visible {
            close();
            return Ok(());
        }
        frame::bring_forward(hwnd);
        return Ok(());
    }
    show(feed)
}

/// Ensures ``CREATING_HUD`` stays active across ``Shell::create_with_mode``,
/// ``frame::set_topmost``, and ``Shell::new`` until ``OPEN`` is installed, and
/// always clears on error exit.
struct CreatingHudGuard;

impl CreatingHudGuard {
    fn enter(hud: bool) -> Self {
        CREATING_HUD.set(hud);
        Self
    }
}

impl Drop for CreatingHudGuard {
    fn drop(&mut self) {
        CREATING_HUD.set(false);
    }
}

/// Makes the window and puts it on the screen, showing the newest
/// readings: at ``place`` if it has been open before, looking as it was
/// left.
fn raise(feed: &Feed, look: WindowLook, place: Option<WindowPlace>) -> Result<Rc<Open>, String> {
    let (ui, surface) = surface::open(CompactWindow::new)?;
    ui.global::<Theme>().set_dark(look.dark);
    ui.set_live(look.live);
    ui.set_pinned(look.always_on_top);
    ui.set_hud(look.hud);
    ui.set_hud_click_through(look.hud_click_through);
    ui.set_hud_show_temps(look.hud_show_temps);
    ui.set_hud_show_net(look.hud_show_net);
    ui.set_hud_show_disk(look.hud_show_disk);
    ui.set_cpu_cores_open(look.cpu_cores_open);
    ui.set_net_interfaces_open(look.net_interfaces_open);
    ui.set_services_open(look.services_open);
    ui.set_processes_all(look.processes_all);
    let history = Rc::new(RefCell::new(History::default()));
    view::draw_from(&ui, &history);

    let (default_size, strip) = {
        let readings = feed.readings.borrow();
        if look.hud {
            (
                hud_default_size(&readings, look),
                Some(hud_strip_bounds(&readings, look)),
            )
        } else {
            (first_size(&readings), None)
        }
    };

    let _creating_hud = CreatingHudGuard::enter(look.hud);
    // SAFETY: plain Win32 calls on this thread.
    let hwnd = unsafe {
        Shell::create_with_mode(
            &Make {
                class: CLASS_NAME,
                title: "Vigil",
                // It has no use for being maximised: the full dashboard is
                // what a big window is for, and the bar has a button for it.
                style: WS_OVERLAPPEDWINDOW & !WS_MAXIMIZEBOX,
                procedure: Some(window_proc),
                place,
                size: default_size,
            },
            strip,
        )?
    };
    frame::apply_chrome(hwnd, look.dark);
    if look.always_on_top {
        frame::set_topmost(hwnd, true);
    }
    if look.hud && look.hud_click_through {
        frame::set_click_through(hwnd, true);
    }
    let link = Rc::new(RefCell::new(None));
    listen(&ui, hwnd, &link);

    let forward = feed.runtime.spawn({
        let mut readings = feed.readings.clone();
        let hwnd = hwnd as usize;
        async move {
            while readings.changed().await.is_ok() {
                // SAFETY: posting to a window from another thread is
                // allowed; once the window has gone it fails, and this
                // task (stopped by ``close`` anyway) ends.
                if unsafe { PostMessageW(hwnd as HWND, WM_READINGS, 0, 0) } == 0 {
                    break;
                }
            }
        }
    });
    let updater_forward = feed.runtime.spawn({
        let mut updates = feed.updater.subscribe();
        let hwnd = hwnd as usize;
        async move {
            while updates.changed().await.is_ok() {
                // SAFETY: posting to a window from another thread is allowed;
                // once the window has gone it fails and this task ends.
                if unsafe { PostMessageW(hwnd as HWND, WM_UPDATE, 0, 0) } == 0 {
                    break;
                }
            }
        }
    });
    let alerts_forward = feed.runtime.spawn({
        let mut alert_rev = feed.alerts.subscribe_revision();
        let hwnd = hwnd as usize;
        async move {
            while alert_rev.changed().await.is_ok() {
                // SAFETY: posting to a window from another thread is allowed;
                // once the window has gone it fails and this task ends.
                if unsafe { PostMessageW(hwnd as HWND, WM_ALERTS, 0, 0) } == 0 {
                    break;
                }
            }
        }
    });
    let (report, checked) = std_mpsc::channel();
    let open = Rc::new(Open {
        shell: Shell::new(hwnd, surface),
        ui,
        history,
        feed: feed.clone(),
        forward,
        updater_forward,
        alerts_forward,
        checked,
        report,
        checking: Cell::new(false),
        stale: Cell::new(false),
        link,
    });
    OPEN.set(Some(open.clone()));
    drop(_creating_hud);
    open.feed.demand.set_compact_processes(!look.hud);

    open.fit();
    view::show_update(&open.ui, &open.feed.updater.snapshot());
    open.show_alerts();
    let initial = open.feed.readings.borrow().clone();
    let seeded = open
        .history
        .borrow_mut()
        .seed(&open.feed.history.tail(HISTORY), &initial);
    if seeded {
        open.show_readings(&initial);
    } else {
        open.take_readings();
    }
    // SAFETY: a plain call on this thread's own window.
    unsafe { SetTimer(hwnd, PAUSED_TIMER, PAUSED_EVERY_MS, None) };
    frame::bring_forward(hwnd);
    Ok(open)
}

/// The size the window opens at the first time: tall enough for every
/// card this machine has.
fn first_size(readings: &Snapshot) -> (i32, i32) {
    let gpu = if readings.gpu.is_some() {
        GPU_CARD_HEIGHT
    } else {
        0
    };
    let battery = if readings.battery.is_some() {
        BATTERY_CARD_HEIGHT
    } else {
        0
    };
    let more_disks = view::disk_cards(readings).min(DISK_CARDS_FITTED) as i32 - 1;
    (
        DEFAULT_SIZE.0,
        DEFAULT_SIZE.1 + gpu + battery + more_disks * DISK_CARD_HEIGHT,
    )
}

fn hud_default_size(readings: &Snapshot, look: WindowLook) -> (i32, i32) {
    let gpu = readings.gpu.is_some();
    let mut width = HUD_BASE_WIDTH;
    if gpu {
        width += HUD_GPU_WIDTH;
    }
    if look.hud_show_temps {
        width += HUD_TEMP_WIDTH * if gpu { 2 } else { 1 };
    }
    if look.hud_show_net {
        width += HUD_NET_WIDTH;
    }
    if look.hud_show_disk {
        width += HUD_DISK_WIDTH;
    }
    (width.max(HUD_MIN_SIZE.0), HUD_HEIGHT)
}

/// Minimum logical client width at which ``HudBar`` shows every enabled
/// segment (mirrors ``ui/compact.slint`` ``HudBar`` thresholds).
fn hud_min_fit_width(readings: &Snapshot, look: WindowLook) -> i32 {
    let gpu = readings.gpu.is_some();
    let temps = if look.hud_show_temps {
        if gpu { 2 } else { 1 }
    } else {
        0
    };
    let core = 266 + if gpu { 74 } else { 0 } + temps * 28;
    let needed = if look.hud_show_disk {
        core + if look.hud_show_net { 174 } else { 78 }
    } else if look.hud_show_net {
        core + 92
    } else {
        HUD_MIN_SIZE.0
    };
    needed.max(HUD_MIN_SIZE.0)
}

fn hud_strip_bounds(readings: &Snapshot, look: WindowLook) -> frame::StripBounds {
    frame::StripBounds {
        client_height: HUD_HEIGHT,
        min_fit_width: hud_min_fit_width(readings, look),
    }
}

/// Computes the target logical width when HUD display toggles change while the
/// strip is open, or ``None`` to keep the current width.
fn hud_resized_width(current_w: i32, old_default: i32, new_default: i32) -> Option<i32> {
    const CUSTOM_WIDE_SLACK: i32 = 24;
    if new_default > old_default {
        (current_w < new_default).then_some(new_default)
    } else if new_default < old_default {
        (current_w > new_default && current_w <= old_default + CUSTOM_WIDE_SLACK)
            .then_some(new_default)
    } else {
        None
    }
}

/// Connects the layout's buttons to the window.
fn listen(ui: &CompactWindow, hwnd: HWND, link: &Rc<RefCell<Option<String>>>) {
    let ask = move |ask: Ask| {
        // SAFETY: posting to this thread's own window; one that has gone
        // just fails.
        unsafe { PostMessageW(hwnd, WM_ASKED, ask as WPARAM, 0) };
    };
    let host = ui.global::<Host>();
    host.on_minimize(move || ask(Ask::Minimize));
    host.on_close(move || {
        // SAFETY: as in ``ask``.
        unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
    });
    host.on_open_full(move || ask(Ask::Full));
    host.on_open_settings(move || ask(Ask::Settings));
    host.on_open_updates(move || ask(Ask::Updates));
    host.on_open_url({
        let link = link.clone();
        move |url| {
            *link.borrow_mut() = Some(url.to_string());
            ask(Ask::Link);
        }
    });
    host.on_set_live(move |_| ask(Ask::Live));
    host.on_set_dark({
        let ui = ui.as_weak();
        move |dark| {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Theme>().set_dark(dark);
                remember_look(&ui);
                ask(Ask::Theme);
            }
        }
    });
    host.on_set_pinned({
        let ui = ui.as_weak();
        move |pinned| {
            if let Some(ui) = ui.upgrade() {
                ui.set_pinned(pinned);
                ask(Ask::Pin);
            }
        }
    });
    host.on_set_hud(move |hud| {
        ask(if hud { Ask::EnterHud } else { Ask::LeaveHud });
    });
    host.on_set_alerts_open(move |_| ask(Ask::AlertsOpen));
    host.on_snooze_alerts(move |minutes| {
        let choice = match minutes {
            0 => Ask::SnoozeResume,
            120 => Ask::Snooze2h,
            _ => Ask::Snooze30m,
        };
        ask(choice);
    });
    host.on_set_cpu_cores_open(move |_| ask(Ask::SaveLook));
    host.on_set_net_interfaces_open(move |_| ask(Ask::SaveLook));
    host.on_set_services_open(move |_| ask(Ask::SaveLook));
    host.on_set_processes_all(move |_| ask(Ask::SaveLook));
}

fn current_look(ui: &CompactWindow) -> WindowLook {
    WindowLook {
        dark: ui.global::<Theme>().get_dark(),
        live: ui.get_live(),
        always_on_top: ui.get_pinned(),
        hud: ui.get_hud(),
        hud_click_through: ui.get_hud_click_through(),
        hud_show_temps: ui.get_hud_show_temps(),
        hud_show_net: ui.get_hud_show_net(),
        hud_show_disk: ui.get_hud_show_disk(),
        cpu_cores_open: ui.get_cpu_cores_open(),
        net_interfaces_open: ui.get_net_interfaces_open(),
        services_open: ui.get_services_open(),
        processes_all: ui.get_processes_all(),
    }
}

fn remember_look(ui: &CompactWindow) {
    config::remember_window_look(current_look(ui));
}

/// Enables or disables click-through on the horizontal HUD strip (persisted in
/// ``window.json``). Never makes the vertical compact card stack unclickable.
pub fn set_hud_click_through(on: bool) {
    match open() {
        Some(open) => {
            open.ui.set_hud_click_through(on);
            frame::set_click_through(open.shell.hwnd, open.ui.get_hud() && on);
            remember_look(&open.ui);
        }
        None => config::remember_window_look(WindowLook {
            hud_click_through: on,
            ..config::window_look()
        }),
    }
}

/// Updates optional HUD segments on an open compact window and resizes the
/// live HUD strip if needed (without writing to ``window.json``).
fn apply_hud_items(open: &Open, show_temps: bool, show_net: bool, show_disk: bool) {
    let old_look = current_look(&open.ui);
    open.ui.set_hud_show_temps(show_temps);
    open.ui.set_hud_show_net(show_net);
    open.ui.set_hud_show_disk(show_disk);
    let new_look = current_look(&open.ui);
    if open.ui.get_hud() {
        let readings = open.feed.readings.borrow().clone();
        let old_default = hud_default_size(&readings, old_look).0;
        let new_default = hud_default_size(&readings, new_look).0;
        if let Some((current_w, _)) = frame::client_logical_size(open.shell.hwnd)
            && let Some(target_w) = hud_resized_width(current_w, old_default, new_default)
        {
            // SAFETY: ``open.shell.hwnd`` is this thread's live window.
            unsafe {
                frame::resize_hud_width(open.shell.hwnd, target_w, HUD_HEIGHT);
            }
            open.fit();
        }
    }
}

/// Updates which optional metric segments (temperatures, network, disk I/O)
/// appear on the slim horizontal HUD strip, resizing an open HUD strip when
/// needed so newly enabled items fit cleanly alongside existing ones.
pub fn set_hud_items(show_temps: bool, show_net: bool, show_disk: bool) {
    match open() {
        Some(open) => {
            apply_hud_items(&open, show_temps, show_net, show_disk);
            remember_look(&open.ui);
        }
        None => config::remember_window_look(WindowLook {
            hud_show_temps: show_temps,
            hud_show_net: show_net,
            hud_show_disk: show_disk,
            ..config::window_look()
        }),
    }
}

/// The full dashboard changed the theme: follow it, here and next time.
// A MinGW build may have no full dashboard to say so (see window_none.rs).
#[allow(dead_code)]
pub fn theme_changed(dark: bool) {
    crate::settings::theme_changed(dark);
    match open() {
        Some(open) => {
            open.ui.global::<Theme>().set_dark(dark);
            frame::apply_chrome(open.shell.hwnd, dark);
            remember_look(&open.ui);
        }
        None => config::remember_window_look(WindowLook {
            dark,
            ..config::window_look()
        }),
    }
}

/// Settings switched following the readings live on or off: do so, here
/// and next time. Off, the readings are brought up to date now and then
/// (see ``PAUSED_TIMER``).
pub fn set_live(live: bool) {
    match open() {
        Some(open) => open.apply_live(live, false),
        None => config::remember_window_look(WindowLook {
            live,
            ..config::window_look()
        }),
    }
}

/// Closes the window, if it is open, and remembers where it was. With it
/// closed already this does nothing, so it is safe to call again: the
/// tray closes it as the session ends and once more on the way out.
pub fn close() {
    let kind = open().map(|open| {
        if open.ui.get_hud() {
            WindowKind::Hud
        } else {
            WindowKind::Compact
        }
    });
    if let (Some(kind), Some(place)) = (kind, shut()) {
        config::remember_window_place(kind, place);
    }
}

/// Takes the window off the screen and apart, and says where it was.
fn shut() -> Option<WindowPlace> {
    let open = OPEN.take()?;
    open.feed.demand.set_compact_processes(false);
    open.forward.abort();
    open.updater_forward.abort();
    open.alerts_forward.abort();
    open.shell.destroy()
}

/// Has the services checked again now, if the window is open: the list of
/// them was changed in Settings.
pub fn services_changed() {
    if let Some(open) = open() {
        open.check_services();
    }
}

impl Open {
    /// Tells the layout and its sparklines the scaling the window has now.
    fn fit(&self) {
        self.ui.global::<Charts>().set_scale(self.shell.scale());
        self.shell.fit();
    }

    fn apply_live(&self, live: bool, notify_settings: bool) {
        self.ui.set_live(live);
        remember_look(&self.ui);
        if notify_settings {
            crate::settings::live_changed(live);
        }
        if live {
            // Catch up at once rather than waiting for the next reading.
            self.take_readings();
        } else {
            // Reset the 30 s background refresh timer so pausing gives a full
            // undisturbed window immediately.
            // SAFETY: a plain call on this thread's own live window.
            unsafe { SetTimer(self.shell.hwnd, PAUSED_TIMER, PAUSED_EVERY_MS, None) };
        }
    }

    fn show_alerts(&self) {
        let response = self.feed.alerts.response(view::COMPACT_INCIDENT_LIMIT);
        view::show_alerts(&self.ui, &response);
    }

    /// Takes the newest readings: into the sparklines' history, and onto
    /// the window unless it is minimised (it catches up when it is put
    /// back).
    fn take_readings(&self) {
        let readings = self.feed.readings.borrow().clone();
        self.history.borrow_mut().remember(&readings);
        if self.shell.minimized() {
            self.stale.set(true);
        } else {
            self.show_readings(&readings);
        }
    }

    fn show_readings(&self, readings: &Snapshot) {
        self.stale.set(false);
        view::show(&self.ui, readings);
        view::redraw_sparklines(&self.ui);
        if !self.ui.get_hud()
            && (self.ui.get_alerts_active_count() > 0
                || self.ui.get_alerts_muted()
                || self.ui.get_alerts_open())
        {
            self.show_alerts();
        }
    }

    /// Has the services checked on the collector's thread. The answer
    /// comes back as ``WM_SERVICES``.
    fn check_services(&self) {
        if self.checking.replace(true) {
            return;
        }
        let probes = self.feed.probes.clone();
        let alerts = self.feed.alerts.clone();
        let report = self.report.clone();
        let hwnd = self.shell.hwnd as usize;
        self.feed.runtime.spawn(async move {
            let found = probes.run().await.probes;
            alerts.evaluate_probes_and_dispatch(&found);
            // SAFETY: as for ``WM_READINGS``. If the window has gone, so
            // has the other end of ``report``, and both simply fail.
            if report.send(found).is_ok() {
                unsafe { PostMessageW(hwnd as HWND, WM_SERVICES, 0, 0) };
            }
        });
    }

    /// Does what one of the layout's buttons asked for.
    fn asked(&self, ask: Ask) {
        match ask {
            Ask::Minimize => {
                // SAFETY: a plain call on this thread's own window.
                unsafe { ShowWindow(self.shell.hwnd, SW_MINIMIZE) };
            }
            Ask::Full => crate::tray::open_full(),
            Ask::Settings => crate::tray::open_settings(),
            Ask::Updates => crate::tray::open_updates(false),
            Ask::Live => self.apply_live(!self.ui.get_live(), true),
            Ask::AlertsOpen => self.show_alerts(),
            Ask::Snooze30m => {
                self.feed.alerts.snooze(Duration::from_secs(30 * 60));
                self.show_alerts();
            }
            Ask::Snooze2h => {
                self.feed.alerts.snooze(Duration::from_secs(120 * 60));
                self.show_alerts();
            }
            Ask::SnoozeResume => {
                self.feed.alerts.snooze(Duration::ZERO);
                self.show_alerts();
            }
            Ask::Link => {
                let link = self.link.borrow_mut().take();
                if let Some(link) = link_to_open(link) {
                    open_external(&link);
                }
            }
            Ask::Theme => {
                let dark = self.ui.global::<Theme>().get_dark();
                frame::apply_chrome(self.shell.hwnd, dark);
                crate::window::set_theme(dark);
                crate::settings::theme_changed(dark);
            }
            Ask::Pin => {
                let pinned = self.ui.get_pinned();
                frame::set_topmost(self.shell.hwnd, pinned);
                remember_look(&self.ui);
            }
            Ask::SaveLook => {
                // Populate expandable drawers immediately on click even when
                // readings are paused (static) or between 1 s ticks.
                if self.ui.get_cpu_cores_open() || self.ui.get_net_interfaces_open() {
                    let readings = self.feed.readings.borrow();
                    if self.ui.get_cpu_cores_open() {
                        view::show_cpu_cores(&self.ui, &readings);
                    }
                    if self.ui.get_net_interfaces_open() {
                        view::show_net_interfaces(&self.ui, &readings);
                    }
                }
                remember_look(&self.ui);
            }
            Ask::EnterHud | Ask::LeaveHud => {
                self.set_hud_mode(matches!(ask, Ask::EnterHud));
            }
        }
    }

    fn set_hud_mode(&self, now_hud: bool) {
        if self.ui.get_hud() == now_hud {
            return;
        }
        let previous_kind = if now_hud {
            WindowKind::Compact
        } else {
            WindowKind::Hud
        };
        if let Some(place) = frame::placement(self.shell.hwnd) {
            config::remember_window_place(
                previous_kind,
                WindowPlace {
                    maximized: false,
                    ..place
                },
            );
        }
        self.ui.set_hud(now_hud);
        self.feed.demand.set_compact_processes(!now_hud);
        remember_look(&self.ui);
        let target_kind = if now_hud {
            WindowKind::Hud
        } else {
            WindowKind::Compact
        };
        let readings = self.feed.readings.borrow().clone();
        let look = current_look(&self.ui);
        let (default_size, strip) = if now_hud {
            (
                hud_default_size(&readings, look),
                Some(hud_strip_bounds(&readings, look)),
            )
        } else {
            (first_size(&readings), None)
        };
        // SAFETY: ``self.shell.hwnd`` is this thread's live window.
        unsafe {
            frame::resize_for_mode(
                self.shell.hwnd,
                config::window_place(target_kind),
                default_size,
                strip,
            );
        }
        if self.ui.get_pinned() {
            frame::set_topmost(self.shell.hwnd, true);
        }
        frame::set_click_through(self.shell.hwnd, now_hud && self.ui.get_hud_click_through());
        self.ui.invoke_forget_pointer();
        self.fit();
        if !now_hud {
            self.show_readings(&readings);
            self.show_alerts();
            self.check_services();
        }
    }
}

/// Where a pressed service link goes, if anywhere. The addresses are the
/// service checks', from the settings file; only web addresses go to the
/// browser, with their scheme in any case, as Settings takes them.
fn link_to_open(link: Option<String>) -> Option<String> {
    link.filter(|link| is_web_address(link))
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: called by the system on the tray thread for its own window;
    // the pointers in ``lparam`` are valid for the messages they come with.
    unsafe {
        let hud = open()
            .filter(|open| open.shell.hwnd == hwnd)
            .map_or_else(|| CREATING_HUD.get(), |open| open.ui.get_hud());
        let (min_size, max_height) = if hud {
            (HUD_MIN_SIZE, Some(HUD_HEIGHT))
        } else {
            (MIN_SIZE, None)
        };
        if let Some(answer) =
            shell::frame_message_bounded(hwnd, msg, wparam, lparam, min_size, max_height)
        {
            return answer;
        }
        // The close button puts Vigil back in the tray; Quit is in the
        // tray menu.
        if msg == WM_CLOSE {
            close();
            return 0;
        }
        let Some(open) = open().filter(|open| open.shell.hwnd == hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        // Spacebar toggles live/paused freeze in the compact card view (never
        // on auto-repeat or when modifiers are held).
        if msg == WM_KEYDOWN
            && wparam == VK_SPACE
            && !open.ui.get_hud()
            && (lparam & (1 << 30)) == 0
            && GetKeyState(VK_CONTROL) >= 0
            && GetKeyState(VK_MENU) >= 0
            && GetKeyState(VK_SHIFT) >= 0
        {
            PostMessageW(hwnd, WM_ASKED, Ask::Live as WPARAM, 0);
            return 0;
        }
        let bar = (open.ui.get_bar_height(), open.ui.get_caption_until());
        if let Some(answer) =
            open.shell
                .handle_with_mode(msg, wparam, lparam, bar, open.ui.get_hud())
        {
            return answer;
        }
        match msg {
            WM_SIZE => {
                let was = open.shell.minimized();
                if open.shell.sized(wparam) {
                    open.feed
                        .demand
                        .set_compact_processes(!open.shell.minimized() && !open.ui.get_hud());
                    open.fit();
                    if was {
                        if open.ui.get_live() || open.stale.get() {
                            let readings = open.feed.readings.borrow().clone();
                            open.show_readings(&readings);
                        }
                        open.show_alerts();
                        open.check_services();
                    }
                } else if open.shell.minimized() {
                    open.feed.demand.set_compact_processes(false);
                }
                0
            }
            WM_DPICHANGED => {
                frame::follow_scaling(hwnd, lparam);
                open.fit();
                0
            }
            // Over a link or interactive heading, the pointer is the hand.
            WM_SETCURSOR if (lparam & 0xffff) as u32 == HTCLIENT && open.ui.get_over_link() => {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                1
            }
            WM_TIMER => {
                match wparam {
                    SERVICES_TIMER if !open.shell.minimized() && !open.ui.get_hud() => {
                        open.check_services()
                    }
                    PAUSED_TIMER if !open.ui.get_live() => open.take_readings(),
                    _ => {}
                }
                0
            }
            WM_READINGS => {
                if open.ui.get_live() {
                    open.take_readings();
                }
                0
            }
            WM_SERVICES => {
                open.checking.set(false);
                while let Ok(found) = open.checked.try_recv() {
                    view::show_services(&open.ui, &found);
                }
                0
            }
            WM_ASKED => {
                if let Some(ask) = Ask::from_wparam(wparam) {
                    open.asked(ask);
                }
                0
            }
            WM_UPDATE => {
                view::show_update(&open.ui, &open.feed.updater.snapshot());
                0
            }
            WM_ALERTS => {
                open.show_alerts();
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc as std_mpsc;

    use tokio::sync::{oneshot, watch};
    use windows_sys::Win32::Foundation::{HWND, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HTCAPTION, HTCLIENT, HTTOP, IsIconic, IsWindow, SendMessageW, WM_KEYDOWN, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST,
    };

    use super::super::tests::{snapshot, without_a_graphics_card};
    use super::{
        Ask, Feed, HUD_HEIGHT, WindowLook, WindowPlace, apply_hud_items, hud_default_size,
        hud_min_fit_width, hud_resized_width, link_to_open, open, raise, shut,
    };
    use crate::frame;
    use crate::native::shell::{lparam, pump};
    use crate::server::probes::ProbeRunner;

    #[test]
    fn hud_default_width_always_fits_all_enabled_segments() {
        for has_gpu in [false, true] {
            let readings = if has_gpu {
                snapshot(0)
            } else {
                without_a_graphics_card(0)
            };
            for temps in [false, true] {
                for net in [false, true] {
                    for disk in [false, true] {
                        let look = WindowLook {
                            hud: true,
                            hud_show_temps: temps,
                            hud_show_net: net,
                            hud_show_disk: disk,
                            ..WindowLook::default()
                        };
                        let (default_w, default_h) = hud_default_size(&readings, look);
                        let min_fit = hud_min_fit_width(&readings, look);
                        assert_eq!(default_h, HUD_HEIGHT);
                        assert!(
                            default_w >= min_fit,
                            "gpu={has_gpu} temps={temps} net={net} disk={disk}: default {default_w} < min_fit {min_fit}"
                        );
                    }
                }
            }
        }
        // Enabling disk alongside network with GPU + temps gives comfortable headroom.
        let both = WindowLook {
            hud: true,
            hud_show_temps: true,
            hud_show_net: true,
            hud_show_disk: true,
            ..WindowLook::default()
        };
        assert_eq!(hud_default_size(&snapshot(0), both), (628, HUD_HEIGHT));
        assert_eq!(hud_min_fit_width(&snapshot(0), both), 570);
    }

    #[test]
    fn hud_resized_width_widens_on_enable_and_respects_custom_widths() {
        // Turning Disk on while open at the old 540 px default widens to 628 px.
        assert_eq!(hud_resized_width(540, 540, 628), Some(628));
        // Turning Disk back off trims cleanly back to 540 px.
        assert_eq!(hud_resized_width(628, 628, 540), Some(540));
        // Turning Network on when only Disk was active (520 -> 628) widens to 628 px.
        assert_eq!(hud_resized_width(540, 520, 628), Some(628));
        // A user-widened strip (800 px) is left alone on both enable and disable.
        assert_eq!(hud_resized_width(800, 540, 628), None);
        assert_eq!(hud_resized_width(800, 628, 540), None);
        // Turning off an item never unexpectedly widens a user-narrowed strip.
        assert_eq!(hud_resized_width(400, 540, 476), None);
    }

    #[test]
    fn only_web_addresses_go_to_the_browser_in_any_case() {
        let opened = |link: &str| link_to_open(Some(link.to_string()));
        for link in [
            "https://versyx.digital/",
            "http://192.168.1.1/",
            // The settings file takes the scheme in capitals too.
            "HTTPS://example.com",
            "Http://nas.local/",
        ] {
            assert_eq!(opened(link).as_deref(), Some(link));
        }
        for link in [
            "file:///C:/Windows",
            "https:/example.com",
            "ftp://example.com",
            "http",
            "",
        ] {
            assert_eq!(opened(link), None);
        }
        // A press with no link behind it.
        assert_eq!(link_to_open(None), None);
    }

    #[test]
    fn every_ask_survives_being_posted() {
        for ask in [
            Ask::Minimize,
            Ask::Full,
            Ask::Settings,
            Ask::Link,
            Ask::Theme,
            Ask::Pin,
            Ask::EnterHud,
            Ask::LeaveHud,
            Ask::SaveLook,
            Ask::Updates,
            Ask::Live,
            Ask::AlertsOpen,
            Ask::Snooze30m,
            Ask::Snooze2h,
            Ask::SnoozeResume,
        ] {
            assert_eq!(
                Ask::from_wparam(ask as usize).map(|a| a as usize),
                Some(ask as usize)
            );
        }
        assert!(Ask::from_wparam(0).is_none());
        assert!(Ask::from_wparam(99).is_none());
    }

    /// The picture as it stands, brought up to date first.
    fn picture(hwnd: HWND) -> Vec<u32> {
        let open = open().expect("the window is open");
        assert_eq!(open.shell.hwnd, hwnd);
        open.shell.picture().0
    }

    /// The real window, start to finish, with made-up readings: it opens,
    /// paints, says which of its parts drag and resize it, takes new
    /// readings from another thread and a press of its minimise button,
    /// and closes. Nothing is read from or written to the settings folder.
    #[test]
    fn the_window_opens_paints_follows_readings_and_takes_the_mouse() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        // Stands in for the collector's thread.
        let (handle_tx, handle_rx) = std_mpsc::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let collector = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("a runtime");
            handle_tx
                .send(runtime.handle().clone())
                .expect("a listener");
            runtime.block_on(async {
                let _ = stopped.await;
            });
        });
        let (readings, _) = watch::channel(Arc::new(snapshot(0)));
        let feed = Feed {
            readings: readings.subscribe(),
            history: Arc::new(crate::history::HistoryStore::default()),
            alerts: Arc::new(crate::alerts::AlertEngine::new(
                Default::default(),
                Default::default(),
                Default::default(),
            )),
            probes: Arc::new(ProbeRunner::new(
                crate::server::probes_client().expect("a client"),
            )),
            updater: crate::updater::UpdateManager::for_tests(),
            demand: Arc::new(crate::sampler::SamplerDemand::new()),
            runtime: handle_rx.recv().expect("the runtime's handle"),
        };

        let look = WindowLook::default();
        let open = raise(&feed, look, None).expect("the window opens");
        let hwnd = open.shell.hwnd;
        let scale = open.shell.scale();
        drop(open);

        // It is painted, to the size of the window, bar and all.
        let first = picture(hwnd);
        let (_, width, height) = super::open().expect("still open").shell.picture();
        assert!(width >= 300 && height >= 250, "{width} x {height}");
        assert_eq!(first.len(), (width * height) as usize);
        let at = |pixels: &[u32], x: f32, y: f32| {
            let pixel = pixels[((y * scale) as u32 * width + (x * scale) as u32) as usize];
            [(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8]
        };
        let bar = at(&first, 60.0, 16.0);
        let page = at(&first, 3.0, 200.0);
        assert!(bar.iter().all(|c| *c < 0x60), "{bar:?}");
        assert_ne!(bar, page);

        // The bar drags the window, its buttons are the layout's own, and
        // the very top resizes it.
        let layout_width = width as f32 / scale;
        let part = |x: f32, y: f32| {
            let mut at = POINT {
                x: (x * scale) as i32,
                y: (y * scale) as i32,
            };
            // SAFETY: plain calls on this thread's own window.
            unsafe {
                ClientToScreen(hwnd, &mut at);
                SendMessageW(hwnd, WM_NCHITTEST, 0, lparam(at.x as f32, at.y as f32)) as u32
            }
        };
        assert_eq!(part(60.0, 16.0), HTCAPTION);
        assert_eq!(part(layout_width - 20.0, 16.0), HTCLIENT);
        assert_eq!(part(100.0, 200.0), HTCLIENT);
        assert_eq!(part(100.0, 1.0), HTTOP);

        // New readings arrive from the other thread and change the picture.
        readings.send_replace(Arc::new(snapshot(7)));
        assert!(
            pump(|| picture(hwnd) != first),
            "new readings were never shown"
        );

        // Spacebar pauses live updates, and a second Spacebar resumes them.
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::VK_SPACE, 0) };
        assert!(
            pump(|| !super::open().expect("still open").ui.get_live()),
            "Spacebar did not pause live updates"
        );
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::VK_SPACE, 0) };
        assert!(
            pump(|| super::open().expect("still open").ui.get_live()),
            "Spacebar did not resume live updates"
        );

        // Snoozing alerts on the shared engine propagates via WM_ALERTS.
        feed.alerts.snooze(std::time::Duration::from_secs(30 * 60));
        assert!(
            pump(|| super::open().expect("still open").ui.get_alerts_muted()),
            "WM_ALERTS did not propagate mute state to the compact window"
        );
        feed.alerts.snooze(std::time::Duration::ZERO);
        assert!(
            pump(|| !super::open().expect("still open").ui.get_alerts_muted()),
            "WM_ALERTS did not propagate resume state to the compact window"
        );

        // The minimise button, third from the right, is pressed.
        let press = lparam((layout_width - 100.0) * scale, 16.0 * scale);
        for (msg, wparam) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
            // SAFETY: messages to this thread's own window.
            unsafe { SendMessageW(hwnd, msg, wparam as WPARAM, press) };
        }
        // SAFETY: a plain query of this thread's own window.
        assert!(
            pump(|| unsafe { IsIconic(hwnd) } != 0),
            "the minimise button did nothing"
        );

        assert!(shut().is_some());
        assert!(super::open().is_none());
        // SAFETY: a query about a handle, which may be stale.
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        // Closing it again, as on the way out after the session has
        // ended, does nothing.
        assert!(shut().is_none());

        // HUD mode opens at full 36 logical px client height, drags across
        // the metrics area, and leaves buttons interactive.
        let hud_look = WindowLook {
            hud: true,
            always_on_top: true,
            ..WindowLook::default()
        };
        let hud_open = raise(&feed, hud_look, None).expect("HUD strip opens");
        let hud_hwnd = hud_open.shell.hwnd;
        let hud_scale = hud_open.shell.scale();
        drop(hud_open);
        let (_, hud_w, hud_h) = super::open().expect("HUD open").shell.picture();
        assert_eq!((hud_h as f32 / hud_scale).round() as i32, super::HUD_HEIGHT);
        let hud_layout_w = hud_w as f32 / hud_scale;
        let hud_part = |x: f32, y: f32| {
            let mut at = POINT {
                x: (x * hud_scale) as i32,
                y: (y * hud_scale) as i32,
            };
            // SAFETY: plain calls on this thread's own window.
            unsafe {
                ClientToScreen(hud_hwnd, &mut at);
                SendMessageW(hud_hwnd, WM_NCHITTEST, 0, lparam(at.x as f32, at.y as f32)) as u32
            }
        };
        assert_eq!(hud_part(120.0, 18.0), HTCAPTION);
        assert_eq!(hud_part(120.0, 1.0), HTCAPTION);
        assert_eq!(hud_part(hud_layout_w - 16.0, 18.0), HTCLIENT);

        // Enabling Disk I/O alongside Network I/O live-widens the HUD strip so
        // both segments fit cleanly, and disabling it trims back to default.
        let hud_open = super::open().expect("HUD still open");
        let before_w = frame::client_logical_size(hud_hwnd)
            .expect("logical size")
            .0;
        assert!((before_w - 540).abs() <= 2, "initial HUD width {before_w}");
        apply_hud_items(&hud_open, true, true, true);
        let widened_w = frame::client_logical_size(hud_hwnd)
            .expect("logical size")
            .0;
        assert!(
            widened_w >= 626,
            "enabling disk should widen HUD to ~628 px, got {widened_w}"
        );
        apply_hud_items(&hud_open, true, true, false);
        let trimmed_w = frame::client_logical_size(hud_hwnd)
            .expect("logical size")
            .0;
        assert!(
            (trimmed_w - 540).abs() <= 2,
            "disabling disk should trim HUD back to ~540 px, got {trimmed_w}"
        );
        drop(hud_open);
        assert!(shut().is_some());

        // Restoring a saved narrow 540 px HUD placement when BOTH Network and
        // Disk I/O are enabled automatically widens it so Disk is never hidden.
        let both_look = WindowLook {
            hud: true,
            hud_show_temps: true,
            hud_show_net: true,
            hud_show_disk: true,
            ..WindowLook::default()
        };
        let saved_narrow = WindowPlace {
            x: 120,
            y: 80,
            width: 556,
            height: 44,
            maximized: false,
        };
        let rescued = raise(&feed, both_look, Some(saved_narrow)).expect("HUD opens");
        let rescued_w = frame::client_logical_size(rescued.shell.hwnd)
            .expect("logical size")
            .0;
        assert!(
            rescued_w >= 626,
            "saved narrow HUD with net+disk should widen to ~628 px, got {rescued_w}"
        );
        drop(rescued);
        assert!(shut().is_some());

        let _ = stop.send(());
        collector.join().expect("the runtime's thread ends");
    }
}
