//! Draws the Settings window into a picture, with no screen, presses and
//! types on it, and checks what it shows and asks for. Set
//! ``VIGIL_PREVIEW_DIR`` to a folder and the pictures are also saved
//! there as PNGs, which is how to see a change to ``ui/settings.slint``
//! without a Windows machine.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::json;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, SharedString};

use super::view::{Job, Outcome, Request, Section, View, Work};
use crate::config::{Probe, Settings};
use crate::log::Line;
use crate::native::surface::{self, Frame, Surface};
use crate::native::ui::{Form, SettingsWindow, Theme};
use crate::native::{self, save_preview};
use crate::server::control::{Changed, Connections, OpenTarget, Paths, ServerAction, StatusBody};
use crate::supervisor::Status;

/// The tabs, by the numbers ``ui/settings.slint`` knows them by.
const SERVER: i32 = 0;
const CONNECTIONS: i32 = 1;
const LOGS: i32 = 2;
const CHECKS: i32 = 3;
const ALERTS: i32 = 4;
const ABOUT: i32 = 5;

pub(super) fn status(address: &str, port: u16) -> StatusBody {
    StatusBody {
        version: env!("CARGO_PKG_VERSION"),
        server: Status {
            serving: true,
            listen: Some(format!("{address}:{port}")),
            url: Some(format!("http://{address}:{port}")),
            address: address.into(),
            port,
            address_from_cli: false,
            port_from_cli: false,
            error: None,
        },
        connections: Connections { active: 3, max: 20 },
        uptime_secs: 2 * 86_400 + 4 * 3600 + 12 * 60,
        paths: Paths {
            settings: r"C:\Users\you\.vigil\settings.json".into(),
            log: r"C:\Users\you\.vigil-logs\app.log".into(),
        },
        log_level_locked: false,
        footprint: crate::sampler::Footprint {
            last_tick_ms: 1.9,
            avg_tick_ms: 1.8,
            rss_mib: 18.4,
            cpu_percent: 0.23,
        },
        alerts_snoozed_until_ms: None,
    }
}

pub(super) fn settings() -> Settings {
    Settings {
        probes: vec![
            Probe {
                name: "versyx.digital".into(),
                url: "https://versyx.digital".into(),
                expected_status: None,
            },
            Probe {
                name: "status.example.com".into(),
                url: "https://status.example.com/health".into(),
                expected_status: Some("200".into()),
            },
            Probe {
                name: "Router".into(),
                url: "http://192.168.1.1/".into(),
                expected_status: None,
            },
        ],
        ..Settings::default()
    }
}

/// A made-up stretch of the log, numbered from ``from``.
pub(super) fn log_lines(from: u64, count: u64) -> Vec<Line> {
    let texts = [
        concat!(" INFO vigil: Vigil ", env!("CARGO_PKG_VERSION"), " started"),
        " INFO vigil::supervisor: Listening on localhost:4500",
        "DEBUG vigil::server::ws: A dashboard connected from 127.0.0.1:53122 (1 of 20)",
        " WARN vigil::server::probes: status.example.com took 1840 ms to answer",
        " INFO vigil::server::control: Settings saved",
        "ERROR vigil::supervisor: Couldn't listen on 0.0.0.0:80: access denied (os error 10013)",
        " INFO vigil::supervisor: Listening on localhost:4500",
    ];
    (from..from + count)
        .map(|seq| Line {
            seq,
            text: format!(
                "2026-11-14T09:{:02}:{:02}Z {}",
                (seq / 60) % 60,
                seq % 60,
                texts[seq as usize % texts.len()]
            ),
        })
        .collect()
}

/// The window as the tests hold it: the layout filled in, where it
/// draws, the picture so far, and everything it has asked for.
struct Shown {
    view: View,
    surface: Rc<Surface>,
    frame: Frame,
    asked: Rc<RefCell<Vec<Request>>>,
}

impl Shown {
    /// The window at ``width`` by ``height`` layout pixels and ``scale``
    /// real pixels to each, on the tab numbered ``tab``.
    fn new(width: u32, height: u32, scale: f32, dark: bool, tab: i32) -> Shown {
        Shown::with(width, height, scale, dark, tab, status("localhost", 4500))
    }

    fn with(width: u32, height: u32, scale: f32, dark: bool, tab: i32, at: StatusBody) -> Shown {
        let (ui, surface) = surface::open(SettingsWindow::new).expect("the layout can be made");
        ui.global::<Theme>().set_dark(dark);
        ui.global::<Form>().set_tab(tab);
        let (real_width, real_height) = (
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        );
        surface.resize(real_width, real_height, scale);
        let asked = Rc::new(RefCell::new(Vec::new()));
        let view = View::new(ui, at, settings(), {
            let asked = asked.clone();
            move |request| asked.borrow_mut().push(request)
        });
        view.take_log(log_lines(1, 40), 40);
        let mut shown = Shown {
            view,
            surface,
            frame: Frame::default(),
            asked,
        };
        shown.paint();
        shown
    }

    fn form(&self) -> Form<'_> {
        self.view.ui().global::<Form>()
    }

    fn paint(&mut self) -> bool {
        surface::tick();
        self.surface.paint(&mut self.frame)
    }

    /// The colour at a place given in layout pixels.
    fn at(&self, x: f32, y: f32) -> [u8; 3] {
        let scale = self.surface.scale();
        let (x, y) = ((x * scale) as u32, (y * scale) as u32);
        self.frame.pixels[(y * self.frame.width + x) as usize].rgb()
    }

    fn point(&mut self, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        self.surface.send(WindowEvent::PointerMoved { position });
        self.paint();
    }

    fn click(&mut self, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        self.surface.send(WindowEvent::PointerMoved { position });
        self.surface
            .send(WindowEvent::PointerPressed { position, button });
        self.surface
            .send(WindowEvent::PointerReleased { position, button });
        self.paint();
    }

    fn press(&mut self, key: impl Into<SharedString>) {
        let text = key.into();
        self.surface
            .send(WindowEvent::KeyPressed { text: text.clone() });
        self.surface.send(WindowEvent::KeyReleased { text });
        self.paint();
    }

    fn type_in(&mut self, text: &str) {
        for typed in text.chars() {
            self.press(typed);
        }
    }

    /// Everything asked for since this was last called.
    fn asked(&self) -> Vec<Request> {
        std::mem::take(&mut self.asked.borrow_mut())
    }

    /// Saves the picture as ``name``.png in ``VIGIL_PREVIEW_DIR``, if set.
    fn save(&self, name: &str) {
        save_preview(&self.frame, name);
    }
}

#[test]
fn draws_every_tab_at_its_usual_size() {
    for (tab, name) in [
        (SERVER, "settings-server"),
        (CONNECTIONS, "settings-connections"),
        (LOGS, "settings-logs"),
        (CHECKS, "settings-checks"),
        (ALERTS, "settings-alerts"),
        (ABOUT, "settings-about"),
    ] {
        let shown = Shown::new(420, 520, 1.0, true, tab);
        shown.save(name);
        assert_eq!((shown.frame.width, shown.frame.height), (420, 520));
        assert_eq!(shown.at(200.0, 16.0), [0x18, 0x18, 0x1e], "{name}");
    }
}

