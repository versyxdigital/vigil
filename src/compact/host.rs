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
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use slint::ComponentHandle;
use slint::platform::WindowEvent;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT,
    RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, PtInRect, ScreenToClient};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetKeyState, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    TrackMouseEvent,
};
use windows_sys::Win32::UI::Shell::{
    ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DefWindowProcW, DestroyMenu, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetWindowRect, HMENU, HTCAPTION, HTCLIENT, IDC_HAND, IsIconic,
    IsWindowVisible, KillTimer, LoadCursorW, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, PostMessageW, SW_HIDE, SW_MINIMIZE, SW_SHOW, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
    SetCursor, SetForegroundWindow, SetTimer, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
    WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_KEYDOWN, WM_MOUSEMOVE, WM_MOVING,
    WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCRBUTTONUP, WM_NULL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SIZE, WM_TIMER, WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_OVERLAPPEDWINDOW,
    WindowFromPoint,
};

use super::shortcuts::{self, Modifiers, Shortcut};
use super::view::{self, History};
use crate::alerts::AlertEngine;
use crate::config::{
    self, CompactCardPrefs, FlyoutPrefs, HudPrefs, ProcessSort as ConfigProcessSort,
    SparkSpan as ConfigSparkSpan, TempUnit as ConfigTempUnit, ThemeMode as ConfigThemeMode,
    WindowKind, WindowLook, WindowPlace, is_web_address,
};
use crate::frame;
use crate::history::{CAPACITY as HISTORY_CAPACITY, HistoryStore};
use crate::native::shell::{self, BarHit, FIRST_OWN_TIMER, Make, Shell, WM_MOUSELEAVE};
use crate::native::snap::{self, SnapAnchor};
use crate::native::surface;
use crate::native::ui::{
    Charts, CompactWindow, Host, ProcessSort as UiProcessSort, Theme, ThemeMode as UiThemeMode,
};
use crate::sampler::{SamplerDemand, SamplerStats};
use crate::server::probes::{ProbeResult, ProbeRunner};
use crate::snapshot::Snapshot;
use crate::supervisor::Status;
use crate::tray::{open_external, wide};
use crate::updater::UpdateManager;

const CLASS_NAME: &str = "VigilCompactWindow";
/// The window's first size and its smallest, in pixels at 100% scaling.
/// At the first, everything fits without scrolling.
const DEFAULT_SIZE: (i32, i32) = (420, 608);
const MIN_SIZE: (i32, i32) = (360, 300);
/// Default and minimum dimensions for the slim horizontal HUD strip (at 100% DPI).
/// All segment widths are multiples of 4 px for crisp scaling at 100/125/150/175/200% DPI.
const HUD_HEIGHT: i32 = 36;
const HUD_MIN_SIZE: (i32, i32) = (320, HUD_HEIGHT);
/// Comfortable client width for logo + CPU + RAM + right controls + breathing room.
const HUD_BASE_WIDTH: i32 = 288;
const HUD_GPU_WIDTH: i32 = 80;
const HUD_TEMP_WIDTH: i32 = 32;
const HUD_TEMP_WIDTH_F: i32 = 40;
const HUD_VRAM_WIDTH: i32 = 88;
const HUD_NET_WIDTH: i32 = 108;
const HUD_DISK_WIDTH: i32 = 88;
const HUD_BATTERY_WIDTH: i32 = 72;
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
/// Posted when the supervisor's public server ``Status`` changes.
const WM_SERVER_STATUS: u32 = WM_APP + 6;
/// Posted when the shared ``ProbeRunner`` commits a fresh probe sweep (so HUD
/// mode's auto-hiding Degraded Service dot stays live from background sweeps).
const WM_PROBES_REV: u32 = WM_APP + 7;
const SERVICES_TIMER: usize = FIRST_OWN_TIMER;
/// Brings the readings up to date now and then while they aren't being
/// followed live.
const PAUSED_TIMER: usize = FIRST_OWN_TIMER + 1;
/// Auto-clears transient feedback toasts (e.g. "Diagnostics copied") and
/// kills itself immediately on expiry so idle timer count stays zero.
const TOAST_TIMER: usize = FIRST_OWN_TIMER + 2;
const TOAST_FOR_MS: u32 = 2_500;
/// Lightweight poll timer active *only* while ``hud && hud_click_through`` is
/// open, enabling a zero-hook momentary ``Ctrl+Shift`` hover bypass so users
/// can drag, click, or right-click a click-through HUD strip.
const CLICK_THROUGH_BYPASS_TIMER: usize = FIRST_OWN_TIMER + 3;
const CLICK_THROUGH_BYPASS_POLL_MS: u32 = 80;

/// Virtual-key codes for modifier state queries during keyboard shortcuts.
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_LWIN: i32 = 0x5B;
const VK_RWIN: i32 = 0x5C;
/// How far ``Up`` / ``Down`` arrow keys scroll in layout pixels (matches one
/// mouse-wheel notch in ``native/shell.rs``).
const SCROLL_LINE_PX: f32 = 48.0;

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
    /// Exit HUD mode and jump to the compact Alerts or Services panel.
    OpenAlerts,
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
    /// Open the public dashboard in the browser (when serving) or Settings.
    ServerStatus,
    /// Copy a privacy-safe Markdown diagnostics summary to the clipboard.
    CopyDiagnostics,
    /// Invalidate the probe cache and run a fresh service-check sweep now.
    RecheckServices,
    /// Show the native Win32 context menu for the compact title bar or HUD strip.
    ChromeMenu,
    /// Show the native read-only action menu for a right-clicked process row.
    ProcessMenu,
    /// Copy the clicked process's name and PID to the clipboard.
    CopyProcessInfo,
    /// Reveal the clicked process's executable in Windows Explorer.
    LocateProcess,
    /// Launch Windows Task Manager from the system directory.
    OpenTaskManager,
    /// Switch the active GPU adapter (and its sparkline/HUD readout).
    SelectGpu,
    /// Expand or collapse a Disk card's I/O and filesystem drawer.
    ToggleDisk,
    /// Change the compact sparkline time span (``1m`` / ``5m`` / ``15m``).
    SparkSpan,
    /// Apply the sparkline Load/Temps toggle selected in ``TrendBar``.
    SparkTemps,
    /// Toggle sparkline temperature curves from keyboard shortcut or menu.
    ToggleSparkTemps,
    /// Re-run auto-fit window height after an inline drawer changed height.
    AutoFit,
    /// Re-enable every compact card from the empty-state banner button.
    ShowAllCards,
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
            Ask::OpenAlerts,
            Ask::SaveLook,
            Ask::Updates,
            Ask::Live,
            Ask::AlertsOpen,
            Ask::Snooze30m,
            Ask::Snooze2h,
            Ask::SnoozeResume,
            Ask::ServerStatus,
            Ask::CopyDiagnostics,
            Ask::RecheckServices,
            Ask::ChromeMenu,
            Ask::ProcessMenu,
            Ask::CopyProcessInfo,
            Ask::LocateProcess,
            Ask::OpenTaskManager,
            Ask::SelectGpu,
            Ask::ToggleDisk,
            Ask::SparkSpan,
            Ask::SparkTemps,
            Ask::ToggleSparkTemps,
            Ask::AutoFit,
            Ask::ShowAllCards,
        ]
        .into_iter()
        .find(|ask| *ask as usize == wparam)
    }
}

/// Command IDs returned by ``TrackPopupMenu(..., TPM_RETURNCMD)`` for the
/// Top Processes row right-click menu (strictly read-only inspection actions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum ProcessMenuCmd {
    CopyName = 1,
    CopyPid = 2,
    CopyNameAndPid = 3,
    OpenFileLocation = 4,
    OpenTaskManager = 5,
}

impl ProcessMenuCmd {
    fn from_id(id: u32) -> Option<ProcessMenuCmd> {
        [
            ProcessMenuCmd::CopyName,
            ProcessMenuCmd::CopyPid,
            ProcessMenuCmd::CopyNameAndPid,
            ProcessMenuCmd::OpenFileLocation,
            ProcessMenuCmd::OpenTaskManager,
        ]
        .into_iter()
        .find(|cmd| *cmd as u32 == id)
    }
}

/// Process row details queued by a Slint callback for deferred execution on
/// ``WM_ASKED`` (outside Slint's pointer dispatch).
#[derive(Clone)]
struct ProcessTarget {
    raw_name: String,
    pid: u32,
    menu_at: Option<POINT>,
}

/// Command IDs returned by ``TrackPopupMenu(..., TPM_RETURNCMD)`` for the
/// compact title bar and HUD strip right-click context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum ChromeMenuCmd {
    TogglePin = 1,
    ToggleHud = 2,
    ToggleClickThrough = 3,
    ToggleHudTemps = 4,
    ToggleHudNet = 5,
    ToggleHudDisk = 6,
    ToggleLive = 7,
    RecheckServices = 8,
    ThemeDark = 9,
    CopyDiagnostics = 10,
    OpenFull = 11,
    OpenBrowser = 12,
    OpenSettings = 13,
    HideToTray = 14,
    ToggleHudHideTaskbar = 15,
    ToggleHudVram = 16,
    ToggleHudBattery = 17,
    Opacity100 = 18,
    Opacity90 = 19,
    Opacity80 = 20,
    Opacity70 = 21,
    Opacity60 = 22,
    ToggleHudHoverBrighten = 23,
    SnapTopLeft = 24,
    SnapTopCentre = 25,
    SnapTopRight = 26,
    SnapBottomLeft = 27,
    SnapBottomCentre = 28,
    SnapBottomRight = 29,
    SparkSpan1m = 30,
    SparkSpan5m = 31,
    SparkSpan15m = 32,
    ToggleSparkTemps = 33,
    ToggleCardPlatform = 34,
    ToggleCardCpu = 35,
    ToggleCardGpu = 36,
    ToggleCardMemory = 37,
    ToggleCardDisks = 38,
    ToggleCollapseSecondaryDisks = 39,
    ToggleCardNetwork = 40,
    ToggleCardBattery = 41,
    ToggleCardServices = 42,
    ToggleCardProcesses = 43,
    ShowAllCards = 44,
    ToggleAutoFitHeight = 45,
    ToggleTrayFlyout = 46,
    ToggleFlyoutDismissOnBlur = 47,
    ThemeLight = 48,
    ThemeAuto = 49,
    TempCelsius = 50,
    TempFahrenheit = 51,
}

impl ChromeMenuCmd {
    fn from_id(id: u32) -> Option<ChromeMenuCmd> {
        [
            ChromeMenuCmd::TogglePin,
            ChromeMenuCmd::ToggleHud,
            ChromeMenuCmd::ToggleClickThrough,
            ChromeMenuCmd::ToggleHudTemps,
            ChromeMenuCmd::ToggleHudNet,
            ChromeMenuCmd::ToggleHudDisk,
            ChromeMenuCmd::ToggleLive,
            ChromeMenuCmd::RecheckServices,
            ChromeMenuCmd::ThemeDark,
            ChromeMenuCmd::CopyDiagnostics,
            ChromeMenuCmd::OpenFull,
            ChromeMenuCmd::OpenBrowser,
            ChromeMenuCmd::OpenSettings,
            ChromeMenuCmd::HideToTray,
            ChromeMenuCmd::ToggleHudHideTaskbar,
            ChromeMenuCmd::ToggleHudVram,
            ChromeMenuCmd::ToggleHudBattery,
            ChromeMenuCmd::Opacity100,
            ChromeMenuCmd::Opacity90,
            ChromeMenuCmd::Opacity80,
            ChromeMenuCmd::Opacity70,
            ChromeMenuCmd::Opacity60,
            ChromeMenuCmd::ToggleHudHoverBrighten,
            ChromeMenuCmd::SnapTopLeft,
            ChromeMenuCmd::SnapTopCentre,
            ChromeMenuCmd::SnapTopRight,
            ChromeMenuCmd::SnapBottomLeft,
            ChromeMenuCmd::SnapBottomCentre,
            ChromeMenuCmd::SnapBottomRight,
            ChromeMenuCmd::SparkSpan1m,
            ChromeMenuCmd::SparkSpan5m,
            ChromeMenuCmd::SparkSpan15m,
            ChromeMenuCmd::ToggleSparkTemps,
            ChromeMenuCmd::ToggleCardPlatform,
            ChromeMenuCmd::ToggleCardCpu,
            ChromeMenuCmd::ToggleCardGpu,
            ChromeMenuCmd::ToggleCardMemory,
            ChromeMenuCmd::ToggleCardDisks,
            ChromeMenuCmd::ToggleCollapseSecondaryDisks,
            ChromeMenuCmd::ToggleCardNetwork,
            ChromeMenuCmd::ToggleCardBattery,
            ChromeMenuCmd::ToggleCardServices,
            ChromeMenuCmd::ToggleCardProcesses,
            ChromeMenuCmd::ShowAllCards,
            ChromeMenuCmd::ToggleAutoFitHeight,
            ChromeMenuCmd::ToggleTrayFlyout,
            ChromeMenuCmd::ToggleFlyoutDismissOnBlur,
            ChromeMenuCmd::ThemeLight,
            ChromeMenuCmd::ThemeAuto,
            ChromeMenuCmd::TempCelsius,
            ChromeMenuCmd::TempFahrenheit,
        ]
        .into_iter()
        .find(|cmd| *cmd as u32 == id)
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
    status: watch::Receiver<Status>,
    active_ws: Arc<AtomicUsize>,
    stats: Arc<SamplerStats>,
    runtime: tokio::runtime::Handle,
}

impl Feed {
    /// Call on the collector's thread, inside its runtime.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        readings: watch::Receiver<Arc<Snapshot>>,
        history: Arc<HistoryStore>,
        alerts: Arc<AlertEngine>,
        probes: Arc<ProbeRunner>,
        updater: Arc<UpdateManager>,
        demand: Arc<SamplerDemand>,
        status: watch::Receiver<Status>,
        active_ws: Arc<AtomicUsize>,
        stats: Arc<SamplerStats>,
    ) -> Feed {
        Feed {
            readings,
            history,
            alerts,
            probes,
            updater,
            demand,
            status,
            active_ws,
            stats,
            runtime: tokio::runtime::Handle::current(),
        }
    }

    /// The collector's thread, for work that has to wait on it.
    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    /// Builds a privacy-safe Markdown diagnostics summary from the latest
    /// snapshot, Vigil footprint, cached probes, and recent alert incidents.
    pub fn diagnostics_markdown(&self) -> String {
        let snapshot = self.readings.borrow().clone();
        let footprint = self.stats.snapshot();
        let probes = self.probes.cached();
        let incidents = self.alerts.response(10).events;
        crate::diagnostics::build_markdown(
            &snapshot,
            &footprint,
            &probes,
            &incidents,
            env!("CARGO_PKG_VERSION"),
        )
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
    /// The task that posts ``WM_SERVER_STATUS`` when server status changes.
    status_forward: JoinHandle<()>,
    /// The task that posts ``WM_PROBES_REV`` when cached probe results update.
    probes_forward: JoinHandle<()>,
    /// Where finished service checks arrive, and the end handed to each
    /// run of them.
    checked: std_mpsc::Receiver<Vec<ProbeResult>>,
    report: std_mpsc::Sender<Vec<ProbeResult>>,
    /// Whether a run of checks is out, so a slow one isn't doubled up.
    checking: Cell<bool>,
    /// Whether the active probe sweep was triggered manually by the user so
    /// ``WM_SERVICES`` can confirm completion with a toast.
    manual_recheck: Cell<bool>,
    /// Whether readings arrived while the window was minimised and still need
    /// to be painted on restore.
    stale: Cell<bool>,
    /// Last connected WebSocket count reflected in the title-bar status hint,
    /// avoiding string allocations on paused ticks when nothing changed.
    last_ws: Cell<usize>,
    /// Screen position where a pending right-click context menu should open.
    menu_at: Cell<Option<POINT>>,
    /// Guards against re-entrant ``TrackPopupMenu`` calls inside its nested
    /// modal message loop.
    menu_open: Cell<bool>,
    /// HUD overlay preferences owned by the Win32 host (kept alongside the
    /// Slint flags so ``current_look`` never drops unsynced fields).
    hud_hide_taskbar: Cell<bool>,
    hud_opacity: Cell<u8>,
    /// Transient opacity preview while Settings' opacity slider is being
    /// dragged; never persisted to ``window.json``.
    preview_opacity: Cell<Option<u8>>,
    hud_hover_brighten: Cell<bool>,
    /// Whether the pointer is currently over the HUD strip (client or caption).
    hud_hovered: Cell<bool>,
    /// Whether ``TrackMouseEvent(TME_LEAVE | TME_NONCLIENT)`` is armed.
    watching_nc_leave: Cell<bool>,
    /// True while ``Ctrl+Shift`` momentarily lifts click-through pass-through.
    click_through_bypass: Cell<bool>,
    /// True between ``WM_ENTERSIZEMOVE`` and ``WM_EXITSIZEMOVE``.
    in_size_move: Cell<bool>,
    /// Last ``OverlayStyle`` pushed to Win32, avoiding redundant style calls.
    applied_overlay: Cell<Option<frame::OverlayStyle>>,
    /// The address a pressed link wants opened (see ``Ask::Link``).
    link: Rc<RefCell<Option<String>>>,
    /// Process row queued for a context menu, clipboard copy, or Explorer reveal.
    process_target: Rc<RefCell<Option<ProcessTarget>>>,
    /// Persisted GPU adapter selection index (clamped dynamically when rendered).
    gpu_index: Cell<u8>,
    /// Queued GPU adapter index from ``Host.select-gpu``.
    pending_gpu: Rc<Cell<Option<u8>>>,
    /// Mountpoint keys of currently expanded compact Disk cards.
    expanded_disks: RefCell<Vec<String>>,
    /// Queued Disk mountpoint toggle keys from ``Host.toggle-disk-open``.
    pending_disk_toggles: Rc<RefCell<Vec<String>>>,
    /// Queued sparkline time span from ``TrendBar`` or keyboard shortcuts.
    pending_spark_span: Rc<Cell<Option<ConfigSparkSpan>>>,
    /// Last committed sparkline temperature-curve preference (avoids redundant
    /// repaints or ``window.json`` writes when unchanged).
    spark_temps: Cell<bool>,
    /// Whether the compact window automatically fits its height to expanded
    /// cards and drawers.
    auto_fit_height: Cell<bool>,
    /// Last logical client height applied by auto-fit, avoiding redundant
    /// Win32 resizes and preserving manual vertical sizing between height shifts.
    last_auto_fit_h: Cell<Option<i32>>,
    /// Whether the compact window opens anchored beside the notification area.
    tray_flyout: Cell<bool>,
    /// Whether an unpinned tray flyout dismisses itself on focus loss.
    flyout_dismiss_on_blur: Cell<bool>,
    /// Temporarily suppresses ``WM_ACTIVATE(WA_INACTIVE)`` dismissal during
    /// window startup and internal HUD/flyout transitions.
    suppress_blur_dismiss: Cell<bool>,
    /// Active theme mode (``Dark``, ``Light``, or ``Auto``).
    theme_mode: Cell<ConfigThemeMode>,
    /// Active display temperature unit (``Celsius`` or ``Fahrenheit``).
    temp_unit: Cell<ConfigTempUnit>,
    /// Last observed Windows ``AppsUseLightTheme`` preference (``true`` = dark).
    system_dark: Cell<bool>,
    /// Queued explicit theme mode from ``Host.set-theme-mode`` (``None`` when
    /// triggered by the ``T`` shortcut, which cycles ``Dark -> Light -> Auto``).
    pending_theme: Rc<Cell<Option<ConfigThemeMode>>>,
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

thread_local! {
    static OPEN: RefCell<Option<Rc<Open>>> = const { RefCell::new(None) };
    /// True while ``Shell::create`` is constructing a window in HUD mode so
    /// the synchronous ``WM_GETMINMAXINFO`` during ``CreateWindowExW`` uses
    /// HUD track bounds before ``OPEN`` is populated.
    static CREATING_HUD: Cell<bool> = const { Cell::new(false) };
    /// Timestamp of the last blur-triggered tray-flyout dismissal, used by
    /// ``tray.rs`` to suppress an immediate reopen bounce on single-click.
    static LAST_FLYOUT_DISMISS: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Pure gating predicate for dismissing an unpinned compact tray flyout on
/// ``WM_ACTIVATE(WA_INACTIVE)``. Never dismisses pinned windows, HUD strips,
/// active drags/resizes, or windows hosting a native popup menu.
fn should_dismiss_on_blur(
    tray_flyout: bool,
    dismiss_on_blur: bool,
    hud: bool,
    pinned: bool,
    menu_open: bool,
    in_size_move: bool,
    suppressed: bool,
) -> bool {
    tray_flyout && dismiss_on_blur && !hud && !pinned && !menu_open && !in_size_move && !suppressed
}

/// Returns ``true`` when a visible compact tray flyout is currently eligible
/// to dismiss on focus loss (used by ``tray.rs`` on ``WM_LBUTTONDOWN``).
pub fn is_flyout_blur_dismissible() -> bool {
    let Some(open) = open() else {
        return false;
    };
    let hwnd = open.shell.hwnd;
    // SAFETY: plain queries on this thread's own live window.
    let visible =
        !open.shell.minimized() && unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
    visible
        && should_dismiss_on_blur(
            open.tray_flyout.get(),
            open.flyout_dismiss_on_blur.get(),
            open.ui.get_hud(),
            open.ui.get_pinned(),
            open.menu_open.get(),
            open.in_size_move.get(),
            open.suppress_blur_dismiss.get(),
        )
}

/// Returns ``true`` when an unpinned tray flyout dismissed itself on focus
/// loss within ``within``.
pub fn recently_dismissed_by_blur(within: Duration) -> bool {
    LAST_FLYOUT_DISMISS
        .get()
        .is_some_and(|at| at.elapsed() <= within)
}

/// Clears the recent blur-dismiss stamp once ``tray.rs`` has suppressed the
/// matching ``NIN_SELECT`` so an intentional subsequent click reopens at once.
pub fn clear_recent_flyout_dismiss() {
    LAST_FLYOUT_DISMISS.set(None);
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
        if open.tray_flyout.get() && !open.ui.get_hud() {
            // SAFETY: ``open.shell.hwnd`` is this thread's live window.
            unsafe { frame::anchor_flyout(open.shell.hwnd, crate::tray::tray_icon_rect()) };
            open.maybe_auto_fit(false);
        }
        return Ok(());
    }
    let look = config::window_look();
    let place = if look.hud {
        config::window_place(WindowKind::Hud)
    } else if look.tray_flyout {
        None
    } else {
        config::window_place(WindowKind::Compact)
    };
    let open = raise(feed, look, place)?;
    open.check_services();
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
        open.maybe_auto_fit(false);
        frame::bring_forward(open.shell.hwnd);
    }
    Ok(())
}

/// Toggles the compact/HUD window for the global shortcut or single-click tray
/// icon: hides (closes) it if it is currently visible and not minimised,
/// otherwise opens or restores and brings it forward.
pub fn toggle(feed: &Feed) -> Result<(), String> {
    if let Some(open) = open() {
        let hwnd = open.shell.hwnd;
        let flyout = open.tray_flyout.get() && !open.ui.get_hud();
        // SAFETY: plain queries on this thread's own live window.
        let visible = unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
        if visible {
            drop(open);
            close();
            return Ok(());
        }
        frame::bring_forward(hwnd);
        if flyout {
            // SAFETY: ``hwnd`` is this thread's live window.
            unsafe { frame::anchor_flyout(hwnd, crate::tray::tray_icon_rect()) };
            open.maybe_auto_fit(false);
        }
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

/// Ensures ``Open::menu_open`` is always cleared when a modal
/// ``TrackPopupMenu`` call returns or exits early.
struct MenuOpenGuard<'a>(&'a Cell<bool>);

impl Drop for MenuOpenGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Nesting-safe guard suppressing ``WM_ACTIVATE(WA_INACTIVE)`` flyout
/// dismissal across startup, anchoring, and HUD mode transitions.
struct SuppressBlurGuard<'a> {
    flag: &'a Cell<bool>,
    prev: bool,
}

impl<'a> SuppressBlurGuard<'a> {
    fn enter(flag: &'a Cell<bool>) -> Self {
        let prev = flag.replace(true);
        Self { flag, prev }
    }
}

impl Drop for SuppressBlurGuard<'_> {
    fn drop(&mut self) {
        self.flag.set(self.prev);
    }
}

