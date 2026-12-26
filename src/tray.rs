//! Windows system tray mode.
//!
//! Started normally (double-clicked, or from a terminal), the collector
//! moves into the background and puts an icon in the notification area,
//! with a right-click menu to open, stop, start, restart or quit it. It
//! works like this:
//!
//! 1. The process that was started is the *launcher*. It starts a copy of
//!    the program with no console, passes it the same arguments, and relays
//!    its log output from a pipe. Once the copy is listening (it logs
//!    "Listening on ..." and then signals the launcher), the launcher
//!    exits, so a terminal gets its prompt back with the address on screen. Double-clicked, the launcher
//!    hides its console window straight away and shows a message box only
//!    if the copy fails to start.
//! 2. The copy is the *tray process*. It runs the collector as usual and
//!    owns the icon. Its log still goes to the log file. The menu also
//!    shows how many dashboards are connected and the version, and
//!    double-clicking the icon opens the Vigil window: a compact
//!    dashboard drawn by the program itself (``compact/``), as is
//!    Settings (``settings/``). The full dashboard has a window of its
//!    own with a WebView2 control in it (``window.rs``), opened from the
//!    compact one or from the menu. Without WebView2 on the computer, it
//!    opens in the browser.
//!
//! Only one copy runs per computer (see ``Instance``). Started again while
//! one is running, it opens that copy's window (double-clicked) or says
//! where it is (from a terminal) and exits.
//!
//! ``--foreground`` skips all of this and runs in the console as before,
//! with Ctrl-C to stop. So do services and ``SYSTEM`` scheduled tasks
//! (session 0, which has no desktop to put an icon on) and runs whose
//! output is redirected to a file or pipe.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use crate::alerts::{AlertLevel, AlertNotification, NotificationKind};
use crate::compact;
use crate::config;
use crate::desktop::{
    DOT_CRIT_RGB, DOT_WARN_RGB, TrayMetrics, live_tooltip, meter_icon_pixels, overlay_badge,
    parse_hotkey,
};
use crate::native::snap;
use crate::server::control::Panel;
use crate::settings;
use crate::supervisor::Command as Request;
use crate::updater::UpdatePhase;
use crate::window;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_HOTKEY_ALREADY_REGISTERED,
    GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, GetDC, GetDIBits, HBITMAP, ReleaseDC,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetConsoleProcessList, GetConsoleWindow, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetSystemMetricsForDpi,
    SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIIF_WARNING,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreateIconFromResourceEx, CreateIconIndirect,
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GetCursorPos, GetIconInfo, GetMessageW, GetSystemMetrics,
    GetWindowTextW, HICON, ICONINFO, KillTimer, LR_DEFAULTCOLOR, MB_ICONERROR, MB_OK,
    MENUITEMINFOW, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MIIM_BITMAP, MSG, MSGFLT_ALLOW,
    MessageBoxW, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SW_HIDE, SW_SHOWNORMAL,
    SetForegroundWindow, SetMenuDefaultItem, SetMenuItemInfoW, SetTimer, SetWindowTextW,
    ShowWindow, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CONTEXTMENU, WM_DESTROY, WM_ENDSESSION, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_NULL, WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
};

/// Set on the tray process so it knows it is the copy, not the launcher.
const CHILD_ENV: &str = "VIGIL_TRAY_CHILD";
/// Set on the tray process when the launcher's console shows colour, so
/// the log lines it relays keep their colours.
pub const COLOR_ENV: &str = "VIGIL_FORCE_COLOR";
/// Set on the tray process when it was double-clicked: if the port is
/// taken, it moves on to the next free one (see ``server::bind``).
const FREE_PORT_ENV: &str = "VIGIL_FIND_FREE_PORT";
/// Printed by the tray process once it is listening, so the launcher
/// knows when to exit even with logging turned off. Never shown.
const READY_LINE: &str = "vigil:listening";

/// Window class of the tray's hidden window. Scripts can find the window
/// by this name and post a menu command to it (see ``ID_RESTART``).
/// The class name also lets older Vigil launchers find the running copy.
const CLASS_NAME: &str = "VigilCollectorTray";
const ID_RESTART: usize = 1;
const ID_QUIT: usize = 2;
const ID_CONNECTIONS: usize = 3;
const ID_VERSION: usize = 4;
const ID_OPEN: usize = 5;
const ID_ADDRESS: usize = 6;
const ID_BROWSER: usize = 7;
const ID_SETTINGS: usize = 8;
/// "Stop serving" or "Start serving", whichever applies.
const ID_SERVING: usize = 9;
const ID_FULL: usize = 10;
const ID_UPDATE: usize = 11;
const ID_SNOOZE_30M: usize = 12;
const ID_SNOOZE_2H: usize = 13;
const ID_SNOOZE_RESUME: usize = 14;
const ID_HUD_CLICK_THROUGH: usize = 15;
const WM_TRAY: u32 = WM_APP + 1;
/// Posted by a second copy to the running one: open the Vigil window.
const WM_OPEN_DASHBOARD: u32 = WM_APP + 2;
/// Posted by ``TrayHandle::set_url`` once the server's latest address has
/// been placed in ``PendingUrl``: the server moved, stopped or started.
const WM_SERVER_CHANGED: u32 = WM_APP + 3;
/// Posted by ``TrayHandle::notify`` once an alert balloon has been queued.
const WM_ALERT_NOTIFY: u32 = WM_APP + 4;
/// Posted by ``TrayHandle::set_alert_state`` when active alert severity or
/// count changes.
const WM_ALERT_STATE: u32 = WM_APP + 5;
/// Posted by ``TrayHandle::set_telemetry`` when a throttled telemetry summary
/// arrives for the hover tooltip and opt-in meter icon.
const WM_TRAY_TELEMETRY: u32 = WM_APP + 6;
/// Identifier registered with ``RegisterHotKey`` for toggling Vigil's window.
const HOTKEY_ID: i32 = 1;
/// Identifier registered with ``RegisterHotKey`` for toggling click-through HUD.
const HOTKEY_CLICK_THROUGH_ID: i32 = 2;
/// Maximum queued desktop alert notifications waiting for the tray thread.
const MAX_PENDING_ALERTS: usize = 8;
/// Held by the running copy, whatever its mode. ``Global\`` makes it one
/// per computer rather than one per signed-in user, so a ``SYSTEM`` task
/// and a tray icon can't both run. Older Vigil versions claim the same mutex.
const INSTANCE_MUTEX: &str = "Global\\VigilCollector";
/// Start of the tray window's title, which is followed by the dashboard
/// URL so a second copy can say where the running one is.
const WINDOW_TITLE: &str = "Vigil ";
/// The tray window's timer for trying again to add an icon the taskbar
/// couldn't take, and how often it tries.
const ICON_TIMER: usize = 1;
const ICON_RETRY_MS: u32 = 5_000;
/// How long the tray holds a sign-out or shutdown for Vigil to stop.
/// After about five seconds Windows offers to close programs that hold
/// it up.
const END_SESSION_WAIT: Duration = Duration::from_millis(4_500);
/// Window during which a tray single-click following a blur-dismissed flyout
/// is treated as the same click that dismissed it, preventing an open bounce.
const FLYOUT_BLUR_GUARD: Duration = Duration::from_millis(300);
/// Win32 ``shellapi.h`` keyboard activation notification for ``NOTIFYICON_VERSION_4``
/// (``NIN_SELECT | NINF_KEY`` = ``WM_USER + 1``), omitted from ``windows-sys``.
const NIN_KEYSELECT: u32 = NIN_SELECT | 0x1;

/// ``DETACHED_PROCESS``: the copy gets no console at all, so nothing
/// flashes on screen and closing the terminal doesn't stop it.
const DETACHED_PROCESS: u32 = 0x0000_0008;
/// Keeps Ctrl-C in the terminal from reaching the copy.
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

const ICON: &[u8] = include_bytes!("../web/public/favicon.ico");
/// The dot beside the connection count: the dashboard's "success" green
/// while serving, its muted grey while stopped, or amber/red during alerts.
const DOT_RGB: [u8; 3] = [0x41, 0xb8, 0x83];
const DOT_STOPPED_RGB: [u8; 3] = [0x94, 0xa3, 0xb8];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Run in this console, as on every other platform.
    Foreground,
    /// Start the tray process and exit once it is listening.
    Launcher,
    /// This is the tray process.
    Tray,
}

pub fn mode(foreground: bool) -> Mode {
    if mode_is_tray() {
        return Mode::Tray;
    }
    if foreground || in_session_zero() || !stdout_is_console() {
        return Mode::Foreground;
    }
    Mode::Launcher
}

/// Services and tasks that run as ``SYSTEM`` live in session 0, which
/// has no desktop or notification area.
fn in_session_zero() -> bool {
    let mut session = 0u32;
    // SAFETY: valid out-pointer; on failure we assume a normal session.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) != 0 && session == 0 }
}

fn stdout_is_console() -> bool {
    let mut mode = 0;
    // SAFETY: GetConsoleMode only writes the out-pointer, and fails for a
    // handle that isn't a console (a file, a pipe, or none at all).
    unsafe { GetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), &mut mode) != 0 }
}

/// True when the console belongs to this process alone, which is the case
/// when it was double-clicked rather than started from a terminal.
fn owns_console() -> bool {
    let mut ids = [0u32; 2];
    // SAFETY: the buffer and its length match.
    unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) == 1 }
}

pub(crate) fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn tray_command() -> std::io::Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(std::env::args_os().skip(1))
        .env(CHILD_ENV, "1")
        .stdin(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    Ok(cmd)
}

/// Starts the tray process, relays its startup log, and exits once it is
/// listening (or with its error if it stops first).
pub fn launch(color: bool) -> ! {
    let double_clicked = owns_console();
    if double_clicked {
        // SAFETY: hides the console window this process was given; a null
        // handle (no window) is ignored by ShowWindow.
        unsafe { ShowWindow(GetConsoleWindow(), SW_HIDE) };
    }

    let fail = |message: String| -> ! {
        eprintln!("{message}");
        if double_clicked {
            let text = wide(message.trim());
            let caption = wide("Vigil");
            // SAFETY: both strings are NUL-terminated and outlive the call.
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    text.as_ptr(),
                    caption.as_ptr(),
                    MB_OK | MB_ICONERROR,
                )
            };
        }
        std::process::exit(1);
    };

    if Instance::exists() {
        if double_clicked && show_running() {
            std::process::exit(0);
        }
        fail(already_running_message());
    }

    let child = tray_command().and_then(|mut cmd| {
        if color {
            cmd.env(COLOR_ENV, "1");
        }
        if double_clicked {
            cmd.env(FREE_PORT_ENV, "1");
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
    });
    let mut child = match child {
        Ok(child) => child,
        Err(e) => fail(format!("vigil: couldn't start in the background: {e}")),
    };

    // stderr carries the odd early warning (a log file that can't be
    // opened); collect it on its own thread so neither pipe can fill up.
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let stderr_reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });

    let mut seen = String::new();
    let mut lines = BufReader::new(child.stdout.take().expect("stdout is piped"));
    let mut out = std::io::stdout();
    let mut line = Vec::new();
    loop {
        line.clear();
        match lines.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        if text.trim_end() == READY_LINE {
            std::process::exit(0);
        }
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
        seen.push_str(&text);
    }

    // The tray process stopped before it was listening.
    let status = child.wait();
    let errors = stderr_reader.join().unwrap_or_default();
    let mut message = strip_ansi(&seen);
    message.push_str(&errors);
    if message.trim().is_empty() {
        message = match status {
            Ok(s) => format!("vigil stopped during startup ({s})."),
            Err(e) => format!("vigil stopped during startup: {e}"),
        };
    }
    if !errors.is_empty() {
        eprint!("{errors}");
    }
    if double_clicked {
        fail(message);
    }
    std::process::exit(1);
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI sequences: ESC [ ... final byte in @..~
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) && c != '[' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Tells the launcher that the server is listening. Does nothing outside
/// the tray process.
pub fn notify_listening() {
    if mode_is_tray() {
        let mut out = std::io::stdout();
        // The launcher may already be gone (after a restart there is
        // none), so a failed write is fine.
        let _ = writeln!(out, "{READY_LINE}");
        let _ = out.flush();
    }
}

