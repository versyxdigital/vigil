//! The window for the full dashboard.
//!
//! One window with a WebView2 control filling it, showing the same
//! dashboard a browser would. It loads from the tray process's private
//! listener (see ``server::control``). The window the tray icon opens is
//! a different one, the compact dashboard, which is drawn without a
//! browser (``compact/``) and has a button that opens this one. Settings
//! is a third, drawn the same way (``settings/``); the gear in this
//! window's bar asks for it.
//!
//! The window has no title bar of its own. The dashboard's top bar takes
//! its place: it draws the minimise, maximise and close buttons and is
//! what the window is dragged by (``SiteNavbar.vue``), and asks for each
//! of those through ``window.ipc.postMessage``. Everything else about the
//! window is still Windows' own: the resize borders at the sides and
//! bottom, the shadow and rounded corners, snapping and the keyboard
//! shortcuts.
//!
//! The window lives on the tray thread. That thread already has what
//! WebView2 asks for: a message loop, single-threaded COM, and per-monitor
//! DPI awareness. Everything here must be called on it.
//!
//! The WebView2 control is created when the window opens and destroyed
//! when it closes, so its browser processes (well over 100 MB) exist only
//! while there is something to look at. Sitting in the tray, Vigil costs
//! what it did before it had a window.
//!
//! WebView2 ships with Windows 11 and reaches Windows 10 through Windows
//! Update. Where it is missing, ``show`` fails and the tray opens the
//! dashboard in the browser instead.

use std::cell::{Cell, RefCell};
use std::num::NonZeroIsize;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    HICON, HTCAPTION, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_ARROW, IsZoomed, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SIZE_MAXIMIZED, SIZE_MINIMIZED, SIZE_RESTORED, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, ShowWindow, WM_APP, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_NCCALCSIZE, WM_NCLBUTTONDOWN, WM_SIZE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use wry::raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

use crate::config::{self, TempUnit, ThemeMode, WindowKind, is_web_address};
use crate::frame;
use crate::tray::{open_external, wide};

const CLASS_NAME: &str = "VigilWindow";
/// The window's first size and its smallest, in pixels at 100% scaling.
/// It opens with room for the full dashboard, on a screen that has the
/// room. Made narrower than 900 the page changes to its compact layout
/// (see useCompactLayout.ts in web/), as it does in a browser.
const DEFAULT_SIZE: (i32, i32) = (1180, 760);
const MIN_SIZE: (i32, i32) = (360, 300);
/// The dashboard's canvas colours, shown until the page has drawn.
const DARK_CANVAS: (u8, u8, u8, u8) = (0x10, 0x10, 0x14, 0xff);
const LIGHT_CANVAS: (u8, u8, u8, u8) = (0xf2, 0xf2, 0xf4, 0xff);

/// The theme's canvas colour packed as a Win32 ``COLORREF`` (``0x00BBGGRR``),
/// for ``WM_ERASEBKGND`` before WebView2 paints.
fn canvas_colorref(dark: bool) -> u32 {
    let (r, g, b, _) = if dark { DARK_CANVAS } else { LIGHT_CANVAS };
    u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
}

/// Posted to the window by the page's title bar, with an ``Ask`` in
/// ``wparam``. Posted rather than acted on at once because the request
/// arrives inside a WebView2 callback, which is no place to move, resize
/// or close the window that control lives in.
const WM_PAGE_ASKED: u32 = WM_APP + 1;
/// Posted when the page's theme switch is used, with the encoded ``ThemeMode``
/// in ``wparam`` (``0`` = dark, ``1`` = light, ``2`` = auto).
const WM_PAGE_THEME: u32 = WM_APP + 2;
/// Posted when the page's temperature unit switch is used, with the encoded
/// ``TempUnit`` in ``wparam`` (``0`` = Celsius, ``1`` = Fahrenheit).
const WM_PAGE_TEMP_UNIT: u32 = WM_APP + 3;
/// What the page sends before the theme's name when its switch is used.
const THEME_PREFIX: &str = "theme:";
/// What the page sends before the temperature unit token when its switch is used.
const TEMP_UNIT_PREFIX: &str = "temp-unit:";