fn config_to_ui_sort(sort: ConfigProcessSort) -> UiProcessSort {
    match sort {
        ConfigProcessSort::Cpu => UiProcessSort::Cpu,
        ConfigProcessSort::Gpu => UiProcessSort::Gpu,
        ConfigProcessSort::Memory => UiProcessSort::Memory,
    }
}

fn ui_to_config_sort(sort: UiProcessSort) -> ConfigProcessSort {
    match sort {
        UiProcessSort::Cpu => ConfigProcessSort::Cpu,
        UiProcessSort::Gpu => ConfigProcessSort::Gpu,
        UiProcessSort::Memory => ConfigProcessSort::Memory,
    }
}

fn config_to_ui_theme_mode(mode: ConfigThemeMode) -> UiThemeMode {
    match mode {
        ConfigThemeMode::Dark => UiThemeMode::Dark,
        ConfigThemeMode::Light => UiThemeMode::Light,
        ConfigThemeMode::Auto => UiThemeMode::Auto,
    }
}

fn ui_to_config_theme_mode(mode: UiThemeMode) -> ConfigThemeMode {
    match mode {
        UiThemeMode::Dark => ConfigThemeMode::Dark,
        UiThemeMode::Light => ConfigThemeMode::Light,
        UiThemeMode::Auto => ConfigThemeMode::Auto,
    }
}