fn mode_is_tray() -> bool {
    std::env::var_os(CHILD_ENV).is_some_and(|v| v == "1")
}

/// Proof that this is the only copy running: holds ``INSTANCE_MUTEX`` until
/// dropped (or the process exits).
pub struct Instance(HANDLE);

impl Instance {
    /// Claims the instance, or says where the running copy is.
    pub fn claim() -> Result<Self, String> {
        let name = wide(INSTANCE_MUTEX);
        // SAFETY: the name is NUL-terminated; the handle is closed on drop.
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            // An existing mutex opens fine (with ERROR_ALREADY_EXISTS) if
            // it's ours to open; one made by another account (a SYSTEM
            // task) fails with access denied. Either way, it's taken.
            let taken = GetLastError();
            if handle.is_null() || taken == ERROR_ALREADY_EXISTS {
                if !handle.is_null() {
                    CloseHandle(handle);
                }
                return Err(already_running_message());
            }
            Ok(Self(handle))
        }
    }

    /// Whether another copy holds the instance, without claiming it.
    fn exists() -> bool {
        let name = wide(INSTANCE_MUTEX);
        // SAFETY: as in ``claim``.
        unsafe {
            let handle = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
            if handle.is_null() {
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            CloseHandle(handle);
            true
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateMutexW and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// The running copy's tray window, if it has one (a ``--foreground`` copy
/// doesn't).
fn running_window() -> HWND {
    let class = wide(CLASS_NAME);
    // SAFETY: the class name is NUL-terminated.
    unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) }
}

/// The running copy's dashboard URL, read from its tray window's title.
fn running_url() -> Option<String> {
    let hwnd = running_window();
    if hwnd.is_null() {
        return None;
    }
    let mut buf = [0u16; 256];
    // SAFETY: the buffer and its length match.
    let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    let title = String::from_utf16_lossy(&buf[..len.max(0) as usize]);
    title
        .strip_prefix(WINDOW_TITLE)
        .filter(|url| !url.is_empty())
        .map(str::to_string)
}

/// Asks the running copy to open the Vigil window (the compact one, or
/// the full dashboard if that can't be made). False if it has no tray
/// window to ask.
fn show_running() -> bool {
    let hwnd = running_window();
    // SAFETY: posting to another process's window is fine; a stale handle
    // just fails.
    !hwnd.is_null() && unsafe { PostMessageW(hwnd, WM_OPEN_DASHBOARD, 0, 0) } != 0
}

fn already_running_message() -> String {
    match running_url() {
        Some(url) => format!(
            "Vigil is already running at {url}. Use its tray icon to open, \
             restart or quit it."
        ),
        None => "Vigil is already running on this computer.".into(),
    }
}

/// Whether a taken port should move this process on to the next free one.
pub fn find_free_port() -> bool {
    std::env::var_os(FREE_PORT_ENV).is_some_and(|v| v == "1")
}

/// Where the full dashboard's window loads from: the tray process's
/// private listener and its secret for this run (see ``server::control``).
pub struct WindowEndpoint {
    /// ``http://127.0.0.1:<port>``
    pub origin: String,
    pub token: String,
}

/// What Vigil's windows are fed from and work through, handed over by
/// ``main``.
pub struct Windows {
    /// The readings the compact window shows.
    pub feed: Option<compact::Feed>,
    /// What Settings shows and changes.
    pub panel: Panel,
    /// Where the full dashboard's window loads from; without it the full
    /// dashboard opens in the browser.
    pub full: Option<WindowEndpoint>,
}

/// The tray icon. It lives on its own thread, which runs the Win32
/// message loop the icon, its menu and Vigil's windows need. ``close``
/// takes the icon and the windows away. Dropping it does too, and then
/// lets a sign-out the tray is holding open go on (see
/// ``session_ending``) and waits for the thread to end.
pub struct Tray {
    hwnd: usize,
    thread: Option<JoinHandle<()>>,
    /// The latest server URL waiting for the tray thread to pick up.
    pending_url: Arc<PendingUrl>,
    /// Queued native toast/balloon alert notifications.
    pending_alerts: Arc<PendingAlerts>,
    /// Latest worst active alert level and active count.
    alert_state: Arc<PendingAlertState>,
    /// Latest throttled telemetry sample for the hover tooltip and meter icon.
    pending_telemetry: Arc<PendingTelemetry>,
    /// Told when ``main`` has shut down.
    shut_down: Arc<ShutDown>,
    /// ``close`` has been asked for.
    closed: bool,
}

impl Tray {
    /// ``url`` is the dashboard's address, shown in the tooltip and the
    /// menu. ``connections`` is the server's count of open WebSocket
    /// sessions, read each time the menu opens. ``windows`` is what the
    /// windows opened from here need.
    ///
    /// An error means the thread or its hidden window couldn't be made.
    /// An icon the taskbar can't take yet isn't one: it is added as soon
    /// as it can be (see ``show_icon``).
    pub fn start(
        url: String,
        requests: UnboundedSender<Request>,
        connections: Arc<AtomicUsize>,
        windows: Windows,
    ) -> anyhow::Result<Self> {
        let (ready_tx, ready_rx) = std_mpsc::channel();
        let pending_url = Arc::new(PendingUrl::default());
        let queued = pending_url.clone();
        let pending_alerts = Arc::new(PendingAlerts::default());
        let queued_alerts = pending_alerts.clone();
        let alert_state = Arc::new(PendingAlertState::default());
        let shared_alert_state = alert_state.clone();
        let pending_telemetry = Arc::new(PendingTelemetry::default());
        let shared_telemetry = pending_telemetry.clone();
        let shut_down = Arc::new(ShutDown::default());
        let told = shut_down.clone();
        let thread = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                run(
                    url,
                    requests,
                    connections,
                    windows,
                    queued,
                    queued_alerts,
                    shared_alert_state,
                    shared_telemetry,
                    told,
                    ready_tx,
                )
            })
            .map_err(|e| anyhow::anyhow!("couldn't start the tray's thread: {e}"))?;
        match ready_rx.recv() {
            Ok(Ok(hwnd)) => Ok(Self {
                hwnd,
                thread: Some(thread),
                pending_url,
                pending_alerts,
                alert_state,
                pending_telemetry,
                shut_down,
                closed: false,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(anyhow::anyhow!(e))
            }
            Err(_) => Err(anyhow::anyhow!("the tray thread stopped during startup")),
        }
    }

    /// A way to tell the tray about the server and alerts from another thread.
    pub fn handle(&self) -> TrayHandle {
        TrayHandle {
            hwnd: self.hwnd,
            pending_url: self.pending_url.clone(),
            pending_alerts: self.pending_alerts.clone(),
            alert_state: self.alert_state.clone(),
            pending_telemetry: self.pending_telemetry.clone(),
        }
    }

    /// Takes the icon away and closes Vigil's windows, without waiting:
    /// the tray thread does it, and then ends.
    pub fn close(&mut self) {
        if !std::mem::replace(&mut self.closed, true) {
            // SAFETY: the window belongs to the tray thread, which closes
            // it on WM_CLOSE. Once it has gone, posting just fails.
            unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) };
        }
    }
}

/// How the tray thread, when Windows is signing out or shutting down,
/// waits for ``main`` to finish shutting down (see ``session_ending``).
#[derive(Default)]
struct ShutDown {
    done: Mutex<bool>,
    told: Condvar,
}

impl ShutDown {
    /// Shutting down is over: a thread waiting for it goes on.
    fn finish(&self) {
        *self.done.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.told.notify_all();
    }

    /// Waits until ``finish``, for ``limit`` at most. False if the time ran
    /// out first.
    fn wait(&self, limit: Duration) -> bool {
        let done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        let (done, _) = self
            .told
            .wait_timeout_while(done, limit, |done| !*done)
            .unwrap_or_else(PoisonError::into_inner);
        *done
    }
}

/// The newest dashboard address waiting for the tray thread to apply.
/// Keeping it here instead of passing a raw pointer in ``lparam`` means an
/// outside process posting ``WM_SERVER_CHANGED`` can't corrupt memory,
/// several updates coalesce to the latest one, and an unread address is
/// freed cleanly if the tray closes first.
#[derive(Default)]
struct PendingUrl(Mutex<Option<Option<String>>>);

impl PendingUrl {
    fn store(&self, url: Option<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(url);
    }

    fn take(&self) -> Option<Option<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TrayAlert {
    title: String,
    body: String,
    info_flags: u32,
    is_update: bool,
}

/// Bounded queue of native Windows alert balloons waiting for the tray thread.
#[derive(Default)]
struct PendingAlerts(Mutex<VecDeque<TrayAlert>>);

impl PendingAlerts {
    fn push(&self, alert: TrayAlert) {
        let mut queue = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if queue.len() >= MAX_PENDING_ALERTS {
            queue.pop_front();
        }
        queue.push_back(alert);
    }

    fn drain(&self) -> Vec<TrayAlert> {
        let mut queue = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        queue.drain(..).collect()
    }
}

/// Lock-free active alert severity and count packed into one ``AtomicU64``
/// so the tray thread never observes a torn pair.
#[derive(Default)]
struct PendingAlertState(AtomicU64);

impl PendingAlertState {
    const COUNT_MASK: u64 = 0x00ff_ffff_ffff_ffff;

    fn store(&self, level: AlertLevel, active_count: usize) {
        let count = (active_count as u64).min(Self::COUNT_MASK);
        let packed = (u64::from(level as u8) << 56) | count;
        self.0.store(packed, Ordering::Release);
    }

    fn load(&self) -> (AlertLevel, usize) {
        let packed = self.0.load(Ordering::Acquire);
        let level = AlertLevel::from_u8((packed >> 56) as u8);
        let count = (packed & Self::COUNT_MASK) as usize;
        (level, count)
    }
}

/// Newest coalesced telemetry summary waiting for the tray thread.
#[derive(Default)]
struct PendingTelemetry(Mutex<Option<TrayMetrics>>);

impl PendingTelemetry {
    fn store(&self, metrics: TrayMetrics) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(metrics);
    }

    fn take(&self) -> Option<TrayMetrics> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// Releases single-threaded COM on the tray thread when it leaves ``run``,
/// if ``CoInitializeEx`` succeeded (``S_OK`` or ``S_FALSE``).
struct ComGuard;

impl ComGuard {
    fn init() -> Option<Self> {
        // SAFETY: sets up STA COM on the current thread; ``CoUninitialize``
        // runs on drop only when this call returned a success HRESULT.
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        (hr >= 0).then_some(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: paired with the successful ``CoInitializeEx`` on this
        // same thread.
        unsafe { CoUninitialize() };
    }
}

/// Tells the tray thread when the server moves, stops or starts, or when
/// sustained alerts fire or change state.
#[derive(Clone)]
pub struct TrayHandle {
    hwnd: usize,
    pending_url: Arc<PendingUrl>,
    pending_alerts: Arc<PendingAlerts>,
    alert_state: Arc<PendingAlertState>,
    pending_telemetry: Arc<PendingTelemetry>,
}

impl TrayHandle {
    /// ``url`` is the dashboard's address now, or ``None`` while the
    /// server is stopped.
    pub fn set_url(&self, url: Option<String>) {
        self.pending_url.store(url);
        // SAFETY: parameterless wake-up posted to the tray window; if the
        // window has gone, posting simply fails and the slot drops cleanly
        // with the tray and handle.
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_SERVER_CHANGED, 0, 0);
        }
    }