/// What the page's title bar can ask of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum Ask {
    /// Is the window maximised? Answered with a ``vigil:window`` event.
    State = 1,
    Minimize,
    /// Maximise, or put back if it already is.
    Maximize,
    Close,
    /// The bar was pressed: move the window with the mouse.
    Drag,
    /// The top edge or a top corner was pressed: resize from there. The
    /// other edges are outside the page and Windows' own.
    ResizeTop,
    ResizeTopLeft,
    ResizeTopRight,
    /// The gear was pressed: open Settings, which is a window of its own
    /// (``settings/``).
    Settings,
    /// An update pill was pressed: open Settings straight on the About / Updates tab.
    Updates,
}

impl Ask {
    const ALL: [Ask; 10] = [
        Ask::State,
        Ask::Minimize,
        Ask::Maximize,
        Ask::Close,
        Ask::Drag,
        Ask::ResizeTop,
        Ask::ResizeTopLeft,
        Ask::ResizeTopRight,
        Ask::Settings,
        Ask::Updates,
    ];

    /// The word the page sends for it.
    fn word(self) -> &'static str {
        match self {
            Ask::State => "state",
            Ask::Minimize => "minimize",
            Ask::Maximize => "maximize",
            Ask::Close => "close",
            Ask::Drag => "drag",
            Ask::ResizeTop => "resize:top",
            Ask::ResizeTopLeft => "resize:top-left",
            Ask::ResizeTopRight => "resize:top-right",
            Ask::Settings => "settings",
            Ask::Updates => "updates",
        }
    }

    fn from_word(word: &str) -> Option<Ask> {
        Ask::ALL.into_iter().find(|ask| ask.word() == word)
    }

    fn from_wparam(wparam: WPARAM) -> Option<Ask> {
        Ask::ALL.into_iter().find(|ask| *ask as usize == wparam)
    }
}

/// The page's name for a resolved dark/light palette.
fn active_word(dark: bool) -> &'static str {
    if dark { "dark" } else { "light" }
}

/// The theme mode the page said it changed to, if that is what it said.
fn theme_from_page(message: &str) -> Option<ThemeMode> {
    match message.strip_prefix(THEME_PREFIX)? {
        "dark" => Some(ThemeMode::Dark),
        "light" => Some(ThemeMode::Light),
        "auto" => Some(ThemeMode::Auto),
        _ => None,
    }
}

fn theme_to_wparam(mode: ThemeMode) -> WPARAM {
    match mode {
        ThemeMode::Dark => 0,
        ThemeMode::Light => 1,
        ThemeMode::Auto => 2,
    }
}

fn theme_from_wparam(wparam: WPARAM) -> Option<ThemeMode> {
    match wparam {
        0 => Some(ThemeMode::Dark),
        1 => Some(ThemeMode::Light),
        2 => Some(ThemeMode::Auto),
        _ => None,
    }
}

/// The temperature unit the page said it changed to, if that is what it said.
fn temp_unit_from_page(message: &str) -> Option<TempUnit> {
    match message.strip_prefix(TEMP_UNIT_PREFIX)? {
        "c" => Some(TempUnit::Celsius),
        "f" => Some(TempUnit::Fahrenheit),
        _ => None,
    }
}

fn temp_unit_to_wparam(unit: TempUnit) -> WPARAM {
    match unit {
        TempUnit::Celsius => 0,
        TempUnit::Fahrenheit => 1,
    }
}

fn temp_unit_from_wparam(wparam: WPARAM) -> Option<TempUnit> {
    match wparam {
        0 => Some(TempUnit::Celsius),
        1 => Some(TempUnit::Fahrenheit),
        _ => None,
    }
}