/// Makes the window and puts it on the screen, showing the newest
/// readings: at ``place`` if it has been open before, looking as it was
/// left.
fn raise(feed: &Feed, look: WindowLook, place: Option<WindowPlace>) -> Result<Rc<Open>, String> {
    let (ui, surface) = surface::open(CompactWindow::new)?;
    let system_dark = crate::desktop::system_prefers_dark();
    let dark = look.resolved_dark(system_dark);
    ui.set_theme_mode(config_to_ui_theme_mode(look.theme));
    ui.global::<Theme>().set_dark(dark);
    ui.set_live(look.live);
    ui.set_pinned(look.always_on_top);
    ui.set_hud(look.hud);
    ui.global::<Charts>().set_active(!look.hud);
    ui.set_hud_click_through(look.hud_click_through);
    ui.set_hud_show_temps(look.hud_show_temps);
    ui.set_hud_show_vram(look.hud_show_vram);
    ui.set_hud_show_net(look.hud_show_net);
    ui.set_hud_show_disk(look.hud_show_disk);
    ui.set_hud_show_battery(look.hud_show_battery);
    ui.set_show_platform(look.show_platform);
    ui.set_show_cpu(look.show_cpu);
    ui.set_show_gpu(look.show_gpu);
    ui.set_show_memory(look.show_memory);
    ui.set_show_disks(look.show_disks);
    ui.set_collapse_secondary_disks(look.collapse_secondary_disks);
    ui.set_secondary_disks_open(look.secondary_disks_open);
    ui.set_show_network(look.show_network);
    ui.set_show_battery(look.show_battery);
    ui.set_show_services(look.show_services);
    ui.set_show_processes(look.show_processes);
    ui.set_cpu_cores_open(look.cpu_cores_open);
    ui.set_gpu_adapters_open(look.gpu_adapters_open);
    ui.set_gpu_selected(i32::from(look.gpu_index));
    ui.set_net_interfaces_open(look.net_interfaces_open);
    ui.set_services_open(look.services_open);
    ui.set_processes_all(look.processes_all);
    ui.set_process_sort(config_to_ui_sort(look.process_sort));
    ui.set_spark_span(view::config_to_ui_spark_span(look.spark_span));
    ui.set_spark_temps(look.spark_temps);
    ui.set_temp_unit(view::config_to_ui_temp_unit(look.temp_unit));
    let mut initial_history = History::default();
    initial_history.set_selected_gpu(usize::from(look.gpu_index));
    initial_history.set_span(look.spark_span);
    initial_history.set_temp_unit(look.temp_unit);
    let history = Rc::new(RefCell::new(initial_history));
    view::draw_from(&ui, &history);

    let (default_size, strip) = {
        let readings = feed.readings.borrow();
        if look.hud {
            (
                hud_default_size(&readings, look),
                Some(hud_strip_bounds(&readings, look)),
            )
        } else {
            (first_size(&readings, look), None)
        }
    };

    let _creating_hud = CreatingHudGuard::enter(look.hud);
    let place_for_create = if !look.hud && look.tray_flyout {
        None
    } else {
        place
    };
    // SAFETY: plain Win32 calls on this thread.
    let hwnd = unsafe {
        Shell::create_with_mode(
            &Make {
                class: CLASS_NAME,
                title: "Vigil",
                // It has no use for being maximised: the full dashboard is
                // what a big window is for, and the bar has a button for it.
                style: WS_OVERLAPPEDWINDOW & !WS_MAXIMIZEBOX,
                ex_style: if look.always_on_top { WS_EX_TOPMOST } else { 0 },
                procedure: Some(window_proc),
                place: place_for_create,
                size: default_size,
            },
            strip,
        )?
    };
    if !look.hud && look.tray_flyout {
        // SAFETY: ``hwnd`` is this thread's live hidden window.
        unsafe {
            frame::place_flyout(hwnd, crate::tray::tray_icon_rect(), default_size);
        }
    }
    frame::apply_chrome(hwnd, dark);
    if look.hud && look.hud_hide_taskbar {
        frame::set_tool_window_hidden(hwnd, true);
    }
    if look.always_on_top {
        frame::set_topmost(hwnd, true);
    }
    let link = Rc::new(RefCell::new(None));
    let process_target = Rc::new(RefCell::new(None));
    let pending_gpu = Rc::new(Cell::new(None));
    let pending_disk_toggles = Rc::new(RefCell::new(Vec::new()));
    let pending_spark_span = Rc::new(Cell::new(None));
    let pending_theme = Rc::new(Cell::new(None));
    listen(
        &ui,
        hwnd,
        &link,
        &process_target,
        &pending_gpu,
        &pending_disk_toggles,
        &pending_spark_span,
        &pending_theme,
    );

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
    let status_forward = feed.runtime.spawn({
        let mut status = feed.status.clone();
        let hwnd = hwnd as usize;
        async move {
            while status.changed().await.is_ok() {
                // SAFETY: posting to a window from another thread is allowed;
                // once the window has gone it fails and this task ends.
                if unsafe { PostMessageW(hwnd as HWND, WM_SERVER_STATUS, 0, 0) } == 0 {
                    break;
                }
            }
        }
    });
    let probes_forward = feed.runtime.spawn({
        let mut probe_rev = feed.probes.subscribe_revision();
        let hwnd = hwnd as usize;
        async move {
            while probe_rev.changed().await.is_ok() {
                // SAFETY: posting to a window from another thread is allowed;
                // once the window has gone it fails and this task ends.
                if unsafe { PostMessageW(hwnd as HWND, WM_PROBES_REV, 0, 0) } == 0 {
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
        status_forward,
        probes_forward,
        checked,
        report,
        checking: Cell::new(false),
        manual_recheck: Cell::new(false),
        stale: Cell::new(false),
        last_ws: Cell::new(usize::MAX),
        menu_at: Cell::new(None),
        menu_open: Cell::new(false),
        hud_hide_taskbar: Cell::new(look.hud_hide_taskbar),
        hud_opacity: Cell::new(config::clamp_hud_opacity(look.hud_opacity)),
        preview_opacity: Cell::new(None),
        hud_hover_brighten: Cell::new(look.hud_hover_brighten),
        hud_hovered: Cell::new(false),
        watching_nc_leave: Cell::new(false),
        click_through_bypass: Cell::new(false),
        in_size_move: Cell::new(false),
        applied_overlay: Cell::new(None),
        link,
        process_target,
        gpu_index: Cell::new(look.gpu_index),
        pending_gpu,
        expanded_disks: RefCell::new({
            #[cfg(not(test))]
            {
                config::expanded_disks()
            }
            #[cfg(test)]
            {
                Vec::new()
            }
        }),
        pending_disk_toggles,
        pending_spark_span,
        spark_temps: Cell::new(look.spark_temps),
        auto_fit_height: Cell::new(look.auto_fit_height),
        last_auto_fit_h: Cell::new(None),
        tray_flyout: Cell::new(look.tray_flyout),
        flyout_dismiss_on_blur: Cell::new(look.flyout_dismiss_on_blur),
        suppress_blur_dismiss: Cell::new(false),
        theme_mode: Cell::new(look.theme),
        temp_unit: Cell::new(look.temp_unit),
        system_dark: Cell::new(system_dark),
        pending_theme,
    });
    OPEN.set(Some(open.clone()));
    drop(_creating_hud);
    open.feed
        .demand
        .set_compact_processes(!look.hud && look.show_processes);

    open.fit();
    open.sync_hud_overlay();
    open.sync_bypass_timer();
    view::show_update(&open.ui, &open.feed.updater.snapshot());
    open.show_alerts();
    if let Some(cached) = open.feed.probes.cached_if_present() {
        view::show_services(&open.ui, &cached);
    }
    open.show_server_status();
    let initial = open.feed.readings.borrow().clone();
    let seeded = open
        .history
        .borrow_mut()
        .seed(&open.feed.history.tail(HISTORY_CAPACITY), &initial);
    if seeded {
        open.show_readings(&initial);
    } else {
        open.take_readings();
    }
    // SAFETY: a plain call on this thread's own window.
    unsafe { SetTimer(hwnd, PAUSED_TIMER, PAUSED_EVERY_MS, None) };
    {
        let _suppress = SuppressBlurGuard::enter(&open.suppress_blur_dismiss);
        frame::bring_forward(hwnd);
        if look.always_on_top {
            // Re-assert topmost after showing the window so Windows never
            // drops ``WS_EX_TOPMOST`` during initial activation.
            frame::set_topmost(hwnd, true);
        }
        if !look.hud && look.tray_flyout {
            // Re-anchor once visible so exact DWM visible-frame insets apply.
            // SAFETY: ``hwnd`` is this thread's live window.
            unsafe { frame::anchor_flyout(hwnd, crate::tray::tray_icon_rect()) };
        }
        // Run initial auto-fit after showing and anchoring so DWM visible
        // insets and taskbar-edge proximity reflect the live visible frame.
        open.maybe_auto_fit(true);
    }
    Ok(open)
}

/// The size the window opens at the first time: tall enough for every
/// visible card this machine has.
fn first_size(readings: &Snapshot, look: WindowLook) -> (i32, i32) {
    let gpu = if look.show_gpu && !view::readable_gpus(readings).is_empty() {
        GPU_CARD_HEIGHT
    } else {
        0
    };
    let battery = if look.show_battery && readings.battery.is_some() {
        BATTERY_CARD_HEIGHT
    } else {
        0
    };
    let disk_count = if !look.show_disks {
        0
    } else if look.collapse_secondary_disks {
        view::disk_cards(readings).min(2) as i32
    } else {
        view::disk_cards(readings).min(DISK_CARDS_FITTED) as i32
    };
    let disk_delta = (disk_count - 1) * DISK_CARD_HEIGHT;
    let mut height = DEFAULT_SIZE.1 + gpu + battery + disk_delta;
    if !look.show_platform {
        height -= 46 + 6;
    }
    if !look.show_cpu {
        height -= 46 + 6;
    }
    if !look.show_memory {
        height -= 55 + 6;
    }
    if !look.show_network {
        height -= 46 + 6;
    }
    if !look.show_processes {
        height -= 170;
    }
    (DEFAULT_SIZE.0, height.max(MIN_SIZE.1))
}

fn gpu_has_vram(readings: &Snapshot, selected: usize) -> bool {
    let gpus = view::readable_gpus(readings);
    let idx = view::clamped_gpu_index(selected, gpus.len());
    gpus.get(idx)
        .is_some_and(|g| g.mem.used.is_finite() && g.mem.total.is_finite() && g.mem.total > 0.0)
}

fn hud_default_size(readings: &Snapshot, look: WindowLook) -> (i32, i32) {
    let gpu = !view::readable_gpus(readings).is_empty();
    let vram = look.hud_show_vram && gpu_has_vram(readings, usize::from(look.gpu_index));
    let battery = look.hud_show_battery && readings.battery.is_some();
    let mut width = HUD_BASE_WIDTH;
    if gpu {
        width += HUD_GPU_WIDTH;
    }
    if look.hud_show_temps {
        let temp_w = if look.temp_unit == ConfigTempUnit::Fahrenheit {
            HUD_TEMP_WIDTH_F
        } else {
            HUD_TEMP_WIDTH
        };
        width += temp_w * if gpu { 2 } else { 1 };
    }
    if vram {
        width += HUD_VRAM_WIDTH;
    }
    if look.hud_show_net {
        width += HUD_NET_WIDTH;
    }
    if look.hud_show_disk {
        width += HUD_DISK_WIDTH;
    }
    if battery {
        width += HUD_BATTERY_WIDTH;
    }
    (width.max(HUD_MIN_SIZE.0), HUD_HEIGHT)
}

/// Minimum logical client width at which ``HudBar`` shows every enabled
/// segment (mirrors ``ui/compact.slint`` ``HudBar`` thresholds).
fn hud_min_fit_width(readings: &Snapshot, look: WindowLook) -> i32 {
    let gpu = !view::readable_gpus(readings).is_empty();
    let vram = look.hud_show_vram && gpu_has_vram(readings, usize::from(look.gpu_index));
    let battery = look.hud_show_battery && readings.battery.is_some();
    let temps = if look.hud_show_temps {
        if gpu { 2 } else { 1 }
    } else {
        0
    };
    let temp_slot = if look.temp_unit == ConfigTempUnit::Fahrenheit {
        36
    } else {
        28
    };
    let core = 266 + if gpu { 74 } else { 0 } + temps * temp_slot + if vram { 78 } else { 0 };
    let needed = if battery {
        core + if look.hud_show_net { 92 } else { 0 } + if look.hud_show_disk { 82 } else { 0 } + 64
    } else if look.hud_show_disk {
        core + if look.hud_show_net { 174 } else { 78 }
    } else if look.hud_show_net {
        core + 92
    } else {
        core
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
#[allow(clippy::too_many_arguments)]
fn listen(
    ui: &CompactWindow,
    hwnd: HWND,
    link: &Rc<RefCell<Option<String>>>,
    process_target: &Rc<RefCell<Option<ProcessTarget>>>,
    pending_gpu: &Rc<Cell<Option<u8>>>,
    pending_disk_toggles: &Rc<RefCell<Vec<String>>>,
    pending_spark_span: &Rc<Cell<Option<ConfigSparkSpan>>>,
    pending_theme: &Rc<Cell<Option<ConfigThemeMode>>>,
) {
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
    host.on_open_server_status(move || ask(Ask::ServerStatus));
    host.on_copy_diagnostics(move || ask(Ask::CopyDiagnostics));
    host.on_open_url({
        let link = link.clone();
        move |url| {
            *link.borrow_mut() = Some(url.to_string());
            ask(Ask::Link);
        }
    });
    host.on_recheck_services(move || ask(Ask::RecheckServices));
    host.on_set_live(move |_| ask(Ask::Live));
    host.on_set_theme_mode({
        let pending_theme = pending_theme.clone();
        move |mode| {
            pending_theme.set(Some(ui_to_config_theme_mode(mode)));
            ask(Ask::Theme);
        }
    });
    host.on_set_pinned(move |_| ask(Ask::Pin));
    host.on_set_hud(move |hud| {
        ask(if hud { Ask::EnterHud } else { Ask::LeaveHud });
    });
    host.on_open_alerts(move || ask(Ask::OpenAlerts));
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
    host.on_set_gpu_adapters_open(move |_| ask(Ask::SaveLook));
    host.on_select_gpu({
        let pending_gpu = pending_gpu.clone();
        move |index| {
            let idx = u8::try_from(index.max(0)).unwrap_or(u8::MAX);
            pending_gpu.set(Some(idx));
            ask(Ask::SelectGpu);
        }
    });
    host.on_toggle_disk_open({
        let pending_disks = pending_disk_toggles.clone();
        move |key| {
            pending_disks.borrow_mut().push(key.to_string());
            ask(Ask::ToggleDisk);
        }
    });
    host.on_set_secondary_disks_open(move |_| ask(Ask::SaveLook));
    host.on_set_net_interfaces_open(move |_| ask(Ask::SaveLook));
    host.on_set_services_open(move |_| ask(Ask::SaveLook));
    host.on_set_processes_all(move |_| ask(Ask::SaveLook));
    host.on_set_process_sort(move |_| ask(Ask::SaveLook));
    host.on_set_selected_process(move |_| ask(Ask::AutoFit));
    host.on_show_all_cards(move || ask(Ask::ShowAllCards));
    host.on_set_spark_span({
        let pending = pending_spark_span.clone();
        move |span| {
            pending.set(Some(view::ui_to_config_spark_span(span)));
            ask(Ask::SparkSpan);
        }
    });
    host.on_set_spark_temps(move |_| ask(Ask::SparkTemps));
    host.on_process_context_menu({
        let target = process_target.clone();
        move |raw_name, pid| {
            let mut cursor = POINT { x: 0, y: 0 };
            // SAFETY: plain query into a valid out-pointer on the tray thread.
            let menu_at = (unsafe { GetCursorPos(&mut cursor) } != 0).then_some(cursor);
            *target.borrow_mut() = Some(ProcessTarget {
                raw_name: raw_name.to_string(),
                pid: u32::try_from(pid).unwrap_or(0),
                menu_at,
            });
            ask(Ask::ProcessMenu);
        }
    });
    host.on_copy_process_info({
        let target = process_target.clone();
        move |raw_name, pid| {
            *target.borrow_mut() = Some(ProcessTarget {
                raw_name: raw_name.to_string(),
                pid: u32::try_from(pid).unwrap_or(0),
                menu_at: None,
            });
            ask(Ask::CopyProcessInfo);
        }
    });
    host.on_locate_process({
        let target = process_target.clone();
        move |raw_name, pid| {
            *target.borrow_mut() = Some(ProcessTarget {
                raw_name: raw_name.to_string(),
                pid: u32::try_from(pid).unwrap_or(0),
                menu_at: None,
            });
            ask(Ask::LocateProcess);
        }
    });
    host.on_open_task_manager(move || ask(Ask::OpenTaskManager));
}

/// Pure calculation of the Win32 ``OverlayStyle`` for the compact/HUD window.
/// ``layered`` depends only on configured opacity (< 100%) or click-through
/// (not on ``hovered`` or ``bypass``), so hover-to-brighten and momentary
/// bypass only adjust ``LWA_ALPHA`` / ``WS_EX_TRANSPARENT`` without thrashing
/// DWM's layered surface.
fn compute_hud_overlay(
    hud: bool,
    click_through: bool,
    bypass: bool,
    opacity: u8,
    hover_brighten: bool,
    hovered: bool,
) -> frame::OverlayStyle {
    if !hud {
        return frame::OverlayStyle::OPAQUE;
    }
    let clamped = config::clamp_hud_opacity(opacity);
    let effective_click_through = click_through && !bypass;
    let layered = click_through || clamped < config::HUD_OPACITY_MAX;
    let alpha = if !effective_click_through && hover_brighten && hovered {
        255
    } else {
        snap::opacity_to_alpha(clamped)
    };
    frame::OverlayStyle {
        layered,
        click_through: effective_click_through,
        alpha,
    }
}

/// Pure state transition for the momentary ``Ctrl+Shift`` click-through hover
/// bypass. Latches ``was_bypass`` while an active drag, capture, or popup menu
/// is in progress so releasing ``Ctrl+Shift`` mid-interaction never re-locks
/// click-through underneath the user.
fn next_bypass_state(
    was_bypass: bool,
    modifier_held: bool,
    cursor_over_hud: bool,
    latched_interaction: bool,
) -> bool {
    if latched_interaction {
        return was_bypass;
    }
    modifier_held && cursor_over_hud
}

/// Applies updated HUD overlay and segment preferences to an open compact
/// window (persisting to ``window.json``) or directly to ``window.json`` when
/// closed, mirroring the canonical values back to Settings.
pub fn set_hud_prefs(mut prefs: HudPrefs) {
    prefs.opacity = config::clamp_hud_opacity(prefs.opacity);
    let effective = match open() {
        Some(open) => {
            open.preview_opacity.set(None);
            open.apply_hud_prefs_live(prefs);
            open.remember_look();
            open.current_look().hud_prefs()
        }
        None => {
            let look = config::window_look().with_hud_prefs(prefs);
            config::remember_window_look(look);
            look.hud_prefs()
        }
    };
    crate::settings::hud_prefs_changed(effective);
}

/// Applies updated compact card visibility and auto-fit height preferences to
/// an open compact window (persisting to ``window.json``) or directly to
/// ``window.json`` when closed, mirroring the values back to Settings.
pub fn set_card_prefs(prefs: CompactCardPrefs) {
    let effective = match open() {
        Some(open) => {
            open.apply_card_prefs_live(prefs);
            open.remember_look();
            open.current_look().card_prefs()
        }
        None => {
            let look = config::window_look().with_card_prefs(prefs);
            config::remember_window_look(look);
            look.card_prefs()
        }
    };
    crate::settings::card_prefs_changed(effective);
}

/// Applies updated anchored tray-flyout preferences to an open compact window
/// (persisting to ``window.json``) or directly to ``window.json`` when closed,
/// mirroring the values back to Settings.
pub fn set_flyout_prefs(prefs: FlyoutPrefs) {
    let effective = match open() {
        Some(open) => {
            open.apply_flyout_prefs_live(prefs);
            open.remember_look();
            open.current_look().flyout_prefs()
        }
        None => {
            let look = config::window_look().with_flyout_prefs(prefs);
            config::remember_window_look(look);
            look.flyout_prefs()
        }
    };
    crate::settings::flyout_prefs_changed(effective);
}

/// Live-previews a new HUD opacity while Settings' opacity slider is dragged
/// without writing ``window.json`` on every pointer move.
pub fn preview_hud_opacity(opacity: u8) {
    if let Some(open) = open() {
        open.preview_opacity
            .set(Some(config::clamp_hud_opacity(opacity)));
        open.sync_hud_overlay();
    }
}

/// Clears any uncommitted HUD opacity slider preview (e.g. if Settings closes
/// mid-drag) and restores the persisted HUD opacity.
pub fn clear_hud_opacity_preview() {
    if let Some(open) = open()
        && open.preview_opacity.replace(None).is_some()
    {
        open.sync_hud_overlay();
    }
}

/// Toggles click-through on the horizontal HUD strip (from the tray menu or
/// dedicated global hotkey), optionally displaying a brief confirmation toast.
pub fn toggle_hud_click_through(with_toast: bool) {
    let mut prefs = match open() {
        Some(open) => open.current_look().hud_prefs(),
        None => config::window_look().hud_prefs(),
    };
    prefs.click_through = !prefs.click_through;
    let enabled = prefs.click_through;
    set_hud_prefs(prefs);
    if with_toast && let Some(open) = open() {
        let msg = match (open.ui.get_hud(), enabled) {
            (true, true) => "Click-through on · hold Ctrl+Shift to interact",
            (true, false) => "Click-through off",
            (false, true) => "HUD click-through on",
            (false, false) => "HUD click-through off",
        };
        open.show_toast(msg, false);
    }
}

/// The full dashboard changed the theme mode: follow it across Compact,
/// Settings, and ``window.json`` without echoing back to WebView2.
// A MinGW build may have no full dashboard to say so (see window_none.rs).
#[allow(dead_code)]
pub fn theme_changed(mode: ConfigThemeMode) {
    let sys_dark = crate::desktop::system_prefers_dark();
    let dark = mode.resolve(sys_dark);
    crate::settings::theme_changed(mode, dark);
    match open() {
        Some(open) => {
            open.system_dark.set(sys_dark);
            open.theme_mode.set(mode);
            open.ui.set_theme_mode(config_to_ui_theme_mode(mode));
            open.ui.global::<Theme>().set_dark(dark);
            frame::apply_chrome(open.shell.hwnd, dark);
            open.remember_look();
        }
        None => config::remember_window_look(WindowLook {
            theme: mode,
            ..config::window_look()
        }),
    }
}

/// Settings changed the theme mode: apply across Compact, Settings, WebView2,
/// and ``window.json``.
pub fn set_theme_mode(mode: ConfigThemeMode) {
    let sys_dark = crate::desktop::system_prefers_dark();
    let dark = mode.resolve(sys_dark);
    match open() {
        Some(open) => open.apply_theme_mode(mode, true),
        None => {
            config::remember_window_look(WindowLook {
                theme: mode,
                ..config::window_look()
            });
            crate::window::set_theme(mode, dark);
            crate::settings::theme_changed(mode, dark);
        }
    }
}

/// Windows broadcast a live ``WM_SETTINGCHANGE`` theme flip: update cached OS
/// theme state and repaint the compact window immediately when in ``Auto`` mode.
pub fn system_theme_changed(system_dark: bool) {
    if let Some(open) = open() {
        open.system_dark.set(system_dark);
        if open.theme_mode.get() == ConfigThemeMode::Auto {
            open.ui.global::<Theme>().set_dark(system_dark);
            frame::apply_chrome(open.shell.hwnd, system_dark);
        }
    }
}

/// The full dashboard changed the display temperature unit: follow it across
/// Compact, Settings, tray tooltip, and ``window.json`` without echoing back
/// to WebView2.
// A MinGW build may have no full dashboard to say so (see window_none.rs).
#[allow(dead_code)]
pub fn temp_unit_changed(unit: ConfigTempUnit) {
    match open() {
        Some(open) => open.apply_temp_unit(unit, true, false),
        None => {
            config::remember_window_look(WindowLook {
                temp_unit: unit,
                ..config::window_look()
            });
            crate::settings::temp_unit_changed(unit);
            crate::tray::set_temp_unit(unit);
        }
    }
}

/// Settings changed the display temperature unit: apply across Compact,
/// Settings, WebView2, tray tooltip, and ``window.json``.
pub fn set_temp_unit(unit: ConfigTempUnit) {
    match open() {
        Some(open) => open.apply_temp_unit(unit, true, true),
        None => {
            config::remember_window_look(WindowLook {
                temp_unit: unit,
                ..config::window_look()
            });
            crate::window::set_temp_unit(unit);
            crate::settings::temp_unit_changed(unit);
            crate::tray::set_temp_unit(unit);
        }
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

/// Closes the window, if it is open, and remembers where it was (preserving
/// the user's floating ``WindowKind::Compact`` placement while anchored tray
/// flyout mode is active). With it closed already this does nothing, so it is
/// safe to call again: the tray closes it as the session ends and once more on
/// the way out.
pub fn close() {
    let kind = open().and_then(|open| {
        if open.ui.get_hud() {
            Some(WindowKind::Hud)
        } else if !open.tray_flyout.get() {
            Some(WindowKind::Compact)
        } else {
            None
        }
    });
    let place = shut();
    if let (Some(kind), Some(place)) = (kind, place) {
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
    open.status_forward.abort();
    open.probes_forward.abort();
    open.shell.destroy()
}

/// Has the services checked again now, if the window is open: the list of
/// them was changed in Settings. When all checks were removed, syncs directly
/// from the empty cache and disarms ``SERVICES_TIMER`` without a redundant
/// off-thread settings read.
pub fn services_changed() {
    if let Some(open) = open() {
        if open.feed.probes.has_configured() {
            open.check_services();
        } else {
            // SAFETY: plain timer control on this thread's own live window.
            unsafe { KillTimer(open.shell.hwnd, SERVICES_TIMER) };
            let cached = open.feed.probes.cached_if_present().unwrap_or_default();
            view::show_services(&open.ui, &cached);
            open.maybe_auto_fit(false);
        }
    }
}

impl Open {
    fn current_look(&self) -> WindowLook {
        WindowLook {
            theme: self.theme_mode.get(),
            temp_unit: self.temp_unit.get(),
            live: self.ui.get_live(),
            always_on_top: self.ui.get_pinned(),
            hud: self.ui.get_hud(),
            hud_click_through: self.ui.get_hud_click_through(),
            hud_hide_taskbar: self.hud_hide_taskbar.get(),
            hud_opacity: config::clamp_hud_opacity(self.hud_opacity.get()),
            hud_hover_brighten: self.hud_hover_brighten.get(),
            hud_show_temps: self.ui.get_hud_show_temps(),
            hud_show_vram: self.ui.get_hud_show_vram(),
            hud_show_net: self.ui.get_hud_show_net(),
            hud_show_disk: self.ui.get_hud_show_disk(),
            hud_show_battery: self.ui.get_hud_show_battery(),
            show_platform: self.ui.get_show_platform(),
            show_cpu: self.ui.get_show_cpu(),
            show_gpu: self.ui.get_show_gpu(),
            show_memory: self.ui.get_show_memory(),
            show_disks: self.ui.get_show_disks(),
            collapse_secondary_disks: self.ui.get_collapse_secondary_disks(),
            secondary_disks_open: self.ui.get_secondary_disks_open(),
            show_network: self.ui.get_show_network(),
            show_battery: self.ui.get_show_battery(),
            show_services: self.ui.get_show_services(),
            show_processes: self.ui.get_show_processes(),
            auto_fit_height: self.auto_fit_height.get(),
            tray_flyout: self.tray_flyout.get(),
            flyout_dismiss_on_blur: self.flyout_dismiss_on_blur.get(),
            cpu_cores_open: self.ui.get_cpu_cores_open(),
            gpu_adapters_open: self.ui.get_gpu_adapters_open(),
            gpu_index: self.gpu_index.get(),
            net_interfaces_open: self.ui.get_net_interfaces_open(),
            services_open: self.ui.get_services_open(),
            processes_all: self.ui.get_processes_all(),
            process_sort: ui_to_config_sort(self.ui.get_process_sort()),
            spark_span: view::ui_to_config_spark_span(self.ui.get_spark_span()),
            spark_temps: self.ui.get_spark_temps(),
        }
    }

    fn remember_look(&self) {
        #[cfg(not(test))]
        config::remember_window_look(self.current_look());
    }

    fn remember_expanded_disks(&self) {
        #[cfg(not(test))]
        config::remember_expanded_disks(&self.expanded_disks.borrow());
    }

    /// Recomputes and applies the HUD strip's Win32 overlay style (opacity and
    /// click-through), skipping Win32 calls whenever the style is unchanged.
    fn sync_hud_overlay(&self) {
        let opacity = self
            .preview_opacity
            .get()
            .unwrap_or_else(|| self.hud_opacity.get());
        let style = compute_hud_overlay(
            self.ui.get_hud(),
            self.ui.get_hud_click_through(),
            self.click_through_bypass.get(),
            opacity,
            self.hud_hover_brighten.get(),
            self.hud_hovered.get(),
        );
        if self.applied_overlay.get() != Some(style) {
            frame::apply_hud_overlay(self.shell.hwnd, style);
            self.applied_overlay.set(Some(style));
        }
        let bypass = self.click_through_bypass.get();
        if self.ui.get_hud_click_through_bypass() != bypass {
            self.ui.set_hud_click_through_bypass(bypass);
        }
    }

    /// Starts the lightweight ``Ctrl+Shift`` hover-bypass timer only while
    /// ``hud && hud_click_through`` is active, and kills it immediately
    /// otherwise so idle timer overhead is zero.
    fn sync_bypass_timer(&self) {
        let active = self.ui.get_hud() && self.ui.get_hud_click_through();
        // SAFETY: plain timer control on this thread's own live window.
        unsafe {
            if active {
                SetTimer(
                    self.shell.hwnd,
                    CLICK_THROUGH_BYPASS_TIMER,
                    CLICK_THROUGH_BYPASS_POLL_MS,
                    None,
                );
            } else {
                KillTimer(self.shell.hwnd, CLICK_THROUGH_BYPASS_TIMER);
            }
        }
        if !active && self.click_through_bypass.replace(false) {
            self.sync_hud_overlay();
        }
    }

    /// Updates all HUD overlay and segment preferences on this live window
    /// without writing ``window.json`` (used by ``set_hud_prefs`` and tests).
    fn apply_hud_prefs_live(&self, prefs: HudPrefs) {
        let old_look = self.current_look();
        let hud = self.ui.get_hud();
        let was_click_through = self.ui.get_hud_click_through();
        let clamped_opacity = config::clamp_hud_opacity(prefs.opacity);

        self.ui.set_hud_click_through(prefs.click_through);
        self.hud_hide_taskbar.set(prefs.hide_taskbar);
        self.hud_opacity.set(clamped_opacity);
        self.hud_hover_brighten.set(prefs.hover_brighten);
        self.ui.set_hud_show_temps(prefs.show_temps);
        self.ui.set_hud_show_vram(prefs.show_vram);
        self.ui.set_hud_show_net(prefs.show_net);
        self.ui.set_hud_show_disk(prefs.show_disk);
        self.ui.set_hud_show_battery(prefs.show_battery);

        if hud {
            frame::set_tool_window(self.shell.hwnd, prefs.hide_taskbar);
            if prefs.click_through {
                self.hud_hovered.set(false);
                self.watching_nc_leave.set(false);
                if !was_click_through {
                    self.shell.send(WindowEvent::PointerExited);
                }
            }
        }
        self.sync_bypass_timer();
        if hud && was_click_through && !prefs.click_through {
            self.refresh_hud_hover();
            if self.hud_hovered.get() {
                self.arm_hud_hover_leave();
            }
        }
        self.sync_hud_overlay();

        let new_look = self.current_look();
        if hud {
            let readings = self.feed.readings.borrow().clone();
            let old_default = hud_default_size(&readings, old_look).0;
            let new_default = hud_default_size(&readings, new_look).0;
            if let Some((current_w, _)) = frame::client_logical_size(self.shell.hwnd)
                && let Some(target_w) = hud_resized_width(current_w, old_default, new_default)
            {
                // SAFETY: ``self.shell.hwnd`` is this thread's live window.
                unsafe {
                    frame::resize_hud_width(self.shell.hwnd, target_w, HUD_HEIGHT);
                }
                self.fit();
            }
        }
    }

    /// Updates compact card visibility, secondary-drive grouping, and auto-fit
    /// height on this live window without writing ``window.json``.
    fn apply_card_prefs_live(&self, prefs: CompactCardPrefs) {
        let was_auto_fit = self.auto_fit_height.replace(prefs.auto_fit_height);
        self.ui.set_show_platform(prefs.show_platform);
        self.ui.set_show_cpu(prefs.show_cpu);
        self.ui.set_show_gpu(prefs.show_gpu);
        self.ui.set_show_memory(prefs.show_memory);
        self.ui.set_show_disks(prefs.show_disks);
        self.ui
            .set_collapse_secondary_disks(prefs.collapse_secondary_disks);
        self.ui.set_show_network(prefs.show_network);
        self.ui.set_show_battery(prefs.show_battery);
        self.ui.set_show_services(prefs.show_services);
        self.ui.set_show_processes(prefs.show_processes);
        self.ui.invoke_forget_pointer();

        self.feed.demand.set_compact_processes(
            !self.shell.minimized() && !self.ui.get_hud() && prefs.show_processes,
        );

        let readings = self.feed.readings.borrow().clone();
        self.show_readings(&readings);
        if prefs.show_services
            && !self.ui.get_hud()
            && let Some(cached) = self.feed.probes.cached_if_present()
        {
            view::show_services(&self.ui, &cached);
        }
        if prefs.auto_fit_height {
            self.maybe_auto_fit(!was_auto_fit);
        } else {
            self.last_auto_fit_h.set(None);
        }
    }

    /// Updates anchored tray-flyout preferences on this live window without
    /// writing ``window.json``. Turning flyout mode on saves the current
    /// floating placement first and anchors beside the notification area;
    /// turning it off restores the remembered floating placement when present.
    fn apply_flyout_prefs_live(&self, prefs: FlyoutPrefs) {
        let was_flyout = self.tray_flyout.replace(prefs.tray_flyout);
        self.flyout_dismiss_on_blur.set(prefs.dismiss_on_blur);
        if was_flyout == prefs.tray_flyout || self.ui.get_hud() {
            return;
        }
        let _suppress = SuppressBlurGuard::enter(&self.suppress_blur_dismiss);
        if prefs.tray_flyout {
            #[cfg(not(test))]
            if let Some(place) = frame::placement(self.shell.hwnd) {
                config::remember_window_place(
                    WindowKind::Compact,
                    WindowPlace {
                        maximized: false,
                        ..place
                    },
                );
            }
            // SAFETY: ``self.shell.hwnd`` is this thread's live window.
            unsafe { frame::anchor_flyout(self.shell.hwnd, crate::tray::tray_icon_rect()) };
            self.fit();
            self.maybe_auto_fit(false);
        } else {
            #[cfg(not(test))]
            if let Some(saved) = config::window_place(WindowKind::Compact) {
                let readings = self.feed.readings.borrow().clone();
                let default_size = first_size(&readings, self.current_look());
                // SAFETY: ``self.shell.hwnd`` is this thread's live window.
                unsafe {
                    frame::resize_for_mode(self.shell.hwnd, Some(saved), default_size, None);
                }
                self.fit();
                self.maybe_auto_fit(true);
            }
        }
    }

    /// Resizes the compact window vertically to match its laid-out card stack
    /// when ``auto_fit_height`` is enabled, keeping the bottom edge pinned
    /// when docked near the bottom of the monitor work area or above a bottom
    /// taskbar in tray-flyout mode.
    fn maybe_auto_fit(&self, force: bool) {
        if !self.auto_fit_height.get()
            || self.ui.get_hud()
            || self.shell.minimized()
            || self.in_size_move.get()
        {
            return;
        }
        // SAFETY: plain query on this thread's own live window.
        if unsafe { IsIconic(self.shell.hwnd) != 0 || IsWindowVisible(self.shell.hwnd) == 0 } {
            return;
        }
        self.shell.sync_layout();
        let desired = self.ui.get_compact_content_height().ceil() as i32;
        if desired <= 0 {
            return;
        }
        if !force && self.last_auto_fit_h.get() == Some(desired) {
            return;
        }
        self.last_auto_fit_h.set(Some(desired));
        // SAFETY: ``self.shell.hwnd`` is this thread's live window.
        let resized = unsafe {
            let anchor_bottom = if self.tray_flyout.get() {
                frame::is_bottom_taskbar_docked(self.shell.hwnd, crate::tray::tray_icon_rect())
            } else {
                frame::is_near_bottom_edge(self.shell.hwnd)
            };
            frame::resize_client_height(self.shell.hwnd, desired, MIN_SIZE.1, anchor_bottom)
        };
        if resized {
            self.fit();
        }
    }

    /// Marks the HUD strip hovered from client-area mouse movement.
    fn note_hud_hover_client(&self) {
        if self.ui.get_hud() && !self.hud_hovered.replace(true) {
            self.sync_hud_overlay();
        }
    }

    /// Marks the HUD strip hovered from non-client (``HTCAPTION`` / resize
    /// edge) movement and arms ``WM_NCMOUSELEAVE`` tracking.
    fn note_hud_hover_nc(&self) {
        if !self.ui.get_hud() {
            return;
        }
        if !self.watching_nc_leave.replace(true) {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: self.shell.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: correctly sized structure for this thread's own window.
            unsafe { TrackMouseEvent(&mut track) };
        }
        if !self.hud_hovered.replace(true) {
            self.sync_hud_overlay();
        }
    }

    /// Re-arms Win32 mouse-leave tracking for whichever HUD region (non-client
    /// caption metrics vs client controls) the pointer currently occupies, so
    /// hover-to-brighten cannot stick at 100% after a drag, popup menu, or
    /// turning click-through off during bypass.
    fn arm_hud_hover_leave(&self) {
        if !self.ui.get_hud() || self.ui.get_hud_click_through() {
            return;
        }
        let hwnd = self.shell.hwnd;
        let mut pt = POINT::default();
        // SAFETY: plain coordinate query and ``TrackMouseEvent`` on this
        // thread's own live window.
        unsafe {
            if GetCursorPos(&mut pt) == 0 || ScreenToClient(hwnd, &mut pt) == 0 {
                return;
            }
            let scale = self.shell.scale().max(0.5);
            let over_nc = (pt.x as f32 / scale) < self.ui.get_caption_until();
            let flags = if over_nc {
                self.watching_nc_leave.set(true);
                TME_LEAVE | TME_NONCLIENT
            } else {
                TME_LEAVE
            };
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: flags,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
        }
    }

    /// Re-verifies whether the cursor is still over this window, preventing
    /// hover-brighten flicker when crossing between ``HTCAPTION`` metrics and
    /// ``HTCLIENT`` buttons and clearing stuck hover after modal menus/drags.
    fn refresh_hud_hover(&self) {
        if !self.ui.get_hud() || self.shell.minimized() {
            if self.hud_hovered.replace(false) {
                self.sync_hud_overlay();
            }
            self.watching_nc_leave.set(false);
            return;
        }
        if self.in_size_move.get() {
            return;
        }
        let over = cursor_over_window(self.shell.hwnd);
        if self.hud_hovered.replace(over) != over {
            self.sync_hud_overlay();
        }
    }

    /// Polls ``Ctrl+Shift`` (excluding ``AltGr``) while click-through HUD is
    /// active to momentarily lift ``WS_EX_TRANSPARENT`` when hovering the HUD.
    fn poll_click_through_bypass(&self) {
        if !self.ui.get_hud() || !self.ui.get_hud_click_through() {
            if self.click_through_bypass.replace(false) {
                self.sync_hud_overlay();
            }
            return;
        }
        let hwnd = self.shell.hwnd;
        // SAFETY: plain queries on this thread's own live window.
        let hidden_or_min =
            self.shell.minimized() || unsafe { IsIconic(hwnd) != 0 || IsWindowVisible(hwnd) == 0 };
        if hidden_or_min {
            if self.click_through_bypass.replace(false) {
                self.sync_hud_overlay();
            }
            return;
        }
        // SAFETY: non-blocking async key and cursor/rect queries.
        let (modifier_held, cursor_over_hud) = unsafe {
            let mods = GetAsyncKeyState(VK_CONTROL) < 0
                && GetAsyncKeyState(VK_SHIFT) < 0
                && GetAsyncKeyState(VK_MENU) >= 0;
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            let inside = GetCursorPos(&mut pt) != 0
                && GetWindowRect(hwnd, &mut rect) != 0
                && PtInRect(&rect, pt) != 0;
            (mods, inside)
        };
        let latched = self.in_size_move.get()
            || self.menu_open.get()
            || self.menu_at.get().is_some()
            || self.shell.has_capture();
        let prev = self.click_through_bypass.get();
        let next = next_bypass_state(prev, modifier_held, cursor_over_hud, latched);
        if next != prev {
            self.click_through_bypass.set(next);
            if !next {
                self.hud_hovered.set(false);
                self.watching_nc_leave.set(false);
                // Clear any button hover highlight or tooltip before
                // ``WS_EX_TRANSPARENT`` stops mouse-leave delivery.
                self.shell.send(WindowEvent::PointerExited);
            } else if cursor_over_hud {
                self.hud_hovered.set(true);
            }
            self.sync_hud_overlay();
        }
    }

    /// Tells the layout and its sparklines the scaling the window has now.
    fn fit(&self) {
        self.ui.global::<Charts>().set_scale(self.shell.scale());
        self.shell.fit();
    }

    fn apply_live(&self, live: bool, notify_settings: bool) {
        let was_live = self.ui.get_live();
        self.ui.set_live(live);
        // When resuming from the widened PAUSED pill (>= 390 px), the pill
        // shrinks from 66 px back to 26 px under a stationary cursor; drop
        // hover so its tooltip does not linger over the bare caption bar.
        if !was_live && live {
            self.shell.send(WindowEvent::PointerExited);
        }
        self.remember_look();
        if notify_settings {
            crate::settings::live_changed(live);
        }
        if live {
            // Re-seed from the shared 900-sample ring so multi-minute
            // sparklines have no pause gap, falling back to a single sample if
            // the shared ring is empty.
            self.reseed_or_take_readings();
        } else {
            // Reset the 30 s background refresh timer so pausing gives a full
            // undisturbed window immediately.
            // SAFETY: a plain call on this thread's own live window.
            unsafe { SetTimer(self.shell.hwnd, PAUSED_TIMER, PAUSED_EVERY_MS, None) };
        }
    }

    fn apply_spark_span(&self, span: ConfigSparkSpan) {
        let ui_span = view::config_to_ui_spark_span(span);
        if self.history.borrow().slots() == span.points() && self.ui.get_spark_span() == ui_span {
            return;
        }
        self.ui.set_spark_span(ui_span);
        self.history.borrow_mut().set_span(span);
        view::sync_spark_state(&self.ui, &self.history.borrow());
        view::redraw_sparklines(&self.ui);
        self.remember_look();
    }

    fn apply_spark_temps(&self, temps: bool, notify_missing: bool) {
        if temps && !self.ui.get_visible_temp_history() {
            if self.ui.get_spark_temps() {
                self.ui.set_spark_temps(false);
            }
            if notify_missing {
                let message = if self.ui.get_has_temp_history() {
                    "CPU and GPU cards are hidden"
                } else {
                    "No temperature sensors available"
                };
                self.show_toast(message, false);
            }
            return;
        }
        if self.spark_temps.replace(temps) == temps && self.ui.get_spark_temps() == temps {
            return;
        }
        self.ui.set_spark_temps(temps);
        view::redraw_sparklines(&self.ui);
        self.remember_look();
    }

    fn reseed_or_take_readings(&self) {
        let readings = self.feed.readings.borrow().clone();
        let seeded = self
            .history
            .borrow_mut()
            .seed(&self.feed.history.tail(HISTORY_CAPACITY), &readings);
        if seeded {
            if self.shell.minimized() {
                self.stale.set(true);
            } else {
                self.show_readings(&readings);
            }
        } else {
            self.take_readings();
        }
    }

    fn show_alerts(&self) {
        let response = self.feed.alerts.response(view::COMPACT_INCIDENT_LIMIT);
        view::show_alerts(&self.ui, &response);
    }

    fn show_server_status(&self) {
        let ws = self.feed.active_ws.load(Ordering::Acquire);
        self.last_ws.set(ws);
        let status = self.feed.status.borrow().clone();
        view::show_server_status(&self.ui, &status, ws);
    }

    fn show_toast(&self, text: &str, error: bool) {
        self.ui.set_toast_error(error);
        self.ui.set_toast_text(text.into());
        // SAFETY: a plain call on this thread's own live window.
        unsafe { SetTimer(self.shell.hwnd, TOAST_TIMER, TOAST_FOR_MS, None) };
    }

    fn clear_toast(&self) {
        if !self.ui.get_toast_text().is_empty() {
            self.ui.set_toast_text(slint::SharedString::default());
            self.ui.set_toast_error(false);
        }
    }

    /// Takes the newest readings: into the sparklines' history, and onto
    /// the window unless it is minimised (it catches up when it is put
    /// back).
    fn take_readings(&self) {
        let readings = self.feed.readings.borrow().clone();
        self.history
            .borrow_mut()
            .remember_at(now_unix_ms(), &readings);
        if self.shell.minimized() {
            self.stale.set(true);
        } else {
            self.show_readings(&readings);
        }
    }

    fn show_readings(&self, readings: &Snapshot) {
        self.stale.set(false);
        let expanded = self.expanded_disks.borrow();
        view::show_with_disks(&self.ui, readings, &expanded);
        drop(expanded);
        view::sync_spark_state(&self.ui, &self.history.borrow());
        view::redraw_sparklines(&self.ui);
        if !self.ui.get_hud() && self.feed.active_ws.load(Ordering::Acquire) != self.last_ws.get() {
            self.show_server_status();
        }
        if !self.ui.get_hud()
            && (self.ui.get_alerts_active_count() > 0
                || self.ui.get_alerts_muted()
                || self.ui.get_alerts_open())
        {
            self.show_alerts();
        }
        self.maybe_auto_fit(false);
    }

    /// Has the services checked on the collector's thread. The answer
    /// comes back as ``WM_SERVICES``.
    fn check_services(&self) {
        if self.checking.replace(true) {
            return;
        }
        self.ui.set_services_checking(true);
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
                // Drop hover before minimising so a tooltip on the Minimise
                // button never lingers when the window is restored later.
                self.shell.send(WindowEvent::PointerExited);
                // SAFETY: a plain call on this thread's own window.
                unsafe { ShowWindow(self.shell.hwnd, SW_MINIMIZE) };
            }
            Ask::Full => crate::tray::open_full(),
            Ask::Settings => crate::tray::open_settings(),
            Ask::Updates => crate::tray::open_updates(false),
            Ask::Live => self.apply_live(!self.ui.get_live(), true),
            Ask::AlertsOpen => {
                self.show_alerts();
                self.maybe_auto_fit(false);
            }
            Ask::Snooze30m => {
                self.feed.alerts.snooze(Duration::from_secs(30 * 60));
                self.show_alerts();
                self.maybe_auto_fit(false);
            }
            Ask::Snooze2h => {
                self.feed.alerts.snooze(Duration::from_secs(120 * 60));
                self.show_alerts();
                self.maybe_auto_fit(false);
            }
            Ask::SnoozeResume => {
                self.feed.alerts.snooze(Duration::ZERO);
                self.show_alerts();
                self.maybe_auto_fit(false);
            }
            Ask::ServerStatus => {
                let url = {
                    let status = self.feed.status.borrow();
                    status.serving.then(|| status.url.clone()).flatten()
                };
                if let Some(url) = link_to_open(url) {
                    open_external(&url);
                } else {
                    crate::tray::open_settings();
                }
            }
            Ask::CopyDiagnostics => {
                let markdown = self.feed.diagnostics_markdown();
                match crate::native::clipboard::set(&markdown) {
                    Ok(()) => self.show_toast("Diagnostics copied", false),
                    Err(why) => self.show_toast(&why, true),
                }
            }
            Ask::RecheckServices => {
                if self.checking.get() {
                    self.show_toast("Service check in progress…", false);
                } else {
                    self.manual_recheck.set(true);
                    self.feed.probes.invalidate();
                    self.check_services();
                    self.show_toast("Rechecking services…", false);
                }
            }
            Ask::ChromeMenu => self.show_chrome_menu(),
            Ask::ProcessMenu => self.show_process_menu(),
            Ask::CopyProcessInfo => {
                let target = self.process_target.borrow_mut().take();
                if let Some(target) = target
                    && let Some((text, toast)) = format_process_copy(&target.raw_name, target.pid)
                {
                    match crate::native::clipboard::set(&text) {
                        Ok(()) => self.show_toast(&toast, false),
                        Err(why) => self.show_toast(&why, true),
                    }
                }
            }
            Ask::LocateProcess => {
                let target = self.process_target.borrow_mut().take();
                if let Some(target) = target {
                    let candidates = {
                        let readings = self.feed.readings.borrow();
                        candidate_pids_for(&readings, Some(&target.raw_name), target.pid)
                    };
                    match process_image_path(&candidates) {
                        Some(path) => {
                            if let Err(why) = open_file_location(&path) {
                                self.show_toast(&why, true);
                            }
                        }
                        None => self.show_toast("Couldn't locate executable.", true),
                    }
                }
            }
            Ask::OpenTaskManager => {
                if let Err(why) = open_task_manager() {
                    self.show_toast(&why, true);
                }
            }
            Ask::Link => {
                let link = self.link.borrow_mut().take();
                if let Some(link) = link_to_open(link) {
                    open_external(&link);
                }
            }
            Ask::Theme => {
                let next = self
                    .pending_theme
                    .take()
                    .unwrap_or_else(|| self.theme_mode.get().next());
                self.apply_theme_mode(next, true);
            }
            Ask::Pin => self.apply_pin(!self.ui.get_pinned(), true),
            Ask::SaveLook => {
                // Populate expandable drawers immediately on click even when
                // readings are paused (static) or between 1 s ticks.
                if self.ui.get_cpu_cores_open()
                    || self.ui.get_gpu_adapters_open()
                    || self.ui.get_secondary_disks_open()
                    || self.ui.get_net_interfaces_open()
                {
                    let readings = self.feed.readings.borrow();
                    if self.ui.get_show_cpu() && self.ui.get_cpu_cores_open() {
                        view::show_cpu_cores(&self.ui, &readings);
                    }
                    if self.ui.get_show_gpu() && self.ui.get_gpu_adapters_open() {
                        view::show_gpu_adapters(&self.ui, &readings);
                    }
                    if self.ui.get_show_disks() && self.ui.get_secondary_disks_open() {
                        view::show_secondary_disks(&self.ui, &readings);
                    }
                    if self.ui.get_show_network() && self.ui.get_net_interfaces_open() {
                        view::show_net_interfaces(&self.ui, &readings);
                    }
                }
                self.remember_look();
                self.maybe_auto_fit(false);
            }
            Ask::AutoFit => {
                self.maybe_auto_fit(false);
            }
            Ask::ShowAllCards => {
                let current = self.current_look().card_prefs();
                let restored = CompactCardPrefs {
                    collapse_secondary_disks: current.collapse_secondary_disks,
                    auto_fit_height: current.auto_fit_height,
                    ..CompactCardPrefs::default()
                };
                set_card_prefs(restored);
            }
            Ask::SelectGpu => {
                if let Some(idx) = self.pending_gpu.take() {
                    let readings = self.feed.readings.borrow().clone();
                    let count = view::readable_gpus(&readings).len();
                    if count == 0 {
                        return;
                    }
                    let clamped = view::clamped_gpu_index(usize::from(idx), count) as u8;
                    self.gpu_index.set(clamped);
                    self.ui.set_gpu_selected(i32::from(clamped));
                    self.history
                        .borrow_mut()
                        .set_selected_gpu(usize::from(clamped));
                    view::show_gpu(&self.ui, &readings);
                    view::sync_spark_state(&self.ui, &self.history.borrow());
                    view::redraw_sparklines(&self.ui);
                    self.remember_look();
                }
            }
            Ask::SparkSpan => {
                let span = self
                    .pending_spark_span
                    .take()
                    .unwrap_or_else(|| view::ui_to_config_spark_span(self.ui.get_spark_span()));
                self.apply_spark_span(span);
            }
            Ask::SparkTemps => {
                self.apply_spark_temps(self.ui.get_spark_temps(), false);
            }
            Ask::ToggleSparkTemps => {
                self.apply_spark_temps(!self.ui.get_spark_temps(), true);
            }
            Ask::ToggleDisk => {
                let pending: Vec<String> =
                    self.pending_disk_toggles.borrow_mut().drain(..).collect();
                if !pending.is_empty() {
                    {
                        let mut expanded = self.expanded_disks.borrow_mut();
                        for raw in pending {
                            let key = raw.trim();
                            if key.is_empty() {
                                continue;
                            }
                            if let Some(pos) = expanded.iter().position(|k| k == key) {
                                expanded.remove(pos);
                            } else {
                                expanded.push(key.to_string());
                            }
                        }
                        *expanded = config::normalise_expanded_disks(&expanded);
                    }
                    let readings = self.feed.readings.borrow();
                    let expanded = self.expanded_disks.borrow();
                    view::show_disks(&self.ui, &readings, &expanded);
                    drop(expanded);
                    self.remember_expanded_disks();
                    self.maybe_auto_fit(false);
                }
            }
            Ask::EnterHud | Ask::LeaveHud => {
                self.set_hud_mode(matches!(ask, Ask::EnterHud));
            }
            Ask::OpenAlerts => {
                if self.ui.get_hud() {
                    self.set_hud_mode(false);
                }
                if self.ui.get_alerts_active_count() > 0 {
                    self.ui.set_alerts_open(true);
                    self.ui.set_scroll_y(0.0);
                    self.show_alerts();
                    self.maybe_auto_fit(false);
                } else {
                    if !self.ui.get_show_services() {
                        let mut prefs = self.current_look().card_prefs();
                        prefs.show_services = true;
                        set_card_prefs(prefs);
                    }
                    self.ui.set_services_open(true);
                    self.remember_look();
                    self.maybe_auto_fit(false);
                    surface::tick();
                    self.ui.invoke_scroll_to_edge(true);
                }
                frame::bring_forward(self.shell.hwnd);
            }
        }
    }

    fn set_hud_mode(&self, now_hud: bool) {
        if self.ui.get_hud() == now_hud {
            return;
        }
        let _suppress = SuppressBlurGuard::enter(&self.suppress_blur_dismiss);
        let hwnd = self.shell.hwnd;
        let previous_kind = if now_hud {
            (!self.tray_flyout.get()).then_some(WindowKind::Compact)
        } else {
            Some(WindowKind::Hud)
        };
        if let Some(previous_kind) = previous_kind
            && let Some(place) = frame::placement(hwnd)
        {
            config::remember_window_place(
                previous_kind,
                WindowPlace {
                    maximized: false,
                    ..place
                },
            );
        }
        self.ui.set_hud(now_hud);
        self.ui.global::<Charts>().set_active(!now_hud);
        self.hud_hovered.set(false);
        self.watching_nc_leave.set(false);
        self.click_through_bypass.set(false);
        self.feed
            .demand
            .set_compact_processes(!now_hud && self.ui.get_show_processes());
        self.remember_look();
        let target_kind = if now_hud {
            WindowKind::Hud
        } else {
            WindowKind::Compact
        };
        let readings = self.feed.readings.borrow().clone();
        let look = self.current_look();
        let (default_size, strip) = if now_hud {
            (
                hud_default_size(&readings, look),
                Some(hud_strip_bounds(&readings, look)),
            )
        } else {
            (first_size(&readings, look), None)
        };
        let want_tool = now_hud && self.hud_hide_taskbar.get();
        let need_tool_swap = frame::tool_window_differs(hwnd, want_tool);
        // SAFETY: ``hwnd`` is this thread's live window.
        let (was_visible, was_foreground) =
            unsafe { (IsWindowVisible(hwnd) != 0, GetForegroundWindow() == hwnd) };
        let hid_for_swap = need_tool_swap && was_visible;
        if hid_for_swap {
            // Hide once before swapping ``WS_EX_TOOLWINDOW`` and resizing so
            // Explorer updates the taskbar cleanly with zero intermediate size
            // or taskbar-button flicker.
            // SAFETY: plain call on this thread's own live window.
            unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
        if need_tool_swap {
            frame::set_tool_window_hidden(hwnd, want_tool);
        }
        // SAFETY: ``hwnd`` is this thread's live window.
        unsafe {
            if !now_hud && self.tray_flyout.get() {
                frame::place_flyout(hwnd, crate::tray::tray_icon_rect(), default_size);
            } else {
                frame::resize_for_mode(
                    hwnd,
                    config::window_place(target_kind),
                    default_size,
                    strip,
                );
            }
        }
        self.sync_bypass_timer();
        self.sync_hud_overlay();
        if hid_for_swap {
            let activate = was_foreground && !(now_hud && self.ui.get_hud_click_through());
            // SAFETY: plain calls on this thread's own live window.
            unsafe {
                ShowWindow(hwnd, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
                if activate {
                    SetForegroundWindow(hwnd);
                }
            }
        }
        if !now_hud && self.tray_flyout.get() {
            // Re-anchor once visible so exact DWM insets apply.
            // SAFETY: ``hwnd`` is this thread's live window.
            unsafe { frame::anchor_flyout(hwnd, crate::tray::tray_icon_rect()) };
        }
        if self.ui.get_pinned() {
            frame::set_topmost(hwnd, true);
        }
        self.ui.invoke_forget_pointer();
        self.fit();
        if !now_hud {
            self.show_readings(&readings);
            self.show_server_status();
            self.show_alerts();
            if let Some(cached) = self.feed.probes.cached_if_present() {
                view::show_services(&self.ui, &cached);
            }
            if self.feed.probes.has_configured() {
                self.check_services();
            } else {
                // SAFETY: plain timer control on this thread's own live window.
                unsafe { KillTimer(self.shell.hwnd, SERVICES_TIMER) };
            }
            self.maybe_auto_fit(true);
            // Flush Slint change trackers immediately so ``scroll-max`` and
            // clamped ``scroll-y`` reflect the restored compact size before
            // any queued ``WM_KEYDOWN`` arrives ahead of ``WM_PAINT``.
            surface::tick();
        }
    }

    fn apply_theme_mode(&self, mode: ConfigThemeMode, persist: bool) {
        let sys_dark = crate::desktop::system_prefers_dark();
        let dark = mode.resolve(sys_dark);
        self.system_dark.set(sys_dark);
        self.theme_mode.set(mode);
        self.ui.set_theme_mode(config_to_ui_theme_mode(mode));
        self.ui.global::<Theme>().set_dark(dark);
        if persist {
            self.remember_look();
        }
        frame::apply_chrome(self.shell.hwnd, dark);
        crate::window::set_theme(mode, dark);
        crate::settings::theme_changed(mode, dark);
    }

    fn apply_temp_unit(&self, unit: ConfigTempUnit, persist: bool, notify_window: bool) {
        let old_look = self.current_look();
        if unit == old_look.temp_unit {
            return;
        }
        self.temp_unit.set(unit);
        self.ui.set_temp_unit(view::config_to_ui_temp_unit(unit));
        self.history.borrow_mut().set_temp_unit(unit);
        let readings = self.feed.readings.borrow().clone();
        self.show_readings(&readings);
        let new_look = self.current_look();
        if self.ui.get_hud() {
            let old_default = hud_default_size(&readings, old_look).0;
            let new_default = hud_default_size(&readings, new_look).0;
            if let Some((current_w, _)) = frame::client_logical_size(self.shell.hwnd)
                && let Some(target_w) = hud_resized_width(current_w, old_default, new_default)
            {
                // SAFETY: ``self.shell.hwnd`` is this thread's live window.
                unsafe {
                    frame::resize_hud_width(self.shell.hwnd, target_w, HUD_HEIGHT);
                }
                self.fit();
            }
        }
        if persist {
            self.remember_look();
        }
        if notify_window {
            crate::window::set_temp_unit(unit);
        }
        crate::settings::temp_unit_changed(unit);
        crate::tray::set_temp_unit(unit);
    }

    fn apply_pin(&self, pinned: bool, persist: bool) {
        self.ui.set_pinned(pinned);
        frame::set_topmost(self.shell.hwnd, pinned);
        if persist {
            self.remember_look();
        }
    }

    /// Coalesces right-click / keyboard context-menu requests so rapid clicks
    /// cannot queue duplicate ``Ask::ChromeMenu`` posts or re-enter an already
    /// open ``TrackPopupMenu`` loop.
    fn queue_chrome_menu(&self, pt: POINT) {
        if self.menu_open.get() || self.shell.minimized() {
            return;
        }
        // SAFETY: plain query on this thread's own live window.
        if unsafe { IsIconic(self.shell.hwnd) != 0 || IsWindowVisible(self.shell.hwnd) == 0 } {
            return;
        }
        let first = self.menu_at.replace(Some(pt)).is_none();
        if first {
            // SAFETY: posting to this thread's own live window.
            unsafe { PostMessageW(self.shell.hwnd, WM_ASKED, Ask::ChromeMenu as WPARAM, 0) };
        }
    }

    /// Opens the native Win32 context menu for the compact title bar or HUD
    /// strip, ensuring no ``RefCell`` borrows are held across the nested modal
    /// loop and re-checking window liveness before acting on the selection.
    fn show_chrome_menu(&self) {
        let hwnd = self.shell.hwnd;
        // SAFETY: plain query on this thread's own live window.
        if self.shell.minimized() || unsafe { IsIconic(hwnd) != 0 } || self.menu_open.replace(true)
        {
            self.menu_at.set(None);
            return;
        }
        let _guard = MenuOpenGuard(&self.menu_open);

        let look = self.current_look();
        let system_dark = crate::desktop::system_prefers_dark();
        self.system_dark.set(system_dark);
        let has_temp_history = self.ui.get_visible_temp_history();
        let browser_ready = can_open_browser(&self.feed.status.borrow());
        let ct_hotkey = crate::tray::active_click_through_hotkey();
        let pt = self.menu_at.take().unwrap_or_else(|| {
            let mut cursor = POINT { x: 0, y: 0 };
            // SAFETY: plain query into a valid out-pointer.
            unsafe { GetCursorPos(&mut cursor) };
            cursor
        });
        // Clear Slint hover state so no title-bar tooltip lingers behind the menu.
        self.shell.send(WindowEvent::PointerExited);

        // SAFETY: ``hwnd`` is this thread's live window and no ``RefCell``
        // borrow is held across ``TrackPopupMenu``.
        let chosen = unsafe {
            popup_chrome_menu(
                hwnd,
                pt,
                look,
                system_dark,
                has_temp_history,
                browser_ready,
                ct_hotkey.as_deref(),
            )
        };
        drop(_guard);
        // Re-check liveness: ``close`` or ``WM_ENDSESSION`` may have run inside
        // ``TrackPopupMenu``'s nested message loop.
        let Some(current) = open().filter(|o| o.shell.hwnd == hwnd) else {
            return;
        };
        // Re-synchronise hover-brighten and click-through bypass right after
        // the modal popup returns (even if dismissed with Esc / outside click),
        // re-arming leave tracking if the cursor still rests on the HUD.
        current.refresh_hud_hover();
        if current.hud_hovered.get() {
            current.arm_hud_hover_leave();
        }
        current.poll_click_through_bypass();
        if let Some(cmd) = chosen {
            current.run_chrome_menu_cmd(cmd);
        }
    }

    fn snap_hud(&self, anchor: SnapAnchor) {
        // SAFETY: ``self.shell.hwnd`` is this thread's live window.
        unsafe { frame::snap_to_anchor(self.shell.hwnd, anchor) };
        if let Some(place) = frame::placement(self.shell.hwnd) {
            let kind = if self.ui.get_hud() {
                WindowKind::Hud
            } else {
                WindowKind::Compact
            };
            config::remember_window_place(
                kind,
                WindowPlace {
                    maximized: false,
                    ..place
                },
            );
        }
    }

    fn run_chrome_menu_cmd(&self, cmd: ChromeMenuCmd) {
        let update_hud_prefs = |mutate: fn(&mut HudPrefs)| {
            let mut prefs = self.current_look().hud_prefs();
            mutate(&mut prefs);
            set_hud_prefs(prefs);
        };
        let update_card_prefs = |mutate: fn(&mut CompactCardPrefs)| {
            let mut prefs = self.current_look().card_prefs();
            mutate(&mut prefs);
            set_card_prefs(prefs);
        };
        match cmd {
            ChromeMenuCmd::TogglePin => self.asked(Ask::Pin),
            ChromeMenuCmd::ToggleHud => self.set_hud_mode(!self.ui.get_hud()),
            ChromeMenuCmd::ToggleClickThrough => toggle_hud_click_through(true),
            ChromeMenuCmd::ToggleHudHideTaskbar => {
                update_hud_prefs(|p| p.hide_taskbar = !p.hide_taskbar);
            }
            ChromeMenuCmd::ToggleHudTemps => {
                update_hud_prefs(|p| p.show_temps = !p.show_temps);
            }
            ChromeMenuCmd::ToggleHudVram => {
                update_hud_prefs(|p| p.show_vram = !p.show_vram);
            }
            ChromeMenuCmd::ToggleHudNet => {
                update_hud_prefs(|p| p.show_net = !p.show_net);
            }
            ChromeMenuCmd::ToggleHudDisk => {
                update_hud_prefs(|p| p.show_disk = !p.show_disk);
            }
            ChromeMenuCmd::ToggleHudBattery => {
                update_hud_prefs(|p| p.show_battery = !p.show_battery);
            }
            ChromeMenuCmd::Opacity100 => update_hud_prefs(|p| p.opacity = 100),
            ChromeMenuCmd::Opacity90 => update_hud_prefs(|p| p.opacity = 90),
            ChromeMenuCmd::Opacity80 => update_hud_prefs(|p| p.opacity = 80),
            ChromeMenuCmd::Opacity70 => update_hud_prefs(|p| p.opacity = 70),
            ChromeMenuCmd::Opacity60 => update_hud_prefs(|p| p.opacity = 60),
            ChromeMenuCmd::ToggleHudHoverBrighten => {
                update_hud_prefs(|p| p.hover_brighten = !p.hover_brighten);
            }
            ChromeMenuCmd::SnapTopLeft => self.snap_hud(SnapAnchor::TopLeft),
            ChromeMenuCmd::SnapTopCentre => self.snap_hud(SnapAnchor::TopCentre),
            ChromeMenuCmd::SnapTopRight => self.snap_hud(SnapAnchor::TopRight),
            ChromeMenuCmd::SnapBottomLeft => self.snap_hud(SnapAnchor::BottomLeft),
            ChromeMenuCmd::SnapBottomCentre => self.snap_hud(SnapAnchor::BottomCentre),
            ChromeMenuCmd::SnapBottomRight => self.snap_hud(SnapAnchor::BottomRight),
            ChromeMenuCmd::SparkSpan1m => self.apply_spark_span(ConfigSparkSpan::OneMinute),
            ChromeMenuCmd::SparkSpan5m => self.apply_spark_span(ConfigSparkSpan::FiveMinutes),
            ChromeMenuCmd::SparkSpan15m => self.apply_spark_span(ConfigSparkSpan::FifteenMinutes),
            ChromeMenuCmd::ToggleSparkTemps => {
                self.apply_spark_temps(!self.ui.get_spark_temps(), true);
            }
            ChromeMenuCmd::ToggleCardPlatform => {
                update_card_prefs(|p| p.show_platform = !p.show_platform);
            }
            ChromeMenuCmd::ToggleCardCpu => {
                update_card_prefs(|p| p.show_cpu = !p.show_cpu);
            }
            ChromeMenuCmd::ToggleCardGpu => {
                update_card_prefs(|p| p.show_gpu = !p.show_gpu);
            }
            ChromeMenuCmd::ToggleCardMemory => {
                update_card_prefs(|p| p.show_memory = !p.show_memory);
            }
            ChromeMenuCmd::ToggleCardDisks => {
                update_card_prefs(|p| p.show_disks = !p.show_disks);
            }
            ChromeMenuCmd::ToggleCollapseSecondaryDisks => {
                update_card_prefs(|p| p.collapse_secondary_disks = !p.collapse_secondary_disks);
            }
            ChromeMenuCmd::ToggleCardNetwork => {
                update_card_prefs(|p| p.show_network = !p.show_network);
            }
            ChromeMenuCmd::ToggleCardBattery => {
                update_card_prefs(|p| p.show_battery = !p.show_battery);
            }
            ChromeMenuCmd::ToggleCardServices => {
                update_card_prefs(|p| p.show_services = !p.show_services);
            }
            ChromeMenuCmd::ToggleCardProcesses => {
                update_card_prefs(|p| p.show_processes = !p.show_processes);
            }
            ChromeMenuCmd::ShowAllCards => self.asked(Ask::ShowAllCards),
            ChromeMenuCmd::ToggleAutoFitHeight => {
                update_card_prefs(|p| p.auto_fit_height = !p.auto_fit_height);
            }
            ChromeMenuCmd::ToggleTrayFlyout => {
                let mut prefs = self.current_look().flyout_prefs();
                prefs.tray_flyout = !prefs.tray_flyout;
                set_flyout_prefs(prefs);
            }
            ChromeMenuCmd::ToggleFlyoutDismissOnBlur => {
                let mut prefs = self.current_look().flyout_prefs();
                prefs.dismiss_on_blur = !prefs.dismiss_on_blur;
                set_flyout_prefs(prefs);
            }
            ChromeMenuCmd::ToggleLive => {
                let next = !self.ui.get_live();
                self.apply_live(next, true);
                if self.ui.get_hud() {
                    self.show_toast(
                        if next {
                            "Live readings resumed"
                        } else {
                            "Readings paused"
                        },
                        false,
                    );
                }
            }
            ChromeMenuCmd::RecheckServices => self.asked(Ask::RecheckServices),
            ChromeMenuCmd::ThemeDark => self.apply_theme_mode(ConfigThemeMode::Dark, true),
            ChromeMenuCmd::ThemeLight => self.apply_theme_mode(ConfigThemeMode::Light, true),
            ChromeMenuCmd::ThemeAuto => self.apply_theme_mode(ConfigThemeMode::Auto, true),
            ChromeMenuCmd::TempCelsius => self.apply_temp_unit(ConfigTempUnit::Celsius, true, true),
            ChromeMenuCmd::TempFahrenheit => {
                self.apply_temp_unit(ConfigTempUnit::Fahrenheit, true, true)
            }
            ChromeMenuCmd::CopyDiagnostics => self.asked(Ask::CopyDiagnostics),
            ChromeMenuCmd::OpenFull => crate::tray::open_full(),
            ChromeMenuCmd::OpenBrowser => {
                let url = {
                    let status = self.feed.status.borrow();
                    status.serving.then(|| status.url.clone()).flatten()
                };
                if let Some(url) = link_to_open(url) {
                    open_external(&url);
                }
            }
            ChromeMenuCmd::OpenSettings => crate::tray::open_settings(),
            ChromeMenuCmd::HideToTray => close(),
        }
    }

    /// Opens the native Win32 right-click action menu for a Top Processes row
    /// (strictly read-only inspection actions: copy, locate in Explorer, or
    /// open Task Manager).
    fn show_process_menu(&self) {
        let hwnd = self.shell.hwnd;
        let Some(target) = self.process_target.borrow_mut().take() else {
            return;
        };
        // SAFETY: plain query on this thread's own live window.
        if self.shell.minimized()
            || self.ui.get_hud()
            || unsafe { IsIconic(hwnd) != 0 }
            || self.menu_open.replace(true)
        {
            return;
        }
        let _guard = MenuOpenGuard(&self.menu_open);

        let candidates = {
            let readings = self.feed.readings.borrow();
            candidate_pids_for(&readings, Some(&target.raw_name), target.pid)
        };
        let exe_path = process_image_path(&candidates);
        let pt = target.menu_at.unwrap_or_else(|| {
            let mut cursor = POINT { x: 0, y: 0 };
            // SAFETY: plain query into a valid out-pointer.
            unsafe { GetCursorPos(&mut cursor) };
            cursor
        });
        self.shell.send(WindowEvent::PointerExited);

        // SAFETY: ``hwnd`` is this thread's live window and no ``RefCell``
        // borrow is held across ``TrackPopupMenu``.
        let chosen = unsafe {
            popup_process_menu(hwnd, pt, &target.raw_name, target.pid, exe_path.is_some())
        };
        drop(_guard);
        let Some(cmd) = chosen else {
            return;
        };
        // Re-check liveness after the nested modal menu loop.
        let Some(current) = open().filter(|o| o.shell.hwnd == hwnd) else {
            return;
        };
        match cmd {
            ProcessMenuCmd::CopyName => {
                let name = target.raw_name.trim();
                if !name.is_empty() {
                    let toast = format!("Copied {}", truncate_label(name, 28));
                    match crate::native::clipboard::set(name) {
                        Ok(()) => current.show_toast(&toast, false),
                        Err(why) => current.show_toast(&why, true),
                    }
                }
            }
            ProcessMenuCmd::CopyPid => {
                if target.pid > 0 {
                    let text = target.pid.to_string();
                    let toast = format!("Copied PID {}", target.pid);
                    match crate::native::clipboard::set(&text) {
                        Ok(()) => current.show_toast(&toast, false),
                        Err(why) => current.show_toast(&why, true),
                    }
                }
            }
            ProcessMenuCmd::CopyNameAndPid => {
                if let Some((text, toast)) = format_process_copy(&target.raw_name, target.pid) {
                    match crate::native::clipboard::set(&text) {
                        Ok(()) => current.show_toast(&toast, false),
                        Err(why) => current.show_toast(&why, true),
                    }
                }
            }
            ProcessMenuCmd::OpenFileLocation => match exe_path {
                Some(path) => {
                    if let Err(why) = open_file_location(&path) {
                        current.show_toast(&why, true);
                    }
                }
                None => current.show_toast("Couldn't locate executable.", true),
            },
            ProcessMenuCmd::OpenTaskManager => {
                if let Err(why) = open_task_manager() {
                    current.show_toast(&why, true);
                }
            }
        }
    }
}

/// Truncates ``text`` cleanly on Unicode scalar boundaries to at most
/// ``max_chars`` characters (appending ``…`` when shortened).
fn truncate_label(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push('…');
    out
}

/// Sanitises dynamic text for Win32 ``AppendMenuW`` labels: doubles ``&`` so
/// ampersands render literally rather than creating underlined mnemonics, and
/// strips control/tab characters so process names cannot forge accelerator
/// columns.
fn escape_menu_label(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&&"),
            '\t' | '\r' | '\n' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Formats ``(clipboard_text, toast_message)`` for copying a process's name
/// and PID, returning ``None`` if neither is available.
fn format_process_copy(raw_name: &str, pid: u32) -> Option<(String, String)> {
    let name = raw_name.trim();
    match (!name.is_empty(), pid > 0) {
        (true, true) => Some((
            format!("{name} (PID {pid})"),
            format!("Copied {} (PID {pid})", truncate_label(name, 22)),
        )),
        (true, false) => Some((
            name.to_string(),
            format!("Copied {}", truncate_label(name, 28)),
        )),
        (false, true) => Some((format!("PID {pid}"), format!("Copied PID {pid}"))),
        (false, false) => None,
    }
}

/// Builds a deduplicated, ordered list of candidate PIDs to inspect for a
/// process row: the clicked ``pid`` first, followed by cached ``member_pids``
/// from the latest snapshot. When ``raw_name`` is non-empty, entries are
/// matched strictly by name so a recycled PID never pulls in another process's
/// sibling PIDs; PID matching is used only when no name was supplied.
fn candidate_pids_for(snapshot: &Snapshot, raw_name: Option<&str>, pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut push = |id: u32| {
        if id != 0 && !out.contains(&id) {
            out.push(id);
        }
    };
    push(pid);
    let target_name = raw_name.map(str::trim).filter(|s| !s.is_empty());
    let matches_entry = |name: &str, entry_pid: u32, members: &[u32]| match target_name {
        Some(target) => name == target,
        None => pid != 0 && (entry_pid == pid || members.contains(&pid)),
    };
    for p in &snapshot.processes_by_cpu {
        if matches_entry(&p.name, p.pid, &p.member_pids) {
            push(p.pid);
            for &m in &p.member_pids {
                push(m);
            }
        }
    }
    for p in snapshot
        .processes_by_gpu
        .iter()
        .chain(snapshot.processes.iter())
    {
        if matches_entry(&p.name, p.pid, &p.member_pids) {
            push(p.pid);
            for &m in &p.member_pids {
                push(m);
            }
        }
    }
    out
}

/// Strips Win32 extended-length path prefixes (``\\?\UNC\`` -> ``\\``,
/// ``\\?\`` -> bare drive path) so Explorer and Shell APIs accept the path.
fn normalise_win32_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned = if let Some(unc) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        trimmed.to_string()
    };
    (!cleaned.is_empty()).then(|| PathBuf::from(cleaned))
}

/// Resolves the full executable path for the first readable PID in ``pids``
/// using the minimum-privilege ``PROCESS_QUERY_LIMITED_INFORMATION`` access
/// right (strictly read-only).
fn process_image_path(pids: &[u32]) -> Option<PathBuf> {
    for &pid in pids {
        if pid == 0 {
            continue;
        }
        if let Some(path) = query_pid_image_path(pid) {
            return Some(path);
        }
    }
    None
}

fn query_pid_image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: ``OpenProcess`` with ``PROCESS_QUERY_LIMITED_INFORMATION`` is
    // strictly read-only; the returned handle is closed via ``HandleGuard``.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            // SAFETY: owns the valid process handle returned by ``OpenProcess``.
            unsafe { CloseHandle(self.0) };
        }
    }
    let _guard = HandleGuard(handle);

    let mut cap: usize = 512;
    loop {
        let mut buf = vec![0u16; cap];
        let mut len = buf.len() as u32;
        // SAFETY: ``handle`` is valid and ``buf`` has ``len`` UTF-16 elements.
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
        if ok != 0 {
            let used = (len as usize).min(buf.len());
            let raw = String::from_utf16_lossy(&buf[..used]);
            return normalise_win32_path(&raw);
        }
        // SAFETY: reads thread-local Win32 error immediately after failure.
        if unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER && cap < 4096 {
            cap = (cap * 2).min(4096);
            continue;
        }
        return None;
    }
}

/// Opens Windows Explorer with ``path`` selected via Shell PIDLs
/// (``ILCreateFromPathW`` + ``SHOpenFolderAndSelectItems``), avoiding any
/// command-line parsing or argument-injection surface.
fn open_file_location(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !path.is_file() {
        return Err("Couldn't locate executable.".into());
    }
    let wide_path = wide(path.as_os_str());
    // SAFETY: called on the tray thread where COM STA is initialised by
    // ``ComGuard::init()`` in ``src/tray.rs``; ``wide_path`` is NUL-terminated
    // and ``pidl`` is freed via ``ILFree`` before returning.
    unsafe {
        let pidl = ILCreateFromPathW(wide_path.as_ptr());
        if pidl.is_null() {
            return Err("Couldn't open file location.".into());
        }
        let hr = SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0);
        ILFree(pidl);
        if hr < 0 {
            return Err("Couldn't open file location.".into());
        }
    }
    Ok(())
}

/// Launches Windows Task Manager from the OS system directory
/// (``GetSystemDirectoryW`` -> ``Taskmgr.exe``) via ``ShellExecuteW`` so it
/// never depends on ``PATH`` and handles UAC elevation cleanly.
fn open_task_manager() -> Result<(), String> {
    let mut buf = vec![0u16; 260];
    // SAFETY: ``buf`` has capacity ``buf.len()`` UTF-16 units.
    let mut len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        // SAFETY: ``buf`` was resized to hold ``len`` UTF-16 units plus NUL.
        len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    }
    if len == 0 || len >= buf.len() {
        return Err("Couldn't open Task Manager.".into());
    }
    let exe = PathBuf::from(String::from_utf16_lossy(&buf[..len])).join("Taskmgr.exe");
    if !exe.is_file() {
        return Err("Couldn't open Task Manager.".into());
    }
    let op = wide("open");
    let file = wide(exe.as_os_str());
    // SAFETY: ``op`` and ``file`` are NUL-terminated UTF-16 strings.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if result <= 32 {
        return Err("Couldn't open Task Manager.".into());
    }
    Ok(())
}

/// Builds and displays the native Win32 read-only process row context menu,
/// returning the selected ``ProcessMenuCmd`` (or ``None`` if dismissed).
///
/// # Safety
/// Must be called on the tray thread with ``hwnd`` live and no thread-local
/// ``RefCell`` borrowed.
unsafe fn popup_process_menu(
    hwnd: HWND,
    pt: POINT,
    raw_name: &str,
    pid: u32,
    can_locate: bool,
) -> Option<ProcessMenuCmd> {
    let clean_name = raw_name.trim();
    let display = escape_menu_label(&truncate_label(clean_name, 32));
    let copy_name_label = if display.is_empty() {
        "Copy name".to_string()
    } else {
        format!("Copy name ({display})")
    };
    let copy_pid_label = if pid > 0 {
        format!("Copy PID ({pid})")
    } else {
        "Copy PID".to_string()
    };
    // SAFETY (caller): plain Win32 menu calls on this thread's live window;
    // every string buffer outlives its ``AppendMenuW`` call.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        let add = |flags, id: ProcessMenuCmd, label: &str| {
            let text = wide(label);
            AppendMenuW(menu, MF_STRING | flags, id as usize, text.as_ptr());
        };

        add(
            if clean_name.is_empty() { MF_GRAYED } else { 0 },
            ProcessMenuCmd::CopyName,
            &copy_name_label,
        );
        add(
            if pid == 0 { MF_GRAYED } else { 0 },
            ProcessMenuCmd::CopyPid,
            &copy_pid_label,
        );
        add(
            if clean_name.is_empty() && pid == 0 {
                MF_GRAYED
            } else {
                0
            },
            ProcessMenuCmd::CopyNameAndPid,
            "Copy name && PID",
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        add(
            if can_locate { 0 } else { MF_GRAYED },
            ProcessMenuCmd::OpenFileLocation,
            "Open file location",
        );
        add(0, ProcessMenuCmd::OpenTaskManager, "Open Task Manager");

        SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        u32::try_from(picked).ok().and_then(ProcessMenuCmd::from_id)
    }
}