    /// Shows a native Windows notification balloon/toast from the tray icon.
    pub fn notify(&self, note: &AlertNotification) {
        let info_flags = match note.kind {
            NotificationKind::Critical => NIIF_ERROR,
            NotificationKind::Warning => NIIF_WARNING,
            NotificationKind::Resolved | NotificationKind::Test => NIIF_INFO,
        };
        self.pending_alerts.push(TrayAlert {
            title: format!("Vigil — {}", note.title),
            body: note.body.clone(),
            info_flags,
            is_update: false,
        });
        // SAFETY: parameterless wake-up posted to the tray window.
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_ALERT_NOTIFY, 0, 0);
        }
    }

    /// Shows a native Windows tray notification balloon announcing a new Vigil
    /// release. Clicking the notification opens Settings on the About/Updates tab.
    pub fn notify_update_available(&self, version: &str) {
        self.pending_alerts.push(TrayAlert {
            title: format!("Vigil v{version} available"),
            body: "Click to open Settings, view release notes and update Vigil.".into(),
            info_flags: NIIF_INFO,
            is_update: true,
        });
        // SAFETY: parameterless wake-up posted to the tray window.
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_ALERT_NOTIFY, 0, 0);
        }
    }

    /// Updates the tray badge, tooltip, and menu status dot for active alerts.
    pub fn set_alert_state(&self, level: AlertLevel, active_count: usize) {
        self.alert_state.store(level, active_count);
        // SAFETY: parameterless wake-up posted to the tray window.
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_ALERT_STATE, 0, 0);
        }
    }

    /// Forwards a throttled telemetry summary for the live hover tooltip and
    /// opt-in 8-step meter icon.
    pub fn set_telemetry(&self, metrics: TrayMetrics) {
        self.pending_telemetry.store(metrics);
        // SAFETY: parameterless wake-up posted to the tray window.
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_TRAY_TELEMETRY, 0, 0);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // First, or a tray thread holding a sign-out open would wait out
        // ``END_SESSION_WAIT`` before it got to the WM_CLOSE.
        self.shut_down.finish();
        self.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct State {
    hwnd: HWND,
    icon: NOTIFYICONDATAW,
    icon_size: i32,
    hicon_normal: HICON,
    hicon_warn: HICON,
    hicon_crit: HICON,
    /// Active opt-in 8-step CPU/RAM meter icon, rebuilt only when its
    /// quantised ``(cpu_bucket, mem_bucket, alert_level)`` changes.
    hicon_meter: HICON,
    meter_key: Option<(u8, u8, AlertLevel)>,
    tray_meter: bool,
    tray_single_click: bool,
    /// Set on ``WM_LBUTTONDOWN`` when clicking the tray icon while an unpinned
    /// flyout is open (or just dismissed by focus loss) so the matching
    /// ``NIN_SELECT`` does not immediately reopen the flyout.
    suppress_next_select: bool,
    hotkey: String,
    hotkey_registered: bool,
    click_through_hotkey: String,
    click_through_hotkey_registered: bool,
    requests: UnboundedSender<Request>,
    taskbar_created: u32,
    connections: Arc<AtomicUsize>,
    /// The dashboard's address, or ``None`` while the server is stopped.
    url: Option<String>,
    /// Latest throttled telemetry sample for the tooltip and meter icon.
    metrics: Option<TrayMetrics>,
    /// Pending address updates posted from the runtime thread.
    pending_url: Arc<PendingUrl>,
    /// Queued alert balloon notifications posted from the runtime thread.
    pending_alerts: Arc<PendingAlerts>,
    /// Shared active alert severity and count.
    alert_state: Arc<PendingAlertState>,
    /// Pending telemetry sample posted from the runtime thread.
    pending_telemetry: Arc<PendingTelemetry>,
    alert_level: AlertLevel,
    alert_count: usize,
    feed: Option<compact::Feed>,
    panel: Panel,
    window: Option<WindowEndpoint>,
    /// Whether the missing-WebView2 warning has been logged, so it is
    /// said once rather than at every double-click.
    warned: bool,
    /// The same, for a compact window that couldn't be opened, and for
    /// Settings.
    warned_compact: bool,
    warned_settings: bool,
    /// Told when ``main`` has shut down (see ``session_ending``).
    shut_down: Arc<ShutDown>,
    /// Windows is signing out or shutting down: nothing opens again,
    /// and the icon stays away.
    ending: bool,
    /// True when the most recent tray notification balloon announced an update
    /// so clicking the balloon opens Settings -> About instead of the compact window.
    last_balloon_is_update: bool,
    /// Last observed Windows ``AppsUseLightTheme`` preference (``true`` = dark),
    /// used to deduplicate repeated ``WM_SETTINGCHANGE`` theme broadcasts.
    system_dark: bool,
    /// Display temperature unit used for the live tray hover tooltip.
    temp_unit: config::TempUnit,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn send(request: Request) {
    STATE.with_borrow(|state| {
        if let Some(state) = state {
            let _ = state.requests.send(request);
        }
    });
}

/// Copies ``text`` into a fixed UTF-16 ``NOTIFYICONDATAW`` buffer without
/// splitting a surrogate pair, leaving space for the trailing NUL.
fn write_wide_buf<const N: usize>(buf: &mut [u16; N], text: &str) {
    *buf = [0; N];
    let mut pos = 0;
    let mut pair = [0u16; 2];
    for ch in text.chars() {
        let encoded = ch.encode_utf16(&mut pair);
        if pos + encoded.len() >= N {
            break;
        }
        buf[pos..pos + encoded.len()].copy_from_slice(encoded);
        pos += encoded.len();
    }
}

/// Writes ``text`` into the icon's tooltip field, cut to fit.
fn set_tip(icon: &mut NOTIFYICONDATAW, text: &str) {
    write_wide_buf(&mut icon.szTip, text);
}

/// The hidden window's title: ``WINDOW_TITLE`` then the address, which
/// is how a second copy finds out where this one is.
fn window_title(url: Option<&str>) -> Vec<u16> {
    wide(format!("{WINDOW_TITLE}{}", url.unwrap_or_default()))
}

/// Selects the desired tray ``HICON`` and updates ``state.icon``'s handle and
/// hover tooltip. Returns ``None`` when neither the icon handle nor tooltip
/// text changed (avoiding redundant Explorer IPC). When only the tooltip
/// changed, returns a ``NOTIFYICONDATAW`` carrying ``NIF_TIP | NIF_SHOWTIP``
/// without ``NIF_ICON`` (leaving ``state.icon.uFlags`` intact for ``NIM_ADD``
/// and ``TaskbarCreated``). Any superseded meter ``HICON`` returned alongside
/// it must be destroyed *after* ``Shell_NotifyIconW(NIM_MODIFY, ...)``.
fn prepare_icon_update(state: &mut State) -> Option<(NOTIFYICONDATAW, HICON)> {
    let prev_hicon = state.icon.hIcon;
    let prev_tip = state.icon.szTip;
    let mut replaced_meter = std::ptr::null_mut();
    let hicon = if state.tray_meter
        && let Some(metrics) = state.metrics
    {
        let (cpu_b, mem_b) = metrics.buckets();
        let key = (cpu_b, mem_b, state.alert_level);
        if state.meter_key != Some(key) || state.hicon_meter.is_null() {
            let pixels = meter_icon_pixels(state.icon_size as usize, key.0, key.1, key.2);
            let next = icon_from_pixels(state.icon_size, &pixels);
            if !next.is_null() {
                replaced_meter = std::mem::replace(&mut state.hicon_meter, next);
                state.meter_key = Some(key);
            }
        }
        if state.hicon_meter.is_null() {
            logo_for_level(state)
        } else {
            state.hicon_meter
        }
    } else {
        if !state.hicon_meter.is_null() {
            replaced_meter = std::mem::replace(&mut state.hicon_meter, std::ptr::null_mut());
            state.meter_key = None;
        }
        logo_for_level(state)
    };
    state.icon.hIcon = hicon;
    set_tip(
        &mut state.icon,
        &live_tooltip(
            state.url.as_deref(),
            state.metrics.as_ref(),
            state.alert_count,
            state.temp_unit,
        ),
    );
    let icon_changed = state.icon.hIcon != prev_hicon;
    let tip_changed = state.icon.szTip != prev_tip;
    if !icon_changed && !tip_changed && replaced_meter.is_null() {
        return None;
    }
    let mut modify = state.icon;
    modify.uFlags = match (icon_changed, tip_changed) {
        (true, true) => NIF_ICON | NIF_TIP | NIF_SHOWTIP,
        (true, false) => NIF_ICON | NIF_SHOWTIP,
        (false, _) => NIF_TIP | NIF_SHOWTIP,
    };
    Some((modify, replaced_meter))
}

fn logo_for_level(state: &mut State) -> HICON {
    match state.alert_level {
        AlertLevel::Ok => state.hicon_normal,
        AlertLevel::Warning => {
            if state.hicon_warn.is_null() {
                state.hicon_warn = badged_icon(state.icon_size, DOT_WARN_RGB);
            }
            if state.hicon_warn.is_null() {
                state.hicon_normal
            } else {
                state.hicon_warn
            }
        }
        AlertLevel::Critical => {
            if state.hicon_crit.is_null() {
                state.hicon_crit = badged_icon(state.icon_size, DOT_CRIT_RGB);
            }
            if state.hicon_crit.is_null() {
                state.hicon_normal
            } else {
                state.hicon_crit
            }
        }
    }
}

/// Pushes an updated icon/tooltip to Explorer and destroys any replaced meter
/// ``HICON`` once Explorer holds the new handle.
fn commit_icon_update(icon: NOTIFYICONDATAW, replaced_meter: HICON) {
    // SAFETY: ``icon`` is fully initialised for this thread's live tray icon;
    // ``replaced_meter`` is no longer referenced once ``NIM_MODIFY`` finishes.
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &icon);
        if !replaced_meter.is_null() {
            DestroyIcon(replaced_meter);
        }
    }
}

/// The server moved, stopped or started: bring the tooltip, the menu's
/// address and the hidden window's title up to date.
fn server_changed(hwnd: HWND, url: Option<String>) {
    let update = STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        state.url = url.clone();
        prepare_icon_update(state)
    });
    let title = window_title(url.as_deref());
    if let Some((icon, replaced)) = update {
        commit_icon_update(icon, replaced);
    }
    // SAFETY: the title is NUL-terminated and the window is this thread's own.
    unsafe {
        SetWindowTextW(hwnd, title.as_ptr());
    }
}

/// Displays a native Windows notification balloon/toast without keeping
/// ``NIF_INFO`` set on ``State::icon`` (so later tooltip or icon updates
/// never re-trigger an old alert).
fn show_alert_balloon(alert: TrayAlert) {
    let Some(mut balloon) = STATE.with_borrow_mut(|state| {
        let s = state.as_mut()?;
        s.last_balloon_is_update = alert.is_update;
        Some(s.icon)
    }) else {
        return;
    };
    balloon.uFlags = NIF_INFO | NIF_SHOWTIP;
    balloon.dwInfoFlags = alert.info_flags;
    write_wide_buf(&mut balloon.szInfoTitle, &alert.title);
    write_wide_buf(&mut balloon.szInfo, &alert.body);
    // SAFETY: ``balloon`` is a fully initialised ``NOTIFYICONDATAW`` for this
    // thread's own live tray icon.
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &balloon);
    }
}