/// Run in the page before any of its own scripts: starts it in Vigil's saved
/// theme mode, resolved palette, and display temperature unit, by putting them
/// where the page keeps its choices (``web/src/stores/theme.ts`` and
/// ``web/src/stores/tempUnit.ts``). Once per window rather than once per load,
/// so reloading the page keeps choices made since.
fn start_in_prefs(mode: ThemeMode, resolved_dark: bool, temp_unit: TempUnit) -> String {
    let mode_word = mode.wire_name();
    let active = active_word(resolved_dark);
    let unit_word = temp_unit.wire_name();
    format!(
        "try {{ \
         if (!sessionStorage.getItem('vigil:themed')) {{ \
           sessionStorage.setItem('vigil:themed', '1'); \
           localStorage.setItem('theme', JSON.stringify({{ theme: '{mode_word}', active: '{active}' }})); \
         }} \
         if (!sessionStorage.getItem('vigil:temp-unit-seeded')) {{ \
           sessionStorage.setItem('vigil:temp-unit-seeded', '1'); \
           localStorage.setItem('tempUnit', JSON.stringify({{ unit: '{unit_word}' }})); \
         }} \
         }} catch (e) {{}}"
    )
}

struct Window {
    hwnd: HWND,
    webview: WebView,
    icons: [HICON; 2],
    /// False while the window is minimised and the control is hidden.
    page_shown: Cell<bool>,
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
    /// Set while the WebView2 control is being made. That runs the
    /// message loop, so a second double-click on the tray icon can arrive
    /// before the first has finished.
    static CREATING: Cell<bool> = const { Cell::new(false) };
    /// Active theme mode for ``system_theme_changed`` checks.
    static THEME_MODE: Cell<ThemeMode> = const { Cell::new(ThemeMode::Dark) };
    /// Whether the window's resolved palette is dark, so ``WM_ERASEBKGND``
    /// paints the matching canvas colour without touching disk.
    static DARK: Cell<bool> = const { Cell::new(true) };
}

/// The window's handle in the form ``wry`` takes.
struct Parent(HWND);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let hwnd = NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(hwnd));
        // SAFETY: the window outlives the handle, which is only used while
        // the WebView2 control is being built inside it.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

/// Shows the window, creating it if it isn't open, and brings it to the
/// front. ``origin`` is the private listener
/// (``http://127.0.0.1:<port>``) and ``token`` its secret for this run.
/// An error means there is no window to show (most likely no WebView2 on
/// this computer) and the caller should fall back to the browser. Vigil
/// being told to quit while the control is made isn't one: there is no
/// window then, and nothing should open in its place.
pub fn show(origin: &str, token: &str) -> Result<(), String> {
    let existing = WINDOW.with_borrow(|w| w.as_ref().map(|w| w.hwnd));
    if let Some(hwnd) = existing {
        frame::bring_forward(hwnd);
        return Ok(());
    }
    if CREATING.replace(true) {
        return Ok(());
    }
    let result = create(origin, token);
    CREATING.set(false);
    result
}

fn create(origin: &str, token: &str) -> Result<(), String> {
    let look = config::window_look();
    let mode = look.theme;
    let temp_unit = look.temp_unit;
    let dark = mode.resolve(crate::desktop::system_prefers_dark());
    THEME_MODE.set(mode);
    DARK.set(dark);
    // SAFETY: plain Win32 calls on this thread, with NUL-terminated strings
    // that outlive them.
    let (hwnd, icons, maximized) = unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            ..Default::default()
        };
        // Fails harmlessly when the class exists from an earlier window.
        RegisterClassW(&wc);
        let title = wide("Vigil");
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(format!(
                "couldn't create the window: {}",
                std::io::Error::last_os_error()
            ));
        }
        let maximized = frame::place(hwnd, config::window_place(WindowKind::Full), DEFAULT_SIZE);
        frame::apply_chrome(hwnd, dark);
        (hwnd, frame::set_icons(hwnd), maximized)
    };

    match webview(hwnd, origin, token, mode, dark, temp_unit) {
        Ok(webview) => {
            WINDOW.set(Some(Window {
                hwnd,
                webview,
                icons,
                page_shown: Cell::new(true),
            }));
            if maximized {
                // SAFETY: a plain call on this thread's own window.
                unsafe { ShowWindow(hwnd, SW_MAXIMIZE) };
            }
            frame::bring_forward(hwnd);
            Ok(())
        }
        Err(e) => {
            // SAFETY: the window and icons were made above and nothing
            // else refers to them.
            unsafe {
                DestroyWindow(hwnd);
                frame::destroy_icons(icons);
            }
            not_made(e)
        }
    }
}