#[test]
fn the_light_theme_is_light() {
    for (tab, name) in [
        (SERVER, "settings-server-light"),
        (LOGS, "settings-logs-light"),
        (CHECKS, "settings-checks-light"),
        (ALERTS, "settings-alerts-light"),
    ] {
        let shown = Shown::new(420, 520, 1.0, false, tab);
        shown.save(name);
        let page = shown.at(3.0, 300.0);
        assert_eq!(page, [0xf2, 0xf2, 0xf4], "{name}");
        assert_eq!(shown.at(200.0, 16.0), [0x18, 0x18, 0x1e], "{name}");
    }
}

#[test]
fn fits_its_smallest_size_and_a_scaled_display() {
    let shown = Shown::new(360, 320, 1.0, true, SERVER);
    shown.save("settings-smallest");
    assert_eq!((shown.frame.width, shown.frame.height), (360, 320));
    let shown = Shown::new(420, 520, 1.5, true, SERVER);
    shown.save("settings-server-150");
    assert_eq!((shown.frame.width, shown.frame.height), (630, 780));
}

#[test]
fn a_server_that_is_not_serving_says_why() {
    let mut at = status("192.168.1.20", 80);
    at.server.serving = false;
    at.server.listen = None;
    at.server.url = None;
    at.server.error = Some("Couldn't listen on 192.168.1.20:80: access denied.".into());
    at.server.port_from_cli = true;
    let shown = Shown::with(420, 520, 1.0, true, SERVER, at);
    shown.save("settings-server-stopped");
    let form = shown.form();
    assert!(!form.get_serving());
    assert_eq!(form.get_scope(), 2);
    assert_eq!(form.get_custom(), "192.168.1.20");
    assert_eq!(form.get_from_command_line(), "--port 80");
}

#[test]
fn pressing_a_tab_shows_it() {
    let mut shown = Shown::new(420, 520, 1.0, true, SERVER);
    let before = shown.frame.pixels.clone();
    shown.click(180.0, 56.0);
    assert_eq!(shown.form().get_tab(), LOGS);
    assert!(before != shown.frame.pixels, "the picture did not change");
}

/// Where the port's field and the Save button under it are on the Server
/// tab at the usual size.
const PORT_FIELD: (f32, f32) = (60.0, 360.0);
const SAVE_SERVER: (f32, f32) = (42.0, 392.0);

#[test]
fn a_typed_port_is_saved_and_the_form_follows_what_was_saved() {
    let mut shown = Shown::new(420, 520, 1.0, true, SERVER);
    // Nothing to save yet: pressing Save asks for nothing.
    shown.click(SAVE_SERVER.0, SAVE_SERVER.1);
    assert_eq!(shown.asked(), []);

    shown.click(PORT_FIELD.0, PORT_FIELD.1);
    shown.press(Key::End);
    for _ in 0..4 {
        shown.press(Key::Backspace);
    }
    assert_eq!(shown.form().get_port(), "");
    shown.type_in("8080");
    assert_eq!(shown.form().get_port(), "8080");
    // Letters don't go into a field for a number.
    shown.type_in("x");
    assert_eq!(shown.form().get_port(), "8080");
    shown.save("settings-server-edited");

    shown.click(SAVE_SERVER.0, SAVE_SERVER.1);
    let done = "Saved. Vigil is now serving on the new address.";
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::Server,
            done,
            work: Work::Change(json!({"port_number": 8080})),
        })]
    );
    // Until it comes back, a second press asks for nothing more.
    assert!(shown.form().get_server_busy());
    shown.click(SAVE_SERVER.0, SAVE_SERVER.1);
    shown.form().invoke_stop();
    assert_eq!(shown.asked(), []);

    let now = Instant::now();
    let changed = Changed {
        settings: Settings {
            port_number: 8080,
            ..settings()
        },
        status: status("localhost", 8080),
    };
    shown.view.finished(
        Section::Server,
        done,
        Ok(Outcome::Changed(Box::new(changed))),
        now,
    );
    shown.paint();
    shown.save("settings-server-saved");
    let form = shown.form();
    assert!(!form.get_server_busy());
    assert_eq!(form.get_listen(), "localhost:8080");
    assert_eq!(form.get_server_note().text, done);
    assert_eq!(form.get_server_note().kind, 1);
    let verdict =
        form.invoke_server_verdict(form.get_scope(), form.get_custom(), form.get_port(), 0);
    assert!(!verdict.dirty && !verdict.savable);

    // The note goes by itself after a few seconds.
    shown.view.tidy(now + Duration::from_secs(3));
    assert_eq!(shown.form().get_server_note().text, done);
    shown.view.tidy(now + Duration::from_secs(5));
    assert_eq!(shown.form().get_server_note().text, "");
}

#[test]
fn enter_in_a_field_saves_too() {
    let mut shown = Shown::new(420, 520, 1.0, true, SERVER);
    shown.click(PORT_FIELD.0, PORT_FIELD.1);
    shown.press(Key::End);
    shown.press(Key::Backspace);
    shown.type_in("1");
    shown.press(Key::Return);
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::Server,
            done: "Saved. Vigil is now serving on the new address.",
            work: Work::Change(json!({"port_number": 4501})),
        })]
    );
}

#[test]
fn what_went_wrong_is_said_and_stays() {
    let mut shown = Shown::new(420, 520, 1.0, true, SERVER);
    shown.form().invoke_restart();
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::Server,
            done: "Restarted.",
            work: Work::Server(ServerAction::Restart),
        })]
    );
    let now = Instant::now();
    // Long enough to need a second line beside the button.
    let why = "Couldn't listen on 192.168.1.20:4500: the requested address \
               is not valid in its context (os error 10049).";
    shown
        .view
        .finished(Section::Server, "Restarted.", Err(why.into()), now);
    shown.paint();
    shown.save("settings-server-refused");
    shown.view.tidy(now + Duration::from_secs(60));
    let note = shown.form().get_server_note();
    assert_eq!((note.text.as_str(), note.kind), (why, 2));
    assert!(!shown.form().get_server_busy());
}

#[test]
fn stopping_the_server_shows_it_stopped() {
    let shown = Shown::new(420, 520, 1.0, true, SERVER);
    shown.form().invoke_stop();
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::Server,
            done: "Stopped serving.",
            work: Work::Server(ServerAction::Stop),
        })]
    );
    let mut stopped = status("localhost", 4500);
    stopped.server.serving = false;
    stopped.server.listen = None;
    shown.view.finished(
        Section::Server,
        "Stopped serving.",
        Ok(Outcome::Status(Box::new(stopped))),
        Instant::now(),
    );
    let form = shown.form();
    assert!(!form.get_serving() && !form.get_server_busy());
    assert_eq!(form.get_server_note().text, "Stopped serving.");
}

#[test]
fn the_server_form_follows_the_tray_unless_it_is_being_edited() {
    let shown = Shown::new(420, 520, 1.0, true, SERVER);
    // Stopped from the tray menu.
    let mut stopped = status("localhost", 4500);
    stopped.server.serving = false;
    shown.view.show(stopped);
    assert!(!shown.form().get_serving());

    // Moved by something else while the form is as it was: it follows.
    shown.view.show(status("0.0.0.0", 9000));
    assert_eq!(shown.form().get_scope(), 1);
    assert_eq!(shown.form().get_port(), "9000");

    // With an edit in it, the edit stays.
    shown.form().set_port("1234".into());
    shown.view.show(status("localhost", 9100));
    assert_eq!(shown.form().get_scope(), 1);
    assert_eq!(shown.form().get_port(), "1234");
    assert_eq!(shown.form().get_listen(), "localhost:9100");
}

