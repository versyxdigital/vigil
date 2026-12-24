//! Draws the compact window into a picture, with no screen, and checks
//! what comes out. Set ``VIGIL_PREVIEW_DIR`` to a folder and the pictures
//! are also saved there as PNGs, which is how to see a change to
//! ``ui/compact.slint`` without a Windows machine.

use std::cell::RefCell;
use std::rc::Rc;

use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model};

use super::view::{self, History};
use crate::native::save_preview;
use crate::native::surface::{self, Frame, Surface};
use crate::native::ui::{Charts, CompactWindow, Theme};
use crate::server::probes::ProbeResult;
use crate::snapshot::{DiskInfo, DiskIo, Gpu, GpuMemory, Process, ProcessCpu, Snapshot};

const PAGE_DARK: [u8; 3] = [0x10, 0x10, 0x14];
const BAR: [u8; 3] = [0x18, 0x18, 0x1e];

/// A made-up Windows machine, a little busy.
pub(super) fn snapshot(second: u32) -> Snapshot {
    let mut s = without_a_graphics_card(second);
    let wave = f64::from(second % 12) / 12.0;
    let used = 2.6 + wave / 4.0;
    s.gpu = Some(Gpu {
        name: "NVIDIA GeForce RTX 3070".into(),
        usage: 14.0 + 38.0 * (wave * std::f64::consts::PI).sin(),
        temp: 54.0,
        mem: GpuMemory {
            total: 8.0,
            used,
            free: 8.0 - used,
            percent: used / 8.0 * 100.0,
        },
        power_watts: None,
        fan_rpm: None,
    });
    // Who is using it, which the same machine can tell.
    let share = |name: &str| match name {
        "chrome" => 21.4,
        "Discord" => 3.2,
        "explorer" => 0.4,
        _ => 0.0,
    };
    for p in &mut s.processes {
        p.gpu = Some(share(&p.name));
    }
    for p in &mut s.processes_by_cpu {
        p.gpu = Some(share(&p.name));
    }
    // And the list by graphics card: those using it first, then the
    // busiest on the processor.
    let mut by_gpu = s.processes.clone();
    by_gpu.sort_by(|a, b| {
        b.gpu
            .partial_cmp(&a.gpu)
            .unwrap()
            .then(b.cpu.total_cmp(&a.cpu))
    });
    s.processes_by_gpu = by_gpu;
    s
}

/// The same machine with no card Vigil can read, which is also how one
/// looks anywhere but Windows as far as its processes go.
pub(super) fn without_a_graphics_card(second: u32) -> Snapshot {
    let mut s = Snapshot::default();
    let wave = f64::from(second % 20) / 20.0;
    s.platform.distro = "Windows 11 Pro".into();
    s.platform.kernel = "10.0.26200".into();
    s.uptime = "2 days, 4 hrs, 12 mins, 9 secs".into();
    s.cpu.usage = 6.0 + 30.0 * (wave * std::f64::consts::TAU).sin().max(0.0);
    s.cpu.freq = 3600.0;
    s.cpu.cores = 16;
    s.cpu.temp = 47.0;
    s.cpu.name = "Intel Core i7-11700".into();
    s.mem.kind = "DDR4".into();
    s.mem.manufacturer = "Corsair".into();
    s.mem.total = 31.9;
    s.mem.used = 14.2 + wave;
    s.mem.free = s.mem.total - s.mem.used;
    s.mem.percent = s.mem.used / s.mem.total * 100.0;
    s.disk.total = 931.5;
    s.disk.used = 512.3;
    s.disk.free = 419.2;
    s.disk.percent = 55.0;
    s.disk_io.read_bytes_per_sec = if second.is_multiple_of(9) {
        9_400_000
    } else {
        120_000
    };
    s.disk_io.write_bytes_per_sec = 310_000;
    // Its one disk, as the collector lists it.
    s.disks = vec![DiskInfo {
        device: "C:\\".into(),
        mountpoint: "C:\\".into(),
        label: "Windows".into(),
        fstype: "NTFS".into(),
        total: s.disk.total,
        used: s.disk.used,
        free: s.disk.free,
        percent: s.disk.percent,
        io: Some(s.disk_io.clone()),
        temp: None,
    }];
    s.network.rx_bytes_per_sec = 180_000 + u64::from(second % 7) * 260_000;
    s.network.tx_bytes_per_sec = 42_000 + u64::from(second % 5) * 90_000;
    let names = [
        ("chrome", 310.0, 2890.0),
        ("Code", 122.0, 1420.0),
        ("vigil", 0.6, 9.0),
        ("explorer", 14.0, 212.0),
        ("Discord", 9.0, 498.0),
        ("steam", 6.5, 356.0),
        ("WindowsTerminal", 4.0, 143.0),
    ];
    s.processes_by_cpu = names
        .iter()
        .enumerate()
        .map(|(i, (name, cpu, mem))| ProcessCpu {
            pid: i as u32,
            name: (*name).into(),
            username: "chris".into(),
            cpu: *cpu,
            mem: *mem,
            gpu: None,
            count: None,
        })
        .collect();
    let mut by_memory: Vec<_> = names.to_vec();
    by_memory.sort_by(|a, b| b.2.total_cmp(&a.2));
    s.processes = by_memory
        .iter()
        .enumerate()
        .map(|(i, (name, cpu, mem))| Process {
            pid: i as u32,
            name: (*name).into(),
            username: "chris".into(),
            mem: *mem,
            cpu: *cpu,
            gpu: None,
            count: None,
        })
        .collect();
    s
}

/// The first machine as a collector that can tell each process's share
/// of the card but sent no list by it.
pub(super) fn without_a_list_by_gpu(second: u32) -> Snapshot {
    let mut s = snapshot(second);
    s.processes_by_gpu.clear();
    s
}