/// What ``show`` makes of a WebView2 control that couldn't be made.
///
/// While it waits for WebView2, ``wry`` runs a message loop of its own
/// (webview2-com's ``wait_with_pump``), which stops at ``WM_QUIT`` and
/// keeps that message to itself. So when Vigil quits while the control is
/// being made (the tray's window is closed, or the session ends), the quit
/// is posted again, or the tray's own loop would wait for it forever. Its
/// code is lost, but the tray's loop doesn't read it.
fn not_made(error: wry::Error) -> Result<(), String> {
    if !told_to_quit(&error) {
        return Err(error.to_string());
    }
    // SAFETY: a plain call on this thread.
    unsafe { PostQuitMessage(0) };
    Ok(())
}

/// Whether making the control stopped because this thread was told to
/// quit: ``wait_with_pump`` then gives up with ``TaskCanceled``, and
/// never otherwise.
fn told_to_quit(error: &wry::Error) -> bool {
    matches!(error, wry::Error::WebView2Error(e) if e.to_string() == "TaskCanceled")
}

/// Remembers where the window is, for the next time it is opened.
fn remember_place(hwnd: HWND) {
    if let Some(place) = frame::placement(hwnd) {
        config::remember_window_place(WindowKind::Full, place);
    }
}

/// Does what the page's title bar asked for.
///
/// # Safety
/// ``hwnd`` must be this thread's live full dashboard window.
unsafe fn page_asked(hwnd: HWND, ask: Ask) {
    // SAFETY (caller): plain calls on this thread's own window.
    unsafe {
        match ask {
            Ask::State => tell_page(hwnd),
            Ask::Minimize => {
                ShowWindow(hwnd, SW_MINIMIZE);
            }
            Ask::Maximize => {
                let show = if IsZoomed(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                };
                ShowWindow(hwnd, show);
            }
            Ask::Close => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            Ask::Drag => begin_move_or_size(hwnd, HTCAPTION),
            Ask::ResizeTop => begin_move_or_size(hwnd, HTTOP),
            Ask::ResizeTopLeft => begin_move_or_size(hwnd, HTTOPLEFT),
            Ask::ResizeTopRight => begin_move_or_size(hwnd, HTTOPRIGHT),
            Ask::Settings => crate::tray::open_settings(),
            Ask::Updates => crate::tray::open_updates(false),
        }
    }
}

/// Hands a mouse press that happened in the page to Windows as if it had
/// been on the title bar (``HTCAPTION``) or an edge, so moving, resizing,
/// snapping and dragging a maximised window free all behave as they do
/// for any other window.
///
/// # Safety
/// ``hwnd`` must be this thread's live full dashboard window.
unsafe fn begin_move_or_size(hwnd: HWND, hit: u32) {
    // SAFETY (caller): ``hwnd`` is live; ``at`` is a valid out-pointer.
    unsafe {
        let mut at = POINT::default();
        GetCursorPos(&mut at);
        // The page has the mouse while the button is down; Windows won't
        // start its own move until it is let go of.
        ReleaseCapture();
        PostMessageW(hwnd, WM_NCLBUTTONDOWN, hit as WPARAM, point_lparam(at));
    }
}

/// A screen position packed the way mouse messages carry it: x in the low
/// 16 bits and y in the next 16, each signed (displays left of or above
/// the primary one have negative coordinates).
fn point_lparam(at: POINT) -> LPARAM {
    let x = at.x as i16 as u16 as u32;
    let y = at.y as i16 as u16 as u32;
    ((y << 16) | x) as LPARAM
}