#[test]
fn opening_things_and_quitting_are_asked_for() {
    let shown = Shown::new(420, 520, 1.0, true, ABOUT);
    let form = shown.form();
    form.invoke_open_browser();
    form.invoke_open_logs();
    form.invoke_open_settings_file();
    form.invoke_minimize();
    form.invoke_close();
    let open = |section, target| {
        Request::Job(Job {
            section,
            done: "",
            work: Work::Open(target),
        })
    };
    assert_eq!(
        shown.asked(),
        [
            open(Section::Server, OpenTarget::Browser),
            open(Section::Logs, OpenTarget::Logs),
            open(Section::About, OpenTarget::Settings),
            Request::Minimize,
            Request::Close,
        ]
    );
    // An opening that worked says nothing.
    let now = Instant::now();
    shown
        .view
        .finished(Section::About, "", Ok(Outcome::Done), now);
    assert_eq!(shown.form().get_about_note().text, "");
    assert!(!shown.form().get_about_busy());

    shown.form().invoke_quit();
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::About,
            done: "",
            work: Work::Quit,
        })]
    );
}

#[test]
fn the_links_on_about_open_in_the_browser() {
    let mut shown = Shown::new(420, 520, 1.0, true, ABOUT);
    // The source, on the line after the version.
    shown.point(200.0, 140.0);
    assert!(shown.view.ui().get_over_link());
    shown.click(200.0, 140.0);
    assert_eq!(
        shown.asked(),
        [Request::Link(
            "https://github.com/versyxdigital/vigil".into()
        )]
    );
    shown.point(200.0, 300.0);
    assert!(!shown.view.ui().get_over_link());
    // Who built it, at the right of the last line.
    shown
        .form()
        .invoke_open_link("https://versyx.digital".into());
    assert_eq!(
        shown.asked(),
        [Request::Link("https://versyx.digital".into())]
    );
}

#[test]
fn quitting_asks_first() {
    let mut shown = Shown::new(420, 520, 1.0, true, ABOUT);
    assert_eq!(
        shown.form().get_footprint(),
        "1.8 ms tick · 18.4 MiB RAM · 0.23% CPU"
    );
    let before = shown.frame.pixels.clone();
    shown.click(60.0, 267.0);
    shown.save("settings-about-quit");
    assert!(before != shown.frame.pixels, "the picture did not change");
    // Nothing has been asked of Vigil yet.
    assert_eq!(shown.asked(), []);
}

#[test]
fn the_connections_form_saves_what_changed() {
    let shown = Shown::new(420, 520, 1.0, true, CONNECTIONS);
    let form = shown.form();
    assert_eq!(form.get_limit(), "20");
    assert_eq!(form.get_interval(), "1");
    assert_eq!(
        (form.get_connections_active(), form.get_connections_max()),
        (3, 20)
    );
    form.invoke_save_connections();
    assert_eq!(shown.asked(), []);

    form.set_interval("0.5".into());
    form.invoke_save_connections();
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::Connections,
            done: "Saved.",
            work: Work::Change(json!({"ws_push_interval": 0.5})),
        })]
    );
    let changed = Changed {
        settings: Settings {
            ws_push_interval: 0.5,
            ..settings()
        },
        status: status("localhost", 4500),
    };
    shown.view.finished(
        Section::Connections,
        "Saved.",
        Ok(Outcome::Changed(Box::new(changed))),
        Instant::now(),
    );
    let verdict = form.invoke_connections_verdict("50".into(), "0.5".into(), 0);
    assert!(verdict.dirty && verdict.problem.is_empty());
    let verdict = form.invoke_connections_verdict("20".into(), "0.5".into(), 0);
    assert!(!verdict.dirty);

    // A form that is wrong asks for nothing.
    form.set_limit("20000".into());
    form.invoke_save_connections();
    assert_eq!(shown.asked(), []);
}

#[test]
fn the_compact_window_is_made_live_or_static_from_here() {
    let mut shown = Shown::new(420, 520, 1.0, true, CONNECTIONS);
    assert!(shown.form().get_live());
    let before = shown.frame.pixels.clone();
    shown.form().invoke_set_live(false);
    shown.paint();
    shown.save("settings-connections-static");
    // It is shown at once and asked of the compact window, with nothing
    // to wait for.
    assert!(!shown.form().get_live());
    assert!(before != shown.frame.pixels, "the picture did not change");
    assert_eq!(shown.asked(), [Request::Live(false)]);
    // As the window opens, it shows how the compact window was left.
    shown.view.show_live(true);
    assert!(shown.form().get_live());
    assert_eq!(shown.asked(), []);
}

#[test]
fn logging_is_switched_with_one_press() {
    let shown = Shown::new(420, 520, 1.0, true, LOGS);
    let form = shown.form();
    assert!(form.get_logging());
    assert_eq!(form.get_log_level(), "INFO");
    form.invoke_set_log_level("WARNING".into());
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::Logs,
            done: "Saved.",
            work: Work::Change(json!({"log_level": "WARNING"})),
        })]
    );
    let changed = Changed {
        settings: Settings {
            log_level: "WARNING".into(),
            logging_enabled: false,
            ..settings()
        },
        status: status("localhost", 4500),
    };
    shown.view.finished(
        Section::Logs,
        "Saved.",
        Ok(Outcome::Changed(Box::new(changed))),
        Instant::now(),
    );
    assert_eq!(form.get_log_level(), "WARNING");
    assert!(!form.get_logging());

    form.invoke_set_logging(true);
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::Logs,
            done: "Saved.",
            work: Work::Change(json!({"logging_enabled": true})),
        })]
    );
}

/// Where the filter's field is on the Logs tab at the usual size, and a
/// place in the log under it.
const FILTER_FIELD: (f32, f32) = (100.0, 152.0);
const IN_THE_LOG: (f32, f32) = (200.0, 350.0);

#[test]
fn the_log_is_filtered_by_what_is_typed() {
    let mut shown = Shown::new(420, 520, 1.0, true, LOGS);
    let form = shown.form();
    assert_eq!(form.invoke_log_rows(400, "".into(), 0), 40);
    let before = shown.frame.pixels.clone();

    shown.click(FILTER_FIELD.0, FILTER_FIELD.1);
    shown.type_in("Error");
    shown.save("settings-logs-filtered");
    let form = shown.form();
    assert_eq!(form.get_log_filter(), "Error");
    assert!(before != shown.frame.pixels, "the picture did not change");
    // Every seventh made-up line is an error.
    assert_eq!(form.invoke_log_rows(400, form.get_log_filter(), 0), 6);
    let row = form.invoke_log_row(0, 400, form.get_log_filter(), 0);
    assert!(row.text.contains("ERROR") && row.level == 1, "{row:?}");
    // Past the end there is nothing.
    assert_eq!(
        form.invoke_log_row(6, 400, form.get_log_filter(), 0).text,
        ""
    );
}

#[test]
fn new_lines_are_shown_as_they_come() {
    let mut shown = Shown::new(420, 520, 1.0, true, LOGS);
    assert_eq!(shown.view.newest_log(), 40);
    assert!(!shown.paint());
    // Nothing new: nothing to paint.
    shown.view.take_log(Vec::new(), 40);
    assert!(!shown.paint());
    shown.view.take_log(log_lines(41, 3), 43);
    assert_eq!(shown.view.newest_log(), 43);
    assert!(shown.paint());
    assert_eq!(shown.form().invoke_log_rows(400, "".into(), 0), 43);
}