/// Returns true when the public server is running with a valid HTTP(S) URL
/// that can be opened in the default browser.
fn can_open_browser(status: &Status) -> bool {
    status.serving && status.url.as_deref().is_some_and(is_web_address)
}

/// Returns true when a client-area right-click falls inside the live window
/// bounds and targets either the HUD strip or the compact title bar.
fn is_chrome_client_click(pt: POINT, client: RECT, hud: bool, bar_height: f32, scale: f32) -> bool {
    if pt.x < 0 || pt.x >= client.right || pt.y < 0 || pt.y >= client.bottom {
        return false;
    }
    hud || (pt.y as f32 / scale.max(0.5)) < bar_height
}

/// Returns true when ``WM_CONTEXTMENU``'s ``lparam`` encodes the Win32
/// keyboard invocation sentinel ``(-1, -1)`` (whether sign-extended or
/// zero-extended on 64-bit Windows).
fn is_keyboard_context_menu(lparam: LPARAM) -> bool {
    let pt = shell::point(lparam);
    pt.x == -1 && pt.y == -1
}

/// Returns true when the cursor is currently over ``hwnd`` (including its
/// caption/non-client area, and excluding overlapping windows).
fn cursor_over_window(hwnd: HWND) -> bool {
    let mut pt = POINT::default();
    // SAFETY: plain queries on this thread's own live window.
    unsafe { GetCursorPos(&mut pt) != 0 && WindowFromPoint(pt) == hwnd }
}

