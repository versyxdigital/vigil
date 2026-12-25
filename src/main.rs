mod alerts;
mod cli;
#[cfg(any(windows, test))]
mod compact;
mod config;
#[cfg(any(windows, test))]
mod desktop;
#[cfg(any(windows, test))]
mod diagnostics;
#[cfg(windows)]
mod frame;
mod history;
#[cfg(any(windows, test))]
mod ico;
mod log;
mod metrics;
#[cfg(any(windows, test))]
mod native;
mod sampler;
mod server;
#[cfg(any(windows, test))]
mod settings;
mod snapshot;
mod supervisor;
mod systemd;
#[cfg(windows)]
mod tray;
mod updater;
#[cfg(all(windows, any(target_env = "msvc", feature = "window-on-mingw")))]
mod window;
#[cfg(all(windows, not(any(target_env = "msvc", feature = "window-on-mingw"))))]
#[path = "window_none.rs"]
mod window;

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use clap::Parser;
use tokio::sync::{Notify, mpsc};

use crate::cli::Cli;
use crate::server::control::{Control, Panel};
use crate::supervisor::{Command, Supervisor};

/// The most live dashboards the private listener serves. The full
/// dashboard's window uses one; the rest allow for reloads that overlap.
const WINDOW_MAX_WS: usize = 8;
/// Whether this build has the full dashboard's window, the WebView2 one
/// (see ``window.rs`` and the ``window-on-mingw`` feature in Cargo.toml).
/// The Vigil window, the compact one, is in every Windows build.
const HAS_WINDOW: bool = cfg!(all(
    windows,
    any(target_env = "msvc", feature = "window-on-mingw")
));
/// With both set, any platform serves the control API on
/// ``127.0.0.1:<port>`` with that token, for working on the Settings page
/// (see "Development" in the README). Normally only the Windows tray
/// process serves it, on a port and with a token of its own choosing.
const CONTROL_PORT_ENV: &str = "VIGIL_CONTROL_PORT";
const CONTROL_TOKEN_ENV: &str = "VIGIL_CONTROL_TOKEN";