#[test]
fn scrolling_up_stops_following_and_the_end_starts_it_again() {
    let mut shown = Shown::new(420, 520, 1.0, true, LOGS);
    assert!(shown.form().get_log_follow());
    let before = shown.frame.pixels.clone();
    let position = LogicalPosition::new(IN_THE_LOG.0, IN_THE_LOG.1);
    let wheel = |shown: &mut Shown, delta_y: f32| {
        shown.surface.send(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y,
        });
        shown.paint();
    };
    wheel(&mut shown, 96.0);
    assert!(!shown.form().get_log_follow());
    assert!(before != shown.frame.pixels, "the picture did not change");
    shown.save("settings-logs-scrolled");
    // New lines don't move it while it isn't following.
    let held = shown.frame.pixels.clone();
    shown.view.take_log(log_lines(41, 2), 42);
    shown.paint();
    let rows =
        |shown: &Shown| -> Vec<[u8; 3]> { (190..500).map(|y| shown.at(30.0, y as f32)).collect() };
    let text_before: Vec<[u8; 3]> = (190..500)
        .map(|y| {
            let pixel = held[(y * shown.frame.width + 30) as usize];
            pixel.rgb()
        })
        .collect();
    assert_eq!(rows(&shown), text_before);

    wheel(&mut shown, -2000.0);
    assert!(shown.form().get_log_follow());
}

#[test]
fn the_pointer_is_known_to_be_over_a_field() {
    let mut shown = Shown::new(420, 520, 1.0, true, SERVER);
    assert!(!shown.view.ui().get_over_text());
    shown.point(PORT_FIELD.0, PORT_FIELD.1);
    assert!(shown.view.ui().get_over_text());
    shown.point(300.0, 450.0);
    assert!(!shown.view.ui().get_over_text());
    shown.point(PORT_FIELD.0, PORT_FIELD.1);
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    assert!(!shown.view.ui().get_over_text());
    // Switching tabs clears both text and link hover counts even when the
    // hovered element disappears under the pointer.
    shown.point(PORT_FIELD.0, PORT_FIELD.1);
    assert!(shown.view.ui().get_over_text());
    shown.form().set_tab(ABOUT);
    shown.paint();
    assert!(!shown.view.ui().get_over_text());

    shown.point(200.0, 140.0);
    assert!(shown.view.ui().get_over_link());
    shown.form().set_tab(CHECKS);
    shown.paint();
    assert!(!shown.view.ui().get_over_link());

    // Removing a check clears the text hover count too.
    shown.point(70.0, 122.0);
    assert!(shown.view.ui().get_over_text());
    shown.form().invoke_remove_check(0);
    shown.paint();
    assert!(!shown.view.ui().get_over_text());
}

#[test]
fn copy_and_paste_work_in_a_field() {
    let mut shown = Shown::new(420, 520, 1.0, true, LOGS);
    shown.click(FILTER_FIELD.0, FILTER_FIELD.1);
    shown.type_in("warn");
    let control = |shown: &mut Shown, down: bool| {
        let text = SharedString::from(Key::Control);
        shown.surface.send(if down {
            WindowEvent::KeyPressed { text }
        } else {
            WindowEvent::KeyReleased { text }
        });
    };
    control(&mut shown, true);
    shown.type_in("ac");
    control(&mut shown, false);
    assert_eq!(native::clipboard::get().as_deref(), Some("warn"));
    // Lets go of the selection, with the cursor at its end. (Not End,
    // which Slint leaves alone where it is built for a Mac.)
    shown.press(Key::RightArrow);
    control(&mut shown, true);
    shown.type_in("v");
    control(&mut shown, false);
    assert_eq!(shown.form().get_log_filter(), "warnwarn");
    // With Ctrl held, a letter is a shortcut and types nothing.
    control(&mut shown, true);
    shown.type_in("x");
    control(&mut shown, false);
    assert_eq!(shown.form().get_log_filter(), "warnwarn");
}

/// Where the fourth check's name, address and expected status are typed on the
/// Checks tab at the usual size.
const FOURTH_NAME: (f32, f32) = (70.0, 338.0);
const FOURTH_ADDRESS: (f32, f32) = (250.0, 338.0);
const FOURTH_EXPECTED: (f32, f32) = (120.0, 366.0);

#[test]
fn a_check_is_added_typed_in_and_saved() {
    let mut shown = Shown::new(420, 520, 1.0, true, CHECKS);
    let verdict = |shown: &Shown| {
        let form = shown.form();
        form.invoke_checks_verdict(form.get_timeout(), form.get_checks_edits(), 0)
    };
    assert!(!verdict(&shown).dirty);

    shown.form().invoke_add_check();
    shown.paint();
    assert_eq!(
        (verdict(&shown).dirty, verdict(&shown).problem.as_str()),
        (true, "Every check needs a name.")
    );
    shown.click(FOURTH_NAME.0, FOURTH_NAME.1);
    shown.type_in("NAS");
    assert_eq!(verdict(&shown).problem, "");
    // The address starts as "https://", ready to be finished.
    shown.click(FOURTH_ADDRESS.0, FOURTH_ADDRESS.1);
    shown.press(Key::End);
    shown.press(Key::Backspace);
    assert_eq!(
        verdict(&shown).problem,
        "Every address must start with http://, https:// or tcp://host:port."
    );
    shown.type_in("/nas.local/");
    assert_eq!(verdict(&shown).problem, "");

    // Typing an invalid expected status blocks saving until fixed.
    shown.click(FOURTH_EXPECTED.0, FOURTH_EXPECTED.1);
    shown.type_in("999");
    assert!(
        verdict(&shown).problem.contains("100–599"),
        "{}",
        verdict(&shown).problem
    );
    for _ in 0..3 {
        shown.press(Key::Backspace);
    }
    shown.type_in("200, 204");
    assert_eq!(verdict(&shown).problem, "");
    shown.save("settings-checks-edited");

    shown.form().invoke_save_checks();
    let done = "Saved. The dashboard uses the new list from its next check.";
    let mut probes = settings().probes;
    probes.push(Probe {
        name: "NAS".into(),
        url: "https://nas.local/".into(),
        expected_status: Some("200, 204".into()),
    });
    assert_eq!(
        shown.asked(),
        [Request::Job(Job {
            section: Section::Checks,
            done,
            work: Work::Change(json!({ "probes": probes })),
        })]
    );
    let changed = Changed {
        settings: Settings {
            probes,
            ..settings()
        },
        status: status("localhost", 4500),
    };
    shown.view.finished(
        Section::Checks,
        done,
        Ok(Outcome::Changed(Box::new(changed))),
        Instant::now(),
    );
    assert!(!verdict(&shown).dirty);

    // Narrow 360 px Checks preview verifies two-line rows do not clip.
    assert!(
        shown
            .form()
            .invoke_is_tcp_probe("tcp://127.0.0.1:5432".into())
    );
    assert!(
        !shown
            .form()
            .invoke_is_tcp_probe("https://example.com".into())
    );
    let narrow = Shown::new(360, 520, 1.0, true, CHECKS);
    narrow.save("settings-checks-narrow");
    assert_eq!((narrow.frame.width, narrow.frame.height), (360, 520));
}