/// The first machine with two more disks: a big one for games, nearly
/// full and busy now and then, and a backup disk that mostly sleeps.
pub(super) fn with_more_disks(second: u32) -> Snapshot {
    let mut s = snapshot(second);
    let disk = |mountpoint: &str, label: &str, total: f64, percent: f64, read: u64, write: u64| {
        let used = total * percent / 100.0;
        DiskInfo {
            device: mountpoint.into(),
            mountpoint: mountpoint.into(),
            label: label.into(),
            fstype: "NTFS".into(),
            total,
            used,
            free: total - used,
            percent,
            io: Some(DiskIo {
                read_bytes_per_sec: read,
                write_bytes_per_sec: write,
                ..DiskIo::default()
            }),
            temp: None,
        }
    };
    let loading = if (second % 30) < 8 { 46_000_000 } else { 0 };
    s.disks.push(disk(
        "D:\\",
        "Games",
        1863.0,
        84.2,
        loading + u64::from(second % 4) * 900_000,
        24_000,
    ));
    s.disks.push(disk(
        "E:\\",
        "Backup",
        3726.0,
        12.0,
        0,
        if second.is_multiple_of(17) {
            2_100_000
        } else {
            0
        },
    ));
    s
}

fn probes(all_well: bool) -> Vec<ProbeResult> {
    let probe = |name: &str, ok: bool, latency_ms: u64, error: Option<&str>| ProbeResult {
        name: name.into(),
        url: format!("https://{name}/"),
        ok,
        status_code: ok.then_some(200),
        latency_ms,
        error: error.map(str::to_string),
        tls_expiry_days: None,
        uptime_percent: None,
        history_ms: Vec::new(),
    };
    vec![
        probe("versyx.digital", true, 48, None),
        probe("status.edcs.app", true, 112, None),
        probe(
            "api.example.com",
            all_well,
            if all_well { 95 } else { 3000 },
            (!all_well).then_some("operation timed out"),
        ),
    ]
}

/// The window as the tests hold it: the layout, where it draws, and the
/// picture so far.
struct Shown {
    ui: CompactWindow,
    surface: Rc<Surface>,
    history: Rc<RefCell<History>>,
    readings: fn(u32) -> Snapshot,
    frame: Frame,
}

impl Shown {
    /// The window after a minute of readings, at ``width`` by ``height``
    /// layout pixels and ``scale`` real pixels to each.
    fn new(width: u32, height: u32, scale: f32, dark: bool) -> Shown {
        Shown::of(snapshot, width, height, scale, dark)
    }

    /// The same, of the machine ``readings`` makes up.
    fn of(readings: fn(u32) -> Snapshot, width: u32, height: u32, scale: f32, dark: bool) -> Shown {
        let (ui, surface) = surface::open(CompactWindow::new).expect("the layout can be made");
        let history = Rc::new(RefCell::new(History::default()));
        view::draw_from(&ui, &history);
        ui.global::<Theme>().set_dark(dark);
        ui.global::<Charts>().set_scale(scale);
        let (real_width, real_height) = (
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        );
        surface.resize(real_width, real_height, scale);
        let mut shown = Shown {
            ui,
            surface,
            history,
            readings,
            frame: Frame::default(),
        };
        for second in 0..60 {
            shown.read(second);
        }
        view::show_services(&shown.ui, &probes(true));
        shown.paint();
        shown
    }

    fn read(&mut self, second: u32) {
        let snapshot = (self.readings)(second);
        self.history.borrow_mut().remember(&snapshot);
        view::show(&self.ui, &snapshot);
        view::redraw_sparklines(&self.ui);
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

    /// Moves the pointer to a place given in layout pixels.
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
        self.surface.send(WindowEvent::PointerExited);
        self.paint();
    }

    /// Saves the picture as ``name``.png in ``VIGIL_PREVIEW_DIR``, if set.
    fn save(&self, name: &str) {
        save_preview(&self.frame, name);
    }
}

/// How far apart two colours are, as the largest difference in any of
/// red, green and blue.
fn apart(a: [u8; 3], b: [u8; 3]) -> u8 {
    (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0)
}

/// Where the memory card's bar is on a machine with no graphics card:
/// under the bar, the platform card and the processor's.
const MEMORY_BAR_Y: f32 = 33.0 + 8.0 + 46.0 + 6.0 + 46.0 + 6.0 + 45.5;
/// How much further down everything is with the graphics card's card
/// above it.
const GPU_CARD: f32 = 46.0 + 6.0;
/// And with one more disk's card above it; a disk's bar is this far
/// under the memory card's.
const DISK_CARD: f32 = 55.0 + 6.0;
const VIOLET: [u8; 3] = [0xa7, 0x8b, 0xfa];
const AMBER: [u8; 3] = [0xea, 0xb5, 0x4f];
const RED: [u8; 3] = [0xf8, 0x71, 0x71];

#[test]
fn draws_the_dashboard_at_its_usual_size() {
    let shown = Shown::new(420, 632, 1.0, true);
    shown.save("compact-dark");
    assert_eq!((shown.frame.width, shown.frame.height), (420, 632));
    assert_eq!(shown.at(60.0, 16.0), BAR);
    assert_eq!(shown.at(4.0, 300.0), PAGE_DARK);
    // The memory card's bar is violet where it is filled.
    let bar_y = MEMORY_BAR_Y + GPU_CARD;
    assert!(apart(shown.at(40.0, bar_y), VIOLET) < 40);
    assert!(apart(shown.at(380.0, bar_y), VIOLET) > 100);
}

#[test]
fn the_caption_is_clear_between_the_mark_and_controls() {
    for width in [360, 420] {
        let mut shown = Shown::new(width, 580, 1.0, true);
        let live_caption_until = shown.ui.get_caption_until();
        assert_eq!(live_caption_until, width as f32 - 280.0);
        let live_bar = shown.frame.pixels[..33 * width as usize].to_vec();
        for row in live_bar.chunks_exact(width as usize).take(32) {
            assert!(
                row[36..live_caption_until as usize]
                    .iter()
                    .all(|pixel| pixel.rgb() == BAR)
            );
        }
        // Pausing paints the amber Live/Pause pill in the bar while keeping
        // the drag strip between the mark and ``caption_until`` clear.
        shown.ui.set_live(false);
        shown.paint();
        let paused_caption_until = shown.ui.get_caption_until();
        let expected_paused = if width >= 390 {
            width as f32 - 320.0
        } else {
            width as f32 - 280.0
        };
        assert_eq!(paused_caption_until, expected_paused);
        let paused_bar = &shown.frame.pixels[..33 * width as usize];
        assert_ne!(live_bar.as_slice(), paused_bar);
        for row in paused_bar.chunks_exact(width as usize).take(32) {
            assert!(
                row[36..paused_caption_until as usize]
                    .iter()
                    .all(|pixel| pixel.rgb() == BAR)
            );
        }
    }
}