// Single-threaded runtime: the workload is one sampler (a tick every
// ``ws_push_interval``, a second by default) + a low double-digit number
// of WebSocket clients on cooperative tasks. A multi-threaded
// scheduler would allocate per-core worker threads (each with a 2 MB stack),
// which dominates idle RSS without buying any throughput we actually need.
// Heavy refresh work still happens off-runtime via ``spawn_blocking``.
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args = Cli::parse();
    // If launched by an earlier copy applying a self-update, wait for that
    // process to exit before claiming the single-instance mutex or binding
    // the listener port, and remove the replaced ``.old`` executable.
    updater::handle_post_update_handoff(args.post_update_wait_pid);

    // On Windows the collector normally lives in the system tray. The
    // process started from a terminal (or by a double-click) hands over to
    // a background copy here, before it reads settings or opens the log.
    #[cfg(windows)]
    let tray_mode = match tray::mode(args.foreground) {
        tray::Mode::Launcher => tray::launch(log::console_supports_color()),
        tray::Mode::Tray => true,
        tray::Mode::Foreground => false,
    };
    #[cfg(not(windows))]
    let tray_mode = false;
    // One copy per computer. Checked before the log file is opened, which
    // would otherwise clear the running copy's log.
    #[cfg(windows)]
    let _instance = match tray::Instance::claim() {
        Ok(instance) => instance,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    };

    // Settings are read before logging exists, so anything worth reporting
    // about the settings file comes back as notes and is logged right after
    // the subscriber is installed.
    let (settings, notes) = config::load_settings();
    log::init(&settings.log_level, settings.logging_enabled);
    for note in notes {
        note.emit();
    }

    // reqwest is built without a bundled crypto provider (see Cargo.toml);
    // install ring as the process-wide default before any client exists.
    let _ = rustls::crypto::ring::default_provider().install_default();
    updater::spawn_startup_cleanup();

    // Double-clicked on Windows with no --port: if the port is taken, use
    // the next free one rather than fail. A port given on the command line
    // is always used as-is.
    #[cfg(windows)]
    let search = args.port.is_none() && tray::find_free_port();
    #[cfg(not(windows))]
    let search = false;

    // Open WebSocket sessions on the public server, shared with the tray
    // menu and Settings.
    let active_ws = Arc::new(AtomicUsize::new(0));
    let mut supervisor = Supervisor::new(
        settings,
        args.address.clone(),
        args.port,
        search,
        active_ws.clone(),
    );

    // The first start is the one that may fail the whole program: a port
    // that can't be opened is reported (in the terminal, or a message box
    // when double-clicked) and Vigil exits, as it always has.
    let listener = supervisor.bind().await?;
    supervisor.start_sampler()?;

    let relaunch_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let updater = updater::UpdateManager::new(relaunch_args, tray_mode);

    // Requests from the tray menu and Settings.
    let (commands, mut requests) = mpsc::unbounded_channel::<Command>();
    // What Settings shows and changes. The Settings window calls it
    // directly; the web dashboard's Settings page reaches it through the
    // control API on the private listener.
    let panel = Panel {
        commands: commands.clone(),
        status: supervisor.status(),
        active_ws: active_ws.clone(),
        max_ws: supervisor.max_ws(),
        #[cfg(any(windows, test))]
        sampler_json: supervisor.sampler_json(),
        stats: supervisor.sampler_stats(),
        alerts: supervisor.sampler_alerts(),
        probes: supervisor.probes(),
        updater: updater.clone(),
        started: Instant::now(),
    };

    // The private listener the full dashboard's window loads from, with
    // the control API.
    let window = private_listener(tray_mode && HAS_WINDOW).await;
    let window_stop = Arc::new(Notify::new());
    let mut window_endpoint = None;
    let window_task = match window {
        Some((private, token)) => {
            let port = private.local_addr()?.port();
            window_endpoint = Some((format!("http://127.0.0.1:{port}"), token.clone()));
            let serve = server::Serve {
                sampler_json: supervisor.sampler_json(),
                stats: supervisor.sampler_stats(),
                demand: supervisor.sampler_demand(),
                history: supervisor.sampler_history(),
                alerts: supervisor.sampler_alerts(),
                probes: supervisor.probes(),
                api_token: supervisor.api_token(),
                auth_epoch: None,
                push_interval_ms: supervisor.push_interval_ms(),
                max_ws: Arc::new(AtomicUsize::new(WINDOW_MAX_WS)),
                active_ws: Arc::new(AtomicUsize::new(0)),
                control: Some(Control {
                    token: token.into(),
                    port,
                    panel: panel.clone(),
                }),
            };
            let stop = window_stop.clone();
            tracing::debug!("The window's own listener is on 127.0.0.1:{port}");
            Some(tokio::spawn(server::serve(private, serve, async move {
                stop.notified().await;
            })))
        }
        None => None,
    };

    // The tray menu and Settings (through the control API) can start the
    // server again, so with either of them the process stays when the
    // server stops by itself.
    if tray_mode || window_task.is_some() {
        supervisor.stay_up();
    }

    #[cfg(windows)]
    let mut tray = if tray_mode {
        let url = format!("http://{}", server::browsable(listener.local_addr()?));
        let window = window_endpoint
            .take()
            .map(|(origin, token)| tray::WindowEndpoint { origin, token });
        // What the compact window shows: the readings as they are taken.
        let feed = Some(compact::Feed::new(
            supervisor.readings(),
            supervisor.sampler_history(),
            supervisor.sampler_alerts(),
            supervisor.probes(),
            updater.clone(),
            supervisor.sampler_demand(),
            supervisor.status(),
            active_ws.clone(),
            supervisor.sampler_stats(),
        ));
        let own = tray::Windows {
            feed,
            panel: panel.clone(),
            full: window,
        };
        // This copy has no console, so without the tray's window nothing
        // could show it, quit it or tell it Windows is signing out. That
        // ends it here, before it says it is listening, so the launcher
        // reports why. (An icon the taskbar can't take yet is no reason:
        // the tray adds it when it can.)
        Some(tray::Tray::start(
            url,
            commands.clone(),
            active_ws.clone(),
            own,
        )?)
    } else {
        None
    };
    #[cfg(not(windows))]
    let _ = (&window_endpoint, tray_mode);
    // From here only the tray and the control API hold a sender. With
    // neither of them the supervisor waits for a signal, or for the server
    // to stop by itself, which then ends the process.
    drop(panel);
    drop(commands);

    supervisor.serve_on(listener)?;
    systemd::notify_ready();

    // Linux systemd watchdog ping task: spawned only when both NOTIFY_SOCKET
    // and WATCHDOG_USEC are set, and pings only while the sampler is healthy.
    let watchdog_task = systemd::watchdog_interval().map(|every| {
        let stats = supervisor.sampler_stats();
        let interval_ms = supervisor.push_interval_ms();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let push_ms = interval_ms
                    .load(std::sync::atomic::Ordering::Acquire)
                    .max(100);
                if stats.is_healthy(Duration::from_millis(push_ms)) {
                    systemd::notify_watchdog();
                }
            }
        })
    });

    // Keep the tray's tooltip, menu, badge and notifications in sync with the
    // server address and sustained alert engine.
    #[cfg(windows)]
    if let Some(tray) = &tray {
        let handle = tray.handle();
        let mut status = supervisor.status();
        tokio::spawn(async move {
            while status.changed().await.is_ok() {
                let url = status.borrow_and_update().url.clone();
                handle.set_url(url);
            }
        });

        let notify_handle = tray.handle();
        let alerts = supervisor.sampler_alerts();
        alerts.set_desktop_sink(Arc::new(move |note| {
            notify_handle.notify(note);
        }));

        let badge_handle = tray.handle();
        let mut alert_state = alerts.state_watch();
        tokio::spawn(async move {
            while alert_state.changed().await.is_ok() {
                let state = *alert_state.borrow_and_update();
                badge_handle.set_alert_state(state.level, state.active_count);
            }
        });

        // Throttled tray tooltip and opt-in meter icon forwarder: updates at
        // most every 2 seconds (or after 1 second when a quantised meter
        // bucket shifts) so Explorer IPC stays negligible even at fast tick
        // intervals.
        let telemetry_handle = tray.handle();
        let mut readings = supervisor.readings();
        tokio::spawn(async move {
            let initial = desktop::TrayMetrics::from_snapshot(&readings.borrow_and_update());
            let mut last_buckets = initial.buckets();
            let mut last_sent = Instant::now();
            telemetry_handle.set_telemetry(initial);
            while readings.changed().await.is_ok() {
                let metrics = desktop::TrayMetrics::from_snapshot(&readings.borrow_and_update());
                let buckets = metrics.buckets();
                let elapsed = last_sent.elapsed();
                if elapsed >= Duration::from_millis(1_900)
                    || (buckets != last_buckets && elapsed >= Duration::from_millis(900))
                {
                    last_buckets = buckets;
                    last_sent = Instant::now();
                    telemetry_handle.set_telemetry(metrics);
                }
            }
        });
    }

    // Background probe alert monitor: checks configured service probes every
    // 30 s when alerts are enabled and no dashboard or compact window has
    // polled /probes recently, so headless servers and closed-window tray
    // copies still detect service outages and recoveries.
    let probe_monitor_stop = Arc::new(Notify::new());
    let probe_monitor = {
        let alerts = supervisor.sampler_alerts();
        let probes = supervisor.probes();
        let stop = probe_monitor_stop.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval_at(
                tokio::time::Instant::now() + Duration::from_secs(30),
                Duration::from_secs(30),
            );
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = stop.notified() => break,
                    _ = ticker.tick() => {}
                }
                if !probes.has_configured()
                    || !alerts.should_run_background_probes(Duration::from_secs(28))
                {
                    continue;
                }
                let result = probes.run().await;
                alerts.evaluate_probes_and_dispatch(&result.probes);
            }
        })
    };

    // Delayed, one-shot startup update check (5 s after launch so boot
    // latency stays untouched and idle CPU stays zero afterwards).
    let startup_update_task = {
        let updater = updater.clone();
        #[cfg(windows)]
        let update_tray_handle = tray.as_ref().map(tray::Tray::handle);
        tokio::spawn(async move {
            if updater::startup_update_check_disabled() || !updater.snapshot().check_on_launch {
                return;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            if !updater.snapshot().check_on_launch {
                return;
            }
            let snap = updater.check(false).await;
            if snap.has_actionable_update()
                && let Some(release) = snap.release.as_ref()
            {
                tracing::info!(
                    "Vigil update available: v{} ({})",
                    release.version,
                    release.html_url
                );
                #[cfg(windows)]
                if let Some(handle) = update_tray_handle {
                    handle.notify_update_available(&release.version);
                }
            }
        })
    };

    let result = supervisor.run(&mut requests, wait_for_signal()).await;
    systemd::notify_stopping();
    if let Some(task) = watchdog_task {
        task.abort();
    }
    // Nothing more is taken: a request still queued, or sent from now on
    // (by Settings, say), is told at once that Vigil is shutting down.
    drop(requests);
    startup_update_task.abort();
    probe_monitor_stop.notify_one();
    probe_monitor.abort();

    // The icon goes and the windows close straight away, so quitting
    // looks immediate while connections are closed properly behind it.
    // The tray thread is only waited for at the end: when Windows is
    // signing out, it holds the session open until this shutdown is done.
    #[cfg(windows)]
    if let Some(tray) = tray.as_mut() {
        tray.close();
    }
    supervisor.shutdown().await;
    if let Some(mut task) = window_task {
        window_stop.notify_one();
        if tokio::time::timeout(Duration::from_secs(3), &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
    // Lets a sign-out go on, and waits for the tray thread to end.
    #[cfg(windows)]
    drop(tray);

    result
}

/// Opens the private listener the full dashboard's window loads from:
/// loopback only, on the port it used last time if that is still free
/// (see ``config::window_port``), with a token made for this run. With
/// ``CONTROL_PORT_ENV`` and ``CONTROL_TOKEN_ENV`` set, it is opened on that
/// port with that token instead, window or not. ``None`` when this run has
/// no window, or the listener couldn't be opened (the tray then opens the
/// full dashboard in the browser instead).
async fn private_listener(window: bool) -> Option<(tokio::net::TcpListener, String)> {
    use std::net::{Ipv4Addr, SocketAddr};
    let local = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));

    let dev_token = std::env::var(CONTROL_TOKEN_ENV)
        .ok()
        .filter(|t| !t.is_empty());
    let dev_port = std::env::var(CONTROL_PORT_ENV)
        .ok()
        .and_then(|p| p.parse::<u16>().ok());
    if let (Some(token), Some(port)) = (dev_token, dev_port) {
        return match tokio::net::TcpListener::bind(local(port)).await {
            Ok(listener) => {
                tracing::info!("Control API for development on http://127.0.0.1:{port}");
                Some((listener, token))
            }
            Err(e) => {
                tracing::warn!("No control API: could not listen on 127.0.0.1:{port}: {e}");
                None
            }
        };
    }
    if !window {
        return None;
    }

    let remembered = match config::window_port() {
        Some(port) => tokio::net::TcpListener::bind(local(port)).await.ok(),
        None => None,
    };
    let listener = match remembered {
        Some(listener) => listener,
        None => match tokio::net::TcpListener::bind(local(0)).await {
            Ok(listener) => listener,
            Err(e) => {
                tracing::warn!(
                    "No window for the full dashboard: could not open its local listener: {e}"
                );
                return None;
            }
        },
    };
    if let Ok(addr) = listener.local_addr() {
        config::remember_window_port(addr.port());
    }
    Some((listener, server::worker::generate_id()))
}