/// Updates the tray icon badge and tooltip when the active alert state changes.
fn alert_state_changed() {
    let update = STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        let (level, count) = state.alert_state.load();
        if state.alert_level == level && state.alert_count == count {
            return None;
        }
        state.alert_level = level;
        state.alert_count = count;
        prepare_icon_update(state)
    });
    if let Some((icon, replaced)) = update {
        commit_icon_update(icon, replaced);
    }
}

/// Applies the newest throttled telemetry summary to the live tooltip and
/// opt-in 8-step tray meter icon.
fn telemetry_changed() {
    let update = STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        let metrics = state.pending_telemetry.take()?;
        state.metrics = Some(metrics);
        prepare_icon_update(state)
    });
    if let Some((icon, replaced)) = update {
        commit_icon_update(icon, replaced);
    }
}

/// Authoritative tray desktop preferences read by native Settings on the tray
/// thread so UI controls reflect live hotkey registration status and canonical
/// chord casing.
pub(crate) struct LiveDesktopState {
    pub tray_meter: bool,
    pub tray_single_click: bool,
    pub hotkey: String,
    pub hotkey_registered: bool,
    pub click_through_hotkey: String,
    pub click_through_hotkey_registered: bool,
}

/// Pure fallback desktop state derived from ``window.json`` when the tray
/// window is not active (such as in headless tests or non-tray runs).
fn fallback_desktop_state(prefs: &config::DesktopPrefs) -> LiveDesktopState {
    let canonical = parse_hotkey(&prefs.hotkey)
        .ok()
        .flatten()
        .map(|hk| hk.canonical)
        .unwrap_or_default();
    let registered = !canonical.is_empty();
    let ct_canonical = parse_hotkey(&prefs.click_through_hotkey)
        .ok()
        .flatten()
        .map(|hk| hk.canonical)
        .unwrap_or_default();
    let ct_registered = !ct_canonical.is_empty() && ct_canonical != canonical;
    LiveDesktopState {
        tray_meter: prefs.tray_meter,
        tray_single_click: prefs.tray_single_click,
        hotkey: canonical,
        hotkey_registered: registered,
        click_through_hotkey: ct_canonical,
        click_through_hotkey_registered: ct_registered,
    }
}

/// Rejects assigning the same non-empty hotkey chord to both the show/hide
/// shortcut and the Click-through HUD shortcut.
fn check_hotkey_collision(canonical: &str, other: &str, other_label: &str) -> Result<(), String> {
    if !canonical.is_empty() && canonical == other {
        return Err(format!("That shortcut is already used {other_label}."));
    }
    Ok(())
}

pub(crate) fn live_desktop_state() -> LiveDesktopState {
    STATE.with_borrow(|s| {
        if let Some(s) = s.as_ref() {
            LiveDesktopState {
                tray_meter: s.tray_meter,
                tray_single_click: s.tray_single_click,
                hotkey: s.hotkey.clone(),
                hotkey_registered: s.hotkey_registered,
                click_through_hotkey: s.click_through_hotkey.clone(),
                click_through_hotkey_registered: s.click_through_hotkey_registered,
            }
        } else {
            fallback_desktop_state(&config::desktop_prefs())
        }
    })
}

/// Current screen-space bounding box of Vigil's notification-area icon from
/// Explorer, or ``None`` if unavailable (e.g. hidden inside Explorer's
/// overflow chevron or outside tray mode).
pub(crate) fn tray_icon_rect() -> Option<snap::Rect> {
    let (hwnd, uid) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.hwnd, s.icon.uID)))?;
    if hwnd.is_null() {
        return None;
    }
    let mut rect = RECT::default();
    // SAFETY: ``ident`` is zero-initialised with its exact ``cbSize`` and
    // references this thread's live tray window handle.
    let hr = unsafe {
        let ident = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: hwnd,
            uID: uid,
            guidItem: std::mem::zeroed(),
        };
        Shell_NotifyIconGetRect(&ident, &mut rect)
    };
    (hr >= 0 && rect.right > rect.left && rect.bottom > rect.top).then_some(snap::Rect::new(
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
    ))
}

/// Enables or disables single-left-click tray toggling immediately on the tray
/// thread and persists the choice in ``window.json``.
pub(crate) fn set_tray_single_click(enabled: bool) {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state.as_mut()
            && !state.ending
        {
            state.tray_single_click = enabled;
            state.suppress_next_select = false;
        }
    });
    let mut prefs = config::desktop_prefs();
    prefs.tray_single_click = enabled;
    config::remember_desktop_prefs(&prefs);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayClickAction {
    None,
    /// Suppresses an imminent reopen caused by clicking the tray icon to
    /// dismiss a blur-dismissible flyout; clears the recent-dismiss stamp so
    /// an intentional subsequent click reopens immediately.
    ConsumedBlurDismiss,
    Open,
    Toggle,
}

/// Pure left-click and keyboard-activation state machine for ``WM_TRAY``
/// under ``NOTIFYICON_VERSION_4``.
fn resolve_tray_click(
    event: u32,
    tray_single_click: bool,
    flyout_blur_dismissible: bool,
    recently_dismissed_by_blur: bool,
    suppress_next_select: &mut bool,
) -> TrayClickAction {
    match event {
        WM_LBUTTONDOWN => {
            *suppress_next_select =
                tray_single_click && (flyout_blur_dismissible || recently_dismissed_by_blur);
            TrayClickAction::None
        }
        NIN_SELECT => {
            let suppressed = std::mem::replace(suppress_next_select, false);
            if !tray_single_click {
                return TrayClickAction::None;
            }
            if suppressed || recently_dismissed_by_blur {
                TrayClickAction::ConsumedBlurDismiss
            } else {
                TrayClickAction::Toggle
            }
        }
        NIN_KEYSELECT => {
            *suppress_next_select = false;
            if tray_single_click {
                if recently_dismissed_by_blur {
                    TrayClickAction::ConsumedBlurDismiss
                } else {
                    TrayClickAction::Toggle
                }
            } else {
                TrayClickAction::Open
            }
        }
        WM_LBUTTONDBLCLK => {
            *suppress_next_select = false;
            if tray_single_click {
                TrayClickAction::None
            } else {
                TrayClickAction::Open
            }
        }
        _ => TrayClickAction::None,
    }
}

/// Active global click-through hotkey chord when successfully registered,
/// used to annotate the HUD context menu with its live shortcut hint.
pub(crate) fn active_click_through_hotkey() -> Option<String> {
    STATE.with_borrow(|s| {
        s.as_ref().and_then(|s| {
            (s.click_through_hotkey_registered && !s.click_through_hotkey.is_empty())
                .then(|| s.click_through_hotkey.clone())
        })
    })
}

/// Updates the display temperature unit used by the live tray hover tooltip
/// immediately on the tray thread without waiting for the next telemetry tick.
pub(crate) fn set_temp_unit(unit: config::TempUnit) {
    let update = STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        if state.ending || state.temp_unit == unit {
            return None;
        }
        state.temp_unit = unit;
        prepare_icon_update(state)
    });
    if let Some((icon, replaced)) = update {
        commit_icon_update(icon, replaced);
    }
}

/// Toggles the opt-in 8-step CPU/RAM tray meter icon immediately on the tray
/// thread without touching global hotkey registration.
pub(crate) fn set_tray_meter(enabled: bool) {
    let update = STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        if state.ending {
            return None;
        }
        state.tray_meter = enabled;
        prepare_icon_update(state)
    });
    if let Some((icon, replaced)) = update {
        commit_icon_update(icon, replaced);
    }
    let mut prefs = config::desktop_prefs();
    prefs.tray_meter = enabled;
    config::remember_desktop_prefs(&prefs);
}

/// Registers, updates, or clears the global show/hide hotkey on the tray
/// thread and persists the canonical chord in ``window.json`` only if
/// registration succeeds.
pub(crate) fn set_hotkey(chord: &str) -> Result<String, String> {
    let parsed = parse_hotkey(chord)?;
    let canonical = parsed
        .as_ref()
        .map(|hk| hk.canonical.clone())
        .unwrap_or_default();

    let (hwnd, previous_hotkey, had_hotkey, other_hotkey, ending) = STATE.with_borrow(|s| {
        s.as_ref().map_or_else(
            || {
                let prefs = config::desktop_prefs();
                let other = parse_hotkey(&prefs.click_through_hotkey)
                    .ok()
                    .flatten()
                    .map(|hk| hk.canonical)
                    .unwrap_or_default();
                (std::ptr::null_mut(), String::new(), false, other, false)
            },
            |s| {
                (
                    s.hwnd,
                    s.hotkey.clone(),
                    s.hotkey_registered,
                    s.click_through_hotkey.clone(),
                    s.ending,
                )
            },
        )
    });
    if ending {
        return Err("Vigil is closing.".into());
    }
    check_hotkey_collision(&canonical, &other_hotkey, "for Click-through HUD")?;
    if hwnd.is_null() {
        let mut prefs = config::desktop_prefs();
        prefs.hotkey = canonical.clone();
        config::remember_desktop_prefs(&prefs);
        return Ok(canonical);
    }

    if previous_hotkey != canonical || (!had_hotkey && parsed.is_some()) {
        // SAFETY: unregistering/registering a hotkey owned by this thread's
        // live tray window.
        unsafe {
            let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
            if let Some(hk) = &parsed
                && RegisterHotKey(hwnd, HOTKEY_ID, hk.mods, hk.vk) == 0
            {
                let err = GetLastError();
                if had_hotkey && let Ok(Some(prev)) = parse_hotkey(&previous_hotkey) {
                    let restored = RegisterHotKey(hwnd, HOTKEY_ID, prev.mods, prev.vk) != 0;
                    STATE.with_borrow_mut(|s| {
                        if let Some(s) = s.as_mut() {
                            s.hotkey_registered = restored;
                        }
                    });
                }
                if err == ERROR_HOTKEY_ALREADY_REGISTERED {
                    return Err(format!(
                        "{} is already used by another program.",
                        hk.canonical
                    ));
                }
                return Err(format!("Couldn't register {} (error {err}).", hk.canonical));
            }
        }
    }

    STATE.with_borrow_mut(|state| {
        if let Some(state) = state.as_mut() {
            state.hotkey = canonical.clone();
            state.hotkey_registered = parsed.is_some();
        }
    });
    let mut prefs = config::desktop_prefs();
    prefs.hotkey = canonical.clone();
    config::remember_desktop_prefs(&prefs);
    Ok(canonical)
}