#[test]
fn the_graphics_card_has_a_card_between_the_processor_and_memory() {
    let shown = Shown::new(420, 632, 1.0, true);
    // Where the memory card's bar would be without it is its own card,
    // which has a violet sparkline and no bar.
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y), VIOLET) > 100);
    let trend = (236..332).any(|x| {
        (MEMORY_BAR_Y as u32 - 36..MEMORY_BAR_Y as u32 - 8)
            .any(|y| apart(shown.at(x as f32, y as f32), VIOLET) < 40)
    });
    assert!(trend, "no violet line where the card's sparkline should be");
}

#[test]
fn a_machine_without_a_graphics_card_has_no_card_for_one() {
    let shown = Shown::of(without_a_graphics_card, 420, 580, 1.0, true);
    shown.save("compact-no-gpu");
    // Memory follows the processor directly, as it always did.
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y), VIOLET) < 40);
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y + GPU_CARD), VIOLET) > 100);
}

#[test]
fn a_graphics_card_that_turns_up_gets_its_card_then() {
    let mut shown = Shown::of(without_a_graphics_card, 420, 632, 1.0, true);
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y), VIOLET) < 40);
    shown.readings = snapshot;
    shown.read(61);
    shown.paint();
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y + GPU_CARD), VIOLET) < 40);
}

#[test]
fn every_disk_has_a_card_of_its_own() {
    let shown = Shown::of(with_more_disks, 420, 754, 1.0, true);
    shown.save("compact-disks-dark");
    // Only the disk above its warning threshold uses amber.
    let first = MEMORY_BAR_Y + GPU_CARD + DISK_CARD;
    assert!(apart(shown.at(40.0, first - DISK_CARD), VIOLET) < 40);
    for (card, full_at, empty_at, colour) in [
        (0.0, 200.0, 260.0, VIOLET),
        (1.0, 320.0, 380.0, AMBER),
        (2.0, 40.0, 80.0, VIOLET),
    ] {
        let y = first + card * DISK_CARD;
        assert!(apart(shown.at(full_at, y), colour) < 40, "card {card}");
        assert!(apart(shown.at(empty_at, y), colour) > 100, "card {card}");
    }
    // And no fourth.
    assert!(apart(shown.at(40.0, first + 3.0 * DISK_CARD), VIOLET) > 100);

    Shown::of(with_more_disks, 420, 754, 1.0, false).save("compact-disks-light");
}

#[test]
fn disk_colour_follows_its_configured_threshold() {
    fn lower_disk_threshold(second: u32) -> Snapshot {
        let mut reading = snapshot(second);
        reading.usage_thresholds.disk.warning = 40.0;
        reading.usage_thresholds.disk.critical = 50.0;
        reading
    }
    let mut shown = Shown::new(420, 632, 1.0, true);
    let first_disk_bar = MEMORY_BAR_Y + GPU_CARD + DISK_CARD;
    assert!(apart(shown.at(40.0, first_disk_bar), VIOLET) < 40);
    shown.readings = lower_disk_threshold;
    shown.read(61);
    shown.paint();
    assert!(apart(shown.at(40.0, first_disk_bar), RED) < 40);
}

#[test]
fn a_disk_that_is_plugged_in_gets_its_card_then() {
    let mut shown = Shown::new(420, 754, 1.0, true);
    let second_card = MEMORY_BAR_Y + GPU_CARD + 2.0 * DISK_CARD;
    assert!(apart(shown.at(320.0, second_card), AMBER) > 100);
    shown.readings = with_more_disks;
    shown.read(61);
    shown.paint();
    assert!(apart(shown.at(320.0, second_card), AMBER) < 40);
    // And loses it when it is taken away again.
    shown.readings = snapshot;
    shown.read(62);
    shown.paint();
    assert!(apart(shown.at(320.0, second_card), AMBER) > 100);
}

#[test]
fn draws_at_twice_the_size_on_a_dense_display() {
    let shown = Shown::new(420, 580, 2.0, true);
    shown.save("compact-dark-200");
    assert_eq!((shown.frame.width, shown.frame.height), (840, 1160));
}

#[test]
fn draws_sharper_on_a_scaled_display() {
    let shown = Shown::new(420, 580, 1.5, true);
    shown.save("compact-dark-150");
    assert_eq!((shown.frame.width, shown.frame.height), (630, 870));
    assert_eq!(shown.at(60.0, 16.0), BAR);
}

#[test]
fn the_light_theme_is_light() {
    let shown = Shown::new(420, 632, 1.0, false);
    shown.save("compact-light");
    let page = shown.at(4.0, 300.0);
    assert_eq!(page, [0xf2, 0xf2, 0xf4]);
    // The title bar stays dark in both themes.
    assert_eq!(shown.at(60.0, 16.0), BAR);
}

#[test]
fn nothing_is_painted_until_something_changes() {
    let mut shown = Shown::new(420, 580, 1.0, true);
    assert!(!shown.paint());
    shown.read(61);
    assert!(shown.paint());
    assert!(!shown.paint());
}

#[test]
fn a_failing_service_is_listed_without_being_asked() {
    let mut shown = Shown::new(420, 640, 1.0, true);
    let before = shown.frame.pixels.clone();
    view::show_services(&shown.ui, &probes(false));
    shown.paint();
    shown.save("compact-service-down");
    assert_ne!(before, shown.frame.pixels);
}