/// Tells the page whether the window is maximised, so its button can show
/// the right picture and its resize edge can step aside.
fn tell_page(hwnd: HWND) {
    // SAFETY: a plain query of this thread's own window.
    let maximized = unsafe { IsZoomed(hwnd) != 0 };
    let script = format!(
        "window.dispatchEvent(new CustomEvent('vigil:window', \
         {{ detail: {{ maximized: {maximized} }} }}))"
    );
    // Not there while the control is being made or taken apart; the page
    // asks again when it loads.
    WINDOW.with(|window| {
        if let Ok(window) = window.try_borrow()
            && let Some(window) = window.as_ref()
        {
            let _ = window.webview.evaluate_script(&script);
        }
    });
}

/// Dispatches ``vigil:theme`` into the open WebView2 page (without triggering
/// an IPC echo from the page's ``theme.set``).
fn dispatch_theme(mode: ThemeMode, resolved_dark: bool) {
    let mode_word = mode.wire_name();
    let active = active_word(resolved_dark);
    let script = format!(
        "window.dispatchEvent(new CustomEvent('vigil:theme', \
         {{ detail: {{ mode: '{mode_word}', active: '{active}' }} }}))"
    );
    WINDOW.with(|window| {
        if let Ok(window) = window.try_borrow()
            && let Some(window) = window.as_ref()
        {
            frame::apply_chrome(window.hwnd, resolved_dark);
            let _ = window.webview.evaluate_script(&script);
        }
    });
}

/// The theme mode was changed in Compact or Settings: have the open WebView2
/// page and its frame chrome follow immediately.
pub fn set_theme(mode: ThemeMode, resolved_dark: bool) {
    THEME_MODE.set(mode);
    DARK.set(resolved_dark);
    dispatch_theme(mode, resolved_dark);
}

/// Windows broadcast a live ``WM_SETTINGCHANGE`` theme flip: update WebView2
/// chrome and page palette whenever the dashboard is in ``Auto`` mode.
pub fn system_theme_changed(system_dark: bool) {
    if THEME_MODE.get() == ThemeMode::Auto {
        set_theme(ThemeMode::Auto, system_dark);
    }
}

/// The display temperature unit was changed in Compact or Settings: have the
/// open WebView2 page follow immediately without posting back over IPC.
pub fn set_temp_unit(unit: TempUnit) {
    let unit_word = unit.wire_name();
    let script = format!(
        "window.dispatchEvent(new CustomEvent('vigil:temp-unit', \
         {{ detail: '{unit_word}' }}))"
    );
    WINDOW.with(|window| {
        if let Ok(window) = window.try_borrow()
            && let Some(window) = window.as_ref()
        {
            let _ = window.webview.evaluate_script(&script);
        }
    });
}

/// Shows or hides the WebView2 control. A minimised window's page still
/// counts as visible and goes on drawing its charts, up to thirty times a
/// second, for nobody; hiding the control is what tells the page to stop.
fn show_page(shown: bool) {
    WINDOW.with(|window| {
        if let Ok(window) = window.try_borrow()
            && let Some(window) = window.as_ref()
            && window.page_shown.replace(shown) != shown
        {
            let _ = window.webview.set_visible(shown);
        }
    });
}