/// Builds and displays the native Win32 right-click context menu for both the
/// compact title bar and the horizontal HUD strip, returning the selected
/// ``ChromeMenuCmd`` (or ``None`` if dismissed).
///
/// # Safety
/// Must be called on the tray thread with ``hwnd`` live and no thread-local
/// ``RefCell`` borrowed.
unsafe fn popup_chrome_menu(
    hwnd: HWND,
    pt: POINT,
    look: WindowLook,
    system_dark: bool,
    has_temp_history: bool,
    browser_ready: bool,
    ct_hotkey: Option<&str>,
) -> Option<ChromeMenuCmd> {
    let check = |on: bool| if on { MF_CHECKED } else { 0 };
    // SAFETY (caller): plain Win32 menu calls on this thread's live window;
    // every string buffer outlives its ``AppendMenuW`` call.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        let add = |target, flags, id: ChromeMenuCmd, label: &str| {
            let text = wide(label);
            AppendMenuW(target, MF_STRING | flags, id as usize, text.as_ptr());
        };
        let sep = |target| {
            AppendMenuW(target, MF_SEPARATOR, 0, std::ptr::null());
        };
        let add_submenu = |parent: HMENU, label: &str, fill: &dyn Fn(HMENU)| {
            let sub = CreatePopupMenu();
            if !sub.is_null() {
                fill(sub);
                let title = wide(label);
                if AppendMenuW(parent, MF_POPUP, sub as usize, title.as_ptr()) == 0 {
                    DestroyMenu(sub);
                }
            }
        };

        add(
            menu,
            check(look.always_on_top),
            ChromeMenuCmd::TogglePin,
            "Always on top\tP",
        );
        add(
            menu,
            check(look.hud),
            ChromeMenuCmd::ToggleHud,
            "HUD strip\tH",
        );
        let ct_label = match ct_hotkey {
            Some(chord) if !chord.is_empty() => format!("Click-through HUD\t{chord}"),
            _ => "Click-through HUD".into(),
        };
        add(
            menu,
            check(look.hud_click_through),
            ChromeMenuCmd::ToggleClickThrough,
            &ct_label,
        );
        if look.hud {
            add(
                menu,
                check(look.hud_hide_taskbar),
                ChromeMenuCmd::ToggleHudHideTaskbar,
                "Hide from taskbar && Alt+Tab",
            );
            sep(menu);
            add_submenu(menu, "Snap to", &|sub| {
                add(sub, 0, ChromeMenuCmd::SnapTopLeft, "Top-Left");
                add(sub, 0, ChromeMenuCmd::SnapTopCentre, "Top-Centre");
                add(sub, 0, ChromeMenuCmd::SnapTopRight, "Top-Right");
                sep(sub);
                add(sub, 0, ChromeMenuCmd::SnapBottomLeft, "Bottom-Left");
                add(sub, 0, ChromeMenuCmd::SnapBottomCentre, "Bottom-Centre");
                add(sub, 0, ChromeMenuCmd::SnapBottomRight, "Bottom-Right");
            });
            add_submenu(menu, "Opacity", &|sub| {
                let opacity = config::clamp_hud_opacity(look.hud_opacity);
                let presets = [
                    (100u8, ChromeMenuCmd::Opacity100, "100%"),
                    (90, ChromeMenuCmd::Opacity90, "90%"),
                    (80, ChromeMenuCmd::Opacity80, "80%"),
                    (70, ChromeMenuCmd::Opacity70, "70%"),
                    (60, ChromeMenuCmd::Opacity60, "60%"),
                ];
                if !presets.iter().any(|(p, _, _)| *p == opacity) {
                    let custom = wide(format!("Current ({opacity}%)"));
                    AppendMenuW(sub, MF_STRING | MF_GRAYED | MF_CHECKED, 0, custom.as_ptr());
                    sep(sub);
                }
                for (pct, cmd, label) in presets {
                    add(sub, check(opacity == pct), cmd, label);
                }
                sep(sub);
                add(
                    sub,
                    check(look.hud_hover_brighten),
                    ChromeMenuCmd::ToggleHudHoverBrighten,
                    "Brighten on hover",
                );
            });
        }

        add_submenu(menu, "HUD segments", &|sub| {
            add(
                sub,
                check(look.hud_show_temps),
                ChromeMenuCmd::ToggleHudTemps,
                "Show temperatures",
            );
            add(
                sub,
                check(look.hud_show_vram),
                ChromeMenuCmd::ToggleHudVram,
                "Show GPU VRAM",
            );
            add(
                sub,
                check(look.hud_show_net),
                ChromeMenuCmd::ToggleHudNet,
                "Show network",
            );
            add(
                sub,
                check(look.hud_show_disk),
                ChromeMenuCmd::ToggleHudDisk,
                "Show disk I/O",
            );
            add(
                sub,
                check(look.hud_show_battery),
                ChromeMenuCmd::ToggleHudBattery,
                "Show battery",
            );
        });
        if !look.hud {
            add_submenu(menu, "Cards", &|sub| {
                add(
                    sub,
                    check(look.show_platform),
                    ChromeMenuCmd::ToggleCardPlatform,
                    "Platform",
                );
                add(
                    sub,
                    check(look.show_cpu),
                    ChromeMenuCmd::ToggleCardCpu,
                    "CPU",
                );
                add(
                    sub,
                    check(look.show_gpu),
                    ChromeMenuCmd::ToggleCardGpu,
                    "GPU",
                );
                add(
                    sub,
                    check(look.show_memory),
                    ChromeMenuCmd::ToggleCardMemory,
                    "Memory",
                );
                add(
                    sub,
                    check(look.show_disks),
                    ChromeMenuCmd::ToggleCardDisks,
                    "Disks",
                );
                add(
                    sub,
                    if look.show_disks {
                        check(look.collapse_secondary_disks)
                    } else {
                        MF_GRAYED
                    },
                    ChromeMenuCmd::ToggleCollapseSecondaryDisks,
                    "Collapse extra drives",
                );
                add(
                    sub,
                    check(look.show_network),
                    ChromeMenuCmd::ToggleCardNetwork,
                    "Network",
                );
                add(
                    sub,
                    check(look.show_battery),
                    ChromeMenuCmd::ToggleCardBattery,
                    "Battery",
                );
                add(
                    sub,
                    check(look.show_services),
                    ChromeMenuCmd::ToggleCardServices,
                    "Services",
                );
                add(
                    sub,
                    check(look.show_processes),
                    ChromeMenuCmd::ToggleCardProcesses,
                    "Top processes",
                );
                sep(sub);
                add(sub, 0, ChromeMenuCmd::ShowAllCards, "Show all cards");
            });
            add(
                menu,
                check(look.auto_fit_height),
                ChromeMenuCmd::ToggleAutoFitHeight,
                "Auto-fit window height",
            );
            add(
                menu,
                check(look.tray_flyout),
                ChromeMenuCmd::ToggleTrayFlyout,
                "Anchored tray flyout",
            );
            add(
                menu,
                if look.tray_flyout {
                    check(look.flyout_dismiss_on_blur)
                } else {
                    MF_GRAYED
                },
                ChromeMenuCmd::ToggleFlyoutDismissOnBlur,
                "Dismiss on focus loss",
            );
            add_submenu(menu, "Sparklines", &|sub| {
                add(
                    sub,
                    check(look.spark_span == ConfigSparkSpan::OneMinute),
                    ChromeMenuCmd::SparkSpan1m,
                    "1 minute\t1",
                );
                add(
                    sub,
                    check(look.spark_span == ConfigSparkSpan::FiveMinutes),
                    ChromeMenuCmd::SparkSpan5m,
                    "5 minutes\t2",
                );
                add(
                    sub,
                    check(look.spark_span == ConfigSparkSpan::FifteenMinutes),
                    ChromeMenuCmd::SparkSpan15m,
                    "15 minutes\t3",
                );
                sep(sub);
                add(
                    sub,
                    if has_temp_history {
                        check(look.spark_temps)
                    } else {
                        MF_GRAYED
                    },
                    ChromeMenuCmd::ToggleSparkTemps,
                    "Temperature curves\tM",
                );
            });
        }

        sep(menu);
        // ``Space`` and ``R`` are compact-card shortcuts only; omit their key
        // hints in HUD mode so every advertised shortcut stays accurate.
        let live_label = match (look.live, look.hud) {
            (true, false) => "Pause live updates\tSpace",
            (false, false) => "Resume live updates\tSpace",
            (true, true) => "Pause live updates",
            (false, true) => "Resume live updates",
        };
        add(menu, 0, ChromeMenuCmd::ToggleLive, live_label);
        add(
            menu,
            0,
            ChromeMenuCmd::RecheckServices,
            if look.hud {
                "Recheck services"
            } else {
                "Recheck services\tR"
            },
        );
        let auto_theme_label = if system_dark {
            "Auto (Dark)"
        } else {
            "Auto (Light)"
        };
        add_submenu(menu, "Theme", &|sub| {
            add(
                sub,
                check(look.theme == ConfigThemeMode::Dark),
                ChromeMenuCmd::ThemeDark,
                "Dark",
            );
            add(
                sub,
                check(look.theme == ConfigThemeMode::Light),
                ChromeMenuCmd::ThemeLight,
                "Light",
            );
            add(
                sub,
                check(look.theme == ConfigThemeMode::Auto),
                ChromeMenuCmd::ThemeAuto,
                auto_theme_label,
            );
        });
        add_submenu(menu, "Temperature unit", &|sub| {
            add(
                sub,
                check(look.temp_unit == ConfigTempUnit::Celsius),
                ChromeMenuCmd::TempCelsius,
                "Celsius (°C)",
            );
            add(
                sub,
                check(look.temp_unit == ConfigTempUnit::Fahrenheit),
                ChromeMenuCmd::TempFahrenheit,
                "Fahrenheit (°F)",
            );
        });

        sep(menu);
        add(
            menu,
            0,
            ChromeMenuCmd::CopyDiagnostics,
            "Copy diagnostics\tCtrl+Shift+C",
        );

        sep(menu);
        add(menu, 0, ChromeMenuCmd::OpenFull, "Full dashboard\tF");
        add(
            menu,
            if browser_ready { 0 } else { MF_GRAYED },
            ChromeMenuCmd::OpenBrowser,
            "Open in browser",
        );
        add(menu, 0, ChromeMenuCmd::OpenSettings, "Settings\tCtrl+,");

        sep(menu);
        add(menu, 0, ChromeMenuCmd::HideToTray, "Hide to tray\tEsc");

        SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        u32::try_from(picked).ok().and_then(ChromeMenuCmd::from_id)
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
        // Native keyboard shortcuts and scrolling (ignored while minimised or
        // while a Win32 popup menu owns keyboard navigation).
        if msg == WM_KEYDOWN
            && !open.shell.minimized()
            && IsIconic(hwnd) == 0
            && !open.menu_open.get()
        {
            let modifiers = Modifiers {
                ctrl: GetKeyState(VK_CONTROL) < 0,
                shift: GetKeyState(VK_SHIFT) < 0,
                alt: GetKeyState(VK_MENU) < 0,
                win: GetKeyState(VK_LWIN) < 0 || GetKeyState(VK_RWIN) < 0,
            };
            let repeated = (lparam & (1 << 30)) != 0;
            if let Some(shortcut) =
                shortcuts::resolve(wparam as u32, modifiers, repeated, open.ui.get_hud())
            {
                let scroll = |step: fn(&CompactWindow)| {
                    // Flush pending Slint ``changed max-scroll`` trackers so
                    // drawer toggles, resizes, and HUD exits are reflected
                    // even when ``WM_KEYDOWN`` runs ahead of ``WM_PAINT``.
                    surface::tick();
                    let before = open.ui.get_scroll_y();
                    step(&open.ui);
                    // Drop hover/tooltip state when cards scroll out from under
                    // a stationary cursor (without disrupting active capture).
                    if open.ui.get_scroll_y() != before && GetCapture() != hwnd {
                        open.shell.send(WindowEvent::PointerExited);
                    }
                };
                match shortcut {
                    Shortcut::Hide => {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                    Shortcut::ToggleLive => {
                        PostMessageW(hwnd, WM_ASKED, Ask::Live as WPARAM, 0);
                    }
                    Shortcut::TogglePin => {
                        PostMessageW(hwnd, WM_ASKED, Ask::Pin as WPARAM, 0);
                    }
                    Shortcut::ToggleHud => {
                        let ask = if open.ui.get_hud() {
                            Ask::LeaveHud
                        } else {
                            Ask::EnterHud
                        };
                        PostMessageW(hwnd, WM_ASKED, ask as WPARAM, 0);
                    }
                    Shortcut::ToggleTheme => {
                        PostMessageW(hwnd, WM_ASKED, Ask::Theme as WPARAM, 0);
                    }
                    Shortcut::OpenFull => {
                        PostMessageW(hwnd, WM_ASKED, Ask::Full as WPARAM, 0);
                    }
                    Shortcut::OpenSettings => {
                        PostMessageW(hwnd, WM_ASKED, Ask::Settings as WPARAM, 0);
                    }
                    Shortcut::CopyDiagnostics => {
                        PostMessageW(hwnd, WM_ASKED, Ask::CopyDiagnostics as WPARAM, 0);
                    }
                    Shortcut::RecheckServices => {
                        PostMessageW(hwnd, WM_ASKED, Ask::RecheckServices as WPARAM, 0);
                    }
                    Shortcut::SparkSpan1m => {
                        open.pending_spark_span
                            .set(Some(ConfigSparkSpan::OneMinute));
                        PostMessageW(hwnd, WM_ASKED, Ask::SparkSpan as WPARAM, 0);
                    }
                    Shortcut::SparkSpan5m => {
                        open.pending_spark_span
                            .set(Some(ConfigSparkSpan::FiveMinutes));
                        PostMessageW(hwnd, WM_ASKED, Ask::SparkSpan as WPARAM, 0);
                    }
                    Shortcut::SparkSpan15m => {
                        open.pending_spark_span
                            .set(Some(ConfigSparkSpan::FifteenMinutes));
                        PostMessageW(hwnd, WM_ASKED, Ask::SparkSpan as WPARAM, 0);
                    }
                    Shortcut::ToggleSparkTemps => {
                        PostMessageW(hwnd, WM_ASKED, Ask::ToggleSparkTemps as WPARAM, 0);
                    }
                    Shortcut::ScrollLineUp => scroll(|ui| ui.invoke_scroll_by(-SCROLL_LINE_PX)),
                    Shortcut::ScrollLineDown => scroll(|ui| ui.invoke_scroll_by(SCROLL_LINE_PX)),
                    Shortcut::ScrollPageUp => scroll(|ui| ui.invoke_scroll_page(-1)),
                    Shortcut::ScrollPageDown => scroll(|ui| ui.invoke_scroll_page(1)),
                    Shortcut::ScrollTop => scroll(|ui| ui.invoke_scroll_to_edge(false)),
                    Shortcut::ScrollBottom => scroll(|ui| ui.invoke_scroll_to_edge(true)),
                }
                return 0;
            }
        }
        // Right-clicking the non-client caption area (the bare compact title
        // bar or the HUD metrics strip) opens Vigil's own context menu instead
        // of Windows' default system menu.
        if msg == WM_NCRBUTTONUP && wparam as u32 == HTCAPTION {
            open.queue_chrome_menu(shell::point(lparam));
            return 0;
        }
        // Right-clicking interactive controls in the title bar or HUD strip
        // opens the chrome context menu; swallow ``WM_RBUTTONDOWN`` in chrome
        // too so ``Shell`` never acquires body capture for it, and ignore
        // ``WM_RBUTTONUP`` over chrome while dragging from the body.
        if msg == WM_RBUTTONDOWN || msg == WM_RBUTTONUP {
            let mut client = RECT::default();
            let mut pt = shell::point(lparam);
            if !open.shell.has_capture()
                && GetClientRect(hwnd, &mut client) != 0
                && is_chrome_client_click(
                    pt,
                    client,
                    open.ui.get_hud(),
                    open.ui.get_bar_height(),
                    open.shell.scale(),
                )
            {
                if msg == WM_RBUTTONUP {
                    ClientToScreen(hwnd, &mut pt);
                    open.queue_chrome_menu(pt);
                }
                return 0;
            }
        }
        // Keyboard context-menu invocation (``Shift+F10`` or ``VK_APPS`` sends
        // ``(-1, -1)`` in ``lparam``).
        if msg == WM_CONTEXTMENU && is_keyboard_context_menu(lparam) {
            if !open.shell.minimized() && IsIconic(hwnd) == 0 {
                let scale = open.shell.scale();
                let mut pt = POINT {
                    x: (16.0 * scale).round() as i32,
                    y: (open.ui.get_bar_height() * scale).round() as i32,
                };
                ClientToScreen(hwnd, &mut pt);
                open.queue_chrome_menu(pt);
            }
            return 0;
        }
        // Magnetic monitor-edge, corner, and top/bottom-centre snapping during
        // drag (both the HUD strip and the compact card window).
        if msg == WM_MOVING {
            frame::snap_moving(hwnd, lparam);
            return 1;
        }
        if msg == WM_ENTERSIZEMOVE {
            open.in_size_move.set(true);
            return 0;
        }
        if msg == WM_EXITSIZEMOVE {
            open.in_size_move.set(false);
            if open.auto_fit_height.get() && !open.ui.get_hud() {
                open.shell.sync_layout();
                let current_h = open.ui.get_compact_content_height().ceil() as i32;
                if current_h > 0 {
                    open.last_auto_fit_h.set(Some(current_h));
                }
            }
            open.refresh_hud_hover();
            if open.hud_hovered.get() {
                open.arm_hud_hover_leave();
            }
            open.poll_click_through_bypass();
            return 0;
        }
        // Observe both client and non-client pointer movement/leave BEFORE
        // ``Shell::handle_with_mode`` consumes ``WM_MOUSEMOVE``/``WM_MOUSELEAVE``,
        // driving flicker-free hover-to-brighten across metrics and controls.
        if open.ui.get_hud() {
            match msg {
                WM_MOUSEMOVE => open.note_hud_hover_client(),
                WM_NCMOUSEMOVE => open.note_hud_hover_nc(),
                WM_MOUSELEAVE => open.refresh_hud_hover(),
                WM_NCMOUSELEAVE => {
                    open.watching_nc_leave.set(false);
                    open.refresh_hud_hover();
                }
                _ => {}
            }
        }
        let bar = BarHit {
            height: open.ui.get_bar_height(),
            caption_until: open.ui.get_caption_until(),
            exclude: (!open.ui.get_hud())
                .then(|| (open.ui.get_status_dot_start(), open.ui.get_status_dot_end())),
        };
        if let Some(answer) =
            open.shell
                .handle_with_mode(msg, wparam, lparam, bar, open.ui.get_hud())
        {
            return answer;
        }
        match msg {
            WM_ACTIVATE => {
                if (wparam & 0xFFFF) as u32 == WA_INACTIVE
                    && should_dismiss_on_blur(
                        open.tray_flyout.get(),
                        open.flyout_dismiss_on_blur.get(),
                        open.ui.get_hud(),
                        open.ui.get_pinned(),
                        open.menu_open.get(),
                        open.in_size_move.get(),
                        open.suppress_blur_dismiss.get(),
                    )
                    && !open.shell.minimized()
                    && IsWindowVisible(hwnd) != 0
                {
                    LAST_FLYOUT_DISMISS.set(Some(Instant::now()));
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                0
            }
            WM_SIZE => {
                let was = open.shell.minimized();
                if open.shell.sized(wparam) {
                    open.feed.demand.set_compact_processes(
                        !open.shell.minimized()
                            && !open.ui.get_hud()
                            && open.ui.get_show_processes(),
                    );
                    open.fit();
                    if was {
                        if open.ui.get_live() || open.stale.get() {
                            let readings = open.feed.readings.borrow().clone();
                            open.show_readings(&readings);
                        }
                        if !open.ui.get_hud() {
                            open.show_server_status();
                        }
                        open.show_alerts();
                        if let Some(cached) = open.feed.probes.cached_if_present() {
                            view::show_services(&open.ui, &cached);
                        }
                        if open.feed.probes.has_configured() {
                            open.check_services();
                        } else {
                            KillTimer(hwnd, SERVICES_TIMER);
                        }
                        open.maybe_auto_fit(false);
                    }
                } else if open.shell.minimized() {
                    open.feed.demand.set_compact_processes(false);
                    open.hud_hovered.set(false);
                    open.watching_nc_leave.set(false);
                    open.click_through_bypass.set(false);
                    open.sync_hud_overlay();
                    open.shell.send(WindowEvent::PointerExited);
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
                    SERVICES_TIMER if !open.feed.probes.has_configured() => {
                        KillTimer(hwnd, SERVICES_TIMER);
                    }
                    SERVICES_TIMER
                        if !open.shell.minimized()
                            && (!open.ui.get_hud()
                                || open.feed.probes.is_stale(Duration::from_secs(28))) =>
                    {
                        open.check_services()
                    }
                    PAUSED_TIMER if !open.ui.get_live() => open.reseed_or_take_readings(),
                    TOAST_TIMER => {
                        KillTimer(hwnd, TOAST_TIMER);
                        open.clear_toast();
                    }
                    CLICK_THROUGH_BYPASS_TIMER => open.poll_click_through_bypass(),
                    _ => {}
                }
                0
            }
            WM_READINGS => {
                if open.ui.get_live() {
                    open.take_readings();
                } else if !open.shell.minimized()
                    && !open.ui.get_hud()
                    && open.feed.active_ws.load(Ordering::Acquire) != open.last_ws.get()
                {
                    open.show_server_status();
                }
                0
            }
            WM_SERVICES => {
                open.checking.set(false);
                open.ui.set_services_checking(false);
                let mut latest_empty = None;
                while let Ok(found) = open.checked.try_recv() {
                    latest_empty = Some(found.is_empty());
                    view::show_services(&open.ui, &found);
                }
                // Keep the 30 s timer armed only while checks are configured
                // so fresh installs with no probes do zero background polling.
                if let Some(empty) = latest_empty {
                    if empty && !open.feed.probes.has_configured() {
                        KillTimer(hwnd, SERVICES_TIMER);
                    } else {
                        SetTimer(hwnd, SERVICES_TIMER, SERVICES_EVERY_MS, None);
                    }
                }
                open.maybe_auto_fit(false);
                if open.manual_recheck.replace(false) {
                    if latest_empty == Some(true) {
                        open.show_toast("No service checks configured", false);
                    } else {
                        open.show_toast("Services updated", false);
                    }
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
                open.maybe_auto_fit(false);
                0
            }
            WM_ALERTS => {
                open.show_alerts();
                open.maybe_auto_fit(false);
                0
            }
            WM_SERVER_STATUS => {
                if !open.shell.minimized() && !open.ui.get_hud() {
                    open.show_server_status();
                }
                0
            }
            WM_PROBES_REV => {
                if !open.feed.probes.has_configured() {
                    KillTimer(hwnd, SERVICES_TIMER);
                }
                if !open.shell.minimized() {
                    match open.feed.probes.cached_if_present() {
                        Some(cached) => {
                            if cached.is_empty() && !open.feed.probes.has_configured() {
                                KillTimer(hwnd, SERVICES_TIMER);
                            } else {
                                SetTimer(hwnd, SERVICES_TIMER, SERVICES_EVERY_MS, None);
                            }
                            view::show_services(&open.ui, &cached);
                            open.maybe_auto_fit(false);
                        }
                        None if open.feed.probes.has_configured() => {
                            open.check_services();
                        }
                        None => {}
                    }
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc as std_mpsc;

    use slint::ComponentHandle;
    use tokio::sync::{oneshot, watch};
    use windows_sys::Win32::Foundation::{HWND, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HTCAPTION, HTCLIENT, HTTOP, IsIconic, IsWindow, MSG, PM_REMOVE, PeekMessageW, SendMessageW,
        WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST,
        WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER,
    };

    use super::super::tests::{snapshot, without_a_graphics_card};
    use super::{
        Ask, Feed, HUD_HEIGHT, HudPrefs, WindowLook, WindowPlace, compute_hud_overlay,
        hud_default_size, hud_min_fit_width, hud_resized_width, link_to_open, next_bypass_state,
        open, raise, shut,
    };
    use crate::frame;
    use crate::native::shell::{lparam, pump};
    use crate::server::probes::ProbeRunner;

    #[test]
    fn hud_default_width_always_fits_all_enabled_segments() {
        for has_gpu in [false, true] {
            for has_battery in [false, true] {
                let mut readings = if has_gpu {
                    snapshot(0)
                } else {
                    without_a_graphics_card(0)
                };
                if has_battery {
                    readings.battery = Some(crate::snapshot::Battery {
                        percent: 78.0,
                        state: "charging".into(),
                        ac_plugged: true,
                        time_remaining_mins: Some(40),
                    });
                }
                for temps in [false, true] {
                    for vram in [false, true] {
                        for net in [false, true] {
                            for disk in [false, true] {
                                for battery in [false, true] {
                                    for temp_unit in [
                                        crate::config::TempUnit::Celsius,
                                        crate::config::TempUnit::Fahrenheit,
                                    ] {
                                        let look = WindowLook {
                                            hud: true,
                                            temp_unit,
                                            hud_show_temps: temps,
                                            hud_show_vram: vram,
                                            hud_show_net: net,
                                            hud_show_disk: disk,
                                            hud_show_battery: battery,
                                            ..WindowLook::default()
                                        };
                                        let (default_w, default_h) =
                                            hud_default_size(&readings, look);
                                        let min_fit = hud_min_fit_width(&readings, look);
                                        assert_eq!(default_h, HUD_HEIGHT);
                                        assert!(
                                            default_w >= min_fit,
                                            "gpu={has_gpu} bat_hw={has_battery} temps={temps} unit={temp_unit:?} vram={vram} net={net} disk={disk} bat={battery}: default {default_w} < min_fit {min_fit}"
                                        );
                                        // Must also fit with the 24 px auto-hiding Alert dot visible.
                                        assert!(
                                            default_w >= min_fit + 24
                                                || min_fit == super::HUD_MIN_SIZE.0,
                                            "gpu={has_gpu} bat_hw={has_battery} temps={temps} unit={temp_unit:?} vram={vram} net={net} disk={disk} bat={battery}: default {default_w} < min_fit+alert {}",
                                            min_fit + 24
                                        );
                                    }
                                }
                            }
                        }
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
            Ask::OpenAlerts,
            Ask::SaveLook,
            Ask::Updates,
            Ask::Live,
            Ask::AlertsOpen,
            Ask::Snooze30m,
            Ask::Snooze2h,
            Ask::SnoozeResume,
            Ask::ServerStatus,
            Ask::CopyDiagnostics,
            Ask::RecheckServices,
            Ask::ChromeMenu,
            Ask::ProcessMenu,
            Ask::CopyProcessInfo,
            Ask::LocateProcess,
            Ask::OpenTaskManager,
            Ask::SelectGpu,
            Ask::ToggleDisk,
            Ask::SparkSpan,
            Ask::SparkTemps,
            Ask::ToggleSparkTemps,
            Ask::AutoFit,
            Ask::ShowAllCards,
        ] {
            assert_eq!(
                Ask::from_wparam(ask as usize).map(|a| a as usize),
                Some(ask as usize)
            );
        }
        assert!(Ask::from_wparam(0).is_none());
        assert!(Ask::from_wparam(99).is_none());
    }

    #[test]
    fn every_process_menu_command_round_trips() {
        use super::ProcessMenuCmd;
        for cmd in [
            ProcessMenuCmd::CopyName,
            ProcessMenuCmd::CopyPid,
            ProcessMenuCmd::CopyNameAndPid,
            ProcessMenuCmd::OpenFileLocation,
            ProcessMenuCmd::OpenTaskManager,
        ] {
            assert_eq!(ProcessMenuCmd::from_id(cmd as u32), Some(cmd));
        }
        assert_eq!(ProcessMenuCmd::from_id(0), None);
        assert_eq!(ProcessMenuCmd::from_id(99), None);
    }

    #[test]
    fn process_helpers_query_own_image_and_format_safely() {
        use super::{
            ConfigProcessSort, UiProcessSort, candidate_pids_for, config_to_ui_sort,
            escape_menu_label, format_process_copy, normalise_win32_path, process_image_path,
            truncate_label, ui_to_config_sort,
        };

        // Process sort converts losslessly between config and Slint enums.
        for (cfg_sort, ui_sort) in [
            (ConfigProcessSort::Cpu, UiProcessSort::Cpu),
            (ConfigProcessSort::Gpu, UiProcessSort::Gpu),
            (ConfigProcessSort::Memory, UiProcessSort::Memory),
        ] {
            assert_eq!(config_to_ui_sort(cfg_sort), ui_sort);
            assert_eq!(ui_to_config_sort(ui_sort), cfg_sort);
        }

        // Current test binary's PID resolves via ``PROCESS_QUERY_LIMITED_INFORMATION``.
        let own_pid = std::process::id();
        let resolved = process_image_path(&[0, u32::MAX, own_pid])
            .expect("own test process executable path should resolve");
        assert!(resolved.is_absolute());
        assert!(resolved.is_file());

        // ``open_file_location`` rejects relative or non-existent paths safely.
        assert_eq!(
            super::open_file_location(std::path::Path::new("relative.exe")),
            Err("Couldn't locate executable.".into())
        );
        assert_eq!(
            super::open_file_location(std::path::Path::new(r"C:\__vigil_nonexistent__\app.exe")),
            Err("Couldn't locate executable.".into())
        );

        // Extended-length and UNC path prefixes strip cleanly.
        assert_eq!(
            normalise_win32_path(r"\\?\C:\Windows\System32\Taskmgr.exe"),
            Some(std::path::PathBuf::from(r"C:\Windows\System32\Taskmgr.exe"))
        );
        assert_eq!(
            normalise_win32_path(r"\\?\UNC\server\share\app.exe"),
            Some(std::path::PathBuf::from(r"\\server\share\app.exe"))
        );
        assert_eq!(normalise_win32_path("   "), None);

        // Menu escaping doubles ampersands and strips control / tab characters.
        assert_eq!(escape_menu_label("a&b\tc\nd"), "a&&b c d");
        assert_eq!(truncate_label("short", 10), "short");
        assert_eq!(truncate_label("abcdefghijk", 6), "abcde…");

        // Copy formatting handles every combination cleanly.
        let (text, toast) = format_process_copy("chrome.exe", 4096).expect("both");
        assert_eq!(text, "chrome.exe (PID 4096)");
        assert_eq!(toast, "Copied chrome.exe (PID 4096)");
        assert_eq!(
            format_process_copy("chrome.exe", 0),
            Some(("chrome.exe".into(), "Copied chrome.exe".into()))
        );
        assert_eq!(
            format_process_copy("", 4096),
            Some(("PID 4096".into(), "Copied PID 4096".into()))
        );
        assert_eq!(format_process_copy("  ", 0), None);

        // Candidate PID resolution orders clicked PID first and falls back to ``member_pids``.
        let mut s = snapshot(0);
        s.processes_by_cpu[0].pid = 2000;
        s.processes_by_cpu[0].member_pids = vec![2000, 1000, 3000];
        s.processes_by_cpu[1].pid = 9999;
        s.processes_by_cpu[1].member_pids = vec![9999, 8888];
        let by_name = candidate_pids_for(&s, Some(&s.processes_by_cpu[0].name), 9999);
        // When a process name is given, a recycled PID on another process does
        // not pull in the other process's ``member_pids``.
        assert_eq!(by_name, vec![9999, 2000, 1000, 3000]);
        let by_pid = candidate_pids_for(&s, None, 2000);
        assert_eq!(by_pid, vec![2000, 1000, 3000]);
    }

    #[test]
    fn every_chrome_menu_command_round_trips() {
        use super::{
            ChromeMenuCmd, can_open_browser, is_chrome_client_click, is_keyboard_context_menu,
        };
        use crate::supervisor::Status;
        use windows_sys::Win32::Foundation::RECT;

        for cmd in [
            ChromeMenuCmd::TogglePin,
            ChromeMenuCmd::ToggleHud,
            ChromeMenuCmd::ToggleClickThrough,
            ChromeMenuCmd::ToggleHudTemps,
            ChromeMenuCmd::ToggleHudNet,
            ChromeMenuCmd::ToggleHudDisk,
            ChromeMenuCmd::ToggleLive,
            ChromeMenuCmd::RecheckServices,
            ChromeMenuCmd::ThemeDark,
            ChromeMenuCmd::CopyDiagnostics,
            ChromeMenuCmd::OpenFull,
            ChromeMenuCmd::OpenBrowser,
            ChromeMenuCmd::OpenSettings,
            ChromeMenuCmd::HideToTray,
            ChromeMenuCmd::ToggleHudHideTaskbar,
            ChromeMenuCmd::ToggleHudVram,
            ChromeMenuCmd::ToggleHudBattery,
            ChromeMenuCmd::Opacity100,
            ChromeMenuCmd::Opacity90,
            ChromeMenuCmd::Opacity80,
            ChromeMenuCmd::Opacity70,
            ChromeMenuCmd::Opacity60,
            ChromeMenuCmd::ToggleHudHoverBrighten,
            ChromeMenuCmd::SnapTopLeft,
            ChromeMenuCmd::SnapTopCentre,
            ChromeMenuCmd::SnapTopRight,
            ChromeMenuCmd::SnapBottomLeft,
            ChromeMenuCmd::SnapBottomCentre,
            ChromeMenuCmd::SnapBottomRight,
            ChromeMenuCmd::SparkSpan1m,
            ChromeMenuCmd::SparkSpan5m,
            ChromeMenuCmd::SparkSpan15m,
            ChromeMenuCmd::ToggleSparkTemps,
            ChromeMenuCmd::ToggleCardPlatform,
            ChromeMenuCmd::ToggleCardCpu,
            ChromeMenuCmd::ToggleCardGpu,
            ChromeMenuCmd::ToggleCardMemory,
            ChromeMenuCmd::ToggleCardDisks,
            ChromeMenuCmd::ToggleCollapseSecondaryDisks,
            ChromeMenuCmd::ToggleCardNetwork,
            ChromeMenuCmd::ToggleCardBattery,
            ChromeMenuCmd::ToggleCardServices,
            ChromeMenuCmd::ToggleCardProcesses,
            ChromeMenuCmd::ShowAllCards,
            ChromeMenuCmd::ToggleAutoFitHeight,
            ChromeMenuCmd::ToggleTrayFlyout,
            ChromeMenuCmd::ToggleFlyoutDismissOnBlur,
            ChromeMenuCmd::ThemeLight,
            ChromeMenuCmd::ThemeAuto,
            ChromeMenuCmd::TempCelsius,
            ChromeMenuCmd::TempFahrenheit,
        ] {
            assert_eq!(ChromeMenuCmd::from_id(cmd as u32), Some(cmd));
        }
        assert_eq!(ChromeMenuCmd::from_id(0), None);
        assert_eq!(ChromeMenuCmd::from_id(99), None);

        // ``compute_hud_overlay`` keeps ``WS_EX_LAYERED`` stable across hover
        // and bypass transitions and always clears in compact card mode.
        assert_eq!(
            compute_hud_overlay(false, true, false, 70, true, true),
            frame::OverlayStyle::OPAQUE
        );
        assert_eq!(
            compute_hud_overlay(true, false, false, 100, true, false),
            frame::OverlayStyle::OPAQUE
        );
        let rest_80 = compute_hud_overlay(true, false, false, 80, true, false);
        let hover_80 = compute_hud_overlay(true, false, false, 80, true, true);
        assert!(rest_80.layered && !rest_80.click_through && rest_80.alpha == 204);
        assert!(hover_80.layered && !hover_80.click_through && hover_80.alpha == 255);
        // Click-through never brightens on hover unless bypass is active.
        let ct_75 = compute_hud_overlay(true, true, false, 75, true, true);
        assert!(ct_75.layered && ct_75.click_through && ct_75.alpha == 191);
        let bypass_75 = compute_hud_overlay(true, true, true, 75, true, true);
        assert!(bypass_75.layered && !bypass_75.click_through && bypass_75.alpha == 255);

        // ``next_bypass_state`` requires modifier+hover to enter and latches across drags/menus.
        assert!(!next_bypass_state(false, true, false, false));
        assert!(next_bypass_state(false, true, true, false));
        assert!(next_bypass_state(true, false, false, true));
        assert!(!next_bypass_state(false, true, true, true));
        assert!(!next_bypass_state(true, false, true, false));

        // ``can_open_browser`` requires serving AND a valid HTTP(S) URL.
        assert!(can_open_browser(&Status {
            serving: true,
            url: Some("http://127.0.0.1:4500".into()),
            ..Status::default()
        }));
        assert!(!can_open_browser(&Status {
            serving: true,
            url: None,
            ..Status::default()
        }));
        assert!(!can_open_browser(&Status {
            serving: true,
            url: Some("file:///C:/Windows".into()),
            ..Status::default()
        }));
        assert!(!can_open_browser(&Status {
            serving: false,
            url: Some("http://127.0.0.1:4500".into()),
            ..Status::default()
        }));

        // ``is_chrome_client_click`` enforces client bounds and bar height at HiDPI.
        let rect = RECT {
            left: 0,
            top: 0,
            right: 630,
            bottom: 900,
        };
        assert!(is_chrome_client_click(
            POINT { x: 100, y: 20 },
            rect,
            false,
            33.0,
            1.5
        ));
        assert!(!is_chrome_client_click(
            POINT { x: 100, y: 60 },
            rect,
            false,
            33.0,
            1.5
        ));
        assert!(is_chrome_client_click(
            POINT { x: 100, y: 40 },
            rect,
            true,
            36.0,
            1.5
        ));
        assert!(!is_chrome_client_click(
            POINT { x: -1, y: 10 },
            rect,
            true,
            36.0,
            1.5
        ));
        assert!(!is_chrome_client_click(
            POINT { x: 630, y: 10 },
            rect,
            true,
            36.0,
            1.5
        ));
        assert!(!is_chrome_client_click(
            POINT { x: 100, y: -5 },
            rect,
            false,
            33.0,
            1.0
        ));

        // ``is_keyboard_context_menu`` handles both sign- and zero-extended (-1, -1).
        assert!(is_keyboard_context_menu(-1isize));
        assert!(is_keyboard_context_menu(0xFFFF_FFFF_u32 as isize));
        assert!(is_keyboard_context_menu(lparam(-1.0, -1.0)));
        assert!(!is_keyboard_context_menu(lparam(120.0, 240.0)));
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
        let (status_tx, status_rx) = watch::channel(crate::supervisor::Status {
            serving: true,
            listen: Some("127.0.0.1:4500".into()),
            url: Some("http://127.0.0.1:4500".into()),
            ..Default::default()
        });
        let active_ws = Arc::new(std::sync::atomic::AtomicUsize::new(2));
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
            status: status_rx,
            active_ws: active_ws.clone(),
            stats: Arc::new(crate::sampler::SamplerStats::default()),
            runtime: handle_rx.recv().expect("the runtime's handle"),
        };
        let diag = feed.diagnostics_markdown();
        assert!(diag.contains("# Vigil Diagnostics Report"));
        assert!(diag.contains("Windows 11 Pro"));

        let look = WindowLook {
            process_sort: super::ConfigProcessSort::Memory,
            ..WindowLook::default()
        };
        let open = raise(&feed, look, None).expect("the window opens");
        assert_eq!(open.ui.get_process_sort(), super::UiProcessSort::Memory);
        assert_eq!(
            open.current_look().process_sort,
            super::ConfigProcessSort::Memory
        );
        open.ui.set_process_sort(super::UiProcessSort::Cpu);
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
        assert_eq!(part(44.0, 16.0), HTCLIENT);
        assert_eq!(part(44.0, 1.0), HTTOP);
        assert_eq!(part(layout_width - 20.0, 16.0), HTCLIENT);
        assert_eq!(part(100.0, 200.0), HTCLIENT);
        assert_eq!(part(100.0, 1.0), HTTOP);

        // Initial server status reflects serving + connected WebSocket count,
        // and updates via ``WM_SERVER_STATUS`` when the supervisor stops or fails.
        assert_eq!(super::open().expect("still open").ui.get_server_state(), 1);
        assert!(
            super::open()
                .expect("still open")
                .ui
                .get_server_tip()
                .as_str()
                .contains("2 connected")
        );
        status_tx.send_replace(crate::supervisor::Status {
            serving: false,
            error: Some("port in use".into()),
            ..Default::default()
        });
        assert!(
            pump(|| super::open().expect("still open").ui.get_server_state() == 2),
            "WM_SERVER_STATUS did not propagate server error state"
        );
        status_tx.send_replace(crate::supervisor::Status {
            serving: true,
            listen: Some("127.0.0.1:4500".into()),
            url: Some("http://127.0.0.1:4500".into()),
            ..Default::default()
        });
        assert!(
            pump(|| super::open().expect("still open").ui.get_server_state() == 1),
            "WM_SERVER_STATUS did not restore serving state"
        );

        // New readings arrive from the other thread, change the picture, and
        // pick up connected WebSocket count changes while live.
        active_ws.store(5, Ordering::Release);
        readings.send_replace(Arc::new(snapshot(7)));
        assert!(
            pump(|| picture(hwnd) != first
                && super::open()
                    .expect("still open")
                    .ui
                    .get_server_tip()
                    .as_str()
                    .contains("5 connected")),
            "new readings or live active_ws update were never shown"
        );

        // Spacebar pauses live updates (ignoring auto-repeat), ``active_ws``
        // still updates on readings, and a second Spacebar resumes live updates.
        // Also verify ``1``/``2``/``3``/``M`` sparkline shortcuts live.
        // SAFETY: messages to this thread's own window.
        unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_2 as WPARAM, 0);
        }
        assert!(
            pump(
                || super::open().expect("still open").current_look().spark_span
                    == super::ConfigSparkSpan::FiveMinutes
            ),
            "key 2 did not switch sparklines to 5m"
        );
        // SAFETY: message to this thread's own window.
        unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_3 as WPARAM, 0);
        }
        assert!(
            pump(
                || super::open().expect("still open").current_look().spark_span
                    == super::ConfigSparkSpan::FifteenMinutes
            ),
            "key 3 did not switch sparklines to 15m"
        );
        // SAFETY: message to this thread's own window.
        unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_1 as WPARAM, 0);
        }
        assert!(
            pump(
                || super::open().expect("still open").current_look().spark_span
                    == super::ConfigSparkSpan::OneMinute
            ),
            "key 1 did not switch sparklines back to 1m"
        );
        // SAFETY: message to this thread's own window.
        unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_M as WPARAM, 0);
        }
        assert!(
            pump(|| super::open().expect("still open").ui.get_spark_temps()),
            "key M did not toggle temperature curves on"
        );
        // SAFETY: message to this thread's own window.
        unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_M as WPARAM, 0);
        }
        assert!(
            pump(|| !super::open().expect("still open").ui.get_spark_temps()),
            "second key M did not toggle temperature curves off"
        );
        // SAFETY: message to this thread's own window.
        unsafe {
            SendMessageW(
                hwnd,
                WM_KEYDOWN,
                super::shortcuts::VK_SPACE as WPARAM,
                1 << 30,
            )
        };
        // SAFETY: ``MSG`` is a plain Win32 POD struct; ``PeekMessageW`` checks
        // only ``WM_ASKED`` on this thread's own window queue.
        let repeated_space_asked = unsafe {
            let mut msg: MSG = std::mem::zeroed();
            PeekMessageW(&mut msg, hwnd, super::WM_ASKED, super::WM_ASKED, PM_REMOVE)
        };
        assert_eq!(
            repeated_space_asked, 0,
            "repeated Spacebar should not queue WM_ASKED"
        );
        assert!(
            super::open().expect("still open").ui.get_live(),
            "repeated Spacebar should not pause live updates"
        );
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_SPACE as WPARAM, 0) };
        assert!(
            pump(|| !super::open().expect("still open").ui.get_live()),
            "Spacebar did not pause live updates"
        );
        active_ws.store(7, Ordering::Release);
        readings.send_replace(Arc::new(snapshot(8)));
        assert!(
            pump(|| super::open()
                .expect("still open")
                .ui
                .get_server_tip()
                .as_str()
                .contains("7 connected")),
            "paused active_ws update was not reflected"
        );
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_SPACE as WPARAM, 0) };
        assert!(
            pump(|| super::open().expect("still open").ui.get_live()),
            "Spacebar did not resume live updates"
        );

        // Keyboard scrolling via ``WM_KEYDOWN`` works immediately after
        // expanding content (without an intermediate ``WM_PAINT``), supports
        // Up/Down/PageUp/PageDown/Home/End and auto-repeat, and is ignored
        // while a popup menu is active.
        let before_overflow = picture(hwnd);
        readings.send_replace(Arc::new(super::super::tests::with_more_disks(9)));
        assert!(
            pump(|| picture(hwnd) != before_overflow),
            "multi-disk readings were not painted"
        );
        {
            let current = super::open().expect("still open");
            current.ui.set_processes_all(true);
            assert_eq!(current.ui.get_scroll_y(), 0.0);
        }
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_DOWN as WPARAM, 0) };
        let after_down = super::open().expect("still open").ui.get_scroll_y();
        assert!(after_down < 0.0, "Down arrow did not scroll: {after_down}");
        // Repeated ``VK_DOWN`` continues scrolling.
        // SAFETY: message to this thread's own window.
        unsafe {
            SendMessageW(
                hwnd,
                WM_KEYDOWN,
                super::shortcuts::VK_DOWN as WPARAM,
                1 << 30,
            )
        };
        let after_repeat = super::open().expect("still open").ui.get_scroll_y();
        assert!(
            after_repeat < after_down,
            "repeated Down arrow did not keep scrolling: {after_repeat} vs {after_down}"
        );
        // ``VK_UP`` scrolls back upward.
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_UP as WPARAM, 0) };
        let after_up = super::open().expect("still open").ui.get_scroll_y();
        assert!(
            after_up > after_repeat,
            "Up arrow did not scroll back up: {after_up} vs {after_repeat}"
        );
        // ``VK_NEXT`` (PageDown) and ``VK_PRIOR`` (PageUp) jump by viewport page.
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_NEXT as WPARAM, 0) };
        let after_pgdn = super::open().expect("still open").ui.get_scroll_y();
        assert!(
            after_pgdn < after_up,
            "PageDown did not scroll: {after_pgdn} vs {after_up}"
        );
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_PRIOR as WPARAM, 0) };
        assert_eq!(super::open().expect("still open").ui.get_scroll_y(), 0.0);
        // ``VK_END`` reaches bottom and ``VK_HOME`` returns to top.
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_END as WPARAM, 0) };
        let after_end = super::open().expect("still open").ui.get_scroll_y();
        assert!(
            after_end <= after_pgdn,
            "End did not reach bottom: {after_end} vs {after_pgdn}"
        );
        // While ``menu_open`` is set, keyboard shortcuts are ignored.
        super::open().expect("still open").menu_open.set(true);
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_HOME as WPARAM, 0) };
        assert_eq!(
            super::open().expect("still open").ui.get_scroll_y(),
            after_end
        );
        super::open().expect("still open").menu_open.set(false);
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_HOME as WPARAM, 0) };
        assert_eq!(super::open().expect("still open").ui.get_scroll_y(), 0.0);
        // ``VK_ESCAPE`` queues ``WM_CLOSE`` (popped without invoking ``close``
        // so the test never writes ``window.json``).
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_KEYDOWN, super::shortcuts::VK_ESCAPE as WPARAM, 0) };
        // SAFETY: ``MSG`` is a plain Win32 POD struct; ``PeekMessageW`` drains
        // only ``WM_CLOSE`` from this thread's own window queue.
        let got_close = unsafe {
            let mut close_msg: MSG = std::mem::zeroed();
            PeekMessageW(&mut close_msg, hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE)
        };
        assert_ne!(got_close, 0, "Esc did not post WM_CLOSE");
        {
            let current = super::open().expect("still open");
            current.ui.set_processes_all(false);
            let _ = current.shell.picture();
        }

        // Transient toasts set text/error state and clear on ``TOAST_TIMER``.
        {
            let current = super::open().expect("still open");
            current.show_toast("Diagnostics copied", false);
            assert_eq!(current.ui.get_toast_text().as_str(), "Diagnostics copied");
            assert!(!current.ui.get_toast_error());
            current.show_toast("Clipboard busy", true);
            assert_eq!(current.ui.get_toast_text().as_str(), "Clipboard busy");
            assert!(current.ui.get_toast_error());
        }
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_TIMER, super::TOAST_TIMER, 0) };
        {
            let current = super::open().expect("still open");
            assert!(current.ui.get_toast_text().is_empty());
            assert!(!current.ui.get_toast_error());
        }

        // Pin and theme helpers drive UI and Win32 chrome cleanly without
        // rewriting ``window.json`` during tests.
        {
            let current = super::open().expect("still open");
            assert!(!current.ui.get_pinned());
            current.apply_pin(true, false);
            assert!(current.ui.get_pinned());
            current.apply_pin(false, false);
            assert!(!current.ui.get_pinned());

            let mode_before = current.theme_mode.get();
            current.apply_theme_mode(crate::config::ThemeMode::Light, false);
            assert!(!current.ui.global::<crate::native::ui::Theme>().get_dark());
            assert_eq!(
                current.ui.get_theme_mode(),
                crate::native::ui::ThemeMode::Light
            );
            // System broadcasts do not flip an explicit Light preference.
            super::system_theme_changed(true);
            assert!(!current.ui.global::<crate::native::ui::Theme>().get_dark());

            // Auto follows system theme broadcasts live in both directions.
            current.apply_theme_mode(crate::config::ThemeMode::Auto, false);
            assert_eq!(
                current.ui.get_theme_mode(),
                crate::native::ui::ThemeMode::Auto
            );
            super::system_theme_changed(false);
            assert!(!current.ui.global::<crate::native::ui::Theme>().get_dark());
            super::system_theme_changed(true);
            assert!(current.ui.global::<crate::native::ui::Theme>().get_dark());

            current.apply_theme_mode(mode_before, false);
            assert_eq!(current.theme_mode.get(), mode_before);

            // Re-entrancy guard ignores queued or direct ``show_chrome_menu``
            // and ``show_process_menu`` while a menu loop is already active.
            current.menu_open.set(true);
            current.queue_chrome_menu(POINT { x: 20, y: 20 });
            assert!(current.menu_at.get().is_none());
            current.show_chrome_menu();
            *current.process_target.borrow_mut() = Some(super::ProcessTarget {
                raw_name: "chrome".into(),
                pid: 4096,
                menu_at: Some(POINT { x: 40, y: 40 }),
            });
            current.show_process_menu();
            assert!(current.process_target.borrow().is_none());
            current.menu_open.set(false);

            // ``Ask::LocateProcess`` with an unavailable PID displays an error
            // toast without launching Explorer.
            *current.process_target.borrow_mut() = Some(super::ProcessTarget {
                raw_name: String::new(),
                pid: 0,
                menu_at: None,
            });
            current.asked(Ask::LocateProcess);
            assert_eq!(
                current.ui.get_toast_text().as_str(),
                "Couldn't locate executable."
            );
            assert!(current.ui.get_toast_error());

            // ``Ask::RecheckServices`` deduplicates while a sweep is running
            // and confirms completion on ``WM_SERVICES``.
            current.checking.set(true);
            current.asked(Ask::RecheckServices);
            assert_eq!(
                current.ui.get_toast_text().as_str(),
                "Service check in progress…"
            );
            current.manual_recheck.set(true);
        }
        // Right-clicking in chrome swallows ``WM_RBUTTONDOWN`` without
        // acquiring body capture; dragging a right-press from the body onto
        // chrome releases capture cleanly without queueing ``Ask::ChromeMenu``.
        let chrome_pt = lparam(44.0 * scale, 16.0 * scale);
        let body_pt = lparam(100.0 * scale, 120.0 * scale);
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_RBUTTONDOWN, 2, chrome_pt) };
        assert!(
            !super::open().expect("still open").shell.has_capture(),
            "chrome WM_RBUTTONDOWN should not acquire body capture"
        );
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_RBUTTONDOWN, 2, body_pt) };
        assert!(
            super::open().expect("still open").shell.has_capture(),
            "body WM_RBUTTONDOWN should acquire capture"
        );
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, WM_RBUTTONUP, 0, chrome_pt) };
        assert!(
            !super::open().expect("still open").shell.has_capture(),
            "body-to-chrome WM_RBUTTONUP should release capture"
        );
        // SAFETY: ``MSG`` is a plain Win32 POD struct; ``PeekMessageW`` checks
        // only ``WM_ASKED`` on this thread's own window queue.
        let spurious_chrome_menu = unsafe {
            let mut msg: MSG = std::mem::zeroed();
            PeekMessageW(&mut msg, hwnd, super::WM_ASKED, super::WM_ASKED, PM_REMOVE)
        };
        assert_eq!(
            spurious_chrome_menu, 0,
            "releasing a body right-drag over chrome should not queue Ask::ChromeMenu"
        );
        // SAFETY: message to this thread's own window.
        unsafe { SendMessageW(hwnd, super::WM_SERVICES, 0, 0) };
        {
            let current = super::open().expect("still open");
            assert!(!current.checking.get());
            assert_eq!(current.ui.get_toast_text().as_str(), "Services updated");
        }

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

        // Compact-only keys (``Space`` and ``Down``) are ignored in HUD mode.
        // SAFETY: messages to this thread's own window.
        unsafe {
            SendMessageW(
                hud_hwnd,
                WM_KEYDOWN,
                super::shortcuts::VK_SPACE as WPARAM,
                0,
            );
            SendMessageW(hud_hwnd, WM_KEYDOWN, super::shortcuts::VK_DOWN as WPARAM, 0);
        }
        // SAFETY: ``MSG`` is a plain Win32 POD struct; ``PeekMessageW`` checks
        // only ``WM_ASKED`` on this thread's own window queue.
        let hud_space_asked = unsafe {
            let mut msg: MSG = std::mem::zeroed();
            PeekMessageW(
                &mut msg,
                hud_hwnd,
                super::WM_ASKED,
                super::WM_ASKED,
                PM_REMOVE,
            )
        };
        assert_eq!(hud_space_asked, 0, "HUD Spacebar should not queue WM_ASKED");
        assert!(super::open().expect("HUD still open").ui.get_live());
        assert_eq!(
            super::open().expect("HUD still open").ui.get_scroll_y(),
            0.0
        );

        // Enabling Disk I/O alongside Network I/O live-widens the HUD strip so
        // both segments fit cleanly, and disabling it trims back to default.
        let hud_open = super::open().expect("HUD still open");
        let before_w = frame::client_logical_size(hud_hwnd)
            .expect("logical size")
            .0;
        assert!((before_w - 540).abs() <= 2, "initial HUD width {before_w}");
        let with_disk = HudPrefs {
            show_disk: true,
            ..HudPrefs::default()
        };
        hud_open.apply_hud_prefs_live(with_disk);
        let widened_w = frame::client_logical_size(hud_hwnd)
            .expect("logical size")
            .0;
        assert!(
            widened_w >= 626,
            "enabling disk should widen HUD to ~628 px, got {widened_w}"
        );
        hud_open.apply_hud_prefs_live(HudPrefs::default());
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

    #[test]
    fn hud_overlay_toolwindow_and_snapping_work_live() {
        use crate::native::snap::SnapAnchor;
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetLayeredWindowAttributes, GetWindowLongPtrW, GetWindowRect,
            WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        };

        let (handle_tx, handle_rx) = std_mpsc::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let collector = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            handle_tx
                .send(runtime.handle().clone())
                .expect("a listener");
            runtime.block_on(async {
                let _ = stopped.await;
            });
        });
        let (_readings_tx, readings) = watch::channel(Arc::new(snapshot(0)));
        let (_status_tx, status) = watch::channel(crate::supervisor::Status::default());
        let feed = Feed {
            readings,
            history: Arc::new(crate::history::HistoryStore::default()),
            alerts: Arc::new(crate::alerts::AlertEngine::new(
                Default::default(),
                Default::default(),
                Default::default(),
            )),
            probes: Arc::new(ProbeRunner::new(
                crate::server::probes_client().expect("probes client"),
            )),
            updater: crate::updater::UpdateManager::for_tests(),
            demand: Arc::new(crate::sampler::SamplerDemand::new()),
            status,
            active_ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            stats: Arc::new(crate::sampler::SamplerStats::default()),
            runtime: handle_rx.recv().expect("runtime handle"),
        };

        let look = WindowLook {
            hud: true,
            always_on_top: true,
            ..WindowLook::default()
        };
        let live = raise(&feed, look, None).expect("HUD opens");
        let hwnd = live.shell.hwnd;

        let ex_style = || -> u32 {
            // SAFETY: plain read on this thread's own live window.
            unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 }
        };
        let layered_alpha = || -> Option<u8> {
            let mut alpha = 0u8;
            // SAFETY: plain read on this thread's own live window.
            let ok = unsafe {
                GetLayeredWindowAttributes(
                    hwnd,
                    std::ptr::null_mut(),
                    &mut alpha,
                    std::ptr::null_mut(),
                )
            };
            (ok != 0).then_some(alpha)
        };

        // Default HUD: opaque, interactive, normal taskbar style.
        assert_eq!(ex_style() & WS_EX_TOOLWINDOW, 0);
        assert_eq!(ex_style() & (WS_EX_LAYERED | WS_EX_TRANSPARENT), 0);

        // Toggle WS_EX_TOOLWINDOW on and back off in HUD mode while preserving WS_EX_TOPMOST.
        assert_ne!(ex_style() & WS_EX_TOPMOST, 0);
        live.apply_hud_prefs_live(HudPrefs {
            hide_taskbar: true,
            ..HudPrefs::default()
        });
        assert_ne!(ex_style() & WS_EX_TOOLWINDOW, 0);
        assert_eq!(ex_style() & WS_EX_APPWINDOW, 0);
        assert_ne!(ex_style() & WS_EX_TOPMOST, 0);
        live.apply_hud_prefs_live(HudPrefs::default());
        assert_eq!(ex_style() & WS_EX_TOOLWINDOW, 0);
        assert_ne!(ex_style() & WS_EX_TOPMOST, 0);

        // Configurable opacity (75% -> alpha 191) + hover-to-brighten (255) + preview.
        live.apply_hud_prefs_live(HudPrefs {
            opacity: 75,
            hover_brighten: true,
            ..HudPrefs::default()
        });
        assert_ne!(ex_style() & WS_EX_LAYERED, 0);
        assert_eq!(ex_style() & WS_EX_TRANSPARENT, 0);
        assert_eq!(layered_alpha(), Some(191));

        live.note_hud_hover_client();
        assert_ne!(ex_style() & WS_EX_LAYERED, 0);
        assert_eq!(layered_alpha(), Some(255));
        live.hud_hovered.set(false);
        live.sync_hud_overlay();
        assert_eq!(layered_alpha(), Some(191));

        super::preview_hud_opacity(65);
        assert_eq!(layered_alpha(), Some(166));
        super::clear_hud_opacity_preview();
        assert_eq!(layered_alpha(), Some(191));

        // Click-through + momentary bypass toggling WS_EX_TRANSPARENT while
        // keeping WS_EX_LAYERED stable.
        live.apply_hud_prefs_live(HudPrefs {
            click_through: true,
            opacity: 75,
            hover_brighten: true,
            ..HudPrefs::default()
        });
        assert_ne!(ex_style() & WS_EX_LAYERED, 0);
        assert_ne!(ex_style() & WS_EX_TRANSPARENT, 0);
        assert_eq!(layered_alpha(), Some(191));

        live.click_through_bypass.set(true);
        live.hud_hovered.set(true);
        live.sync_hud_overlay();
        assert_ne!(ex_style() & WS_EX_LAYERED, 0);
        assert_eq!(ex_style() & WS_EX_TRANSPARENT, 0);
        assert!(live.ui.get_hud_click_through_bypass());
        assert_eq!(layered_alpha(), Some(255));

        live.click_through_bypass.set(false);
        live.hud_hovered.set(false);
        live.apply_hud_prefs_live(HudPrefs::default());
        assert_eq!(ex_style() & (WS_EX_LAYERED | WS_EX_TRANSPARENT), 0);

        // ``snap_to_anchor`` places the HUD flush against the monitor's work area,
        // and ``WM_MOVING`` snaps a proposed rect within 12 logical px to top-left.
        // SAFETY: plain queries and synthetic message on this thread's own window.
        unsafe {
            frame::snap_to_anchor(hwnd, SnapAnchor::TopRight);
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..std::mem::zeroed()
            };
            assert_ne!(GetMonitorInfoW(mon, &mut info), 0);
            let work = info.rcWork;
            let mut rect = RECT::default();
            assert_ne!(GetWindowRect(hwnd, &mut rect), 0);
            let insets = frame::visible_insets(hwnd);
            assert_eq!(rect.right - insets.right, work.right);
            assert_eq!(rect.top + insets.top, work.top);

            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            let mut moving = RECT {
                left: work.left - insets.left + 6,
                top: work.top - insets.top + 5,
                right: work.left - insets.left + 6 + w,
                bottom: work.top - insets.top + 5 + h,
            };
            let handled =
                SendMessageW(hwnd, super::WM_MOVING, 0, &mut moving as *mut RECT as isize);
            assert_eq!(handled, 1);
            // Only assert snapped coordinates when the operator isn't holding
            // Shift locally while running tests (Shift intentionally bypasses snap).
            if super::GetAsyncKeyState(super::VK_SHIFT) >= 0 {
                assert_eq!(moving.left + insets.left, work.left);
                assert_eq!(moving.top + insets.top, work.top);
            }
        }

        drop(live);
        assert!(shut().is_some());
        let _ = stop.send(());
        collector.join().expect("the runtime's thread ends");
    }

    #[test]
    fn card_visibility_updates_demand_and_auto_fit_resizes_window_height() {
        use super::CompactCardPrefs;

        let (handle_tx, handle_rx) = std_mpsc::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let collector = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("a runtime");
            handle_tx
                .send(runtime.handle().clone())
                .expect("a listener");
            runtime.block_on(async {
                let _ = stopped.await;
            });
        });
        let runtime = handle_rx.recv().expect("the runtime's handle");
        let mut snap = snapshot(0);
        snap.cpu.per_core = vec![12.0; 16];
        let (_readings_tx, readings) = watch::channel(Arc::new(snap));
        let (_status_tx, status) = watch::channel(crate::supervisor::Status::default());
        let demand = Arc::new(crate::sampler::SamplerDemand::default());
        let feed = Feed {
            readings,
            history: Arc::new(crate::history::HistoryStore::default()),
            alerts: Arc::new(crate::alerts::AlertEngine::new(
                Default::default(),
                Default::default(),
                Default::default(),
            )),
            probes: Arc::new(ProbeRunner::new(
                crate::server::probes_client().expect("probes client"),
            )),
            updater: crate::updater::UpdateManager::for_tests(),
            demand: demand.clone(),
            status,
            active_ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            stats: Arc::new(crate::sampler::SamplerStats::default()),
            runtime,
        };

        let look = WindowLook {
            auto_fit_height: true,
            ..WindowLook::default()
        };
        let live = raise(&feed, look, None).expect("compact window opens");
        let hwnd = live.shell.hwnd;
        assert!(demand.compact_processes_visible());
        let initial_h = frame::client_logical_size(hwnd).expect("client size").1;

        // Expanding the 16-core CPU drawer grows the window vertically via auto-fit.
        live.ui.set_cpu_cores_open(true);
        live.asked(Ask::SaveLook);
        let expanded_h = frame::client_logical_size(hwnd).expect("client size").1;
        assert!(
            expanded_h > initial_h + 40,
            "auto-fit should grow compact window when CPU cores expand ({expanded_h} vs {initial_h})"
        );

        // Hiding Platform + Processes drops process-scan demand and shrinks the window.
        live.apply_card_prefs_live(CompactCardPrefs {
            show_platform: false,
            show_processes: false,
            auto_fit_height: true,
            ..CompactCardPrefs::default()
        });
        assert!(!demand.compact_processes_visible());
        let trimmed_h = frame::client_logical_size(hwnd).expect("client size").1;
        assert!(
            trimmed_h < expanded_h - 100,
            "auto-fit should shrink compact window when Platform/Processes hide ({trimmed_h} vs {expanded_h})"
        );

        // Re-enabling Top Processes restores process-scan demand.
        live.apply_card_prefs_live(CompactCardPrefs {
            auto_fit_height: true,
            ..CompactCardPrefs::default()
        });
        assert!(demand.compact_processes_visible());

        drop(live);
        assert!(shut().is_some());
        let _ = stop.send(());
        collector.join().expect("the runtime's thread ends");
    }

    #[test]
    fn flyout_blur_dismiss_respects_pin_menu_hud_and_dismisses_unpinned_window() {
        use super::{
            LAST_FLYOUT_DISMISS, WA_INACTIVE, WM_ACTIVATE, clear_recent_flyout_dismiss,
            is_flyout_blur_dismissible, recently_dismissed_by_blur, should_dismiss_on_blur,
        };
        use std::time::Duration;

        // Pure gating matrix: only active unpinned compact flyout with dismiss_on_blur dismisses.
        assert!(should_dismiss_on_blur(
            true, true, false, false, false, false, false
        ));
        assert!(!should_dismiss_on_blur(
            false, true, false, false, false, false, false
        ));
        assert!(!should_dismiss_on_blur(
            true, false, false, false, false, false, false
        ));
        assert!(!should_dismiss_on_blur(
            true, true, true, false, false, false, false
        ));
        assert!(!should_dismiss_on_blur(
            true, true, false, true, false, false, false
        ));
        assert!(!should_dismiss_on_blur(
            true, true, false, false, true, false, false
        ));
        assert!(!should_dismiss_on_blur(
            true, true, false, false, false, true, false
        ));
        assert!(!should_dismiss_on_blur(
            true, true, false, false, false, false, true
        ));

        let (handle_tx, handle_rx) = std_mpsc::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let collector = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("a runtime");
            handle_tx
                .send(runtime.handle().clone())
                .expect("a listener");
            runtime.block_on(async {
                let _ = stopped.await;
            });
        });
        let runtime = handle_rx.recv().expect("the runtime's handle");
        let (_readings_tx, readings) = watch::channel(Arc::new(snapshot(0)));
        let (_status_tx, status) = watch::channel(crate::supervisor::Status::default());
        let feed = Feed {
            readings,
            history: Arc::new(crate::history::HistoryStore::default()),
            alerts: Arc::new(crate::alerts::AlertEngine::new(
                Default::default(),
                Default::default(),
                Default::default(),
            )),
            probes: Arc::new(ProbeRunner::new(
                crate::server::probes_client().expect("probes client"),
            )),
            updater: crate::updater::UpdateManager::for_tests(),
            demand: Arc::new(crate::sampler::SamplerDemand::default()),
            status,
            active_ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            stats: Arc::new(crate::sampler::SamplerStats::default()),
            runtime,
        };

        LAST_FLYOUT_DISMISS.set(None);
        let look = WindowLook {
            tray_flyout: true,
            flyout_dismiss_on_blur: true,
            always_on_top: true,
            ..WindowLook::default()
        };
        let live = raise(&feed, look, None).expect("flyout opens");
        let hwnd = live.shell.hwnd;

        // Drain any synchronously queued Win32 messages on this thread.
        let drain = || {
            let mut msg = MSG::default();
            // SAFETY: draining this thread's own message queue.
            unsafe {
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    windows_sys::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
                }
            }
        };

        // Pinned flyout ignores WA_INACTIVE.
        assert!(!is_flyout_blur_dismissible());
        // SAFETY: synthetic WA_INACTIVE on this thread's live window.
        unsafe { SendMessageW(hwnd, WM_ACTIVATE, WA_INACTIVE as WPARAM, 0) };
        drain();
        assert!(open().is_some());
        assert!(!recently_dismissed_by_blur(Duration::from_secs(5)));

        // Unpinning while a popup menu is open also stays alive on WA_INACTIVE.
        live.ui.set_pinned(false);
        live.menu_open.set(true);
        assert!(!is_flyout_blur_dismissible());
        // SAFETY: synthetic WA_INACTIVE on this thread's live window.
        unsafe { SendMessageW(hwnd, WM_ACTIVATE, WA_INACTIVE as WPARAM, 0) };
        drain();
        assert!(open().is_some());

        // Closing the menu makes the unpinned flyout dismiss cleanly on WA_INACTIVE.
        live.menu_open.set(false);
        assert!(is_flyout_blur_dismissible());
        drop(live);
        // SAFETY: synthetic WA_INACTIVE posts deferred WM_CLOSE on this thread's live window.
        unsafe { SendMessageW(hwnd, WM_ACTIVATE, WA_INACTIVE as WPARAM, 0) };
        assert!(pump(|| open().is_none()));
        assert!(recently_dismissed_by_blur(Duration::from_secs(5)));
        clear_recent_flyout_dismiss();
        assert!(!recently_dismissed_by_blur(Duration::from_secs(5)));

        let _ = stop.send(());
        collector.join().expect("the runtime's thread ends");
    }

    #[test]
    fn empty_services_toast_and_probes_rev_clearing_work_live() {
        use super::{WM_PROBES_REV, WM_SERVICES};
        use crate::server::probes::ProbeResult;
        use slint::Model;
        use std::time::Duration;

        let (handle_tx, handle_rx) = std_mpsc::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let collector = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("a runtime");
            handle_tx
                .send(runtime.handle().clone())
                .expect("a listener");
            runtime.block_on(async {
                let _ = stopped.await;
            });
        });
        let runtime = handle_rx.recv().expect("the runtime's handle");
        let (_readings_tx, readings) = watch::channel(Arc::new(snapshot(0)));
        let (_status_tx, status) = watch::channel(crate::supervisor::Status::default());
        let probes = Arc::new(ProbeRunner::new(
            crate::server::probes_client().expect("probes client"),
        ));
        let feed = Feed {
            readings,
            history: Arc::new(crate::history::HistoryStore::default()),
            alerts: Arc::new(crate::alerts::AlertEngine::new(
                Default::default(),
                Default::default(),
                Default::default(),
            )),
            probes: probes.clone(),
            updater: crate::updater::UpdateManager::for_tests(),
            demand: Arc::new(crate::sampler::SamplerDemand::default()),
            status,
            active_ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            stats: Arc::new(crate::sampler::SamplerStats::default()),
            runtime,
        };

        let live = raise(&feed, WindowLook::default(), None).expect("compact window opens");
        let hwnd = live.shell.hwnd;

        // Manual recheck returning an empty list shows the turnkey empty toast.
        live.manual_recheck.set(true);
        live.report.send(Vec::new()).unwrap();
        // SAFETY: synthetic WM_SERVICES on this thread's live window.
        unsafe { SendMessageW(hwnd, WM_SERVICES, 0, 0) };
        assert_eq!(live.ui.get_services().row_count(), 0);
        assert_eq!(
            live.ui.get_toast_text().as_str(),
            "No service checks configured"
        );

        // Populating a check via WM_SERVICES updates rows and shows "Services updated".
        live.manual_recheck.set(true);
        live.report
            .send(vec![ProbeResult {
                name: "API".into(),
                url: "https://api.example.com".into(),
                ok: true,
                status_code: Some(200),
                expected_status: None,
                latency_ms: 42,
                error: None,
                tls_expiry_days: None,
                uptime_percent: Some(100.0),
                history_ms: vec![Some(42)],
            }])
            .unwrap();
        // SAFETY: synthetic WM_SERVICES on this thread's live window.
        unsafe { SendMessageW(hwnd, WM_SERVICES, 0, 0) };
        assert_eq!(live.ui.get_services().row_count(), 1);
        assert_eq!(live.ui.get_toast_text().as_str(), "Services updated");

        // Clearing probes via ProbeRunner::clear_empty + WM_PROBES_REV clears the UI.
        probes.clear_empty(Duration::from_secs(5));
        // SAFETY: synthetic WM_PROBES_REV on this thread's live window.
        unsafe { SendMessageW(hwnd, WM_PROBES_REV, 0, 0) };
        assert_eq!(live.ui.get_services().row_count(), 0);

        drop(live);
        assert!(shut().is_some());
        let _ = stop.send(());
        collector.join().expect("the runtime's thread ends");
    }
}