#[test]
fn pressing_view_all_lists_every_process() {
    let mut shown = Shown::new(420, 752, 1.0, true);
    // Five rows end where the panel does; the sixth would be under it.
    let sixth_row_y =
        33.0 + 8.0 + 5.0 * 52.0 + 2.0 * 9.0 + 46.0 + 6.0 + 34.0 + 6.0 + 34.0 + 22.0 + 5.5 * 22.0;
    let below = shown.at(100.0, sixth_row_y + 30.0);
    shown.click(380.0, sixth_row_y - 5.5 * 22.0 - 22.0 - 17.0);
    shown.save("compact-all-processes");
    assert_ne!(below, shown.at(100.0, sixth_row_y + 30.0));
}

/// Where the process list's first row starts in a window 752 high, under
/// the cards, the services and the list's own headings.
const PROCESS_ROWS_Y: f32 =
    33.0 + 8.0 + 5.0 * 52.0 + 2.0 * 9.0 + 46.0 + 6.0 + 34.0 + 6.0 + 34.0 + 22.0;
/// The middle of the CPU, GPU and memory headings over them.
const CPU_HEADING: (f32, f32) = (253.0, PROCESS_ROWS_Y - 11.0);
const GPU_HEADING: (f32, f32) = (305.0, PROCESS_ROWS_Y - 11.0);
const MEMORY_HEADING: (f32, f32) = (380.0, PROCESS_ROWS_Y - 11.0);
/// A third of the way along the second row's bar. By processor that row
/// is Code, at two fifths of the busiest; by graphics card it is Discord,
/// at a seventh.
const SECOND_ROW_BAR: (f32, f32) = (182.0, PROCESS_ROWS_Y + 22.0 + 11.0);

#[test]
fn pressing_the_gpu_heading_sorts_by_the_graphics_card() {
    let mut shown = Shown::new(420, 752, 1.0, true);
    let bar = SECOND_ROW_BAR;
    let green = shown.at(bar.0, bar.1);
    shown.click(GPU_HEADING.0, GPU_HEADING.1);
    shown.save("compact-processes-by-gpu");
    assert_ne!(green, shown.at(bar.0, bar.1));
    // And back by the processor's heading.
    shown.click(CPU_HEADING.0, CPU_HEADING.1);
    assert_eq!(green, shown.at(bar.0, bar.1));
}

#[test]
fn without_a_list_by_gpu_the_gpu_heading_is_only_words() {
    let mut shown = Shown::of(without_a_list_by_gpu, 420, 752, 1.0, true);
    let bar = SECOND_ROW_BAR;
    let green = shown.at(bar.0, bar.1);
    shown.save("compact-processes-no-list-by-gpu");
    // The column is there, with each process's share of the card, but its
    // heading doesn't light up under the pointer as the others do...
    let before = shown.frame.pixels.clone();
    shown.point(GPU_HEADING.0, GPU_HEADING.1);
    assert!(before == shown.frame.pixels, "the GPU heading lit up");
    shown.point(MEMORY_HEADING.0, MEMORY_HEADING.1);
    assert!(
        before != shown.frame.pixels,
        "the memory heading didn't light up"
    );
    // ...and a press on it chooses nothing, so the list stays by the
    // processor when a list by graphics card turns up later.
    shown.click(GPU_HEADING.0, GPU_HEADING.1);
    assert_eq!(green, shown.at(bar.0, bar.1));
    shown.readings = snapshot;
    shown.read(61);
    shown.paint();
    assert_eq!(green, shown.at(bar.0, bar.1));
    // Where it can sort, it does.
    shown.click(GPU_HEADING.0, GPU_HEADING.1);
    assert_ne!(green, shown.at(bar.0, bar.1));
}

#[test]
fn the_same_readings_again_paint_nothing() {
    let mut shown = Shown::new(420, 580, 1.0, true);
    // The same readings, shown again without a new point of history, as
    // when nothing on the machine moved: not a pixel needs repainting.
    view::show(&shown.ui, &snapshot(59));
    view::show_services(&shown.ui, &probes(true));
    assert!(!shown.paint());
}

#[test]
fn fits_a_narrow_window() {
    let shown = Shown::new(360, 300, 1.0, true);
    shown.save("compact-smallest");
    assert_eq!((shown.frame.width, shown.frame.height), (360, 300));
}

#[test]
fn stretches_across_a_wide_window() {
    let shown = Shown::new(860, 580, 1.0, true);
    shown.save("compact-wide");
    assert_eq!(shown.frame.width, 860);
}

#[test]
fn pointer_over_interactive_headings_sets_hand_cursor_state() {
    let mut shown = Shown::of(without_a_list_by_gpu, 420, 752, 1.0, true);
    assert!(!shown.ui.get_over_link());
    // A disabled GPU heading does not ask for the pointing hand.
    shown.point(GPU_HEADING.0, GPU_HEADING.1);
    assert!(!shown.ui.get_over_link());
    // An enabled sort heading does, and leaving clears it.
    shown.point(MEMORY_HEADING.0, MEMORY_HEADING.1);
    assert!(shown.ui.get_over_link());
    shown.point(10.0, 10.0);
    assert!(!shown.ui.get_over_link());
    // Rebuilding the services list resets the hover count safely.
    shown.point(MEMORY_HEADING.0, MEMORY_HEADING.1);
    assert!(shown.ui.get_over_link());
    shown.ui.invoke_forget_pointer();
    assert!(!shown.ui.get_over_link());
}