/// Makes the WebView2 control inside ``hwnd`` and points it at the
/// private listener. Its first address carries the token, which the
/// listener swaps for a session cookie before sending it on to the
/// dashboard.
fn webview(
    hwnd: HWND,
    origin: &str,
    token: &str,
    mode: ThemeMode,
    dark: bool,
    temp_unit: TempUnit,
) -> wry::Result<WebView> {
    let url = format!("{origin}/control/session?token={token}");

    // Links that leave the dashboard (the footer's, say) open in the
    // default browser rather than inside the window.
    let own = format!("{origin}/");
    let stays = move |url: &str| url.starts_with(&own) || !is_web_address(url);

    // WebView2 keeps a profile (cache, the dashboard's saved theme) in a
    // folder it must be able to write to. Its default is beside the
    // program, which fails under Program Files.
    let mut context = WebContext::new(Some(data_dir()));
    WebViewBuilder::new_with_web_context(&mut context)
        .with_url(url)
        .with_initialization_script(start_in_prefs(mode, dark, temp_unit))
        .with_background_color(if dark { DARK_CANVAS } else { LIGHT_CANVAS })
        .with_devtools(cfg!(debug_assertions))
        // The page's title bar. Only our own pages get this far: the
        // navigation handler below keeps every other site out.
        .with_ipc_handler({
            let hwnd = hwnd as usize;
            move |request| {
                let post = |msg: u32, wparam: WPARAM| {
                    // SAFETY: posting to this thread's own window; a
                    // window that has gone just drops the message.
                    unsafe { PostMessageW(hwnd as HWND, msg, wparam, 0) };
                };
                if let Some(ask) = Ask::from_word(request.body()) {
                    post(WM_PAGE_ASKED, ask as WPARAM);
                } else if let Some(mode) = theme_from_page(request.body()) {
                    post(WM_PAGE_THEME, theme_to_wparam(mode));
                } else if let Some(unit) = temp_unit_from_page(request.body()) {
                    post(WM_PAGE_TEMP_UNIT, temp_unit_to_wparam(unit));
                }
            }
        })
        .with_navigation_handler({
            let stays = stays.clone();
            move |url| {
                if stays(&url) {
                    return true;
                }
                open_external(&url);
                false
            }
        })
        .with_new_window_req_handler(move |url, _| {
            if is_web_address(&url) {
                open_external(&url);
            }
            NewWindowResponse::Deny
        })
        .build(&Parent(hwnd))
}

/// Where WebView2 keeps the window's profile:
/// ``%LOCALAPPDATA%\Vigil\WebView2``.
fn data_dir() -> std::path::PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(crate::config::settings_dir)
        .join("Vigil")
        .join("WebView2")
}