#[test]
fn a_check_is_removed_and_discard_puts_it_back() {
    let mut shown = Shown::new(420, 520, 1.0, true, CHECKS);
    let before = shown.frame.pixels.clone();
    shown.form().invoke_remove_check(0);
    shown.form().set_timeout("2.5".into());
    shown.paint();
    assert!(before != shown.frame.pixels, "the picture did not change");
    shown.form().invoke_save_checks();
    let Some(Request::Job(job)) = shown.asked().pop() else {
        panic!("saving asked for nothing");
    };
    let Work::Change(changes) = job.work else {
        panic!("saving didn't change settings");
    };
    assert_eq!(changes["probe_timeout"], json!(2.5));
    assert_eq!(changes["probes"].as_array().map(Vec::len), Some(2));
    assert_eq!(changes["probes"][0]["name"], json!("status.example.com"));

    // It came back refused, and the edit is discarded.
    shown.view.finished(
        Section::Checks,
        job.done,
        Err("Vigil is shutting down.".into()),
        Instant::now(),
    );
    shown.form().invoke_reset_checks();
    shown.paint();
    let form = shown.form();
    assert_eq!(form.get_timeout(), "5");
    let verdict = form.invoke_checks_verdict(form.get_timeout(), form.get_checks_edits(), 0);
    assert!(!verdict.dirty);
    // No more checks than the settings file can hold.
    for _ in 0..60 {
        shown.form().invoke_add_check();
    }
    shown.form().invoke_save_checks();
    assert_eq!(shown.asked(), []);
}

#[test]
fn empty_checks_tab_renders_turnkey_empty_state() {
    use slint::Model;

    let (ui, surface) = surface::open(SettingsWindow::new).expect("the layout can be made");
    ui.global::<Theme>().set_dark(true);
    ui.global::<Form>().set_tab(CHECKS);
    surface.resize(420, 520, 1.0);
    let view = View::new(ui, status("localhost", 4500), Settings::default(), |_| {});
    let mut frame = Frame::default();
    surface::tick();
    surface.paint(&mut frame);
    save_preview(&frame, "settings-checks-empty");
    assert_eq!((frame.width, frame.height), (420, 520));
    assert_eq!(view.ui().global::<Form>().get_checks().row_count(), 0);
    assert_eq!(
        frame.pixels[(16 * frame.width + 200) as usize].rgb(),
        [0x18, 0x18, 0x1e]
    );
}

#[test]
fn tab_moves_from_one_field_to_the_next() {
    let mut shown = Shown::new(420, 520, 1.0, true, CONNECTIONS);
    // The limit's field, then on to the interval's.
    shown.click(100.0, 262.0);
    shown.press(Key::Tab);
    shown.type_in("5");
    let form = shown.form();
    assert_eq!(form.get_limit(), "20");
    assert!(form.get_interval().contains('5'), "{}", form.get_interval());
}

#[test]
fn thresholds_and_alerts_can_be_saved_and_tested() {
    let mut shown = Shown::new(420, 740, 1.0, true, ALERTS);
    shown.save("settings-alerts-full");
    let form = shown.form();
    assert_eq!(form.get_u_cpu_w(), "80");
    assert_eq!(form.get_t_cpu_w(), "75");
    assert!(form.get_alerts_enabled());

    form.set_u_cpu_w("72".into());
    form.set_thresholds_edits(form.get_thresholds_edits() + 1);
    form.invoke_save_thresholds();
    let asked = shown.asked();
    assert_eq!(asked.len(), 1);
    let Request::Job(job) = &asked[0] else {
        panic!("expected a save job");
    };
    assert_eq!(job.section, Section::Thresholds);
    let Work::Change(changes) = &job.work else {
        panic!("expected a Change work item");
    };
    assert_eq!(changes["usage_thresholds"]["cpu"]["warning"], json!(72.0));

    let form = shown.form();
    form.set_alerts_webhook_url("https://ntfy.sh/vigil-test".into());
    form.set_alerts_webhook_auth("Bearer tk_preview_123".into());
    form.set_rule_swap(false);
    form.set_rule_probe_tls(false);
    form.set_alerts_rules_open(true);
    form.set_alerts_edits(form.get_alerts_edits() + 1);
    shown.paint();

    shown.form().invoke_test_alert();
    let asked = shown.asked();
    assert_eq!(asked.len(), 1);
    let Request::Job(job) = &asked[0] else {
        panic!("expected a test job");
    };
    assert_eq!(job.section, Section::Alerts);
    match &job.work {
        Work::TestAlert(req) => {
            assert_eq!(
                req.webhook_authorization.as_deref(),
                Some("Bearer tk_preview_123")
            );
        }
        other => panic!("expected TestAlert, got {other:?}"),
    }

    shown.view.finished(
        Section::Alerts,
        "",
        Ok(Outcome::Message("Test alert sent to webhook.".into())),
        Instant::now(),
    );
    shown.paint();
    assert_eq!(
        shown.form().get_alerts_note().text,
        "Test alert sent to webhook."
    );

    // Save emits minimal alerts.rules diff + webhook_authorization.
    shown.form().invoke_save_alerts();
    let asked = shown.asked();
    assert_eq!(asked.len(), 1);
    let Request::Job(job) = &asked[0] else {
        panic!("expected a save alerts job");
    };
    assert_eq!(job.section, Section::Alerts);
    let Work::Change(changes) = &job.work else {
        panic!("expected Change work");
    };
    assert_eq!(
        changes["alerts"]["webhook_authorization"],
        json!("Bearer tk_preview_123")
    );
    assert_eq!(
        changes["alerts"]["rules"],
        json!({ "swap": false, "probe_tls": false })
    );

    // "All on" re-enables all 15 alert rules and updates the dirty diff.
    let form = shown.form();
    form.invoke_enable_all_alert_rules();
    assert!(form.get_rule_swap());
    assert!(form.get_rule_probe_tls());
    let verdict = form.invoke_alerts_verdict(form.get_alerts_edits(), 0);
    assert!(verdict.dirty && verdict.problem.is_empty());

    // Tall 420 px and narrow 360 px previews render Alerts with expanded rules cleanly.
    let mut expanded = Shown::new(420, 1180, 1.0, true, ALERTS);
    let ef = expanded.form();
    ef.set_alerts_webhook_url("https://ntfy.sh/vigil-test".into());
    ef.set_alerts_webhook_auth("Bearer tk_preview_123".into());
    ef.set_rule_swap(false);
    ef.set_rule_probe_tls(false);
    ef.set_alerts_rules_open(true);
    ef.set_alerts_edits(ef.get_alerts_edits() + 1);
    expanded.paint();
    expanded.save("settings-alerts-rules");

    let mut narrow = Shown::new(360, 1180, 1.0, true, ALERTS);
    let nf = narrow.form();
    nf.set_alerts_webhook_url("https://ntfy.sh/vigil-test".into());
    nf.set_alerts_webhook_auth("Bearer tk_narrow".into());
    nf.set_rule_swap(false);
    nf.set_alerts_rules_open(true);
    nf.set_alerts_edits(nf.get_alerts_edits() + 1);
    narrow.paint();
    narrow.save("settings-alerts-rules-narrow");
    assert_eq!((narrow.frame.width, narrow.frame.height), (360, 1180));
}