#[test]
fn a_laptop_shows_its_battery_card_and_drive_temperatures() {
    fn laptop(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        s.mem.swap_total = 8.0;
        s.mem.swap_used = 1.4;
        s.mem.swap_percent = 17.5;
        if let Some(first) = s.disks.first_mut() {
            first.temp = Some(39.0);
        }
        s.battery = Some(crate::snapshot::Battery {
            percent: 78.0,
            state: "discharging".into(),
            ac_plugged: false,
            time_remaining_mins: Some(150),
        });
        s
    }

    let shown = Shown::of(laptop, 420, 693, 1.0, true);
    shown.save("compact-laptop");
    assert!(shown.ui.get_battery_shown());
    assert_eq!(shown.ui.get_battery_value().as_str(), "78");
    assert_eq!(
        shown.ui.get_battery_detail().as_str(),
        "On battery · 2h 30m"
    );
    assert!(
        shown
            .ui
            .get_memory_detail()
            .as_str()
            .contains("swap 1.4 GiB")
    );
    assert_eq!(
        shown
            .ui
            .get_disks()
            .row_data(0)
            .expect("primary disk")
            .temp
            .as_str(),
        "39 °C"
    );
}

#[test]
fn draws_hud_strip_in_dark_light_and_without_gpu() {
    let mut hud_dark = Shown::new(540, 36, 1.0, true);
    hud_dark.ui.set_hud(true);
    hud_dark.ui.set_pinned(true);
    hud_dark.paint();
    hud_dark.save("compact-hud-dark");
    assert_eq!((hud_dark.frame.width, hud_dark.frame.height), (540, 36));
    assert_eq!(hud_dark.ui.get_bar_height(), 36.0);
    assert!(hud_dark.ui.get_caption_until() > 440.0);

    let mut hud_light = Shown::new(540, 36, 1.0, false);
    hud_light.ui.set_hud(true);
    hud_light.paint();
    hud_light.save("compact-hud-light");
    assert_eq!(hud_light.at(270.0, 2.0), [0xff, 0xff, 0xff]);

    let mut hud_no_gpu = Shown::of(without_a_graphics_card, 430, 36, 1.0, true);
    hud_no_gpu.ui.set_hud(true);
    hud_no_gpu.paint();
    hud_no_gpu.save("compact-hud-no-gpu");
    assert_eq!((hud_no_gpu.frame.width, hud_no_gpu.frame.height), (430, 36));
}

#[test]
fn hud_strip_toggles_temps_net_disk_and_click_through() {
    let mut hud = Shown::new(628, 36, 1.0, true);
    hud.ui.set_hud(true);
    hud.ui.set_hud_show_disk(true);
    hud.ui.set_hud_click_through(true);
    hud.paint();
    hud.save("compact-hud-disk");
    assert!(!hud.ui.get_hud_disk_io().is_empty());
    let with_all = hud.frame.pixels.clone();

    hud.ui.set_hud_show_temps(false);
    hud.ui.set_hud_show_net(false);
    hud.paint();
    assert_ne!(with_all, hud.frame.pixels);
}

#[test]
fn hud_strip_shows_network_and_disk_together_without_overwriting() {
    /// Counts non-background pixels inside a horizontal band of the HUD strip.
    fn ink_pixels(shown: &Shown, x_start: u32, x_end: u32) -> usize {
        let scale = shown.surface.scale();
        let bg = shown.at(2.0, 2.0);
        let xs = (x_start as f32 * scale) as u32;
        let xe = ((x_end as f32 * scale) as u32).min(shown.frame.width);
        let ys = (8.0 * scale) as u32;
        let ye = ((28.0 * scale) as u32).min(shown.frame.height);
        let mut count = 0;
        for y in ys..ye {
            for x in xs..xe {
                let px = shown.frame.pixels[(y * shown.frame.width + x) as usize].rgb();
                if apart(px, bg) > 20 {
                    count += 1;
                }
            }
        }
        count
    }

    // Default GPU + temps + net + disk width (628 px) shows BOTH net and disk
    // clearly separated, even under heavy multi-digit readings.
    let mut full = Shown::new(628, 36, 1.0, true);
    full.ui.set_hud(true);
    full.ui.set_hud_show_temps(true);
    full.ui.set_hud_show_net(true);
    full.ui.set_hud_show_disk(false);
    full.ui.set_cpu_value("98.4".into());
    full.ui.set_hud_cpu_temp("72°C".into());
    full.ui.set_gpu_value("99.1".into());
    full.ui.set_hud_gpu_temp("78°C".into());
    full.ui.set_memory_value("82.4".into());
    full.ui.set_hud_net_down("↓125.4M".into());
    full.ui.set_hud_net_up("↑48.2M".into());
    full.ui.set_hud_disk_io("512.8M".into());
    full.paint();
    let net_only = full.frame.pixels.clone();
    // Right of network (x 410..535) is blank while Disk is off.
    let disk_zone_before = ink_pixels(&full, 415, 535);
    assert_eq!(
        disk_zone_before, 0,
        "expected blank space before Disk is enabled"
    );

    // Enabling Disk paints DISK right alongside Network without altering Network.
    full.ui.set_hud_show_disk(true);
    full.paint();
    full.save("compact-hud-net-and-disk-heavy");
    assert_ne!(net_only, full.frame.pixels);
    let disk_zone_after = ink_pixels(&full, 415, 535);
    assert!(
        disk_zone_after > 100,
        "DISK readout did not render alongside Network ({disk_zone_after} ink px)"
    );
    // And the pixels left of x=395 (CPU, GPU, RAM, Network) stay identical.
    for y in 4..32 {
        let row_start = y * 628;
        assert_eq!(
            net_only[row_start + 33..row_start + 395],
            full.frame.pixels[row_start + 33..row_start + 395],
            "enabling Disk shifted or overwrote existing metrics on row {y}"
        );
    }

    // Light theme at 628 px with both Network and Disk enabled.
    let mut light = Shown::new(628, 36, 1.0, false);
    light.ui.set_hud(true);
    light.ui.set_hud_show_net(true);
    light.ui.set_hud_show_disk(true);
    light.paint();
    light.save("compact-hud-net-and-disk-light");

    // Without GPU (516 px default for temps + net + disk), both fit cleanly.
    let mut no_gpu = Shown::of(without_a_graphics_card, 516, 36, 1.0, true);
    no_gpu.ui.set_hud(true);
    no_gpu.ui.set_hud_show_net(true);
    no_gpu.ui.set_hud_show_disk(true);
    no_gpu.paint();
    no_gpu.save("compact-hud-no-gpu-net-and-disk");
    assert!(ink_pixels(&no_gpu, 315, 425) > 80);

    // Without temperatures on a 540 px strip with GPU, both Net and Disk fit
    // cleanly (previously blocked by hardcoded 560 px threshold).
    let mut no_temps = Shown::new(540, 36, 1.0, true);
    no_temps.ui.set_hud(true);
    no_temps.ui.set_hud_show_temps(false);
    no_temps.ui.set_hud_show_net(true);
    no_temps.ui.set_hud_show_disk(false);
    no_temps.paint();
    let without_disk = no_temps.frame.pixels.clone();
    no_temps.ui.set_hud_show_disk(true);
    no_temps.paint();
    no_temps.save("compact-hud-no-temps-net-and-disk");
    assert_ne!(
        without_disk, no_temps.frame.pixels,
        "540 px strip without temps should show Disk alongside Network"
    );

    // 150% DPI scaling renders cleanly with both enabled.
    let mut hidpi = Shown::new(628, 36, 1.5, true);
    hidpi.ui.set_hud(true);
    hidpi.ui.set_hud_show_net(true);
    hidpi.ui.set_hud_show_disk(true);
    hidpi.paint();
    hidpi.save("compact-hud-net-and-disk-150");
    assert_eq!((hidpi.frame.width, hidpi.frame.height), (942, 54));

    // Manually shrinking to 480 px with BOTH net + disk enabled keeps Disk
    // monotonically hidden rather than popping Disk back in briefly when Net hides.
    let mut narrow = Shown::new(480, 36, 1.0, true);
    narrow.ui.set_hud(true);
    narrow.ui.set_hud_show_temps(true);
    narrow.ui.set_hud_show_net(true);
    narrow.ui.set_hud_show_disk(false);
    narrow.paint();
    let narrow_no_disk = narrow.frame.pixels.clone();
    narrow.ui.set_hud_show_disk(true);
    narrow.paint();
    assert_eq!(
        narrow_no_disk, narrow.frame.pixels,
        "Disk must not pop back in when Net is already hidden for lack of width"
    );
}