/// Closes the window, if it is open: the WebView2 control (and with it
/// the browser processes) first, then the window around it.
///
/// Safe to call again, and from a message that arrives while this thread
/// is busy with the window (the tray's ``WM_ENDSESSION``, say, while a
/// script is being handed to the page or the control is still being
/// made): then it is left open, and the next call closes it.
pub fn close() {
    let window = WINDOW.with(|window| window.try_borrow_mut().ok()?.take());
    let Some(window) = window else {
        return;
    };
    remember_place(window.hwnd);
    drop(window.webview);
    // SAFETY: the window and its icons belong to this thread and are
    // destroyed once.
    unsafe {
        DestroyWindow(window.hwnd);
        frame::destroy_icons(window.icons);
    }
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
        match msg {
            // The close button puts Vigil back in the tray; Quit is in
            // the tray menu. Ignored while the control is still being
            // made, when there is nothing consistent to take apart.
            WM_CLOSE => {
                if !CREATING.get() {
                    close();
                }
                0
            }
            // No title bar: the page draws one.
            WM_NCCALCSIZE => frame::without_title_bar(hwnd, wparam, lparam),
            WM_PAGE_ASKED => {
                if let Some(ask) = Ask::from_wparam(wparam)
                    && !CREATING.get()
                {
                    page_asked(hwnd, ask);
                }
                0
            }
            // The compact window and Settings keep the same theme mode, now
            // and next time; in Auto mode also push the authoritative resolved
            // ``AppsUseLightTheme`` palette back to the page silently.
            WM_PAGE_THEME => {
                if let Some(mode) = theme_from_wparam(wparam) {
                    let dark = mode.resolve(crate::desktop::system_prefers_dark());
                    THEME_MODE.set(mode);
                    DARK.set(dark);
                    frame::apply_chrome(hwnd, dark);
                    crate::compact::theme_changed(mode);
                    if mode == ThemeMode::Auto {
                        dispatch_theme(mode, dark);
                    }
                }
                0
            }
            // The compact window, Settings, and tray tooltip keep the same
            // display temperature unit, now and next time.
            WM_PAGE_TEMP_UNIT => {
                if let Some(unit) = temp_unit_from_wparam(wparam) {
                    crate::compact::temp_unit_changed(unit);
                }
                0
            }
            // Paint the saved theme's canvas colour before WebView2 draws so
            // opening in light mode doesn't flash black.
            WM_ERASEBKGND => {
                let hdc = wparam as HDC;
                let mut rect = RECT::default();
                if !hdc.is_null() && GetClientRect(hwnd, &mut rect) != 0 {
                    let brush = CreateSolidBrush(canvas_colorref(DARK.get()));
                    if !brush.is_null() {
                        FillRect(hdc, &rect, brush);
                        DeleteObject(brush);
                        return 1;
                    }
                }
                0
            }
            WM_SIZE => {
                if wparam == SIZE_MINIMIZED as WPARAM {
                    show_page(false);
                } else if wparam == SIZE_MAXIMIZED as WPARAM || wparam == SIZE_RESTORED as WPARAM {
                    show_page(true);
                    tell_page(hwnd);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_GETMINMAXINFO => {
                frame::no_smaller_than(hwnd, lparam, MIN_SIZE);
                0
            }
            WM_DPICHANGED => {
                frame::follow_scaling(hwnd, lparam);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_QUIT};

    use super::{
        Ask, CreateWindowExW, DestroyWindow, POINT, Parent, PostQuitMessage, TempUnit, ThemeMode,
        WINDOW, WebContext, WebViewBuilder, canvas_colorref, close, is_web_address, not_made,
        point_lparam, start_in_prefs, temp_unit_from_page, temp_unit_from_wparam,
        temp_unit_to_wparam, theme_from_page, theme_from_wparam, theme_to_wparam, told_to_quit,
        wide,
    };

    #[test]
    fn closing_can_be_asked_for_again_and_at_any_moment() {
        // With nothing open, nothing happens, however often.
        close();
        close();
        // Nor does anything go wrong when it is asked for while the window
        // is being looked at, as by a message that arrives while a script
        // is handed to the page.
        WINDOW.with_borrow(|_| close());
        assert!(WINDOW.with_borrow(Option::is_none));
    }

    #[test]
    fn themes_go_to_the_page_and_back_by_name() {
        assert_eq!(theme_from_page("theme:dark"), Some(ThemeMode::Dark));
        assert_eq!(theme_from_page("theme:light"), Some(ThemeMode::Light));
        assert_eq!(theme_from_page("theme:auto"), Some(ThemeMode::Auto));
        assert_eq!(theme_from_page("theme:pink"), None);
        assert_eq!(theme_from_page("close"), None);
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Auto] {
            assert_eq!(
                theme_from_page(&format!("theme:{}", mode.wire_name())),
                Some(mode)
            );
            assert_eq!(theme_from_wparam(theme_to_wparam(mode)), Some(mode));
        }
        assert_eq!(theme_from_wparam(99), None);
        assert!(
            start_in_prefs(ThemeMode::Light, false, TempUnit::Celsius)
                .contains("{ theme: 'light', active: 'light' }")
        );
        assert!(
            start_in_prefs(ThemeMode::Auto, false, TempUnit::Celsius)
                .contains("{ theme: 'auto', active: 'light' }")
        );
        assert!(
            start_in_prefs(ThemeMode::Auto, true, TempUnit::Fahrenheit)
                .contains("{ theme: 'auto', active: 'dark' }")
        );
        assert!(
            start_in_prefs(ThemeMode::Dark, true, TempUnit::Fahrenheit)
                .contains("localStorage.setItem('tempUnit', JSON.stringify({ unit: 'f' }))")
        );
        assert!(
            start_in_prefs(ThemeMode::Dark, true, TempUnit::Celsius)
                .contains("localStorage.setItem('tempUnit', JSON.stringify({ unit: 'c' }))")
        );
    }

    #[test]
    fn temp_units_go_to_the_page_and_back_by_name() {
        assert_eq!(temp_unit_from_page("temp-unit:c"), Some(TempUnit::Celsius));
        assert_eq!(
            temp_unit_from_page("temp-unit:f"),
            Some(TempUnit::Fahrenheit)
        );
        assert_eq!(temp_unit_from_page("temp-unit:k"), None);
        assert_eq!(temp_unit_from_page("theme:dark"), None);
        for unit in [TempUnit::Celsius, TempUnit::Fahrenheit] {
            assert_eq!(
                temp_unit_from_page(&format!("temp-unit:{}", unit.wire_name())),
                Some(unit)
            );
            assert_eq!(temp_unit_from_wparam(temp_unit_to_wparam(unit)), Some(unit));
        }
        assert_eq!(temp_unit_from_wparam(99), None);
    }

    #[test]
    fn every_ask_survives_the_trip_from_the_page() {
        for ask in Ask::ALL {
            assert_eq!(Ask::from_word(ask.word()), Some(ask));
            assert_eq!(Ask::from_wparam(ask as usize), Some(ask));
        }
        assert_eq!(Ask::from_word("format-disk"), None);
        assert_eq!(Ask::from_wparam(0), None);
        assert_eq!(Ask::from_wparam(99), None);
    }

    #[test]
    fn packs_positions_left_of_and_above_the_primary_display() {
        assert_eq!(point_lparam(POINT { x: 3, y: 2 }), 0x0002_0003);
        assert_eq!(
            point_lparam(POINT { x: -1, y: -2 }),
            0xfffe_ffff_u32 as isize
        );
    }

    /// Takes this thread's quit message, if one is waiting. Says whether
    /// there was one.
    fn quit_waiting() -> bool {
        // SAFETY: ``msg`` is a valid out-pointer for the call.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            PeekMessageW(&mut msg, std::ptr::null_mut(), WM_QUIT, WM_QUIT, PM_REMOVE) != 0
        }
    }

    #[test]
    fn a_quit_while_the_control_is_made_still_ends_the_tray() {
        // As on the tray thread: single-threaded COM, and a window for the
        // control to go in.
        // SAFETY: plain calls on this thread, with a string that outlives
        // them.
        let parent = unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let class = wide("STATIC");
            CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!parent.is_null());
        // Vigil is told to quit before WebView2 has answered.
        // SAFETY: a plain call on this thread.
        unsafe { PostQuitMessage(0) };
        let folder =
            std::env::temp_dir().join(format!("vigil-webview2-test-{}", std::process::id()));
        let mut context = WebContext::new(Some(folder));
        let built = WebViewBuilder::new_with_web_context(&mut context)
            .with_url("about:blank")
            .build(&Parent(parent));
        let error = built.err().expect("no control is made once told to quit");
        // Without WebView2 on this computer it fails before it waits, and
        // the browser stands in for the window as usual. With it, nothing
        // opens in the browser while Vigil quits.
        let quitting = told_to_quit(&error);
        assert_eq!(not_made(error).is_ok(), quitting);
        // Either way the quit is there for the tray's own loop, which
        // would otherwise wait for it forever.
        assert!(quit_waiting());
        // SAFETY: the window was made above, on this thread.
        unsafe { DestroyWindow(parent) };
    }

    #[test]
    fn other_failures_still_send_the_dashboard_to_the_browser() {
        let shown = not_made(wry::Error::MessageSender);
        assert_eq!(shown, Err("Failed to send the message".to_string()));
        assert!(!quit_waiting());
    }

    #[test]
    fn only_http_addresses_go_to_the_browser() {
        assert!(is_web_address("https://versyx.digital/vigil/"));
        assert!(is_web_address("http://example.com"));
        assert!(is_web_address("HTTPS://Example.com/"));
        assert!(!is_web_address("about:blank"));
        assert!(!is_web_address("file:///C:/Windows"));
    }

    #[test]
    fn canvas_colorref_matches_both_themes() {
        assert_eq!(canvas_colorref(true), 0x0014_1010);
        assert_eq!(canvas_colorref(false), 0x00f4_f2f2);
    }
}