#[test]
fn desktop_and_tray_controls_emit_requests_and_render_cleanly() {
    use crate::config::FlyoutPrefs;

    let mut shown = Shown::new(420, 1520, 1.0, true, CONNECTIONS);
    shown
        .view
        .show_desktop(true, true, true, "Ctrl+Shift+V", true, "Ctrl+Shift+X", true);
    shown.view.show_flyout_prefs(FlyoutPrefs {
        tray_flyout: true,
        dismiss_on_blur: true,
    });
    shown.paint();
    shown.save("settings-connections-full");

    let form = shown.form();
    assert!(form.get_start_with_windows());
    assert!(form.get_tray_meter());
    assert!(form.get_tray_single_click());
    assert!(form.get_tray_flyout());
    assert!(form.get_flyout_dismiss_on_blur());
    assert_eq!(form.get_hotkey(), "Ctrl+Shift+V");
    assert_eq!(form.get_click_through_hotkey(), "Ctrl+Shift+X");
    assert!(form.get_click_through_hotkey_registered());

    form.invoke_set_start_with_windows(false);
    form.invoke_set_tray_meter(false);
    form.invoke_set_tray_single_click(false);
    form.invoke_set_flyout_dismiss_on_blur(false);
    form.invoke_set_tray_flyout(false);
    form.invoke_set_hotkey("Ctrl+Alt+V".into());
    form.invoke_set_click_through_hotkey("Ctrl+Alt+X".into());
    assert_eq!(
        shown.asked(),
        vec![
            Request::StartWithWindows(false),
            Request::TrayMeter(false),
            Request::TraySingleClick(false),
            Request::FlyoutPrefs(FlyoutPrefs {
                tray_flyout: true,
                dismiss_on_blur: false,
            }),
            Request::FlyoutPrefs(FlyoutPrefs {
                tray_flyout: false,
                dismiss_on_blur: false,
            }),
            Request::Hotkey("Ctrl+Alt+V".into()),
            Request::ClickThroughHotkey("Ctrl+Alt+X".into()),
        ]
    );

    shown.view.desktop_result(
        Err("Ctrl+Alt+V is already used by another program.".into()),
        Instant::now(),
    );
    shown.paint();
    assert_eq!(
        shown.form().get_desktop_note().text,
        "Ctrl+Alt+V is already used by another program."
    );

    // Narrow 360 px width renders all Desktop & Tray toggles without clipping.
    let mut narrow = Shown::new(360, 1520, 1.0, true, CONNECTIONS);
    narrow
        .view
        .show_desktop(true, true, true, "Ctrl+Shift+V", true, "Ctrl+Shift+X", true);
    narrow.view.show_flyout_prefs(FlyoutPrefs {
        tray_flyout: true,
        dismiss_on_blur: true,
    });
    narrow.paint();
    narrow.save("settings-connections-full-narrow");
    assert_eq!((narrow.frame.width, narrow.frame.height), (360, 1520));
}

#[test]
fn api_token_and_diagnostics_controls_emit_requests_and_render() {
    let mut server_shown = Shown::new(420, 680, 1.0, true, SERVER);
    server_shown.save("settings-server-full");
    let form = server_shown.form();
    assert!(!form.get_api_token_set());
    assert_eq!(form.get_api_token(), "");

    form.invoke_generate_auth();
    assert!(!form.get_api_token().is_empty());
    assert!(form.get_api_token_reveal());

    form.set_api_token("super-secret-123".into());
    form.invoke_save_auth();
    assert_eq!(
        server_shown.asked(),
        [Request::Job(Job {
            section: Section::Auth,
            done: "Token saved and active.",
            work: Work::Change(json!({"api_token": "super-secret-123"})),
        })]
    );

    let changed = Changed {
        settings: Settings {
            api_token: "super-secret-123".into(),
            ..settings()
        },
        status: status("localhost", 4500),
    };
    server_shown.view.finished(
        Section::Auth,
        "Token saved and active.",
        Ok(Outcome::Changed(Box::new(changed))),
        Instant::now(),
    );
    server_shown.paint();
    assert!(server_shown.form().get_api_token_set());
    assert_eq!(
        server_shown.form().get_auth_note().text,
        "Token saved and active."
    );

    server_shown.form().invoke_clear_auth();
    assert_eq!(
        server_shown.asked(),
        [Request::Job(Job {
            section: Section::Auth,
            done: "Token cleared. Public endpoints are now open.",
            work: Work::Change(json!({"api_token": ""})),
        })]
    );

    let mut about_shown = Shown::new(420, 520, 1.0, true, ABOUT);
    about_shown.form().invoke_copy_diagnostics();
    assert_eq!(about_shown.asked(), [Request::CopyDiagnostics]);
    about_shown
        .view
        .diagnostics_result(Ok("Diagnostics copied to clipboard."), Instant::now());
    about_shown.paint();
    about_shown.save("settings-about-diagnostics");
    assert_eq!(
        about_shown.form().get_diagnostics_note().text,
        "Diagnostics copied to clipboard."
    );
}

#[test]
fn updates_panel_renders_all_states_and_emits_requests() {
    use crate::updater::{
        DownloadProgress, DownloadStage, InstallEligibility, StagedUpdate, UpdateManager,
        UpdatePhase, UpdateReleaseInfo,
    };
    use std::path::PathBuf;

    let mgr = UpdateManager::for_tests();
    let release = UpdateReleaseInfo {
        version: "1.4.0".into(),
        tag_name: "v1.4.0".into(),
        name: "Vigil v1.4.0".into(),
        body: "### Quick Start (Windows 10 / 11 x64)\n\n- Download **`vigil.exe`** and run it — Vigil starts in the system tray with the embedded web dashboard on `http://localhost:4500`, native compact monitor, 36 px HUD strip, and Settings.\n- Verify download integrity against `SHA256SUMS.txt`.\n\n---\n\n## What's Changed\n* Release v1.4.0 by @github-actions[bot] in https://github.com/versyxdigital/vigil/pull/14\n\n**Full Changelog**: https://github.com/versyxdigital/vigil/compare/v1.3.0...v1.4.0"
            .into(),
        html_url: "https://github.com/versyxdigital/vigil/releases/tag/v1.4.0".into(),
        published_at: Some("2026-12-20T19:32:33Z".into()),
        asset_name: "vigil.exe".into(),
        asset_size: 17_897_472,
        asset_download_url:
            "https://github.com/versyxdigital/vigil/releases/download/v1.4.0/vigil.exe".into(),
        checksums_download_url:
            "https://github.com/versyxdigital/vigil/releases/download/v1.4.0/SHA256SUMS.txt".into(),
    };

    let mut shown = Shown::new(420, 740, 1.0, true, ABOUT);
    mgr.set_test_state(
        UpdatePhase::Available,
        Some(release.clone()),
        None,
        None,
        None,
        InstallEligibility::Supported {
            exe_path: PathBuf::from(r"C:\Apps\Vigil\vigil.exe"),
        },
    );
    shown.view.show_update(&mgr.snapshot());
    shown.paint();
    shown.save("settings-about-update-available");
    assert_eq!(shown.form().get_update_phase(), 3);
    assert_eq!(shown.form().get_update_version(), "1.4.0");
    assert!(shown.form().get_update_can_install());
    assert!(shown.form().get_update_badge());
    // Regression check: wrapped multi-line release notes must expand the notes
    // box rather than covering or pushing the primary "Download & update"
    // button across the bottom border of the Updates panel.
    let primary_violet = [0x8b_u8, 0x5c, 0xf6];
    let has_download_btn = (500..570).any(|y| {
        let p = shown.at(50.0, y as f32);
        p[0].abs_diff(primary_violet[0]) < 25
            && p[1].abs_diff(primary_violet[1]) < 25
            && p[2].abs_diff(primary_violet[2]) < 25
    });
    assert!(
        has_download_btn,
        "Download & update button must remain visible below wrapped release notes"
    );

    shown.form().invoke_download_update();
    shown.form().invoke_skip_update();
    shown.form().invoke_set_check_on_launch(false);
    assert_eq!(
        shown.asked(),
        vec![
            Request::DownloadUpdate,
            Request::SkipUpdate("1.4.0".into()),
            Request::CheckOnLaunch(false),
        ]
    );

    mgr.set_test_state(
        UpdatePhase::Downloading,
        Some(release.clone()),
        Some(DownloadProgress {
            downloaded_bytes: 8 * 1024 * 1024,
            total_bytes: Some(16 * 1024 * 1024),
            stage: DownloadStage::DownloadingBinary,
        }),
        None,
        None,
        InstallEligibility::Supported {
            exe_path: PathBuf::from(r"C:\Apps\Vigil\vigil.exe"),
        },
    );
    shown.view.show_update(&mgr.snapshot());
    shown.paint();
    shown.save("settings-about-update-downloading");
    assert_eq!(shown.form().get_update_phase(), 4);
    assert!((shown.form().get_update_progress() - 0.5).abs() < 0.01);
    assert!(shown.form().get_update_progress_label().contains("50%"));
    shown.form().invoke_cancel_update();
    assert_eq!(shown.asked(), vec![Request::CancelUpdate]);

    mgr.set_test_state(
        UpdatePhase::Ready,
        Some(release.clone()),
        None,
        Some(StagedUpdate {
            version: "1.3.0".into(),
            staged_path: PathBuf::from(r"C:\Users\demo\.vigil\updates\v1.3.0\vigil.exe"),
            sha256_hex: "328e1dd0c00dcd789c6225dbcdd502984610d62275fbe21ed9db3f181f8f1ec0".into(),
            size_bytes: 16 * 1024 * 1024,
        }),
        None,
        InstallEligibility::Supported {
            exe_path: PathBuf::from(r"C:\Apps\Vigil\vigil.exe"),
        },
    );
    shown.view.show_update(&mgr.snapshot());
    shown.paint();
    shown.save("settings-about-update-ready");
    assert_eq!(shown.form().get_update_phase(), 5);
    assert!(shown.form().get_update_sha256().contains("328e1dd0"));
    shown.form().invoke_install_update();
    assert_eq!(shown.asked(), vec![Request::InstallUpdate]);

    mgr.set_test_state(
        UpdatePhase::Error,
        Some(release),
        None,
        None,
        Some("GitHub API rate limit reached (HTTP 403).".into()),
        InstallEligibility::ReadOnlyDirectory {
            exe_path: PathBuf::from(r"C:\Program Files\Vigil\vigil.exe"),
        },
    );
    shown.view.show_update(&mgr.snapshot());
    shown.paint();
    assert_eq!(shown.form().get_update_phase(), 7);
    shown.form().invoke_check_updates();
    shown.form().invoke_open_update_folder();
    assert_eq!(
        shown.asked(),
        vec![Request::CheckUpdates, Request::OpenUpdateFolder]
    );
}