#[test]
fn expanded_services_and_processes_emit_host_callbacks_and_restore() {
    use crate::native::ui::Host;

    let mut shown = Shown::new(420, 780, 1.0, true);
    let services_saved = Rc::new(RefCell::new(Vec::new()));
    let processes_saved = Rc::new(RefCell::new(Vec::new()));
    let host = shown.ui.global::<Host>();
    host.on_set_services_open({
        let log = services_saved.clone();
        move |v| log.borrow_mut().push(v)
    });
    host.on_set_processes_all({
        let log = processes_saved.clone();
        move |v| log.borrow_mut().push(v)
    });

    // Clicking "View all" updates ``processes-all`` and notifies the host.
    let more_y = PROCESS_ROWS_Y - 22.0 - 17.0;
    shown.click(380.0, more_y);
    assert!(shown.ui.get_processes_all());
    assert_eq!(*processes_saved.borrow(), vec![true]);

    // Clicking the Services header updates ``services-open`` and notifies the host.
    let services_y = PROCESS_ROWS_Y - 22.0 - 34.0 - 6.0 - 17.0;
    shown.click(120.0, services_y);
    assert!(shown.ui.get_services_open());
    assert_eq!(*services_saved.borrow(), vec![true]);

    // Restoring ``services-open`` before probes arrive keeps it expanded once probes appear.
    let mut restored = Shown::new(420, 780, 1.0, true);
    restored.ui.set_services_open(true);
    restored.ui.set_processes_all(true);
    view::show_services(&restored.ui, &[]);
    restored.paint();
    assert!(restored.ui.get_services_open());
    assert!(restored.ui.get_processes_all());
    view::show_services(&restored.ui, &probes(true));
    restored.paint();
    assert!(restored.ui.get_services_open());
}

#[test]
fn update_banner_renders_in_compact_mode_and_opens_updates() {
    use crate::native::ui::Host;
    use crate::updater::{InstallEligibility, UpdateManager, UpdatePhase, UpdateReleaseInfo};
    use std::cell::Cell;
    use std::path::PathBuf;

    let mgr = UpdateManager::for_tests();
    let release = UpdateReleaseInfo {
        version: "1.3.0".into(),
        tag_name: "v1.3.0".into(),
        name: "Vigil v1.3.0".into(),
        body: "Release notes".into(),
        html_url: "https://github.com/versyxdigital/vigil/releases/tag/v1.3.0".into(),
        published_at: Some("2026-12-20T17:08:44Z".into()),
        asset_name: "vigil.exe".into(),
        asset_size: 16 * 1024 * 1024,
        asset_download_url:
            "https://github.com/versyxdigital/vigil/releases/download/v1.3.0/vigil.exe".into(),
        checksums_download_url:
            "https://github.com/versyxdigital/vigil/releases/download/v1.3.0/SHA256SUMS.txt".into(),
    };
    mgr.set_test_state(
        UpdatePhase::Available,
        Some(release),
        None,
        None,
        None,
        InstallEligibility::Supported {
            exe_path: PathBuf::from(r"C:\Apps\Vigil\vigil.exe"),
        },
    );

    let mut shown = Shown::new(420, 666, 1.0, true);
    let opened = Rc::new(Cell::new(false));
    shown.ui.global::<Host>().on_open_updates({
        let opened = opened.clone();
        move || opened.set(true)
    });
    view::show_update(&shown.ui, &mgr.snapshot());
    shown.paint();
    shown.save("compact-update-banner");
    assert_eq!(shown.ui.get_update_banner_text(), "Update v1.3.0 available");
    assert_eq!(shown.ui.get_update_banner_action(), "Review");

    // Click inside the 28 px top banner right under the 33 px title bar.
    shown.click(200.0, 55.0);
    assert!(opened.get());
}