#[cfg(unix)]
async fn wait_for_signal() {
    use tokio::signal::unix::{SignalKind, signal};

    let terminate = async {
        match signal(SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate => {}
    }
}

/// Windows has no SIGTERM. Ctrl-C and Ctrl-Break come from the console,
/// and closing the console window arrives as its own control event, which
/// gives the process a few seconds to exit. Logging off and shutting down
/// have control events too, but Windows sends them only to services, and
/// never to a process that has loaded user32.dll, as Vigil has: it ends a
/// ``--foreground`` copy then without one. They are listened for all the
/// same, as they cost nothing.
#[cfg(windows)]
async fn wait_for_signal() {
    use tokio::signal::windows;

    macro_rules! on {
        ($listener:expr) => {
            async {
                match $listener {
                    Ok(mut s) => {
                        s.recv().await;
                    }
                    Err(_) => std::future::pending::<()>().await,
                }
            }
        };
    }

    tokio::select! {
        _ = on!(windows::ctrl_c()) => {}
        _ = on!(windows::ctrl_break()) => {}
        _ = on!(windows::ctrl_close()) => {}
        _ = on!(windows::ctrl_logoff()) => {}
        _ = on!(windows::ctrl_shutdown()) => {}
    }
}

#[cfg(not(any(unix, windows)))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