/// Registers, updates, or clears the dedicated global hotkey that toggles
/// Click-through HUD from any app, rejecting collisions with the show/hide
/// hotkey and persisting to ``window.json`` only if registration succeeds.
pub(crate) fn set_click_through_hotkey(chord: &str) -> Result<String, String> {
    let parsed = parse_hotkey(chord)?;
    let canonical = parsed
        .as_ref()
        .map(|hk| hk.canonical.clone())
        .unwrap_or_default();

    let (hwnd, previous_hotkey, had_hotkey, other_hotkey, ending) = STATE.with_borrow(|s| {
        s.as_ref().map_or_else(
            || {
                let prefs = config::desktop_prefs();
                let other = parse_hotkey(&prefs.hotkey)
                    .ok()
                    .flatten()
                    .map(|hk| hk.canonical)
                    .unwrap_or_default();
                (std::ptr::null_mut(), String::new(), false, other, false)
            },
            |s| {
                (
                    s.hwnd,
                    s.click_through_hotkey.clone(),
                    s.click_through_hotkey_registered,
                    s.hotkey.clone(),
                    s.ending,
                )
            },
        )
    });
    if ending {
        return Err("Vigil is closing.".into());
    }
    check_hotkey_collision(&canonical, &other_hotkey, "to toggle the Vigil window")?;
    if hwnd.is_null() {
        let mut prefs = config::desktop_prefs();
        prefs.click_through_hotkey = canonical.clone();
        config::remember_desktop_prefs(&prefs);
        return Ok(canonical);
    }

    if previous_hotkey != canonical || (!had_hotkey && parsed.is_some()) {
        // SAFETY: unregistering/registering a hotkey owned by this thread's
        // live tray window.
        unsafe {
            let _ = UnregisterHotKey(hwnd, HOTKEY_CLICK_THROUGH_ID);
            if let Some(hk) = &parsed
                && RegisterHotKey(hwnd, HOTKEY_CLICK_THROUGH_ID, hk.mods, hk.vk) == 0
            {
                let err = GetLastError();
                if had_hotkey && let Ok(Some(prev)) = parse_hotkey(&previous_hotkey) {
                    let restored =
                        RegisterHotKey(hwnd, HOTKEY_CLICK_THROUGH_ID, prev.mods, prev.vk) != 0;
                    STATE.with_borrow_mut(|s| {
                        if let Some(s) = s.as_mut() {
                            s.click_through_hotkey_registered = restored;
                        }
                    });
                }
                if err == ERROR_HOTKEY_ALREADY_REGISTERED {
                    return Err(format!(
                        "{} is already used by another program.",
                        hk.canonical
                    ));
                }
                return Err(format!("Couldn't register {} (error {err}).", hk.canonical));
            }
        }
    }

    STATE.with_borrow_mut(|state| {
        if let Some(state) = state.as_mut() {
            state.click_through_hotkey = canonical.clone();
            state.click_through_hotkey_registered = parsed.is_some();
        }
    });
    let mut prefs = config::desktop_prefs();
    prefs.click_through_hotkey = canonical.clone();
    config::remember_desktop_prefs(&prefs);
    Ok(canonical)
}

/// Puts the icon in the notification area. If the taskbar can't take it
/// yet (Explorer still starting, just after signing in, or too busy to
/// answer), the window stays and tries again every ``ICON_RETRY_MS``
/// until it can. A taskbar that appears later asks for it as well
/// (``TaskbarCreated``). An icon that gets in after a failed try is
/// logged.
fn show_icon(hwnd: HWND) {
    if add_icon() {
        // SAFETY: a plain call on this thread's own window. It succeeds
        // only when the retry timer was running, so after a failed try.
        if unsafe { KillTimer(hwnd, ICON_TIMER) } != 0 {
            tracing::info!("The tray icon is in the notification area now");
        }
        return;
    }
    tracing::warn!("The taskbar couldn't take the tray icon yet, so trying again until it can");
    // SAFETY: a plain call on this thread's own window.
    unsafe { SetTimer(hwnd, ICON_TIMER, ICON_RETRY_MS, None) };
}

/// Adds the icon. False if the taskbar couldn't take it.
fn add_icon() -> bool {
    let Some(icon) = STATE.with_borrow(|state| state.as_ref().map(|s| s.icon)) else {
        return false;
    };
    // SAFETY: the struct is fully initialised and its window is alive.
    unsafe {
        // An add that timed out may have gone through all the same. Then
        // adding fails from there on, and changing the icon finds it.
        let added =
            Shell_NotifyIconW(NIM_ADD, &icon) != 0 || Shell_NotifyIconW(NIM_MODIFY, &icon) != 0;
        if added {
            Shell_NotifyIconW(NIM_SETVERSION, &icon);
        }
        added
    }
}

/// Windows is signing out or shutting down, and may end the process as
/// soon as every program has answered ``WM_ENDSESSION``. So before this
/// one answers, Vigil's windows close (remembering where they were), the
/// icon goes, the supervisor is asked to quit, and the thread waits, for
/// ``END_SESSION_WAIT`` at most, until ``main`` has shut down and drops
/// the ``Tray``. Nothing ``main`` does meanwhile waits on this thread:
/// it only posts to it.
fn session_ending(hwnd: HWND) {
    tracing::info!("Windows is signing out or shutting down");
    settings::close();
    compact::close();
    window::close();
    let Some((icon, shut_down)) = STATE.with_borrow_mut(|s| {
        s.as_mut().map(|s| {
            s.ending = true;
            (s.icon, s.shut_down.clone())
        })
    }) else {
        return;
    };
    // SAFETY: plain calls for this thread's own window and its icon.
    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        let _ = UnregisterHotKey(hwnd, HOTKEY_CLICK_THROUGH_ID);
        KillTimer(hwnd, ICON_TIMER);
        Shell_NotifyIconW(NIM_DELETE, &icon);
    }
    send(Request::Quit);
    if !shut_down.wait(END_SESSION_WAIT) {
        tracing::warn!("Windows is going on before Vigil has finished stopping");
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    url: String,
    requests: UnboundedSender<Request>,
    connections: Arc<AtomicUsize>,
    windows: Windows,
    pending_url: Arc<PendingUrl>,
    pending_alerts: Arc<PendingAlerts>,
    alert_state: Arc<PendingAlertState>,
    pending_telemetry: Arc<PendingTelemetry>,
    shut_down: Arc<ShutDown>,
    ready: std_mpsc::Sender<Result<usize, String>>,
) {
    // SAFETY: Per-monitor DPI awareness for this thread only, set before
    // COM creates its hidden STA window so the icon is created at the size
    // the taskbar really draws it and menus aren't bitmap-stretched.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // ShellExecuteW (opening the browser) and the full dashboard's
    // WebView2 control both want COM set up on the calling thread,
    // single-threaded as for any UI thread. Declared before the message
    // loop so it drops after every window and COM object has closed.
    let _com = ComGuard::init();

    // SAFETY: all calls below are plain Win32 calls on this thread, with
    // NUL-terminated strings that outlive them.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let title = window_title(Some(&url));
        // A hidden top-level window rather than a message-only one: only
        // top-level windows receive the TaskbarCreated broadcast (sent when
        // Explorer restarts) and WM_ENDSESSION.
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err(format!(
                "couldn't create the tray window: {}",
                std::io::Error::last_os_error()
            )));
            return;
        }

        let icon_size = GetSystemMetrics(SM_CXSMICON).max(16);
        let hicon = load_icon(icon_size);

        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_TRAY,
            hIcon: hicon,
            ..Default::default()
        };
        let initial_temp_unit = config::window_look().temp_unit;
        icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        set_tip(
            &mut icon,
            &live_tooltip(Some(&url), None, 0, initial_temp_unit),
        );

        let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        // Explorer runs as the signed-in user, so a copy run as
        // administrator wouldn't hear its TaskbarCreated without this.
        // Allow WM_OPEN_DASHBOARD too so double-clicking vigil.exe from
        // an unelevated Explorer still opens an elevated copy's window
        // (WM_COMMAND stays filtered so menu actions cannot be driven
        // across privilege levels).
        ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, std::ptr::null_mut());
        ChangeWindowMessageFilterEx(hwnd, WM_OPEN_DASHBOARD, MSGFLT_ALLOW, std::ptr::null_mut());

        let desktop_prefs = config::desktop_prefs();
        let mut hotkey_registered = false;
        let mut canonical_hotkey = String::new();
        match parse_hotkey(&desktop_prefs.hotkey) {
            Ok(Some(hk)) => {
                canonical_hotkey = hk.canonical.clone();
                if RegisterHotKey(hwnd, HOTKEY_ID, hk.mods, hk.vk) != 0 {
                    hotkey_registered = true;
                } else {
                    tracing::warn!(
                        "Global hotkey {} is already used by another program",
                        hk.canonical
                    );
                }
            }
            Ok(None) => {}
            Err(why) => {
                tracing::warn!(
                    "Ignoring saved global hotkey {:?}: {why}",
                    desktop_prefs.hotkey
                );
            }
        }

        let mut ct_hotkey_registered = false;
        let mut canonical_ct_hotkey = String::new();
        match parse_hotkey(&desktop_prefs.click_through_hotkey) {
            Ok(Some(hk)) => {
                canonical_ct_hotkey = hk.canonical.clone();
                if canonical_ct_hotkey == canonical_hotkey {
                    tracing::warn!(
                        "Ignoring click-through hotkey {}: already assigned to toggle Vigil",
                        hk.canonical
                    );
                } else if RegisterHotKey(hwnd, HOTKEY_CLICK_THROUGH_ID, hk.mods, hk.vk) != 0 {
                    ct_hotkey_registered = true;
                } else {
                    tracing::warn!(
                        "Click-through hotkey {} is already used by another program",
                        hk.canonical
                    );
                }
            }
            Ok(None) => {}
            Err(why) => {
                tracing::warn!(
                    "Ignoring saved click-through hotkey {:?}: {why}",
                    desktop_prefs.click_through_hotkey
                );
            }
        }

        STATE.set(Some(State {
            hwnd,
            icon,
            icon_size,
            hicon_normal: hicon,
            hicon_warn: std::ptr::null_mut(),
            hicon_crit: std::ptr::null_mut(),
            hicon_meter: std::ptr::null_mut(),
            meter_key: None,
            tray_meter: desktop_prefs.tray_meter,
            tray_single_click: desktop_prefs.tray_single_click,
            suppress_next_select: false,
            hotkey: canonical_hotkey,
            hotkey_registered,
            click_through_hotkey: canonical_ct_hotkey,
            click_through_hotkey_registered: ct_hotkey_registered,
            requests,
            taskbar_created,
            connections,
            url: Some(url),
            metrics: None,
            pending_url,
            pending_alerts,
            alert_state,
            pending_telemetry,
            alert_level: AlertLevel::Ok,
            alert_count: 0,
            feed: windows.feed,
            panel: windows.panel,
            window: windows.full,
            warned: false,
            warned_compact: false,
            warned_settings: false,
            shut_down,
            ending: false,
            last_balloon_is_update: false,
            system_dark: crate::desktop::system_prefers_dark(),
            temp_unit: initial_temp_unit,
        }));

        show_icon(hwnd);
        let _ = ready.send(Ok(hwnd as usize));

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        settings::close();
        compact::close();
        window::close();
        let icons = STATE
            .take()
            .map(|s| [s.hicon_normal, s.hicon_warn, s.hicon_crit, s.hicon_meter]);
        if let Some(icons) = icons {
            for handle in icons {
                if !handle.is_null() {
                    DestroyIcon(handle);
                }
            }
        } else if !hicon.is_null() {
            DestroyIcon(hicon);
        }
    }
}