#[test]
fn expandable_cpu_cores_and_network_interfaces_render_and_persist() {
    use crate::native::ui::Host;
    use crate::snapshot::NetInterface;

    fn rich(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        s.cpu.per_core = vec![
            14.2, 42.8, 86.0, 97.4, 8.5, 23.1, 31.0, 5.2, 62.4, 19.8, 11.0, 4.1, 28.6, 51.2, 3.0,
            0.0,
        ];
        s.network_interfaces = vec![
            NetInterface {
                name: "Ethernet".into(),
                rx_bytes_per_sec: 937_500,
                tx_bytes_per_sec: 392_600,
                speed_mbps: Some(2500),
                error_in: 0,
                error_out: 0,
                dropin: 0,
                dropout: 0,
            },
            NetInterface {
                name: "Wi-Fi".into(),
                rx_bytes_per_sec: 12_400,
                tx_bytes_per_sec: 4_800,
                speed_mbps: Some(866),
                error_in: 0,
                error_out: 0,
                dropin: 0,
                dropout: 0,
            },
            NetInterface {
                name: "Tailscale".into(),
                rx_bytes_per_sec: 2_100,
                tx_bytes_per_sec: 1_050,
                speed_mbps: None,
                error_in: 0,
                error_out: 0,
                dropin: 3,
                dropout: 0,
            },
        ];
        s
    }

    let mut shown = Shown::of(rich, 420, 820, 1.0, true);
    assert!(shown.ui.get_cpu_has_cores());
    assert_eq!(shown.ui.get_network_interface_count(), 3);
    // While collapsed, neither model is populated (zero per-tick overhead).
    assert_eq!(shown.ui.get_cpu_cores().row_count(), 0);
    assert_eq!(shown.ui.get_net_interfaces().row_count(), 0);

    let cpu_events = Rc::new(RefCell::new(Vec::new()));
    let net_events = Rc::new(RefCell::new(Vec::new()));
    let host = shown.ui.global::<Host>();
    let ui_weak_cpu = shown.ui.as_weak();
    host.on_set_cpu_cores_open({
        let log = cpu_events.clone();
        move |v| {
            log.borrow_mut().push(v);
            if v && let Some(ui) = ui_weak_cpu.upgrade() {
                view::show_cpu_cores(&ui, &rich(59));
            }
        }
    });
    let ui_weak_net = shown.ui.as_weak();
    host.on_set_net_interfaces_open({
        let log = net_events.clone();
        move |v| {
            log.borrow_mut().push(v);
            if v && let Some(ui) = ui_weak_net.upgrade() {
                view::show_net_interfaces(&ui, &rich(59));
            }
        }
    });

    // Hovering the CPU card asks for the hand cursor; clicking toggles open.
    let cpu_y = 33.0 + 8.0 + 46.0 + 6.0 + 23.0;
    shown.point(200.0, cpu_y);
    assert!(shown.ui.get_over_link());
    shown.click(200.0, cpu_y);
    assert!(shown.ui.get_cpu_cores_open());
    assert_eq!(*cpu_events.borrow(), vec![true]);
    assert_eq!(shown.ui.get_cpu_cores().row_count(), 16);

    // Expand the Network card too and save dark + light previews.
    shown.ui.set_net_interfaces_open(true);
    view::show_net_interfaces(&shown.ui, &rich(59));
    shown.paint();
    assert_eq!(shown.ui.get_net_interfaces().row_count(), 3);
    shown.save("compact-cpu-cores-and-net-dark");

    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-cpu-cores-and-net-light");

    // Clicking the CPU card header again collapses it cleanly.
    shown.click(200.0, cpu_y);
    assert!(!shown.ui.get_cpu_cores_open());
    assert_eq!(*cpu_events.borrow(), vec![true, false]);
}

#[test]
fn paused_title_bar_and_toggle_callback_work_at_narrow_and_default_widths() {
    use crate::native::ui::Host;

    let mut shown = Shown::new(420, 632, 1.0, true);
    let toggled = Rc::new(RefCell::new(Vec::new()));
    let ui_weak = shown.ui.as_weak();
    shown.ui.global::<Host>().on_set_live({
        let log = toggled.clone();
        move |next| {
            log.borrow_mut().push(next);
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_live(next);
            }
        }
    });

    // At 420 px while live, the 26 px Live/Pause pill sits at x = 140..166.
    shown.click(153.0, 16.0);
    assert!(!shown.ui.get_live());
    assert_eq!(*toggled.borrow(), vec![false]);
    shown.save("compact-paused-dark");
    // The amber PAUSED pill paints amber ink inside x = 100..166.
    let has_amber =
        (100..166).any(|x| (6..26).any(|y| apart(shown.at(x as f32, y as f32), AMBER) < 55));
    assert!(has_amber, "expected amber PAUSED pill in title bar");

    // Clicking the widened PAUSED pill resumes live updates.
    shown.click(133.0, 16.0);
    assert!(shown.ui.get_live());
    assert_eq!(*toggled.borrow(), vec![false, true]);

    // Narrow 360 px paused preview stays icon-only without crowding the mark.
    let mut narrow = Shown::new(360, 580, 1.0, true);
    narrow.ui.set_live(false);
    narrow.paint();
    narrow.save("compact-paused-narrow");
}