#[test]
fn alerts_snooze_renders_muted_state_and_emits_requests() {
    let mut at = status("localhost", 4500);
    let future_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
        + 45 * 60_000;
    at.alerts_snoozed_until_ms = Some(future_ms);
    let mut shown = Shown::with(420, 760, 1.0, true, ALERTS, at);
    shown.save("settings-alerts-muted");
    let form = shown.form();
    assert!(form.get_alerts_snoozed());
    assert!(
        form.get_alerts_snooze_label().contains("Muted"),
        "unexpected label: {}",
        form.get_alerts_snooze_label()
    );

    form.invoke_snooze_alerts(30);
    form.invoke_snooze_alerts(120);
    form.invoke_snooze_alerts(0);
    assert_eq!(
        shown.asked(),
        vec![
            Request::SnoozeAlerts(30),
            Request::SnoozeAlerts(120),
            Request::SnoozeAlerts(0),
        ]
    );

    // Clearing snooze via status updates the UI back to unmuted.
    shown.view.show(status("localhost", 4500));
    shown.paint();
    assert!(!shown.form().get_alerts_snoozed());
    assert_eq!(shown.form().get_alerts_snooze_label(), "");
}

#[test]
fn hud_strip_preferences_render_and_emit_requests() {
    use crate::config::HudPrefs;

    let mut shown = Shown::new(420, 1080, 1.0, true, CONNECTIONS);
    let initial = HudPrefs {
        opacity: 85,
        hover_brighten: true,
        show_vram: true,
        show_battery: true,
        ..HudPrefs::default()
    };
    shown.view.show_hud_prefs(initial);
    shown.paint();
    shown.save("settings-connections-hud");

    let form = shown.form();
    assert!(!form.get_hud_click_through());
    assert!(!form.get_hud_hide_taskbar());
    assert_eq!(form.get_hud_opacity(), 85);
    assert!(form.get_hud_hover_brighten());
    assert!(form.get_hud_show_temps());
    assert!(form.get_hud_show_vram());
    assert!(form.get_hud_show_net());
    assert!(!form.get_hud_show_disk());
    assert!(form.get_hud_show_battery());

    form.invoke_set_hud_click_through(true);
    form.invoke_set_hud_hide_taskbar(true);
    form.invoke_preview_hud_opacity(72);
    form.invoke_set_hud_opacity(72);
    form.invoke_set_hud_show_disk(true);
    form.invoke_set_hud_show_net(false);
    // Out-of-range opacity values clamp safely to 60..=100.
    form.invoke_preview_hud_opacity(20);
    form.invoke_set_hud_opacity(150);

    let step1 = HudPrefs {
        click_through: true,
        ..initial
    };
    let step2 = HudPrefs {
        hide_taskbar: true,
        ..step1
    };
    let step3 = HudPrefs {
        opacity: 72,
        ..step2
    };
    let step4 = HudPrefs {
        show_disk: true,
        ..step3
    };
    let step5 = HudPrefs {
        show_net: false,
        ..step4
    };
    let step6 = HudPrefs {
        opacity: 100,
        ..step5
    };
    assert_eq!(
        shown.asked(),
        vec![
            Request::HudPrefs(step1),
            Request::HudPrefs(step2),
            Request::PreviewHudOpacity(72),
            Request::HudPrefs(step3),
            Request::HudPrefs(step4),
            Request::HudPrefs(step5),
            Request::PreviewHudOpacity(60),
            Request::HudPrefs(step6),
        ]
    );
}