/// The Vigil logo as an icon ``size`` pixels square, from the image in
/// ``favicon.ico`` that suits that size best. Null if it couldn't be made.
pub(crate) fn load_icon(size: i32) -> HICON {
    let Some(range) = crate::ico::pick(ICON, size as u32) else {
        return std::ptr::null_mut();
    };
    // SAFETY: the pointer and length describe one image inside ICON.
    unsafe {
        CreateIconFromResourceEx(
            ICON[range.clone()].as_ptr(),
            range.len() as u32,
            1,
            0x0003_0000,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
    }
}

/// Shows the menu at the pointer. The menu posts WM_COMMAND back to the
/// window when an item is chosen.
///
/// ```text
/// [logo] Open Vigil                  (bold: what a double-click does)
///        Full dashboard
///        Open in browser
///        Settings
///        Check for updates…          (or Update available / Install update)
/// ──────────────────────────────────
///  (●)   Monitoring · 1 dashboard connected
///        http://127.0.0.1:4500       (greyed)
/// ──────────────────────────────────
///        Stop serving                (Start serving, while stopped)
///        Restart
///        Quit
/// ──────────────────────────────────
///        Vigil v<version>            (greyed)
/// ```
///
/// While the server is stopped the dot is grey, the status line says so,
/// and there is no address or browser to open.
unsafe fn show_menu(hwnd: HWND) {
    let Some((connections, url, alert_level, alert_count, update_snap, alerts_snoozed)) = STATE
        .with_borrow(|s| {
            s.as_ref().map(|s| {
                (
                    s.connections.load(Ordering::Acquire),
                    s.url.clone(),
                    s.alert_level,
                    s.alert_count,
                    s.panel.update_status(),
                    s.panel.alerts.snoozed_until_ms().is_some(),
                )
            })
        })
    else {
        return;
    };
    let serving = url.is_some();
    let open = wide("Open Vigil");
    let full = wide("Full dashboard");
    let browser = wide("Open in browser");
    let settings = wide("Settings");
    let update_label = wide(update_menu_label(&update_snap));
    let status = wide(status_text_with_snooze(
        serving.then_some(connections),
        alert_count,
        alerts_snoozed,
    ));
    let snooze_30m = wide("Mute alerts (30 min)");
    let snooze_2h = wide("Mute alerts (2 hrs)");
    let snooze_resume = wide("Resume alerts");
    let hud_click_through = config::window_look().hud_click_through;
    let hud_click_through_label = match active_click_through_hotkey() {
        Some(chord) => wide(format!("Click-through HUD\t{chord}")),
        None => wide("Click-through HUD"),
    };
    let address = wide(url.unwrap_or_default());
    let toggle = wide(if serving {
        "Stop serving"
    } else {
        "Start serving"
    });
    let restart = wide("Restart");
    let quit = wide("Quit");
    let version = wide(format!("Vigil v{}", env!("CARGO_PKG_VERSION")));
    let unless_serving = if serving { 0 } else { MF_GRAYED };
    // SAFETY (caller): called on the tray thread with its live window.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(menu, MF_STRING, ID_OPEN, open.as_ptr());
        SetMenuDefaultItem(menu, ID_OPEN as u32, 0);
        AppendMenuW(menu, MF_STRING, ID_FULL, full.as_ptr());
        AppendMenuW(
            menu,
            MF_STRING | unless_serving,
            ID_BROWSER,
            browser.as_ptr(),
        );
        AppendMenuW(menu, MF_STRING, ID_SETTINGS, settings.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_UPDATE, update_label.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        // Not greyed, or Windows draws the dot grey too. Clicking it does
        // nothing.
        AppendMenuW(menu, MF_STRING, ID_CONNECTIONS, status.as_ptr());
        if serving {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, ID_ADDRESS, address.as_ptr());
        }
        AppendMenuW(
            menu,
            MF_STRING | if hud_click_through { MF_CHECKED } else { 0 },
            ID_HUD_CLICK_THROUGH,
            hud_click_through_label.as_ptr(),
        );
        if alerts_snoozed {
            AppendMenuW(menu, MF_STRING, ID_SNOOZE_RESUME, snooze_resume.as_ptr());
        } else {
            AppendMenuW(menu, MF_STRING, ID_SNOOZE_30M, snooze_30m.as_ptr());
            AppendMenuW(menu, MF_STRING, ID_SNOOZE_2H, snooze_2h.as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_SERVING, toggle.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_RESTART, restart.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_QUIT, quit.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING | MF_GRAYED, ID_VERSION, version.as_ptr());

        // The logo and the dot go in the column where menus put item
        // icons, which also lines every item's text up after it. Both are
        // sized for the menu's DPI.
        let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(hwnd)).max(16);
        let logo = logo_bitmap(size);
        let colour = match alert_level {
            AlertLevel::Critical => DOT_CRIT_RGB,
            AlertLevel::Warning => DOT_WARN_RGB,
            AlertLevel::Ok if serving => DOT_RGB,
            AlertLevel::Ok => DOT_STOPPED_RGB,
        };
        let dot = bitmap_from_pixels(size, &dot_pixels(size as usize, colour));
        for (id, bitmap) in [(ID_OPEN, logo), (ID_CONNECTIONS, dot)] {
            if !bitmap.is_null() {
                let item = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_BITMAP,
                    hbmpItem: bitmap,
                    ..Default::default()
                };
                SetMenuItemInfoW(menu, id as u32, 0, &item);
            }
        }

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // Without this the menu stays open when you click elsewhere.
        SetForegroundWindow(hwnd);
        TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        for bitmap in [logo, dot] {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
        }
    }
}

/// Label for the tray menu's update item.
fn update_menu_label(snap: &crate::updater::UpdateSnapshot) -> String {
    let version = snap
        .release
        .as_ref()
        .map(|r| r.version.as_str())
        .or_else(|| snap.staged.as_ref().map(|s| s.version.as_str()));
    match (snap.phase, version) {
        (UpdatePhase::Ready, Some(v)) => format!("Install update (v{v})"),
        (UpdatePhase::Available, Some(v)) if !snap.is_skipped(v) => {
            format!("Update available (v{v})")
        }
        (UpdatePhase::Downloading, Some(v)) => format!("Downloading update (v{v})…"),
        (UpdatePhase::Installing, Some(v)) => format!("Installing update (v{v})…"),
        _ => "Check for updates…".into(),
    }
}

fn status_text_with_snooze(
    connections: Option<usize>,
    active_alerts: usize,
    snoozed: bool,
) -> String {
    let base = status_text(connections, active_alerts);
    if snoozed {
        format!("{base} \u{b7} alerts muted")
    } else {
        base
    }
}

/// The menu's status line: how many dashboards are connected, or that
/// the server is stopped (``None``), plus any active alert count.
fn status_text(connections: Option<usize>, active_alerts: usize) -> String {
    let base = match connections {
        None => "Stopped \u{b7} not serving".into(),
        Some(0) => "Monitoring \u{b7} no dashboards connected".into(),
        Some(1) => "Monitoring \u{b7} 1 dashboard connected".into(),
        Some(n) => format!("Monitoring \u{b7} {n} dashboards connected"),
    };
    match active_alerts {
        0 => base,
        1 => format!("{base} \u{b7} 1 alert"),
        n => format!("{base} \u{b7} {n} alerts"),
    }
}

/// Opens a web address or a file with whatever Windows uses for it.
/// Call on a thread with COM set up, as the tray thread is.
pub(crate) fn open_external(target: &str) {
    let open = wide("open");
    let target = wide(target);
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            open.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Opens the dashboard in the default browser, if the server is running.
fn open_browser() {
    if let Some(url) = STATE.with_borrow(|s| s.as_ref().and_then(|s| s.url.clone())) {
        open_external(&url);
    }
}

/// Shows the Vigil window: the compact dashboard. If that can't be
/// opened, the full dashboard is shown instead.
fn open_vigil() {
    let feed = STATE.with_borrow(|s| s.as_ref().and_then(|s| s.feed.clone()));
    // Nothing of STATE is borrowed while the window is made: making a
    // window calls back into this thread's window procedures.
    let shown = match feed {
        Some(feed) => compact::show(&feed),
        None => Err("it has no readings to show".into()),
    };
    let Err(reason) = shown else {
        return;
    };
    let first = STATE.with_borrow_mut(|s| {
        s.as_mut()
            .is_some_and(|s| !std::mem::replace(&mut s.warned_compact, true))
    });
    if first {
        tracing::warn!("No compact window, so opening the full dashboard instead: {reason}");
    }
    open_full();
}

/// Shows the compact dashboard with the alerts drawer expanded, used when
/// clicking a Windows alert notification balloon.
fn open_vigil_alerts() {
    let feed = STATE.with_borrow(|s| s.as_ref().and_then(|s| s.feed.clone()));
    let shown = match feed {
        Some(feed) => compact::show_alerts(&feed),
        None => Err("it has no readings to show".into()),
    };
    let Err(reason) = shown else {
        return;
    };
    let first = STATE.with_borrow_mut(|s| {
        s.as_mut()
            .is_some_and(|s| !std::mem::replace(&mut s.warned_compact, true))
    });
    if first {
        tracing::warn!("No compact window, so opening the full dashboard instead: {reason}");
    }
    open_full();
}

/// Toggles the compact/HUD window when the user presses the global shortcut.
fn toggle_vigil() {
    let feed = STATE.with_borrow(|s| s.as_ref().and_then(|s| s.feed.clone()));
    let toggled = match feed {
        Some(feed) => compact::toggle(&feed),
        None => Err("it has no readings to show".into()),
    };
    if let Err(reason) = toggled {
        let first = STATE.with_borrow_mut(|s| {
            s.as_mut()
                .is_some_and(|s| !std::mem::replace(&mut s.warned_compact, true))
        });
        if first {
            tracing::warn!("No compact window, so opening the full dashboard instead: {reason}");
        }
        open_full();
    }
}

/// Mutes or resumes outbound alert notifications from the tray menu.
fn snooze_alerts(minutes: u32) {
    let panel = STATE.with_borrow(|s| s.as_ref().map(|s| s.panel.clone()));
    if let Some(panel) = panel {
        let _ = panel.snooze_alerts(minutes);
    }
}

/// Toggles click-through on the horizontal HUD strip from the tray menu or
/// dedicated global hotkey so the user can always recover interactivity even
/// while the strip passes clicks.
fn toggle_hud_click_through(with_toast: bool) {
    compact::toggle_hud_click_through(with_toast);
}

/// Shows Settings: Vigil's own window. If that can't be opened, the
/// settings file is opened in its editor instead.
pub(crate) fn open_settings() {
    open_settings_inner(None, false);
}

/// Opens Settings straight to the About / Updates tab and optionally kicks off
/// an update check.
pub(crate) fn open_updates(check_now: bool) {
    open_settings_inner(Some(true), check_now);
}

fn open_settings_inner(updates_tab: Option<bool>, check_now: bool) {
    let state = STATE.with_borrow(|s| s.as_ref().map(|s| (s.panel.clone(), s.feed.clone())));
    // Nothing of STATE is borrowed while the window is made: making a
    // window calls back into this thread's window procedures.
    let shown = match state {
        Some((panel, Some(feed))) => {
            if updates_tab.unwrap_or(false) {
                settings::show_updates(&panel, feed.runtime(), check_now)
            } else {
                settings::show(&panel, feed.runtime())
            }
        }
        _ => Err("it has no way to reach the collector".into()),
    };
    let Err(reason) = shown else {
        return;
    };
    let first = STATE.with_borrow_mut(|s| {
        s.as_mut()
            .is_some_and(|s| !std::mem::replace(&mut s.warned_settings, true))
    });
    if first {
        tracing::warn!("No Settings window, so opening the settings file instead: {reason}");
    }
    open_external(&crate::config::settings_file().display().to_string());
}

/// Shows the full dashboard's window. Where there can be no
/// such window (no WebView2 on this computer, or no private listener),
/// the dashboard opens in the browser.
pub(crate) fn open_full() {
    let endpoint = STATE.with_borrow(|s| {
        s.as_ref()
            .and_then(|s| s.window.as_ref())
            .map(|w| (w.origin.clone(), w.token.clone()))
    });
    // Nothing of STATE is borrowed while the window is made: creating the
    // WebView2 control runs the message loop, which calls back in here.
    let shown = match endpoint {
        Some((origin, token)) => window::show(&origin, &token),
        None => Err("its local listener isn't running".into()),
    };
    let Err(reason) = shown else {
        return;
    };
    let first = STATE.with_borrow_mut(|s| {
        s.as_mut()
            .is_some_and(|s| !std::mem::replace(&mut s.warned, true))
    });
    if first {
        tracing::warn!("No window for the full dashboard, so using the browser instead: {reason}");
    }
    open_browser();
}

/// A 32-bit bitmap, ``size`` pixels square, from premultiplied BGRA
/// ``pixels`` in rows from the top. Menus draw it with its transparency.
/// Null if it couldn't be made.
fn bitmap_from_pixels(size: i32, pixels: &[u32]) -> HBITMAP {
    if size <= 0 || pixels.len() != (size as usize).saturating_mul(size as usize) {
        return std::ptr::null_mut();
    }
    let info = bitmap_info(size);
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: ``bits`` receives a buffer of size * size 32-bit pixels,
    // which is exactly what's copied into it.
    unsafe {
        let bitmap = CreateDIBSection(
            std::ptr::null_mut(),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if !bitmap.is_null() && !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), pixels.len());
        }
        bitmap
    }
}