#[test]
fn alerts_banner_drawer_and_snooze_controls_render_and_respond() {
    use crate::alerts::{AlertSeverity, EventsResponse, Incident, IncidentProcess};
    use crate::native::ui::Host;

    let now = 1_700_000_600_000u64;
    let response = EventsResponse {
        now_ms: now,
        active_count: 1,
        severity: "critical",
        snoozed_until_ms: None,
        events: vec![
            Incident {
                id: 2,
                metric: "cpu_temp".into(),
                target: String::new(),
                severity: AlertSeverity::Critical,
                active: true,
                started_ms: now - 140_000,
                resolved_ms: None,
                peak: 93.4,
                threshold: 90.0,
                unit: "°C".into(),
                message: "CPU temperature reached 93.4 °C (critical ≥ 90 °C)".into(),
                top_processes: vec![
                    IncidentProcess {
                        pid: 101,
                        name: "rustc".into(),
                        value: 68.5,
                        unit: "%",
                    },
                    IncidentProcess {
                        pid: 102,
                        name: "chrome".into(),
                        value: 14.0,
                        unit: "%",
                    },
                ],
            },
            Incident {
                id: 1,
                metric: "disk".into(),
                target: "D:\\".into(),
                severity: AlertSeverity::Warning,
                active: false,
                started_ms: now - 420_000,
                resolved_ms: Some(now - 310_000),
                peak: 86.0,
                threshold: 80.0,
                unit: "%".into(),
                message: "Disk D:\\ reached 86.0% (warning ≥ 80%)".into(),
                top_processes: Vec::new(),
            },
        ],
    };

    let mut shown = Shown::new(420, 740, 1.0, true);
    let baseline = shown.frame.pixels.clone();
    let snoozes = Rc::new(RefCell::new(Vec::new()));
    let opens = Rc::new(RefCell::new(Vec::new()));
    let host = shown.ui.global::<Host>();
    host.on_snooze_alerts({
        let log = snoozes.clone();
        move |mins| log.borrow_mut().push(mins)
    });
    host.on_set_alerts_open({
        let log = opens.clone();
        move |open| log.borrow_mut().push(open)
    });

    // Showing an active alert renders the collapsed banner while skipping
    // hidden row model allocations until the drawer is opened.
    view::show_alerts(&shown.ui, &response);
    shown.paint();
    assert_ne!(baseline, shown.frame.pixels);
    assert_eq!(shown.ui.get_alerts_active_count(), 1);
    assert_eq!(shown.ui.get_alerts_severity(), 2);
    assert_eq!(shown.ui.get_alerts().row_count(), 0);
    shown.save("compact-alerts-collapsed");

    // Clicking the collapsed banner's Mute 30m pill fires snooze(30) without expanding.
    shown.click(358.0, 33.0 + 8.0 + 15.0);
    assert_eq!(*snoozes.borrow(), vec![30]);
    assert!(!shown.ui.get_alerts_open());

    // Clicking the left side of the banner expands the incident drawer;
    // refreshing populates the incident rows.
    shown.click(140.0, 33.0 + 8.0 + 15.0);
    assert!(shown.ui.get_alerts_open());
    assert_eq!(*opens.borrow(), vec![true]);
    view::show_alerts(&shown.ui, &response);
    shown.paint();
    assert_eq!(shown.ui.get_alerts().row_count(), 2);
    shown.save("compact-alerts-dark");

    // Light theme preview of the expanded alerts drawer.
    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-alerts-light");
    shown.ui.global::<Theme>().set_dark(true);
    shown.paint();

    // Clicking the expanded drawer's 2h quick-mute button fires snooze(120).
    shown.click(388.0, 33.0 + 8.0 + 32.0 + 13.0);
    assert_eq!(*snoozes.borrow(), vec![30, 120]);
    assert!(shown.ui.get_alerts_open());

    // Single active incident (bottom-most row tinted) clips cleanly to the
    // rounded bottom corners of AlertsPanel.
    let single_active = EventsResponse {
        events: vec![response.events[0].clone()],
        ..response.clone()
    };
    view::show_alerts(&shown.ui, &single_active);
    shown.paint();
    assert_eq!(shown.ui.get_alerts().row_count(), 1);
    shown.save("compact-alerts-single-active");

    // Muted-only state (0 active alerts) stays visible with Resume action.
    let muted = EventsResponse {
        now_ms: now,
        active_count: 0,
        severity: "ok",
        snoozed_until_ms: Some(now + 28 * 60_000),
        events: vec![response.events[1].clone()],
    };
    shown.ui.set_alerts_open(false);
    view::show_alerts(&shown.ui, &muted);
    shown.paint();
    assert!(shown.ui.get_alerts_muted());
    assert_eq!(shown.ui.get_alerts().row_count(), 0);
    assert_eq!(
        shown.ui.get_alerts_summary().as_str(),
        "Alerts muted · 28m left"
    );
    shown.save("compact-alerts-muted");

    // Clicking the Resume pill fires snooze(0).
    shown.click(360.0, 33.0 + 8.0 + 15.0);
    assert_eq!(*snoozes.borrow(), vec![30, 120, 0]);
}

#[test]
fn temperature_colours_follow_configured_temp_thresholds() {
    use crate::native::ui::ReadingBand;

    fn custom_temps(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        s.cpu.temp = 62.0;
        if let Some(gpu) = s.gpu.as_mut() {
            gpu.temp = 74.0;
        }
        if let Some(disk) = s.disks.first_mut() {
            disk.temp = Some(48.0);
        }
        s
    }

    // With defaults (CPU 75/90, GPU 80/92, Disk 55/65), 62 / 74 / 48 °C are all normal.
    let mut shown = Shown::of(custom_temps, 420, 632, 1.0, true);
    assert_eq!(shown.ui.get_cpu_temperature_band(), ReadingBand::Normal);
    assert_eq!(shown.ui.get_gpu_temperature_band(), ReadingBand::Normal);
    assert_eq!(
        shown.ui.get_disks().row_data(0).unwrap().temp_band,
        ReadingBand::Normal
    );

    // Lowering configured thresholds flips CPU -> Warning, GPU -> Critical, Disk -> Warning.
    let mut lower = custom_temps(59);
    lower.temp_thresholds.cpu.warning = 60.0;
    lower.temp_thresholds.cpu.critical = 80.0;
    lower.temp_thresholds.gpu.warning = 65.0;
    lower.temp_thresholds.gpu.critical = 74.0;
    lower.temp_thresholds.disk.warning = 48.0;
    lower.temp_thresholds.disk.critical = 55.0;
    view::show(&shown.ui, &lower);
    shown.paint();
    assert_eq!(shown.ui.get_cpu_temperature_band(), ReadingBand::Warning);
    assert_eq!(shown.ui.get_gpu_temperature_band(), ReadingBand::Critical);
    assert_eq!(
        shown.ui.get_disks().row_data(0).unwrap().temp_band,
        ReadingBand::Warning
    );
}