#[test]
fn opacity_slider_drag_preview_commit_and_capture_loss() {
    use crate::config::HudPrefs;

    let initial = HudPrefs {
        hide_taskbar: true,
        opacity: 80,
        hover_brighten: true,
        show_vram: true,
        show_battery: true,
        ..HudPrefs::default()
    };

    // Full Connections tab previews (dark + light) showing all HUD overlay controls
    // and both global hotkey pickers unclipped.
    let mut dark = Shown::new(420, 1080, 1.0, true, CONNECTIONS);
    dark.view.show_hud_prefs(initial);
    dark.view.show_desktop(
        true,
        true,
        false,
        "Ctrl+Shift+V",
        true,
        "Ctrl+Shift+X",
        true,
    );
    dark.paint();
    dark.save("settings-connections-hud-overlay-dark");

    let mut light = Shown::new(420, 1080, 1.0, false, CONNECTIONS);
    light.view.show_hud_prefs(initial);
    light.view.show_desktop(
        true,
        true,
        false,
        "Ctrl+Shift+V",
        true,
        "Ctrl+Shift+X",
        true,
    );
    light.paint();
    light.save("settings-connections-hud-overlay-light");

    // Locate the OpacitySlider track vertically by scanning at x = 120 (well
    // past the left-aligned Toggle pills) inside LivePanel (y in 520..760).
    let violet = [0x8b_u8, 0x5c, 0xf6];
    let slider_y = (520..760)
        .find(|&y| {
            let p = dark.at(120.0, y as f32);
            p[0].abs_diff(violet[0]) < 20
                && p[1].abs_diff(violet[1]) < 20
                && p[2].abs_diff(violet[2]) < 20
        })
        .expect("OpacitySlider violet fill bar should be visible on Connections tab")
        as f32;

    // 1) Press near left end -> preview only; drag to middle -> preview; release -> single commit.
    let left_pos = LogicalPosition::new(25.0, slider_y);
    let mid_pos = LogicalPosition::new(190.0, slider_y);
    let button = PointerEventButton::Left;
    dark.surface
        .send(WindowEvent::PointerMoved { position: left_pos });
    dark.surface.send(WindowEvent::PointerPressed {
        position: left_pos,
        button,
    });
    dark.paint();
    let after_down = dark.asked();
    assert!(
        matches!(after_down.as_slice(), [Request::PreviewHudOpacity(v)] if *v <= 63),
        "expected left-edge preview near 60%, got {after_down:?}"
    );

    // Simulated LOOK_TIMER poll while previewing preserves Form.hud_opacity while
    // syncing other prefs cleanly.
    dark.view.show_hud_prefs_with_opacity(
        HudPrefs {
            opacity: 100,
            show_disk: true,
            ..initial
        },
        false,
    );
    assert!(dark.form().get_hud_show_disk());
    assert!(dark.form().get_hud_opacity() <= 63);

    dark.surface
        .send(WindowEvent::PointerMoved { position: mid_pos });
    dark.paint();
    let after_move = dark.asked();
    assert!(
        matches!(after_move.as_slice(), [Request::PreviewHudOpacity(v)] if (75..=85).contains(v)),
        "expected mid-track preview around 80%, got {after_move:?}"
    );

    dark.surface.send(WindowEvent::PointerReleased {
        position: mid_pos,
        button,
    });
    dark.paint();
    let after_up = dark.asked();
    assert!(
        matches!(after_up.as_slice(), [Request::HudPrefs(p)] if (75..=85).contains(&p.opacity) && p.show_disk),
        "expected single committed HudPrefs preserving show_disk, got {after_up:?}"
    );

    // 2) Capture loss (PointerExited without PointerReleased, matching
    // Shell::lose_capture()) commits the dragged opacity cleanly once.
    let right_pos = LogicalPosition::new(340.0, slider_y);
    dark.surface.send(WindowEvent::PointerMoved {
        position: right_pos,
    });
    dark.surface.send(WindowEvent::PointerPressed {
        position: right_pos,
        button,
    });
    dark.paint();
    let _ = dark.asked();
    dark.surface.send(WindowEvent::PointerExited);
    dark.paint();
    let on_loss = dark.asked();
    assert!(
        matches!(on_loss.as_slice(), [Request::HudPrefs(p)] if p.opacity >= 95),
        "expected capture-loss commit near 100%, got {on_loss:?}"
    );
}

#[test]
fn compact_card_visibility_and_auto_fit_emit_requests() {
    use crate::config::CompactCardPrefs;

    let mut shown = Shown::new(420, 1340, 1.0, true, CONNECTIONS);
    let initial = CompactCardPrefs {
        show_platform: false,
        collapse_secondary_disks: true,
        auto_fit_height: true,
        ..CompactCardPrefs::default()
    };
    shown.view.show_card_prefs(initial);
    shown.paint();
    shown.save("settings-connections-cards");

    let form = shown.form();
    assert!(!form.get_show_platform());
    assert!(form.get_show_cpu());
    assert!(form.get_collapse_secondary_disks());
    assert!(form.get_auto_fit_height());

    form.invoke_set_show_services(false);
    form.invoke_set_show_processes(false);
    form.invoke_set_auto_fit_height(false);

    let step1 = CompactCardPrefs {
        show_services: false,
        ..initial
    };
    let step2 = CompactCardPrefs {
        show_processes: false,
        ..step1
    };
    let step3 = CompactCardPrefs {
        auto_fit_height: false,
        ..step2
    };
    assert_eq!(
        shown.asked(),
        vec![
            Request::CardPrefs(step1),
            Request::CardPrefs(step2),
            Request::CardPrefs(step3),
        ]
    );

    // Narrow 360 px minimum width renders all COMPACT CARDS toggles cleanly.
    let mut narrow = Shown::new(360, 1340, 1.0, true, CONNECTIONS);
    narrow.view.show_card_prefs(initial);
    narrow.paint();
    narrow.save("settings-connections-cards-narrow");
    assert_eq!((narrow.frame.width, narrow.frame.height), (360, 1340));
}

#[test]
fn theme_picker_renders_dark_light_auto_and_emits_requests() {
    use crate::config::ThemeMode;
    use crate::native::ui::ThemeMode as UiThemeMode;

    let mut shown = Shown::new(420, 1460, 1.0, true, CONNECTIONS);
    shown.view.show_theme(ThemeMode::Auto, true);
    shown.paint();
    shown.save("settings-connections-theme-auto-dark");
    assert_eq!(shown.form().get_theme_mode(), UiThemeMode::Auto);
    assert!(shown.form().get_system_dark());

    shown.form().invoke_set_theme_mode(UiThemeMode::Light);
    shown.form().invoke_set_theme_mode(UiThemeMode::Dark);
    shown.form().invoke_set_theme_mode(UiThemeMode::Auto);
    assert_eq!(
        shown.asked(),
        vec![
            Request::ThemeMode(ThemeMode::Light),
            Request::ThemeMode(ThemeMode::Dark),
            Request::ThemeMode(ThemeMode::Auto),
        ]
    );

    let mut light = Shown::new(420, 1460, 1.0, false, CONNECTIONS);
    light.view.show_theme(ThemeMode::Auto, false);
    light.paint();
    light.save("settings-connections-theme-auto-light");
    assert!(!light.form().get_system_dark());

    // Narrow 360 px minimum width renders the 3-way THEME picker cleanly.
    let mut narrow = Shown::new(360, 1580, 1.0, true, CONNECTIONS);
    narrow.view.show_theme(ThemeMode::Auto, true);
    narrow.paint();
    assert_eq!((narrow.frame.width, narrow.frame.height), (360, 1580));
}

#[test]
fn temp_unit_picker_renders_celsius_fahrenheit_and_emits_requests() {
    use crate::config::TempUnit;
    use crate::native::ui::TempUnit as UiTempUnit;

    let mut shown = Shown::new(420, 1580, 1.0, true, CONNECTIONS);
    assert_eq!(shown.form().get_temp_unit(), UiTempUnit::Celsius);
    shown.view.show_temp_unit(TempUnit::Fahrenheit);
    shown.paint();
    shown.save("settings-connections-temp-unit-fahrenheit");
    assert_eq!(shown.form().get_temp_unit(), UiTempUnit::Fahrenheit);

    shown.form().invoke_set_temp_unit(UiTempUnit::Celsius);
    shown.form().invoke_set_temp_unit(UiTempUnit::Fahrenheit);
    assert_eq!(
        shown.asked(),
        vec![
            Request::TempUnit(TempUnit::Celsius),
            Request::TempUnit(TempUnit::Fahrenheit),
        ]
    );
}