/// Describes a top-down 32-bit bitmap ``size`` pixels square.
fn bitmap_info(size: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            // Negative: rows run top to bottom.
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Reads the Vigil logo's straight (non-premultiplied) BGRA pixels at
/// ``size`` pixels square from ``favicon.ico``.
fn logo_raw_pixels(size: i32) -> Option<Vec<u32>> {
    if size <= 0 {
        return None;
    }
    let hicon = load_icon(size);
    if hicon.is_null() {
        return None;
    }
    let mut pixels = vec![0u32; (size * size) as usize];
    // SAFETY: GetIconInfo hands back two bitmaps this function owns and
    // deletes; GetDIBits writes at most size rows of size pixels into
    // ``pixels``, as ``info`` describes.
    let read = unsafe {
        let mut icon_info: ICONINFO = std::mem::zeroed();
        let ok = GetIconInfo(hicon, &mut icon_info) != 0 && !icon_info.hbmColor.is_null();
        let mut rows = 0;
        if ok {
            let mut info = bitmap_info(size);
            let dc = GetDC(std::ptr::null_mut());
            rows = GetDIBits(
                dc,
                icon_info.hbmColor,
                0,
                size as u32,
                pixels.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            );
            ReleaseDC(std::ptr::null_mut(), dc);
        }
        for bitmap in [icon_info.hbmColor, icon_info.hbmMask] {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
        }
        DestroyIcon(hicon);
        rows == size
    };
    // An icon without an alpha channel reads back fully transparent.
    if !read || pixels.iter().all(|p| p >> 24 == 0) {
        return None;
    }
    Some(pixels)
}

/// The logo as a menu bitmap: the icon's colour pixels, read back from
/// the icon Windows made, with their alpha premultiplied as menus expect.
fn logo_bitmap(size: i32) -> HBITMAP {
    let Some(pixels) = logo_raw_pixels(size) else {
        return std::ptr::null_mut();
    };
    let pixels: Vec<u32> = pixels.into_iter().map(premultiply).collect();
    bitmap_from_pixels(size, &pixels)
}

/// Builds a tray ``HICON`` from straight-BGRA pixels with a zeroed 1-bpp AND
/// mask. Returns null if GDI cannot construct it.
fn icon_from_pixels(size: i32, pixels: &[u32]) -> HICON {
    if size <= 0 || pixels.len() != (size as usize).saturating_mul(size as usize) {
        return std::ptr::null_mut();
    }
    let color = bitmap_from_pixels(size, pixels);
    if color.is_null() {
        return std::ptr::null_mut();
    }
    // Zeroed WORD-aligned 1-bpp AND mask so legacy/RDP GDI paths never read
    // uninitialised mask memory.
    let stride = (size as usize).div_ceil(16) * 2;
    let mask_bits = vec![0u8; stride * size as usize];
    // SAFETY: monochrome 1-bpp AND mask of matching dimensions; both bitmaps
    // are deleted right after ``CreateIconIndirect`` copies them.
    unsafe {
        let mask = CreateBitmap(size, size, 1, 1, mask_bits.as_ptr().cast());
        if mask.is_null() {
            DeleteObject(color);
            return std::ptr::null_mut();
        }
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let hicon = CreateIconIndirect(&info);
        DeleteObject(mask);
        DeleteObject(color);
        hicon
    }
}

/// Builds a tray ``HICON`` from the Vigil logo with a status dot in the
/// bottom-right corner. Returns null if GDI cannot construct it.
fn badged_icon(size: i32, rgb: [u8; 3]) -> HICON {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    let Some(mut pixels) = logo_raw_pixels(size) else {
        return std::ptr::null_mut();
    };
    overlay_badge(&mut pixels, size as usize, rgb);
    icon_from_pixels(size, &pixels)
}

/// Premultiplies one BGRA pixel's colour by its alpha.
fn premultiply(pixel: u32) -> u32 {
    let a = pixel >> 24;
    let scale = |shift: u32| ((pixel >> shift & 0xff) * a / 255) << shift;
    a << 24 | scale(16) | scale(8) | scale(0)
}

/// The dot's pixels, row by row from the top, as premultiplied BGRA (the
/// layout ``AlphaBlend`` expects): a filled circle a little over half the
/// width, centred, with its edge smoothed by sampling each pixel 4 x 4.
fn dot_pixels(size: usize, rgb: [u8; 3]) -> Vec<u32> {
    const SAMPLES: usize = 4;
    let centre = size as f32 / 2.0;
    let radius = size as f32 * 0.28;
    let mut out = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let mut inside = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32 - centre;
                    let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32 - centre;
                    if px * px + py * py <= radius * radius {
                        inside += 1;
                    }
                }
            }
            let alpha = (inside * 255 / (SAMPLES * SAMPLES)) as u32;
            let [r, g, b] = rgb.map(|c| u32::from(c) * alpha / 255);
            out.push(alpha << 24 | r << 16 | g << 8 | b);
        }
    }
    out
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let (taskbar_created, ending) = STATE.with_borrow(|s| {
        s.as_ref()
            .map_or((0, false), |s| (s.taskbar_created, s.ending))
    });
    // SAFETY: called by the system on the tray thread for its own window.
    unsafe {
        match msg {
            // Once the session is ending, what was queued behind
            // WM_ENDSESSION (a double-click, a menu choice, a second copy
            // asking for the window, an address update, the icon coming
            // back) is let go: nothing reopens while Vigil stops.
            WM_TRAY | WM_OPEN_DASHBOARD | WM_SERVER_CHANGED | WM_ALERT_NOTIFY | WM_ALERT_STATE
            | WM_TRAY_TELEMETRY | WM_HOTKEY | WM_COMMAND | WM_TIMER | WM_SETTINGCHANGE
                if ending =>
            {
                0
            }
            m if ending && m != 0 && m == taskbar_created => 0,
            WM_TRAY => {
                // With NOTIFYICON_VERSION_4 the event is in the low word.
                let event = (lparam as u32) & 0xFFFF;
                match event {
                    WM_CONTEXTMENU | WM_RBUTTONUP => show_menu(hwnd),
                    WM_LBUTTONDOWN | NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONDBLCLK => {
                        let dismissible = compact::is_flyout_blur_dismissible();
                        let recent_blur = compact::recently_dismissed_by_blur(FLYOUT_BLUR_GUARD);
                        let action = STATE.with_borrow_mut(|s| {
                            let s = s.as_mut()?;
                            Some(resolve_tray_click(
                                event,
                                s.tray_single_click,
                                dismissible,
                                recent_blur,
                                &mut s.suppress_next_select,
                            ))
                        });
                        match action {
                            Some(TrayClickAction::Open) => open_vigil(),
                            Some(TrayClickAction::Toggle) => toggle_vigil(),
                            Some(TrayClickAction::ConsumedBlurDismiss) => {
                                compact::clear_recent_flyout_dismiss();
                            }
                            Some(TrayClickAction::None) | None => {}
                        }
                    }
                    NIN_BALLOONUSERCLICK => {
                        let is_update = STATE.with_borrow_mut(|s| {
                            s.as_mut().is_some_and(|s| {
                                std::mem::replace(&mut s.last_balloon_is_update, false)
                            })
                        });
                        if is_update {
                            open_updates(false);
                        } else {
                            open_vigil_alerts();
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_OPEN_DASHBOARD => {
                open_vigil();
                0
            }
            WM_SERVER_CHANGED => {
                let url = STATE.with_borrow(|s| s.as_ref().and_then(|s| s.pending_url.take()));
                if let Some(url) = url {
                    server_changed(hwnd, url);
                }
                0
            }
            WM_ALERT_NOTIFY => {
                let alerts = STATE
                    .with_borrow(|s| s.as_ref().map(|s| s.pending_alerts.drain()))
                    .unwrap_or_default();
                for alert in alerts {
                    show_alert_balloon(alert);
                }
                0
            }
            WM_ALERT_STATE => {
                alert_state_changed();
                0
            }
            WM_TRAY_TELEMETRY => {
                telemetry_changed();
                0
            }
            WM_HOTKEY if wparam as i32 == HOTKEY_ID => {
                toggle_vigil();
                0
            }
            WM_HOTKEY if wparam as i32 == HOTKEY_CLICK_THROUGH_ID => {
                toggle_hud_click_through(true);
                0
            }
            WM_COMMAND => {
                match wparam & 0xFFFF {
                    ID_RESTART => send(Request::Restart(None)),
                    ID_QUIT => send(Request::Quit),
                    ID_OPEN => open_vigil(),
                    ID_FULL => open_full(),
                    ID_BROWSER => open_browser(),
                    ID_SETTINGS => open_settings(),
                    ID_UPDATE => {
                        let should_check = STATE.with_borrow(|s| {
                            s.as_ref().is_some_and(|s| {
                                matches!(
                                    s.panel.update_status().phase,
                                    UpdatePhase::Idle | UpdatePhase::UpToDate | UpdatePhase::Error
                                )
                            })
                        });
                        open_updates(should_check);
                    }
                    ID_SERVING => {
                        let serving =
                            STATE.with_borrow(|s| s.as_ref().is_some_and(|s| s.url.is_some()));
                        send(if serving {
                            Request::Stop(None)
                        } else {
                            Request::Start(None)
                        });
                    }
                    ID_SNOOZE_30M => snooze_alerts(30),
                    ID_SNOOZE_2H => snooze_alerts(120),
                    ID_SNOOZE_RESUME => snooze_alerts(0),
                    ID_HUD_CLICK_THROUGH => toggle_hud_click_through(false),
                    _ => {}
                }
                0
            }
            // Waking from sleep or hibernation can produce transient CPU,
            // temperature, or rate spikes; reset pending alert breach timers
            // for a short grace window so false alerts never fire on resume.
            WM_POWERBROADCAST
                if !ending
                    && matches!(wparam as u32, PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC) =>
            {
                let alerts = STATE.with_borrow(|s| s.as_ref().map(|s| s.panel.alerts.clone()));
                if let Some(alerts) = alerts {
                    alerts.note_system_resume();
                    tracing::info!(
                        "System resumed from sleep; resetting pending alert breach timers"
                    );
                }
                1
            }
            // Follow live Windows Dark / Light theme schedules when Auto theme
            // is active, deduplicating repeated Explorer setting broadcasts.
            WM_SETTINGCHANGE if !ending && crate::desktop::setting_change_is_theme(lparam) => {
                let now_dark = crate::desktop::system_prefers_dark();
                let changed = STATE.with(|state| {
                    let mut guard = state.try_borrow_mut().ok()?;
                    let s = guard.as_mut()?;
                    if s.system_dark == now_dark {
                        return None;
                    }
                    s.system_dark = now_dark;
                    Some(now_dark)
                });
                if let Some(dark) = changed {
                    compact::system_theme_changed(dark);
                    settings::system_theme_changed(dark);
                    window::system_theme_changed(dark);
                }
                0
            }
            // Signing out or shutting down: stop cleanly before answering.
            WM_ENDSESSION if wparam != 0 => {
                session_ending(hwnd);
                0
            }
            WM_TIMER if wparam == ICON_TIMER => {
                if add_icon() {
                    KillTimer(hwnd, ICON_TIMER);
                    tracing::info!("The tray icon is in the notification area now");
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
                let _ = UnregisterHotKey(hwnd, HOTKEY_CLICK_THROUGH_ID);
                let icon = STATE.with_borrow(|s| s.as_ref().map(|s| s.icon));
                if let Some(icon) = icon {
                    Shell_NotifyIconW(NIM_DELETE, &icon);
                }
                PostQuitMessage(0);
                0
            }
            // The taskbar has just been made: Explorer started late (just
            // after signing in) or restarted and lost every icon. Add ours.
            m if m != 0 && m == taskbar_created => {
                show_icon(hwnd);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DOT_RGB, PendingAlertState, PendingTelemetry, PendingUrl, ShutDown, TrayMetrics,
        dot_pixels, premultiply, status_text, status_text_with_snooze, strip_ansi, write_wide_buf,
    };
    use crate::alerts::AlertLevel;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn pending_url_coalesces_to_the_newest_value_and_clears_on_take() {
        let pending = PendingUrl::default();
        // An unsolicited wake-up with nothing stored is a no-op.
        assert_eq!(pending.take(), None);

        pending.store(Some("http://127.0.0.1:4500".into()));
        pending.store(Some("http://127.0.0.1:4501".into()));
        assert_eq!(pending.take(), Some(Some("http://127.0.0.1:4501".into())));
        assert_eq!(pending.take(), None);

        // Stopping the server (``None``) is distinct from nothing pending.
        pending.store(None);
        assert_eq!(pending.take(), Some(None));
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn pending_telemetry_coalesces_and_clears_on_take() {
        let pending = PendingTelemetry::default();
        assert_eq!(pending.take(), None);
        let first = TrayMetrics {
            cpu_pct: 10.0,
            cpu_temp: 45.0,
            mem_pct: 40.0,
            gpu_pct: None,
            gpu_temp: None,
        };
        let second = TrayMetrics {
            cpu_pct: 72.0,
            ..first
        };
        pending.store(first);
        pending.store(second);
        assert_eq!(pending.take(), Some(second));
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn a_sign_out_waits_for_the_shutdown_but_not_for_ever() {
        let shut_down = Arc::new(ShutDown::default());
        let start = Instant::now();
        assert!(!shut_down.wait(Duration::from_millis(50)));
        assert!(start.elapsed() >= Duration::from_millis(50));

        let told = shut_down.clone();
        let main = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            told.finish();
        });
        assert!(shut_down.wait(Duration::from_secs(30)));
        main.join().unwrap();
        // Once it is over, there is nothing to wait for.
        assert!(shut_down.wait(Duration::ZERO));
    }

    #[test]
    fn strips_colour_codes() {
        assert_eq!(
            strip_ansi("\x1b[2m[2026-11-11]\x1b[0m \x1b[32m INFO\x1b[0m Listening"),
            "[2026-11-11]  INFO Listening"
        );
    }

    #[test]
    fn counts_dashboards_in_words() {
        assert_eq!(
            status_text(Some(0), 0),
            "Monitoring \u{b7} no dashboards connected"
        );
        assert_eq!(
            status_text(Some(1), 0),
            "Monitoring \u{b7} 1 dashboard connected"
        );
        assert_eq!(
            status_text(Some(3), 2),
            "Monitoring \u{b7} 3 dashboards connected \u{b7} 2 alerts"
        );
        assert_eq!(
            status_text(None, 1),
            "Stopped \u{b7} not serving \u{b7} 1 alert"
        );
        assert_eq!(
            status_text_with_snooze(Some(0), 0, true),
            "Monitoring \u{b7} no dashboards connected \u{b7} alerts muted"
        );
    }

    #[test]
    fn write_wide_buf_never_splits_surrogate_pairs_and_packs_alert_state() {
        // Buffer of 4 u16s holds at most 3 code units + NUL. "ab" (2 units)
        // plus a 2-unit emoji must stop before the emoji rather than writing
        // an unpaired high surrogate.
        let mut buf = [0u16; 4];
        write_wide_buf(&mut buf, "ab\u{1F514}c");
        assert_eq!(buf, [b'a' as u16, b'b' as u16, 0, 0]);

        let state = PendingAlertState::default();
        state.store(AlertLevel::Critical, 3);
        assert_eq!(state.load(), (AlertLevel::Critical, 3));
        state.store(AlertLevel::Ok, 0);
        assert_eq!(state.load(), (AlertLevel::Ok, 0));
    }

    #[test]
    fn premultiplies_colour_by_alpha() {
        assert_eq!(premultiply(0xff10_2030), 0xff10_2030);
        assert_eq!(premultiply(0x00ff_ffff), 0);
        assert_eq!(premultiply(0x80ff_0000), 0x8080_0000);
    }

    #[test]
    fn draws_a_round_green_dot() {
        let size = 16;
        let pixels = dot_pixels(size, DOT_RGB);
        assert_eq!(pixels.len(), size * size);
        // Corners are transparent, the centre is solid green.
        assert_eq!(pixels[0], 0);
        assert_eq!(pixels[size * size - 1], 0);
        let [r, g, b] = DOT_RGB.map(u32::from);
        assert_eq!(pixels[8 * size + 8], 0xff << 24 | r << 16 | g << 8 | b);
        // Premultiplied: no channel is brighter than the alpha.
        for p in pixels {
            let a = p >> 24;
            assert!((p >> 16 & 0xff) <= a && (p >> 8 & 0xff) <= a && (p & 0xff) <= a);
        }
    }

    #[test]
    fn update_menu_label_tracks_phase_and_skipped_version() {
        use super::update_menu_label;
        use crate::updater::UpdatePhase;

        let mgr = crate::updater::UpdateManager::for_tests();
        assert_eq!(update_menu_label(&mgr.snapshot()), "Check for updates…");

        let release = crate::updater::UpdateReleaseInfo {
            version: "1.3.0".into(),
            tag_name: "v1.3.0".into(),
            name: "Vigil v1.3.0".into(),
            body: String::new(),
            html_url: crate::updater::DEFAULT_RELEASES_PAGE_URL.into(),
            published_at: None,
            asset_name: crate::updater::ASSET_NAME.into(),
            asset_size: 1024,
            asset_download_url: String::new(),
            checksums_download_url: String::new(),
        };

        mgr.set_test_state(
            UpdatePhase::Available,
            Some(release.clone()),
            None,
            None,
            None,
            crate::updater::InstallEligibility::UnsupportedPlatform,
        );
        assert_eq!(
            update_menu_label(&mgr.snapshot()),
            "Update available (v1.3.0)"
        );

        // Skipping the available version reverts the tray label to neutral.
        mgr.update_prefs(None, Some(Some("v1.3.0".into())));
        assert_eq!(update_menu_label(&mgr.snapshot()), "Check for updates…");

        mgr.set_test_state(
            UpdatePhase::Downloading,
            Some(release.clone()),
            None,
            None,
            None,
            crate::updater::InstallEligibility::UnsupportedPlatform,
        );
        assert_eq!(
            update_menu_label(&mgr.snapshot()),
            "Downloading update (v1.3.0)…"
        );

        mgr.set_test_state(
            UpdatePhase::Ready,
            Some(release),
            None,
            Some(crate::updater::StagedUpdate {
                version: "1.3.0".into(),
                staged_path: std::path::PathBuf::from("vigil.exe"),
                sha256_hex: "0".repeat(64),
                size_bytes: 1024,
            }),
            None,
            crate::updater::InstallEligibility::UnsupportedPlatform,
        );
        assert_eq!(
            update_menu_label(&mgr.snapshot()),
            "Install update (v1.3.0)"
        );
    }

    #[test]
    fn hotkey_collision_and_fallback_desktop_state_reject_duplicates() {
        use super::{check_hotkey_collision, fallback_desktop_state};
        use crate::config::DesktopPrefs;

        // Disjoint or empty chords are allowed; matching non-empty chords fail.
        assert!(check_hotkey_collision("", "", "for Click-through HUD").is_ok());
        assert!(
            check_hotkey_collision("Ctrl+Shift+V", "Ctrl+Shift+X", "for Click-through HUD").is_ok()
        );
        let err = check_hotkey_collision("Ctrl+Shift+V", "Ctrl+Shift+V", "for Click-through HUD")
            .unwrap_err();
        assert_eq!(err, "That shortcut is already used for Click-through HUD.");

        // Fallback desktop state canonicalises chords and marks colliding click-through unregistered.
        let distinct = fallback_desktop_state(&DesktopPrefs {
            tray_meter: true,
            tray_single_click: true,
            hotkey: "ctrl+shift+v".into(),
            click_through_hotkey: "ctrl+shift+x".into(),
        });
        assert!(distinct.tray_meter);
        assert!(distinct.tray_single_click);
        assert_eq!(distinct.hotkey, "Ctrl+Shift+V");
        assert!(distinct.hotkey_registered);
        assert_eq!(distinct.click_through_hotkey, "Ctrl+Shift+X");
        assert!(distinct.click_through_hotkey_registered);

        let colliding = fallback_desktop_state(&DesktopPrefs {
            tray_meter: false,
            tray_single_click: false,
            hotkey: "Ctrl+Shift+V".into(),
            click_through_hotkey: "ctrl+shift+v".into(),
        });
        assert!(colliding.hotkey_registered);
        assert_eq!(colliding.click_through_hotkey, "Ctrl+Shift+V");
        assert!(!colliding.click_through_hotkey_registered);
    }

    #[test]
    fn tray_click_state_machine_handles_single_click_and_flyout_blur_dismiss_race() {
        use super::{
            NIN_KEYSELECT, NIN_SELECT, TrayClickAction, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
            resolve_tray_click,
        };

        let mut suppress = false;

        // Default double-click mode ignores NIN_SELECT and opens on double-click or keyboard.
        assert_eq!(
            resolve_tray_click(WM_LBUTTONDOWN, false, false, false, &mut suppress),
            TrayClickAction::None
        );
        assert!(!suppress);
        assert_eq!(
            resolve_tray_click(NIN_SELECT, false, false, false, &mut suppress),
            TrayClickAction::None
        );
        assert_eq!(
            resolve_tray_click(WM_LBUTTONDBLCLK, false, false, false, &mut suppress),
            TrayClickAction::Open
        );
        assert_eq!(
            resolve_tray_click(NIN_KEYSELECT, false, false, false, &mut suppress),
            TrayClickAction::Open
        );

        // Single-click mode toggles on NIN_SELECT and ignores double-click bounce.
        assert_eq!(
            resolve_tray_click(WM_LBUTTONDOWN, true, false, false, &mut suppress),
            TrayClickAction::None
        );
        assert!(!suppress);
        assert_eq!(
            resolve_tray_click(NIN_SELECT, true, false, false, &mut suppress),
            TrayClickAction::Toggle
        );
        assert_eq!(
            resolve_tray_click(WM_LBUTTONDBLCLK, true, false, false, &mut suppress),
            TrayClickAction::None
        );

        // Clicking tray icon while unpinned flyout is open (LBUTTONDOWN before WM_ACTIVATE):
        // latches suppression so matching NIN_SELECT does not bounce the flyout back open.
        assert_eq!(
            resolve_tray_click(WM_LBUTTONDOWN, true, true, false, &mut suppress),
            TrayClickAction::None
        );
        assert!(suppress);
        assert_eq!(
            resolve_tray_click(NIN_SELECT, true, false, true, &mut suppress),
            TrayClickAction::ConsumedBlurDismiss
        );
        assert!(!suppress);

        // Next intentional click (after blur stamp cleared) reopens cleanly.
        assert_eq!(
            resolve_tray_click(WM_LBUTTONDOWN, true, false, false, &mut suppress),
            TrayClickAction::None
        );
        assert_eq!(
            resolve_tray_click(NIN_SELECT, true, false, false, &mut suppress),
            TrayClickAction::Toggle
        );

        // Touch / pen NIN_SELECT arriving without WM_LBUTTONDOWN still respects recent blur.
        assert_eq!(
            resolve_tray_click(NIN_SELECT, true, false, true, &mut suppress),
            TrayClickAction::ConsumedBlurDismiss
        );
    }
}
