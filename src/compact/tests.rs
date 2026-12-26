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
use crate::native::ui::{Charts, CompactWindow, Host, ProcessSort, SparkSpan, Theme};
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
        .map(|(i, (name, cpu, mem))| {
            let pid = 1000 + (i as u32) * 16;
            ProcessCpu {
                pid,
                name: (*name).into(),
                username: "chris".into(),
                cpu: *cpu,
                mem: *mem,
                gpu: None,
                count: None,
                member_pids: vec![pid],
            }
        })
        .collect();
    let mut by_memory: Vec<_> = names.to_vec();
    by_memory.sort_by(|a, b| b.2.total_cmp(&a.2));
    s.processes = by_memory
        .iter()
        .enumerate()
        .map(|(i, (name, cpu, mem))| {
            let pid = 1000 + (i as u32) * 16;
            Process {
                pid,
                name: (*name).into(),
                username: "chris".into(),
                mem: *mem,
                cpu: *cpu,
                gpu: None,
                count: None,
                member_pids: vec![pid],
            }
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
        expected_status: None,
        latency_ms,
        error: error.map(str::to_string),
        tls_expiry_days: None,
        uptime_percent: None,
        history_ms: Vec::new(),
    };
    vec![
        probe("versyx.digital", true, 48, None),
        probe("status.example.com", true, 112, None),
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
        view::sync_spark_state(&self.ui, &self.history.borrow());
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

/// Height of the ``TrendBar`` history strip (22 px) plus its column gap (6 px).
const TREND_BAR: f32 = 22.0 + 6.0;
/// Where the memory card's bar is on a machine with no graphics card:
/// under the title bar, the platform card, the history strip, and the processor's.
const MEMORY_BAR_Y: f32 = 33.0 + 8.0 + 46.0 + 6.0 + TREND_BAR + 46.0 + 6.0 + 45.5;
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
    let shown = Shown::new(420, 660, 1.0, true);
    shown.save("compact-dark");
    assert_eq!((shown.frame.width, shown.frame.height), (420, 660));
    assert_eq!(shown.at(60.0, 16.0), BAR);
    assert_eq!(shown.at(4.0, 300.0), PAGE_DARK);
    // The memory card's bar is violet where it is filled.
    let bar_y = MEMORY_BAR_Y + GPU_CARD;
    assert!(apart(shown.at(40.0, bar_y), VIOLET) < 40);
    assert!(apart(shown.at(380.0, bar_y), VIOLET) > 100);
}

#[test]
fn the_caption_is_clear_between_the_mark_and_controls() {
    const GREEN: [u8; 3] = [0x34, 0xd3, 0x99];
    for width in [360, 420] {
        let mut shown = Shown::new(width, 580, 1.0, true);
        let live_caption_until = shown.ui.get_caption_until();
        assert_eq!(live_caption_until, width as f32 - 280.0);
        // The quiet server status dot sits in x = 34..54 beside the mark.
        assert!(apart(shown.at(44.0, 16.0), GREEN) < 20);
        let live_bar = shown.frame.pixels[..33 * width as usize].to_vec();
        for row in live_bar.chunks_exact(width as usize).take(32) {
            assert!(
                row[56..live_caption_until as usize]
                    .iter()
                    .all(|pixel| pixel.rgb() == BAR)
            );
        }
        // Pausing paints the amber Live/Pause pill in the bar while keeping
        // the drag strip between the status dot and ``caption_until`` clear.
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
                row[56..paused_caption_until as usize]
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
    let shown = Shown::of(without_a_graphics_card, 420, 608, 1.0, true);
    shown.save("compact-no-gpu");
    // Memory follows the processor directly, as it always did.
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y), VIOLET) < 40);
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y + GPU_CARD), VIOLET) > 100);
}

#[test]
fn a_graphics_card_that_turns_up_gets_its_card_then() {
    let mut shown = Shown::of(without_a_graphics_card, 420, 660, 1.0, true);
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y), VIOLET) < 40);
    shown.readings = snapshot;
    shown.read(61);
    shown.paint();
    assert!(apart(shown.at(40.0, MEMORY_BAR_Y + GPU_CARD), VIOLET) < 40);
}

#[test]
fn every_disk_has_a_card_of_its_own() {
    let shown = Shown::of(with_more_disks, 420, 782, 1.0, true);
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

    Shown::of(with_more_disks, 420, 782, 1.0, false).save("compact-disks-light");
}

#[test]
fn disk_colour_follows_its_configured_threshold() {
    fn lower_disk_threshold(second: u32) -> Snapshot {
        let mut reading = snapshot(second);
        reading.usage_thresholds.disk.warning = 40.0;
        reading.usage_thresholds.disk.critical = 50.0;
        reading
    }
    let mut shown = Shown::new(420, 660, 1.0, true);
    let first_disk_bar = MEMORY_BAR_Y + GPU_CARD + DISK_CARD;
    assert!(apart(shown.at(40.0, first_disk_bar), VIOLET) < 40);
    shown.readings = lower_disk_threshold;
    shown.read(61);
    shown.paint();
    assert!(apart(shown.at(40.0, first_disk_bar), RED) < 40);
}

#[test]
fn a_disk_that_is_plugged_in_gets_its_card_then() {
    let mut shown = Shown::new(420, 782, 1.0, true);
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
    let shown = Shown::new(420, 660, 2.0, true);
    shown.save("compact-dark-200");
    assert_eq!((shown.frame.width, shown.frame.height), (840, 1320));
}

#[test]
fn draws_sharper_on_a_scaled_display() {
    let shown = Shown::new(420, 660, 1.5, true);
    shown.save("compact-dark-150");
    assert_eq!((shown.frame.width, shown.frame.height), (630, 990));
    assert_eq!(shown.at(60.0, 16.0), BAR);
}

#[test]
fn the_light_theme_is_light() {
    let shown = Shown::new(420, 660, 1.0, false);
    shown.save("compact-light");
    let page = shown.at(4.0, 300.0);
    assert_eq!(page, [0xf2, 0xf2, 0xf4]);
    // The title bar stays dark in both themes.
    assert_eq!(shown.at(60.0, 16.0), BAR);
}

#[test]
fn nothing_is_painted_until_something_changes() {
    let mut shown = Shown::new(420, 608, 1.0, true);
    assert!(!shown.paint());
    shown.read(61);
    assert!(shown.paint());
    assert!(!shown.paint());
}

#[test]
fn a_failing_service_is_listed_without_being_asked() {
    let mut shown = Shown::new(420, 668, 1.0, true);
    let before = shown.frame.pixels.clone();
    view::show_services(&shown.ui, &probes(false));
    shown.paint();
    shown.save("compact-service-down");
    assert_ne!(before, shown.frame.pixels);
}

#[test]
fn pressing_view_all_lists_every_process() {
    let mut shown = Shown::new(420, 780, 1.0, true);
    // Five rows end where the panel does; the sixth would be under it.
    let sixth_row_y = PROCESS_ROWS_Y + 5.5 * 22.0;
    let below = shown.at(100.0, sixth_row_y + 30.0);
    shown.click(380.0, PROCESS_ROWS_Y - 22.0 - 17.0);
    shown.save("compact-all-processes");
    assert_ne!(below, shown.at(100.0, sixth_row_y + 30.0));
}

/// Where the process list's first row starts in a window 780 high, under
/// the cards, the history strip, the services and the list's own headings.
const PROCESS_ROWS_Y: f32 =
    33.0 + 8.0 + TREND_BAR + 5.0 * 52.0 + 2.0 * 9.0 + 46.0 + 6.0 + 34.0 + 6.0 + 34.0 + 22.0;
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
    let mut shown = Shown::new(420, 780, 1.0, true);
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
    let mut shown = Shown::of(without_a_list_by_gpu, 420, 780, 1.0, true);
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
    let mut shown = Shown::of(without_a_list_by_gpu, 420, 780, 1.0, true);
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

    let shown = Shown::of(laptop, 420, 721, 1.0, true);
    shown.save("compact-laptop");
    assert!(shown.ui.get_battery_shown());
    assert_eq!(shown.ui.get_battery_value().as_str(), "78");
    assert_eq!(
        shown.ui.get_battery_detail().as_str(),
        "On battery · 2h 30m"
    );
    assert_eq!(shown.ui.get_memory_detail().as_str(), "15.1 / 31.9 GiB");
    assert_eq!(shown.ui.get_memory_swap().as_str(), "swap 1.4 GiB (18%)");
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

    let mut shown = Shown::new(420, 808, 1.0, true);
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
    let cpu_y = 33.0 + 8.0 + 46.0 + 6.0 + TREND_BAR + 23.0;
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

#[test]
fn server_status_dot_reflects_state_handles_clicks_and_avoids_idle_repaints() {
    use crate::native::ui::Host;
    use crate::supervisor::Status;
    use std::cell::Cell;

    const GREEN: [u8; 3] = [0x34, 0xd3, 0x99];
    const GREY: [u8; 3] = [0x94, 0xa3, 0xb8];

    let mut shown = Shown::new(420, 632, 1.0, true);
    let clicked = Rc::new(Cell::new(0usize));
    shown.ui.global::<Host>().on_open_server_status({
        let clicked = clicked.clone();
        move || clicked.set(clicked.get() + 1)
    });

    let serving = Status {
        serving: true,
        listen: Some("127.0.0.1:4500".into()),
        url: Some("http://127.0.0.1:4500".into()),
        ..Status::default()
    };
    view::show_server_status(&shown.ui, &serving, 2);
    shown.paint();
    assert_eq!(shown.ui.get_server_state(), 1);
    assert_eq!(
        shown.ui.get_server_tip().as_str(),
        "Serving · 127.0.0.1:4500 · 2 connected"
    );
    assert!(apart(shown.at(44.0, 16.0), GREEN) < 20);

    // Repeating the same server status causes zero repaints.
    view::show_server_status(&shown.ui, &serving, 2);
    assert!(!shown.paint());

    // Hovering asks for the hand cursor and clicking invokes ``open-server-status``.
    shown.point(44.0, 16.0);
    assert!(shown.ui.get_over_link());
    shown.click(44.0, 16.0);
    assert_eq!(clicked.get(), 1);
    assert!(!shown.ui.get_over_link());

    // Stopped turns the dot muted grey.
    view::show_server_status(&shown.ui, &Status::default(), 0);
    assert!(shown.paint());
    assert_eq!(shown.ui.get_server_state(), 0);
    assert!(apart(shown.at(44.0, 16.0), GREY) < 20);

    // Error turns the dot red.
    let failed = Status {
        serving: false,
        error: Some("port 4500 is in use".into()),
        ..Status::default()
    };
    view::show_server_status(&shown.ui, &failed, 0);
    assert!(shown.paint());
    assert_eq!(shown.ui.get_server_state(), 2);
    assert!(apart(shown.at(44.0, 16.0), RED) < 20);

    // Transient feedback toast renders cleanly in both compact and HUD modes,
    // styles errors distinctly, and restores prior pixels once dismissed.
    let before_toast = shown.frame.pixels.clone();
    shown.ui.set_toast_text("Diagnostics copied".into());
    shown.ui.set_toast_error(false);
    assert!(shown.paint());
    let ok_toast = shown.frame.pixels.clone();
    assert_ne!(before_toast, ok_toast);
    shown.save("compact-toast-dark");

    shown.ui.set_toast_error(true);
    assert!(shown.paint());
    assert_ne!(ok_toast, shown.frame.pixels);

    shown.ui.set_toast_text(slint::SharedString::default());
    shown.ui.set_toast_error(false);
    assert!(shown.paint());
    assert_eq!(before_toast, shown.frame.pixels);

    let mut hud = Shown::new(540, 36, 1.0, true);
    hud.ui.set_hud(true);
    hud.paint();
    let hud_before = hud.frame.pixels.clone();
    hud.ui.set_toast_text("Diagnostics copied".into());
    assert!(hud.paint());
    assert_ne!(hud_before, hud.frame.pixels);
    hud.save("compact-hud-toast");
}

#[test]
fn hover_tooltips_appear_for_every_title_bar_and_hud_control_and_clear_on_exit() {
    use crate::supervisor::Status;

    // Slint's ``ReusedBuffer`` clips partial dirty rects to the tooltip bounds;
    // when a tooltip edge starts mid-arc on a card's 9 px rounded border, the
    // clipped border anti-aliasing can differ by up to 2 LSBs (out of 255).
    // Any stale tooltip chrome or hover fill differs by >= 15.
    let assert_restored = |actual: &[crate::native::surface::Pixel],
                           expected: &[crate::native::surface::Pixel],
                           width: usize,
                           label: &str| {
        let mut count = 0usize;
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (usize::MAX, 0, usize::MAX, 0);
        let mut max_diff = 0u8;
        let mut sample = String::new();
        for (idx, (a, b)) in actual.iter().zip(expected.iter()).enumerate() {
            let d = apart(a.rgb(), b.rgb());
            if d > 2 {
                count += 1;
                let (x, y) = (idx % width, idx / width);
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                if d > max_diff {
                    max_diff = d;
                    sample = format!("({x},{y}) got={:?} exp={:?}", a.rgb(), b.rgb());
                }
            }
        }
        assert_eq!(
            count, 0,
            "{label}: {count} px differ (> 2 LSB) in x={min_x}..={max_x}, y={min_y}..={max_y}, max_diff={max_diff} at {sample}"
        );
    };

    let mut shown = Shown::new(420, 632, 1.0, true);
    let serving = Status {
        serving: true,
        listen: Some("127.0.0.1:4500".into()),
        url: Some("http://127.0.0.1:4500".into()),
        ..Status::default()
    };
    view::show_server_status(&shown.ui, &serving, 2);
    shown.paint();
    let baseline = shown.frame.pixels.clone();

    // Every icon-only button in ``TitleBar`` at 420 px width paints a floating
    // tooltip pill below y = 33 and clears completely when the pointer exits.
    let title_buttons = [
        ("status", 44.0, 16.0),
        ("live", 153.0, 16.0),
        ("pin", 185.0, 16.0),
        ("hud", 217.0, 16.0),
        ("settings", 249.0, 16.0),
        ("theme", 281.0, 16.0),
        ("minimise", 320.0, 16.0),
        ("full", 360.0, 16.0),
        ("close", 400.0, 16.0),
    ];
    for (name, x, y) in title_buttons {
        shown.point(x, y);
        // Tooltip renders strictly in y = 34..54 without touching rows below.
        let tip_changed = (34..54).any(|row| {
            let start = row * 420;
            shown.frame.pixels[start..start + 420] != baseline[start..start + 420]
        });
        assert!(tip_changed, "TitleBar button '{name}' painted no tooltip");
        assert_eq!(
            shown.frame.pixels[54 * 420..],
            baseline[54 * 420..],
            "TitleBar tooltip for '{name}' spilled below y = 54"
        );
        if name == "status" {
            shown.save("compact-tooltip-status");
        } else if name == "pin" {
            shown.save("compact-tooltip-dark");
        }
        shown.surface.send(WindowEvent::PointerExited);
        shown.paint();
        if shown.frame.pixels != baseline {
            let mut count = 0usize;
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (usize::MAX, 0, usize::MAX, 0);
            for y in 0..632 {
                for x in 0..420 {
                    let i = y * 420 + x;
                    if shown.frame.pixels[i] != baseline[i] {
                        count += 1;
                        min_x = min_x.min(x);
                        max_x = max_x.max(x);
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                }
            }
            panic!(
                "tooltip did not clear cleanly after leaving '{name}': {count} px differ in x={min_x}..={max_x}, y={min_y}..={max_y}, over_link={}",
                shown.ui.get_over_link()
            );
        }
    }

    // PAUSED mode tooltip geometry at >= 390 px (widened 66 px pill at x = 100..166).
    shown.ui.set_live(false);
    shown.paint();
    let paused_420_baseline = shown.frame.pixels.clone();
    shown.point(120.0, 16.0);
    let paused_420_tip = (34..54).any(|row| {
        let start = row * 420;
        shown.frame.pixels[start..start + 420] != paused_420_baseline[start..start + 420]
    });
    assert!(
        paused_420_tip,
        "widened PAUSED pill painted no hover tooltip"
    );
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    assert_eq!(shown.frame.pixels, paused_420_baseline);

    // Narrow 360 px window keeps left- and right-edge tooltips clamped inside
    // the 8 px outer margins, and works while paused (< 390 px icon-only pill).
    let mut narrow = Shown::new(360, 580, 1.0, true);
    view::show_server_status(&narrow.ui, &serving, 2);
    narrow.paint();
    let narrow_baseline = narrow.frame.pixels.clone();
    for (name, x, save_as) in [
        ("status", 44.0, Some("compact-tooltip-narrow")),
        ("close", 340.0, None),
    ] {
        narrow.point(x, 16.0);
        let tip_painted = (34..54).any(|row| {
            let start = row * 360;
            narrow.frame.pixels[start + 8..start + 352] != narrow_baseline[start + 8..start + 352]
        });
        assert!(tip_painted, "narrow 360 px '{name}' painted no tooltip");
        for row in 34..54 {
            let start = row * 360;
            assert_eq!(
                narrow.frame.pixels[start..start + 8],
                narrow_baseline[start..start + 8],
                "narrow tooltip for '{name}' breached left 8 px margin on row {row}"
            );
            assert_eq!(
                narrow.frame.pixels[start + 352..start + 360],
                narrow_baseline[start + 352..start + 360],
                "narrow tooltip for '{name}' breached right 8 px margin on row {row}"
            );
        }
        if let Some(label) = save_as {
            narrow.save(label);
        }
        narrow.surface.send(WindowEvent::PointerExited);
        narrow.paint();
        assert_eq!(narrow.frame.pixels, narrow_baseline);
    }

    narrow.ui.set_live(false);
    narrow.paint();
    let narrow_paused_baseline = narrow.frame.pixels.clone();
    narrow.point(93.0, 16.0);
    let narrow_paused_tip = (34..54).any(|row| {
        let start = row * 360;
        narrow.frame.pixels[start + 8..start + 352]
            != narrow_paused_baseline[start + 8..start + 352]
    });
    assert!(
        narrow_paused_tip,
        "narrow 360 px paused pill painted no tooltip"
    );
    narrow.surface.send(WindowEvent::PointerExited);
    narrow.paint();
    assert_restored(
        &narrow.frame.pixels,
        &narrow_paused_baseline,
        360,
        "narrow 360 px paused tooltip exit",
    );

    // HUD strip renders hover tooltips left of ``hud-controls`` for all 3 buttons,
    // temporarily overrides an active toast while hovered, and shows a paused cue.
    let mut hud = Shown::new(540, 36, 1.0, true);
    hud.ui.set_hud(true);
    hud.paint();
    let hud_baseline = hud.frame.pixels.clone();
    let hud_buttons = [
        ("pin", 468.0, 18.0),
        ("expand", 496.0, 18.0),
        ("close", 524.0, 18.0),
    ];
    for (name, x, y) in hud_buttons {
        hud.point(x, y);
        let tip_changed = (7..29).any(|row| {
            let start = row * 540;
            hud.frame.pixels[start + 32..start + 452] != hud_baseline[start + 32..start + 452]
        });
        assert!(tip_changed, "HudBar button '{name}' painted no tooltip");
        if name == "expand" {
            hud.save("compact-hud-tooltip");
        }
        hud.surface.send(WindowEvent::PointerExited);
        hud.paint();
        assert_eq!(
            hud.frame.pixels, hud_baseline,
            "HUD tooltip did not clear after leaving '{name}'"
        );
    }

    // Hover tooltip takes priority over an active HUD toast and restores it on exit.
    hud.ui.set_toast_text("Diagnostics copied".into());
    hud.paint();
    let hud_with_toast = hud.frame.pixels.clone();
    assert_ne!(hud_with_toast, hud_baseline);
    hud.point(496.0, 18.0);
    assert_ne!(hud.frame.pixels, hud_with_toast);
    hud.surface.send(WindowEvent::PointerExited);
    hud.paint();
    assert_eq!(hud.frame.pixels, hud_with_toast);
    hud.ui.set_toast_text(slint::SharedString::default());
    hud.paint();
    assert_eq!(hud.frame.pixels, hud_baseline);

    // Pausing in HUD mode paints the subtle amber paused cue and restores when resumed.
    hud.ui.set_live(false);
    hud.paint();
    assert_ne!(hud.frame.pixels, hud_baseline);
    hud.save("compact-hud-paused");
    hud.ui.set_live(true);
    hud.paint();
    assert_eq!(hud.frame.pixels, hud_baseline);
}

#[test]
fn keyboard_scroll_helpers_and_draggable_scrollbar_navigate_and_clamp() {
    // 420 x 360 overflows vertically so the interactive scrollbar appears.
    let mut shown = Shown::new(420, 360, 1.0, true);
    assert_eq!(shown.ui.get_scroll_y(), 0.0);

    // Scrolling upward while already at the top is a no-op with zero repaints.
    shown.ui.invoke_scroll_by(-48.0);
    assert!(!shown.paint());
    shown.ui.invoke_scroll_page(-1);
    assert!(!shown.paint());
    shown.ui.invoke_scroll_to_edge(false);
    assert!(!shown.paint());

    // Line scroll down / up.
    shown.ui.invoke_scroll_by(48.0);
    shown.paint();
    assert_eq!(shown.ui.get_scroll_y(), -48.0);
    shown.ui.invoke_scroll_by(-100.0);
    shown.paint();
    assert_eq!(shown.ui.get_scroll_y(), 0.0);

    // Page down / page up.
    shown.ui.invoke_scroll_page(1);
    shown.paint();
    let after_page = shown.ui.get_scroll_y();
    assert!(after_page < -100.0, "page down moved to {after_page}");
    shown.ui.invoke_scroll_page(-1);
    shown.paint();
    assert_eq!(shown.ui.get_scroll_y(), 0.0);

    // Jump to bottom / top edges, and verify auto-clamping when content shrinks.
    shown.ui.set_processes_all(true);
    shown.paint();
    shown.ui.invoke_scroll_to_edge(true);
    shown.paint();
    let bottom_expanded = shown.ui.get_scroll_y();
    assert!(
        bottom_expanded < -200.0,
        "expanded bottom {bottom_expanded}"
    );

    shown.ui.set_processes_all(false);
    shown.paint();
    let clamped_bottom = shown.ui.get_scroll_y();
    assert!(
        clamped_bottom > bottom_expanded && clamped_bottom < 0.0,
        "scroll_y should clamp upward when content shrinks: {clamped_bottom} vs {bottom_expanded}"
    );
    shown.ui.invoke_scroll_to_edge(false);
    shown.paint();
    assert_eq!(shown.ui.get_scroll_y(), 0.0);

    // Hovering the scrollbar must not trigger the link hand cursor, and
    // non-left mouse buttons must neither jump nor start a drag.
    let start_pos = LogicalPosition::new(416.0, 50.0);
    shown.surface.send(WindowEvent::PointerMoved {
        position: start_pos,
    });
    shown.paint();
    assert!(
        !shown.ui.get_over_link(),
        "scrollbar hover should not set over_link"
    );
    for button in [PointerEventButton::Right, PointerEventButton::Middle] {
        let track_pos = LogicalPosition::new(416.0, 300.0);
        shown.surface.send(WindowEvent::PointerMoved {
            position: track_pos,
        });
        shown.surface.send(WindowEvent::PointerPressed {
            position: track_pos,
            button,
        });
        shown.surface.send(WindowEvent::PointerMoved {
            position: LogicalPosition::new(416.0, 150.0),
        });
        shown.surface.send(WindowEvent::PointerReleased {
            position: LogicalPosition::new(416.0, 150.0),
            button,
        });
        shown.paint();
        assert_eq!(
            shown.ui.get_scroll_y(),
            0.0,
            "non-left button {button:?} scrolled the scrollbar"
        );
    }

    // Dragging the scrollbar thumb along the right 8 px margin scrolls proportionally
    // and cancels cleanly on release.
    shown.surface.send(WindowEvent::PointerMoved {
        position: start_pos,
    });
    shown.paint();
    shown.surface.send(WindowEvent::PointerPressed {
        position: start_pos,
        button: PointerEventButton::Left,
    });
    shown.paint();
    let mid_pos = LogicalPosition::new(416.0, 180.0);
    shown
        .surface
        .send(WindowEvent::PointerMoved { position: mid_pos });
    shown.paint();
    shown.save("compact-scrollbar-dragging");
    let after_drag = shown.ui.get_scroll_y();
    assert!(
        after_drag < -100.0,
        "dragging scrollbar thumb did not scroll: {after_drag}"
    );
    shown.surface.send(WindowEvent::PointerReleased {
        position: mid_pos,
        button: PointerEventButton::Left,
    });
    shown.paint();
    // Moving after release must not keep dragging.
    shown.surface.send(WindowEvent::PointerMoved {
        position: LogicalPosition::new(416.0, 60.0),
    });
    shown.paint();
    assert_eq!(shown.ui.get_scroll_y(), after_drag);

    // Losing capture mid-drag (PointerExited without release) cancels the drag.
    shown
        .surface
        .send(WindowEvent::PointerMoved { position: mid_pos });
    shown.surface.send(WindowEvent::PointerPressed {
        position: mid_pos,
        button: PointerEventButton::Left,
    });
    shown.paint();
    let before_exit_drag = shown.ui.get_scroll_y();
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    shown.surface.send(WindowEvent::PointerMoved {
        position: LogicalPosition::new(416.0, 60.0),
    });
    shown.paint();
    assert_eq!(
        shown.ui.get_scroll_y(),
        before_exit_drag,
        "scrollbar stayed in dragging state after PointerExited"
    );

    // Clicking empty track near the bottom jumps directly towards the end.
    let bottom_track = LogicalPosition::new(416.0, 355.0);
    shown.surface.send(WindowEvent::PointerMoved {
        position: bottom_track,
    });
    shown.surface.send(WindowEvent::PointerPressed {
        position: bottom_track,
        button: PointerEventButton::Left,
    });
    shown.surface.send(WindowEvent::PointerReleased {
        position: bottom_track,
        button: PointerEventButton::Left,
    });
    shown.paint();
    assert!(
        (shown.ui.get_scroll_y() - clamped_bottom).abs() < 2.0,
        "track jump {} did not reach bottom {}",
        shown.ui.get_scroll_y(),
        clamped_bottom
    );

    // Clicking empty track above the thumb jumps upward, and keeping the button
    // held immediately drags continuously downward from that jumped position.
    let upper_track = LogicalPosition::new(416.0, 80.0);
    shown.surface.send(WindowEvent::PointerMoved {
        position: upper_track,
    });
    shown.surface.send(WindowEvent::PointerPressed {
        position: upper_track,
        button: PointerEventButton::Left,
    });
    shown.paint();
    let after_up_jump = shown.ui.get_scroll_y();
    assert!(
        after_up_jump > clamped_bottom + 50.0,
        "track click above thumb did not jump upward: {after_up_jump} vs {clamped_bottom}"
    );
    let drag_after_jump = LogicalPosition::new(416.0, 220.0);
    shown.surface.send(WindowEvent::PointerMoved {
        position: drag_after_jump,
    });
    shown.paint();
    let after_continued_drag = shown.ui.get_scroll_y();
    assert!(
        after_continued_drag < after_up_jump - 50.0,
        "dragging immediately after track click did not scroll: {after_continued_drag} vs {after_up_jump}"
    );
    shown.surface.send(WindowEvent::PointerReleased {
        position: drag_after_jump,
        button: PointerEventButton::Left,
    });
    shown.paint();

    // Small (~2 px) overflow keeps scrollbar math finite, in bounds, and
    // preserves a non-zero track travel range.
    let full_content_height = (360.0 + shown.ui.get_scroll_max()).round() as u32;
    let tiny_overflow_h = full_content_height - 2;
    shown.surface.resize(420, tiny_overflow_h, 1.0);
    shown.paint();
    let tiny_max = shown.ui.get_scroll_max();
    assert!(
        tiny_max > 0.0 && tiny_max <= 4.0,
        "expected ~2 px overflow, got {tiny_max}"
    );
    let tiny_bottom = LogicalPosition::new(416.0, (tiny_overflow_h - 6) as f32);
    shown.surface.send(WindowEvent::PointerMoved {
        position: tiny_bottom,
    });
    shown.surface.send(WindowEvent::PointerPressed {
        position: tiny_bottom,
        button: PointerEventButton::Left,
    });
    shown.surface.send(WindowEvent::PointerMoved {
        position: LogicalPosition::new(416.0, 40.0),
    });
    shown.surface.send(WindowEvent::PointerReleased {
        position: LogicalPosition::new(416.0, 40.0),
        button: PointerEventButton::Left,
    });
    shown.paint();
    let tiny_scroll = shown.ui.get_scroll_y();
    assert!(
        tiny_scroll.is_finite() && tiny_scroll <= 0.0 && tiny_scroll >= -tiny_max - 0.01,
        "tiny-overflow drag produced invalid scroll_y {tiny_scroll} (max {tiny_max})"
    );

    // Restore overflowing 360 px window, scroll down, then switch into HUD mode:
    // scroll helpers are no-ops while HUD is active, and returning into a taller
    // non-overflowing window clamps stale scroll_y cleanly back to 0.
    shown.surface.resize(420, 360, 1.0);
    shown.paint();
    shown.ui.invoke_scroll_to_edge(true);
    shown.paint();
    let before_hud_scroll = shown.ui.get_scroll_y();
    assert!(before_hud_scroll < -100.0);

    shown.ui.set_hud(true);
    shown.paint();
    shown.ui.invoke_scroll_by(48.0);
    shown.ui.invoke_scroll_page(1);
    shown.ui.invoke_scroll_to_edge(false);
    shown.paint();
    assert_eq!(
        shown.ui.get_scroll_y(),
        before_hud_scroll,
        "scroll helpers should be no-ops while HUD mode is active"
    );

    shown.surface.resize(420, full_content_height + 40, 1.0);
    shown.ui.set_hud(false);
    shown.paint();
    assert_eq!(
        shown.ui.get_scroll_max(),
        0.0,
        "taller window should not overflow"
    );
    assert_eq!(
        shown.ui.get_scroll_y(),
        0.0,
        "leaving HUD into a taller window should clamp stale scroll_y to 0"
    );

    // Returning to an overflowing size keeps keyboard scroll navigation working.
    shown.surface.resize(420, 360, 1.0);
    shown.paint();
    shown.ui.invoke_scroll_by(48.0);
    shown.paint();
    assert_eq!(shown.ui.get_scroll_y(), -48.0);
}

#[test]
fn process_sort_persistence_row_expansion_and_safe_actions() {
    fn grouped_snapshot(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        if let Some(first) = s.processes_by_cpu.first_mut() {
            first.pid = 4096;
            first.count = Some(8);
            first.member_pids = vec![4096, 1024, 2048, 3072, 5120];
        }
        if let Some(first) = s.processes.first_mut() {
            first.pid = 4096;
            first.count = Some(8);
            first.member_pids = vec![4096, 1024, 2048, 3072, 5120];
        }
        if let Some(first) = s.processes_by_gpu.first_mut() {
            first.pid = 4096;
            first.count = Some(8);
            first.member_pids = vec![4096, 1024, 2048, 3072, 5120];
        }
        s
    }

    let mut shown = Shown::of(grouped_snapshot, 420, 780, 1.0, true);
    let sorts: Rc<RefCell<Vec<ProcessSort>>> = Rc::new(RefCell::new(Vec::new()));
    let menus: Rc<RefCell<Vec<(String, i32)>>> = Rc::new(RefCell::new(Vec::new()));
    let copies: Rc<RefCell<Vec<(String, i32)>>> = Rc::new(RefCell::new(Vec::new()));
    let locates: Rc<RefCell<Vec<(String, i32)>>> = Rc::new(RefCell::new(Vec::new()));
    let taskmgrs: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));

    let host = shown.ui.global::<Host>();
    host.on_set_process_sort({
        let sorts = sorts.clone();
        move |s| sorts.borrow_mut().push(s)
    });
    host.on_process_context_menu({
        let menus = menus.clone();
        move |name, pid| menus.borrow_mut().push((name.to_string(), pid))
    });
    host.on_copy_process_info({
        let copies = copies.clone();
        move |name, pid| copies.borrow_mut().push((name.to_string(), pid))
    });
    host.on_locate_process({
        let locates = locates.clone();
        move |name, pid| locates.borrow_mut().push((name.to_string(), pid))
    });
    host.on_open_task_manager({
        let taskmgrs = taskmgrs.clone();
        move || *taskmgrs.borrow_mut() += 1
    });

    // Clicking sort headings updates ``process_sort`` and notifies Host only on change.
    let bar = SECOND_ROW_BAR;
    let cpu_bar_px = shown.at(bar.0, bar.1);
    shown.click(CPU_HEADING.0, CPU_HEADING.1);
    assert!(sorts.borrow().is_empty());

    shown.click(GPU_HEADING.0, GPU_HEADING.1);
    assert_eq!(shown.ui.get_process_sort(), ProcessSort::Gpu);
    assert_eq!(*sorts.borrow(), vec![ProcessSort::Gpu]);
    assert_ne!(shown.at(bar.0, bar.1), cpu_bar_px);

    shown.click(MEMORY_HEADING.0, MEMORY_HEADING.1);
    assert_eq!(shown.ui.get_process_sort(), ProcessSort::Memory);
    assert_eq!(*sorts.borrow(), vec![ProcessSort::Gpu, ProcessSort::Memory]);

    // Programmatic restore (matching startup from ``window.json``) switches the list back.
    shown.ui.set_process_sort(ProcessSort::Cpu);
    shown.paint();
    assert_eq!(shown.at(bar.0, bar.1), cpu_bar_px);

    // Right-clicking a collapsed row emits ``process-context-menu`` with exact raw name + PID.
    let row0 = LogicalPosition::new(100.0, PROCESS_ROWS_Y + 11.0);
    shown
        .surface
        .send(WindowEvent::PointerMoved { position: row0 });
    shown.surface.send(WindowEvent::PointerPressed {
        position: row0,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerReleased {
        position: row0,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    assert_eq!(*menus.borrow(), vec![("chrome".to_string(), 4096)]);

    // Right-pressing on a row and releasing outside it must not fire the context menu.
    shown
        .surface
        .send(WindowEvent::PointerMoved { position: row0 });
    shown.surface.send(WindowEvent::PointerPressed {
        position: row0,
        button: PointerEventButton::Right,
    });
    let outside = LogicalPosition::new(100.0, 20.0);
    shown
        .surface
        .send(WindowEvent::PointerMoved { position: outside });
    shown.surface.send(WindowEvent::PointerReleased {
        position: outside,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    assert_eq!(menus.borrow().len(), 1);

    // Capture loss (``PointerExited``) mid-right-press clears ``right-down``
    // so a later stray right-release over the row does not fire the menu.
    shown
        .surface
        .send(WindowEvent::PointerMoved { position: row0 });
    shown.surface.send(WindowEvent::PointerPressed {
        position: row0,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    shown
        .surface
        .send(WindowEvent::PointerMoved { position: row0 });
    shown.surface.send(WindowEvent::PointerReleased {
        position: row0,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    assert_eq!(menus.borrow().len(), 1);

    // Left-clicking row 0 expands its inline PID / instances drawer; save dark preview.
    let collapsed_frame = shown.frame.pixels.clone();
    shown.click(100.0, PROCESS_ROWS_Y + 11.0);
    assert_eq!(shown.ui.get_selected_process().as_str(), "chrome");
    assert_ne!(shown.frame.pixels, collapsed_frame);
    shown.save("compact-process-expanded-dark");

    // Inline Copy, Locate, and Task Mgr pills inside the expanded drawer fire Host callbacks.
    let pill_y = PROCESS_ROWS_Y + 22.0 + 12.0;
    shown.click(282.0, pill_y);
    assert_eq!(*copies.borrow(), vec![("chrome".to_string(), 4096)]);
    shown.click(325.0, pill_y);
    assert_eq!(*locates.borrow(), vec![("chrome".to_string(), 4096)]);
    shown.click(376.0, pill_y);
    assert_eq!(*taskmgrs.borrow(), 1);

    // Right-clicking inside the expanded drawer also opens the process menu.
    let drawer_pos = LogicalPosition::new(80.0, pill_y);
    shown.surface.send(WindowEvent::PointerMoved {
        position: drawer_pos,
    });
    shown.surface.send(WindowEvent::PointerPressed {
        position: drawer_pos,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerReleased {
        position: drawer_pos,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    assert_eq!(menus.borrow().len(), 2);

    // Expansion follows the process by ``raw_name`` even when a new scan reorders rows.
    let mut reordered = grouped_snapshot(61);
    reordered.processes_by_cpu.swap(0, 1);
    view::show(&shown.ui, &reordered);
    shown.paint();
    assert_eq!(shown.ui.get_selected_process().as_str(), "chrome");
    // Row 0 is now Code (collapsed, 22 px); row 1 is chrome (expanded) so clicking
    // row 1 collapses it cleanly back to no selection.
    shown.click(100.0, PROCESS_ROWS_Y + 22.0 + 11.0);
    assert_eq!(shown.ui.get_selected_process().as_str(), "");

    // A row with ``pid == 0`` disables the inline Locate pill (no hand cursor,
    // no callback on click) while Copy and right-click context menu still work.
    let mut no_pid = grouped_snapshot(62);
    no_pid.processes_by_cpu[0].pid = 0;
    no_pid.processes_by_cpu[0].count = None;
    no_pid.processes_by_cpu[0].member_pids.clear();
    view::show(&shown.ui, &no_pid);
    shown.paint();
    shown.click(100.0, PROCESS_ROWS_Y + 11.0);
    assert_eq!(shown.ui.get_selected_process().as_str(), "chrome");
    shown.point(325.0, pill_y);
    assert!(
        !shown.ui.get_over_link(),
        "disabled Locate pill should not set over_link"
    );
    shown.click(325.0, pill_y);
    assert_eq!(
        locates.borrow().len(),
        1,
        "disabled Locate pill should not invoke locate-process"
    );
    shown.click(282.0, pill_y);
    assert_eq!(copies.borrow().last(), Some(&("chrome".to_string(), 0)));
    let disabled_locate_pos = LogicalPosition::new(325.0, pill_y);
    shown.surface.send(WindowEvent::PointerMoved {
        position: disabled_locate_pos,
    });
    shown.surface.send(WindowEvent::PointerPressed {
        position: disabled_locate_pos,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerReleased {
        position: disabled_locate_pos,
        button: PointerEventButton::Right,
    });
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    assert_eq!(menus.borrow().last(), Some(&("chrome".to_string(), 0)));

    // Light theme preview with grouped process row expanded.
    let mut light = Shown::of(grouped_snapshot, 420, 780, 1.0, false);
    light.click(100.0, PROCESS_ROWS_Y + 11.0);
    assert_eq!(light.ui.get_selected_process().as_str(), "chrome");
    light.save("compact-process-expanded-light");
}

#[test]
fn hud_expanded_segments_micro_bars_and_alert_dot() {
    use crate::alerts::{AlertSeverity, EventsResponse, Incident};
    use crate::native::ui::ReadingBand;
    use crate::snapshot::Battery;
    use std::cell::Cell;

    const VIOLET: [u8; 3] = [0xa7, 0x8b, 0xfa];
    const EMERALD: [u8; 3] = [0x34, 0xd3, 0x99];

    fn laptop_gpu(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        s.cpu.usage = 42.0; // normal -> violet micro-bar
        s.cpu.temp = 58.0;
        if let Some(gpu) = s.gpu.as_mut() {
            gpu.usage = 88.0; // >= 85% warning -> amber micro-bar
            gpu.temp = 74.0;
            gpu.mem.used = 6.2;
            gpu.mem.total = 8.0;
            gpu.mem.free = 1.8;
            gpu.mem.percent = 77.5;
        }
        s.mem.percent = 96.2; // >= 95% critical -> red micro-bar
        s.mem.used = 30.7;
        s.mem.free = 1.2;
        s.battery = Some(Battery {
            percent: 78.0,
            state: "charging".into(),
            ac_plugged: true,
            time_remaining_mins: Some(40),
        });
        s
    }

    let enable_all = |ui: &CompactWindow| {
        ui.set_hud(true);
        ui.set_hud_show_temps(true);
        ui.set_hud_show_vram(true);
        ui.set_hud_show_net(true);
        ui.set_hud_show_disk(true);
        ui.set_hud_show_battery(true);
    };

    // Full expanded strip (788 x 36) renders CPU/GPU/RAM 2 px micro-bars in
    // violet/amber/red, GPU VRAM, Network, Disk I/O, and charging Battery bolt.
    let mut shown = Shown::of(laptop_gpu, 788, 36, 1.0, true);
    enable_all(&shown.ui);
    shown.paint();
    shown.save("compact-hud-expanded-dark");

    assert_eq!(shown.ui.get_hud_gpu_vram().as_str(), "6.2/8G");
    assert_eq!(shown.ui.get_hud_gpu_vram_band(), ReadingBand::Normal);
    assert!(shown.ui.get_battery_charging());
    assert_eq!(shown.ui.get_hud_alert_level(), 0);
    assert_eq!(shown.ui.get_caption_until(), 788.0 - 84.0);

    // The 2 px micro-bars sit at y = 31..=32 beneath CPU (violet), GPU (amber),
    // and RAM (red).
    let bar_has = |shown: &Shown, x0: u32, x1: u32, colour: [u8; 3]| -> bool {
        (x0..x1).any(|x| (31..=32).any(|y| apart(shown.at(x as f32, y as f32), colour) < 45))
    };
    assert!(
        bar_has(&shown, 33, 140, VIOLET),
        "CPU violet micro-bar missing"
    );
    assert!(
        bar_has(&shown, 120, 260, AMBER),
        "GPU amber micro-bar missing"
    );
    assert!(bar_has(&shown, 310, 460, RED), "RAM red micro-bar missing");
    // Emerald charging bolt renders in the trailing BAT segment.
    let has_bolt =
        (560..700).any(|x| (10..26).any(|y| apart(shown.at(x as f32, y as f32), EMERALD) < 45));
    assert!(has_bolt, "charging bolt glyph missing in HUD BAT segment");

    // Light theme & 150% DPI expanded previews.
    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-hud-expanded-light");
    shown.ui.global::<Theme>().set_dark(true);
    shown.paint();

    let mut hidpi = Shown::of(laptop_gpu, 788, 36, 1.5, true);
    enable_all(&hidpi.ui);
    hidpi.paint();
    hidpi.save("compact-hud-expanded-150");
    assert_eq!((hidpi.frame.width, hidpi.frame.height), (1182, 54));

    // Monotonic responsive hiding: at 650 px (below 712 px for all 5 optional
    // segments, above 648 px for Net+Disk), BAT hides cleanly while Net+Disk stay.
    let mut mid = Shown::of(laptop_gpu, 660, 36, 1.0, true);
    enable_all(&mid.ui);
    mid.ui.set_hud_show_battery(false);
    mid.paint();
    let without_bat = mid.frame.pixels.clone();
    mid.ui.set_hud_show_battery(true);
    mid.paint();
    assert_eq!(
        without_bat, mid.frame.pixels,
        "BAT should stay hidden monotonically at 660 px when it doesn't fit"
    );

    // Click-through bypass visibly switches the border cue back from violet.
    shown.ui.set_hud_click_through(true);
    shown.paint();
    let ct_border = shown.at(200.0, 0.0);
    shown.ui.set_hud_click_through_bypass(true);
    shown.paint();
    let bypass_border = shown.at(200.0, 0.0);
    assert_ne!(
        ct_border, bypass_border,
        "Ctrl+Shift bypass should visually drop the click-through violet border"
    );
    shown.ui.set_hud_click_through(false);
    shown.ui.set_hud_click_through_bypass(false);
    shown.paint();

    // Auto-hiding Alert / Degraded Service dot:
    // 1) Slow service -> warning (level 1), expands right control reserve to 108 px.
    let alerts_opened = Rc::new(Cell::new(0usize));
    shown.ui.global::<Host>().on_open_alerts({
        let count = alerts_opened.clone();
        move || count.set(count.get() + 1)
    });
    let mut slow_probes = probes(true);
    slow_probes[0].latency_ms = 1200;
    view::show_services(&shown.ui, &slow_probes);
    assert!(shown.paint());
    assert_eq!(shown.ui.get_hud_alert_level(), 1);
    assert_eq!(shown.ui.get_caption_until(), 788.0 - 108.0);
    assert!(
        shown.ui.get_hud_alert_tip().as_str().contains("DEGRADED"),
        "unexpected tip: {}",
        shown.ui.get_hud_alert_tip()
    );
    // Repeating ``show_services`` in HUD mode with unchanged overall status
    // (even with different probe latency) skips hidden row rebuilds -> zero repaints.
    slow_probes[0].latency_ms = 1350;
    view::show_services(&shown.ui, &slow_probes);
    assert!(
        !shown.paint(),
        "HUD show_services with unchanged status should paint nothing"
    );

    // 2) Active critical alert -> critical red dot (level 2), hover shows tooltip
    // and hand cursor, click fires Host.open-alerts, and resolving clears over-link.
    let now = 1_700_000_600_000u64;
    let active_alert = EventsResponse {
        now_ms: now,
        active_count: 1,
        severity: "critical",
        snoozed_until_ms: None,
        events: vec![Incident {
            id: 1,
            metric: "memory".into(),
            target: String::new(),
            severity: AlertSeverity::Critical,
            active: true,
            started_ms: now - 90_000,
            resolved_ms: None,
            peak: 96.2,
            threshold: 95.0,
            unit: "%".into(),
            message: "Memory reached 96.2% (critical >= 95%)".into(),
            top_processes: Vec::new(),
        }],
    };
    view::show_alerts(&shown.ui, &active_alert);
    assert!(shown.paint());
    assert_eq!(shown.ui.get_hud_alert_level(), 2);
    // Dot sits inside the 20x20 pill right before Pin (x = 788 - 4 - 80 - 20 = 684..704).
    let has_red_dot =
        (684..704).any(|x| (8..28).any(|y| apart(shown.at(x as f32, y as f32), RED) < 35));
    assert!(
        has_red_dot,
        "critical red alert dot missing from HUD controls"
    );
    shown.save("compact-hud-alert-dot");

    shown.point(694.0, 18.0);
    assert!(
        shown.ui.get_over_link(),
        "alert dot should set over-link on hover"
    );
    shown.click(694.0, 18.0);
    assert_eq!(alerts_opened.get(), 1);

    // Park pointer on the alert dot and resolve both alerts and services:
    // ``over-link`` must clear immediately when the dot auto-hides.
    shown.point(694.0, 18.0);
    assert!(shown.ui.get_over_link());
    view::show_services(&shown.ui, &probes(true));
    view::show_alerts(
        &shown.ui,
        &EventsResponse {
            now_ms: now,
            active_count: 0,
            severity: "ok",
            snoozed_until_ms: None,
            events: Vec::new(),
        },
    );
    shown.paint();
    assert_eq!(shown.ui.get_hud_alert_level(), 0);
    assert_eq!(shown.ui.get_caption_until(), 788.0 - 84.0);
    assert!(
        !shown.ui.get_over_link(),
        "resolving alert while pointer sits over dot must clear over-link"
    );
}

#[test]
fn multi_gpu_drawer_switches_adapter_and_single_gpu_stays_unexpandable() {
    fn dual_gpu(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        let wave = f64::from(second % 12) / 12.0;
        let dgpu = Gpu {
            name: "NVIDIA GeForce RTX 4080".into(),
            usage: 42.0 + 20.0 * (wave * std::f64::consts::PI).sin(),
            temp: 64.0,
            mem: GpuMemory {
                total: 16.0,
                used: 6.4,
                free: 9.6,
                percent: 40.0,
            },
            power_watts: Some(215.0),
            fan_rpm: Some(1580),
        };
        let igpu = Gpu {
            name: "Intel UHD Graphics 770".into(),
            usage: 8.0 + 4.0 * wave,
            temp: 44.0,
            mem: GpuMemory {
                total: 2.0,
                used: 0.4,
                free: 1.6,
                percent: 20.0,
            },
            power_watts: None,
            fan_rpm: None,
        };
        s.gpus = vec![dgpu.clone(), igpu];
        s.gpu = Some(dgpu);
        s
    }

    // Single-GPU snapshot keeps the GPU card non-expandable (no chevron, no drawer).
    let single = Shown::new(420, 632, 1.0, true);
    assert_eq!(single.ui.get_gpu_count(), 1);
    assert_eq!(single.ui.get_gpu_adapters().row_count(), 0);

    // Multi-GPU snapshot makes the GPU card expandable, populates adapters only
    // when open, and lets clicks switch between #0 and #1.
    let mut shown = Shown::of(dual_gpu, 420, 740, 1.0, true);
    assert_eq!(shown.ui.get_gpu_count(), 2);
    assert_eq!(shown.ui.get_gpu_selected(), 0);
    assert_eq!(shown.ui.get_gpu_name().as_str(), "GeForce RTX 4080");
    assert_eq!(shown.ui.get_gpu_adapters().row_count(), 0);

    let opens = Rc::new(RefCell::new(Vec::new()));
    let selects = Rc::new(RefCell::new(Vec::new()));
    let ui_weak_open = shown.ui.as_weak();
    let ui_weak_sel = shown.ui.as_weak();
    let history_sel = shown.history.clone();
    let host = shown.ui.global::<Host>();
    host.on_set_gpu_adapters_open({
        let opens = opens.clone();
        move |v| {
            opens.borrow_mut().push(v);
            if v && let Some(ui) = ui_weak_open.upgrade() {
                view::show_gpu_adapters(&ui, &dual_gpu(59));
            }
        }
    });
    host.on_select_gpu({
        let selects = selects.clone();
        move |idx| {
            selects.borrow_mut().push(idx);
            history_sel
                .borrow_mut()
                .set_selected_gpu(idx.max(0) as usize);
            if let Some(ui) = ui_weak_sel.upgrade() {
                view::show_gpu(&ui, &dual_gpu(59));
                view::redraw_sparklines(&ui);
            }
        }
    });

    // GPU card header sits under Platform (46+6), TrendBar (22+6) and CPU (46+6).
    let gpu_y = 33.0 + 8.0 + 46.0 + 6.0 + TREND_BAR + 46.0 + 6.0 + 23.0;
    shown.point(200.0, gpu_y);
    assert!(shown.ui.get_over_link());
    shown.click(200.0, gpu_y);
    assert!(shown.ui.get_gpu_adapters_open());
    assert_eq!(*opens.borrow(), vec![true]);
    assert_eq!(shown.ui.get_gpu_adapters().row_count(), 2);
    assert!(shown.ui.get_gpu_adapters().row_data(0).unwrap().selected);
    shown.save("compact-multi-gpu-dark");

    // Click row #1 (second adapter in the drawer) to switch active GPU & sparkline.
    let before_switch = shown.frame.pixels.clone();
    shown.click(200.0, gpu_y + 23.0 + 44.0 + 20.0);
    assert_eq!(*selects.borrow(), vec![1]);
    assert_eq!(shown.ui.get_gpu_selected(), 1);
    assert_eq!(shown.ui.get_gpu_name().as_str(), "UHD Graphics 770");
    assert!(shown.ui.get_gpu_adapters().row_data(1).unwrap().selected);
    assert_ne!(before_switch, shown.frame.pixels);

    // Light preview of the expanded multi-GPU drawer.
    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-multi-gpu-light");
    shown.ui.global::<Theme>().set_dark(true);
    shown.paint();

    // Collapsing resets over-link and hides the drawer cleanly.
    shown.click(200.0, gpu_y);
    assert!(!shown.ui.get_gpu_adapters_open());
    assert!(!shown.ui.get_over_link());
}

#[test]
fn expandable_disk_io_memory_slots_and_cpu_temp_source_render_cleanly() {
    fn rich_telemetry(second: u32) -> Snapshot {
        let mut s = with_more_disks(second);
        s.cpu.per_core = vec![18.0, 42.0, 64.0, 29.0, 12.0, 81.0, 35.0, 15.0];
        s.cpu.temp_source = Some("HWiNFO".into());
        s.mem.kind = "DDR5".into();
        s.mem.manufacturer = "G.Skill".into();
        s.mem.speed_mts = Some(6000);
        s.mem.slots_used = Some(2);
        s.mem.slots_total = Some(4);
        s.mem.swap_total = 16.0;
        s.mem.swap_used = 13.6;
        s.mem.swap_percent = 85.0;
        if let Some(first) = s.disks.first_mut() {
            first.temp = Some(41.0);
            first.io = Some(DiskIo {
                read_bytes_per_sec: 48 * 1024 * 1024,
                write_bytes_per_sec: 12 * 1024 * 1024,
                read_iops: 14_200,
                write_iops: 640,
                busy_percent: Some(46.0),
                avg_await_ms: Some(1.4),
                queue_depth: Some(6),
            });
        }
        s
    }

    let mut shown = Shown::of(rich_telemetry, 420, 860, 1.0, true);
    // Memory shows SMBIOS DIMM slots and warning-banded swap utilisation.
    assert_eq!(shown.ui.get_memory_slots().as_str(), "2/4 slots");
    assert_eq!(shown.ui.get_memory_swap().as_str(), "swap 13.6 GiB (85%)");
    assert_eq!(
        shown.ui.get_memory_swap_band(),
        crate::native::ui::ReadingBand::Warning
    );
    assert_eq!(shown.ui.get_cpu_temp_source().as_str(), "HWiNFO");

    // Collapsed Disk cards leave I/O drawer fields empty (zero collapsed overhead).
    let d0 = shown.ui.get_disks().row_data(0).unwrap();
    assert!(d0.expandable);
    assert!(!d0.expanded);
    assert_eq!(d0.read_rate.as_str(), "");

    let toggled_keys = Rc::new(RefCell::new(Vec::<String>::new()));
    let expanded_set = Rc::new(RefCell::new(Vec::<String>::new()));
    let ui_weak = shown.ui.as_weak();
    shown.ui.global::<Host>().on_toggle_disk_open({
        let toggled_keys = toggled_keys.clone();
        let expanded_set = expanded_set.clone();
        move |key| {
            let key = key.to_string();
            toggled_keys.borrow_mut().push(key.clone());
            {
                let mut list = expanded_set.borrow_mut();
                if let Some(pos) = list.iter().position(|k| k == &key) {
                    list.remove(pos);
                } else {
                    list.push(key);
                }
            }
            if let Some(ui) = ui_weak.upgrade() {
                view::show_disks(&ui, &rich_telemetry(59), &expanded_set.borrow());
            }
        }
    });

    // Expand CPU drawer (shows cores + "Temp sensor · HWiNFO" footer) and click first Disk card.
    let first_disk_y = MEMORY_BAR_Y + GPU_CARD + DISK_CARD - 22.0;
    let before_disk = shown.frame.pixels.clone();
    shown.click(200.0, first_disk_y);
    assert_eq!(*toggled_keys.borrow(), vec!["C:\\".to_string()]);
    let d0_open = shown.ui.get_disks().row_data(0).unwrap();
    assert!(d0_open.expanded);
    assert!(d0_open.has_io);
    assert_eq!(d0_open.fstype.as_str(), "NTFS");
    assert_eq!(d0_open.read_rate.as_str(), "48.00 MB/s");
    assert_eq!(d0_open.write_rate.as_str(), "12.00 MB/s");
    assert_eq!(d0_open.iops.as_str(), "14.2k R · 640 W");
    assert_eq!(d0_open.await_ms.as_str(), "1.4 ms");
    assert_eq!(d0_open.queue_depth.as_str(), "6");
    assert_ne!(before_disk, shown.frame.pixels);

    shown.ui.set_cpu_cores_open(true);
    view::show_cpu_cores(&shown.ui, &rich_telemetry(59));
    shown.paint();
    shown.save("compact-disk-expanded-dark");

    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-disk-expanded-light");

    // Re-feeding identical expanded state paints nothing (zero-repaint invariant).
    view::show_with_disks(&shown.ui, &rich_telemetry(59), &expanded_set.borrow());
    assert!(!shown.paint());
}

#[test]
fn services_tls_badges_uptime_and_manual_recheck_button_work_cleanly() {
    use std::cell::Cell;

    let rich_probes = vec![
        ProbeResult {
            name: "versyx.digital".into(),
            url: "https://versyx.digital/".into(),
            ok: true,
            status_code: Some(200),
            expected_status: None,
            latency_ms: 42,
            error: None,
            tls_expiry_days: Some(68), // healthy -> omitted
            uptime_percent: Some(100.0),
            history_ms: Vec::new(),
        },
        ProbeResult {
            name: "auth.example.com".into(),
            url: "https://auth.example.com/".into(),
            ok: true,
            status_code: Some(200),
            expected_status: None,
            latency_ms: 85,
            error: None,
            tls_expiry_days: Some(10), // <= 14 d warning -> auto-surfaces when collapsed
            uptime_percent: Some(98.3),
            history_ms: Vec::new(),
        },
        ProbeResult {
            name: "legacy.example.com".into(),
            url: "https://legacy.example.com/".into(),
            ok: true,
            status_code: Some(200),
            expected_status: None,
            latency_ms: 64,
            error: None,
            tls_expiry_days: Some(2), // <= 3 d critical
            uptime_percent: Some(85.0),
            history_ms: Vec::new(),
        },
        ProbeResult {
            name: "api.internal".into(),
            url: "https://api.internal/health".into(),
            ok: false,
            status_code: Some(302),
            expected_status: Some("200".into()),
            latency_ms: 38,
            error: Some("expected 200".into()),
            tls_expiry_days: None,
            uptime_percent: Some(91.2),
            history_ms: Vec::new(),
        },
        ProbeResult {
            name: "db.internal".into(),
            url: "tcp://10.0.0.10:5432".into(),
            ok: false,
            status_code: None,
            expected_status: None,
            latency_ms: 5000,
            error: Some("connection timed out".into()),
            tls_expiry_days: None,
            uptime_percent: Some(62.5),
            history_ms: Vec::new(),
        },
    ];

    let mut shown = Shown::new(420, 808, 1.0, true);
    let rechecks = Rc::new(Cell::new(0usize));
    shown.ui.global::<Host>().on_recheck_services({
        let rechecks = rechecks.clone();
        move || rechecks.set(rechecks.get() + 1)
    });

    // Collapsed Services auto-surfaces expiring TLS rows + offline row while
    // hiding the healthy 68-day cert row.
    view::show_services(&shown.ui, &rich_probes);
    shown.paint();
    assert!(!shown.ui.get_services_open());
    let r0 = shown.ui.get_services().row_data(0).unwrap();
    assert_eq!(r0.tls_label.as_str(), "");
    assert_eq!(r0.uptime.as_str(), "100%");
    let r1 = shown.ui.get_services().row_data(1).unwrap();
    assert_eq!(r1.tls_label.as_str(), "TLS 10d");
    assert_eq!(r1.tls_level, 1);
    assert_eq!(r1.uptime.as_str(), "98.3%");
    assert_eq!(r1.uptime_level, 1);
    let r2 = shown.ui.get_services().row_data(2).unwrap();
    assert_eq!(r2.tls_label.as_str(), "TLS 2d");
    assert_eq!(r2.tls_level, 2);
    assert_eq!(r2.uptime.as_str(), "85.0%");
    assert_eq!(r2.uptime_level, 2);
    let r3 = shown.ui.get_services().row_data(3).unwrap();
    assert_eq!(r3.code.as_str(), "302");
    assert_eq!(r3.detail.as_str(), "expected 200");
    assert_eq!(r3.status, 3);
    let r4 = shown.ui.get_services().row_data(4).unwrap();
    assert_eq!(r4.code.as_str(), "TCP");
    assert_eq!(r4.uptime.as_str(), "62.5%");

    // Clicking the header Recheck pill triggers Host.recheck-services without
    // toggling services-open. Services header y sits just above Processes.
    let services_header_y = PROCESS_ROWS_Y - 22.0 - 34.0 - 6.0 - 17.0;
    shown.click(358.0, services_header_y);
    assert_eq!(rechecks.get(), 1);
    assert!(!shown.ui.get_services_open());

    // While services-checking is true, hovering/clicking the Recheck button is
    // disabled and clears over-link cleanly.
    shown.point(358.0, services_header_y);
    assert!(shown.ui.get_over_link());
    shown.ui.set_services_checking(true);
    shown.paint();
    assert!(!shown.ui.get_over_link());
    shown.click(358.0, services_header_y);
    assert_eq!(rechecks.get(), 1);
    shown.ui.set_services_checking(false);

    // Expand Services and save dark, light, and narrow 360 px previews.
    shown.ui.set_services_open(true);
    shown.paint();
    shown.save("compact-services-badges-dark");

    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-services-badges-light");

    let mut narrow = Shown::new(360, 768, 1.0, true);
    narrow.ui.set_services_open(true);
    view::show_services(&narrow.ui, &rich_probes);
    narrow.paint();
    narrow.save("compact-services-badges-narrow");
}

#[test]
fn sparkline_span_selector_temps_toggle_and_sensor_fallbacks_work_cleanly() {
    use crate::config::SparkSpan as ConfigSparkSpan;
    use crate::history::{CAPACITY, HistoryStore};

    fn thermal_wave(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        let phase = f64::from(second) * 0.08;
        s.cpu.usage = 15.0 + 40.0 * (phase * 0.5).sin().abs();
        s.cpu.temp = 44.0 + 28.0 * (phase * 0.25).sin().abs();
        if let Some(gpu) = s.gpu.as_mut() {
            gpu.usage = 20.0 + 50.0 * (phase * 0.35).cos().abs();
            gpu.temp = 48.0 + 26.0 * (phase * 0.2).cos().abs();
        }
        s
    }

    // Seed a full 900-sample (15 m) store so 1m / 5m / 15m each show distinct curves.
    let store = HistoryStore::with_capacity(CAPACITY);
    for sec in 0..CAPACITY as u32 {
        let mut s = thermal_wave(sec);
        // Distinct peak in the older 15 m range so switching spans alters scale & curve.
        if sec == 200 {
            s.cpu.usage = 96.0;
        }
        if sec == 720 {
            s.cpu.usage = 78.0;
        }
        store.record_at(1_700_000_000_000 + u64::from(sec) * 1_000, &s);
    }

    let mut shown = Shown::of(thermal_wave, 420, 660, 1.0, true);
    let latest = thermal_wave(CAPACITY as u32 - 1);
    assert!(
        shown
            .history
            .borrow_mut()
            .seed(&store.tail(CAPACITY), &latest)
    );
    view::show(&shown.ui, &latest);
    view::sync_spark_state(&shown.ui, &shown.history.borrow());
    view::redraw_sparklines(&shown.ui);
    shown.paint();

    assert!(shown.ui.get_has_temp_history());
    assert!(shown.ui.get_cpu_has_temp_series());
    assert!(shown.ui.get_gpu_has_temp_series());
    assert_eq!(shown.ui.get_spark_span(), SparkSpan::OneMinute);
    assert!(!shown.ui.get_spark_temps());

    let spans = Rc::new(RefCell::new(Vec::new()));
    let temps_log = Rc::new(RefCell::new(Vec::new()));
    let ui_weak_span = shown.ui.as_weak();
    let history_span = shown.history.clone();
    let host = shown.ui.global::<Host>();
    host.on_set_spark_span({
        let log = spans.clone();
        move |s| {
            log.borrow_mut().push(s);
            history_span
                .borrow_mut()
                .set_span(view::ui_to_config_spark_span(s));
            if let Some(ui) = ui_weak_span.upgrade() {
                view::sync_spark_state(&ui, &history_span.borrow());
                view::redraw_sparklines(&ui);
            }
        }
    });
    let ui_weak_temps = shown.ui.as_weak();
    host.on_set_spark_temps({
        let log = temps_log.clone();
        move |t| {
            log.borrow_mut().push(t);
            if let Some(ui) = ui_weak_temps.upgrade() {
                view::redraw_sparklines(&ui);
            }
        }
    });

    // TrendBar sits below Platform (33 + 8 + 46 + 6 = 93..115 px; mid y = 104).
    // Right-most pill is [1m | 5m | 15m] ending at x = 412.
    let bar_y = 33.0 + 8.0 + 46.0 + 6.0 + 11.0;
    let frame_1m = shown.frame.pixels.clone();

    // Click "15m" chip (rightmost chip near x = 396).
    shown.click(396.0, bar_y);
    assert_eq!(shown.ui.get_spark_span(), SparkSpan::FifteenMinutes);
    assert_eq!(*spans.borrow(), vec![SparkSpan::FifteenMinutes]);
    assert_eq!(
        shown.history.borrow().slots(),
        ConfigSparkSpan::FifteenMinutes.points()
    );
    assert_ne!(frame_1m, shown.frame.pixels);
    shown.save("compact-spark-15m-dark");

    // Click "5m" chip (middle chip near x = 368).
    let frame_15m = shown.frame.pixels.clone();
    shown.click(368.0, bar_y);
    assert_eq!(shown.ui.get_spark_span(), SparkSpan::FiveMinutes);
    assert_eq!(
        *spans.borrow(),
        vec![SparkSpan::FifteenMinutes, SparkSpan::FiveMinutes]
    );
    assert_ne!(frame_15m, shown.frame.pixels);

    // Click "Temps" chip inside [Load | Temps] pill (just left of the span pill, near x = 304).
    let frame_load = shown.frame.pixels.clone();
    shown.click(304.0, bar_y);
    assert!(shown.ui.get_spark_temps());
    assert_eq!(*temps_log.borrow(), vec![true]);
    assert_ne!(frame_load, shown.frame.pixels);
    shown.save("compact-spark-temps-dark");

    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-spark-temps-light");
    shown.ui.global::<Theme>().set_dark(true);
    shown.paint();

    // Single-sensor fallback: CPU has temps, GPU has no temp sensor -> Temps toggle
    // stays available and GPU falls back cleanly to its Load curve instead of blank.
    fn cpu_temp_only(second: u32) -> Snapshot {
        let mut s = thermal_wave(second);
        if let Some(gpu) = s.gpu.as_mut() {
            gpu.temp = 0.0;
        }
        s
    }
    let mut partial = Shown::of(cpu_temp_only, 420, 660, 1.0, true);
    assert!(partial.ui.get_has_temp_history());
    assert!(partial.ui.get_cpu_has_temp_series());
    assert!(!partial.ui.get_gpu_has_temp_series());
    partial.ui.set_spark_temps(true);
    partial.paint();
    // GPU sparkline still paints violet pixels (Load fallback, never blank).
    let gpu_spark_y0 = (33.0 + 8.0 + 46.0 + 6.0 + TREND_BAR + 46.0 + 6.0 + 10.0) as u32;
    let has_gpu_line = (236..332).any(|x| {
        (gpu_spark_y0..gpu_spark_y0 + 26)
            .any(|y| apart(partial.at(x as f32, y as f32), VIOLET) < 55)
    });
    assert!(
        has_gpu_line,
        "GPU should fall back to Load sparkline when GPU has no temp sensor"
    );

    // No temperature sensors anywhere -> hides [Load | Temps] toggle and clears over-link.
    fn no_temps(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        s.cpu.temp = 0.0;
        if let Some(gpu) = s.gpu.as_mut() {
            gpu.temp = 0.0;
        }
        s
    }
    let no_sensor = Shown::of(no_temps, 420, 660, 1.0, true);
    assert!(!no_sensor.ui.get_has_temp_history());
    assert!(!no_sensor.ui.get_cpu_has_temp_series());
    assert!(!no_sensor.ui.get_gpu_has_temp_series());
}

#[test]
fn sparkline_hover_crosshair_floating_pill_and_clear_transitions_work_cleanly() {
    let mut shown = Shown::new(420, 660, 1.0, true);
    let baseline = shown.frame.pixels.clone();
    // Zero idle repaints while unhovered.
    assert!(!shown.paint());

    // CPU sparkline sits inside the CPU card (y = 121..167, spark-box y = 131..157, x ~ 240..335).
    let cpu_spark_y = 33.0 + 8.0 + 46.0 + 6.0 + TREND_BAR + 23.0;
    let cpu_spark_x = 285.0;
    shown.point(cpu_spark_x, cpu_spark_y);
    assert_ne!(
        shown.frame.pixels, baseline,
        "hovering CPU sparkline should paint crosshair, dot, and readout pill"
    );
    // Floating pill renders above CPU sparkline (y = 131 - 24 = 107..127) inside 8 px outer margins.
    let pill_painted = (107..127).any(|row| {
        let start = row * 420;
        shown.frame.pixels[start + 8..start + 412] != baseline[start + 8..start + 412]
    });
    assert!(
        pill_painted,
        "floating readout pill did not paint above CPU sparkline"
    );
    for row in 107..127 {
        let start = row * 420;
        assert_eq!(
            shown.frame.pixels[start..start + 8],
            baseline[start..start + 8],
            "sparkline pill breached left 8 px margin on row {row}"
        );
        assert_eq!(
            shown.frame.pixels[start + 412..start + 420],
            baseline[start + 412..start + 420],
            "sparkline pill breached right 8 px margin on row {row}"
        );
    }
    shown.save("compact-spark-hover-dark");

    // Verify Charts.cursor and Charts.inspect across CPU Load, CPU Temps, Disk, and Network (dual-dot).
    let charts = shown.ui.global::<Charts>();
    let rev = charts.get_revision();
    let cpu_cur = charts.invoke_cursor(0, -1, rev, 96.0, 26.0, 0.5);
    assert!(cpu_cur.valid && !cpu_cur.has_y2);
    let cpu_readout = charts.invoke_inspect(0, -1, rev, 0.5);
    assert!(
        cpu_readout.as_str().starts_with("CPU ") && cpu_readout.as_str().contains("peak "),
        "{cpu_readout}"
    );
    let cpu_temp_readout = charts.invoke_inspect(6, -1, rev, 0.5);
    assert!(
        cpu_temp_readout.as_str().contains(" °C ("),
        "{cpu_temp_readout}"
    );
    let disk_readout = charts.invoke_inspect(100, -1, rev, 0.5);
    assert!(
        disk_readout.as_str().starts_with("C: ") && disk_readout.as_str().contains("peak "),
        "{disk_readout}"
    );
    let net_cur = charts.invoke_cursor(4, 3, rev, 150.0, 26.0, 0.5);
    assert!(
        net_cur.valid && net_cur.has_y2,
        "Network sparkline cursor should expose both RX and TX dots"
    );
    let net_readout = charts.invoke_inspect(4, 3, rev, 0.5);
    assert!(
        net_readout.as_str().contains("↓ ") && net_readout.as_str().contains("↑ "),
        "{net_readout}"
    );

    // Light theme preview with sparkline hover active.
    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-spark-hover-light");
    shown.ui.global::<Theme>().set_dark(true);
    shown.paint();

    // PointerExited clears crosshair and floating readout pill cleanly.
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    let mut diff_count = 0usize;
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (usize::MAX, 0, usize::MAX, 0);
    let (mut max_exit_diff, mut sample) = (0u8, String::new());
    for (idx, (a, b)) in shown.frame.pixels.iter().zip(baseline.iter()).enumerate() {
        let d = apart(a.rgb(), b.rgb());
        if d > 2 {
            diff_count += 1;
            let (x, y) = (idx % 420, idx / 420);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        if d > max_exit_diff {
            max_exit_diff = d;
            sample = format!(
                "({},{}) got={:?} exp={:?}",
                idx % 420,
                idx / 420,
                a.rgb(),
                b.rgb()
            );
        }
    }
    assert!(
        max_exit_diff <= 2,
        "sparkline hover left {diff_count} stale px in x={min_x}..={max_x}, y={min_y}..={max_y} (max diff {max_exit_diff} at {sample})"
    );

    // ``forget_pointer()`` clears active sparkline hover state too.
    shown.point(cpu_spark_x, cpu_spark_y);
    assert_ne!(shown.frame.pixels, baseline);
    shown.ui.invoke_forget_pointer();
    shown.paint();
    let max_forget_diff = shown
        .frame
        .pixels
        .iter()
        .zip(baseline.iter())
        .map(|(a, b)| apart(a.rgb(), b.rgb()))
        .max()
        .unwrap_or(0);
    assert!(
        max_forget_diff <= 2,
        "forget_pointer did not clear sparkline hover (max diff {max_forget_diff})"
    );

    // Scrolling clears active sparkline hover pill immediately.
    let mut scrollable = Shown::new(420, 420, 1.0, true);
    scrollable.point(cpu_spark_x, cpu_spark_y);
    scrollable.ui.invoke_scroll_by(48.0);
    scrollable.paint();
    let scrolled_after_hover = scrollable.frame.pixels.clone();
    scrollable.surface.send(WindowEvent::PointerExited);
    scrollable.paint();
    let scroll_diff = scrollable
        .frame
        .pixels
        .iter()
        .zip(scrolled_after_hover.iter())
        .map(|(a, b)| apart(a.rgb(), b.rgb()))
        .max()
        .unwrap_or(0);
    assert!(
        scroll_diff <= 2,
        "sparkline hover pill persisted after scroll (max diff {scroll_diff})"
    );

    // Entering HUD mode clears sparkline hover cleanly.
    shown.point(cpu_spark_x, cpu_spark_y);
    shown.ui.set_hud(true);
    shown.paint();
    shown.ui.set_hud(false);
    shown.surface.send(WindowEvent::PointerExited);
    shown.paint();
    let max_hud_diff = shown
        .frame
        .pixels
        .iter()
        .zip(baseline.iter())
        .map(|(a, b)| apart(a.rgb(), b.rgb()))
        .max()
        .unwrap_or(0);
    assert!(
        max_hud_diff <= 2,
        "HUD round-trip left stale sparkline hover (max diff {max_hud_diff})"
    );

    // Narrow 360 px window keeps the hovered readout pill inside 8 px margins.
    let mut narrow = Shown::new(360, 620, 1.0, true);
    let narrow_baseline = narrow.frame.pixels.clone();
    narrow.point(240.0, cpu_spark_y);
    for row in 107..127 {
        let start = row * 360;
        assert_eq!(
            narrow.frame.pixels[start..start + 8],
            narrow_baseline[start..start + 8],
            "narrow sparkline pill breached left margin on row {row}"
        );
        assert_eq!(
            narrow.frame.pixels[start + 352..start + 360],
            narrow_baseline[start + 352..start + 360],
            "narrow sparkline pill breached right margin on row {row}"
        );
    }

    // 150% HiDPI sparkline hover preview.
    let mut hidpi = Shown::new(420, 660, 1.5, true);
    hidpi.point(cpu_spark_x, cpu_spark_y);
    hidpi.save("compact-spark-hover-150");
    assert_eq!((hidpi.frame.width, hidpi.frame.height), (630, 990));
}

#[test]
fn card_visibility_secondary_drives_summary_and_content_height() {
    use crate::native::ui::ReadingBand;

    // Multi-drive host (3 disks: C:, D: Games, E: Backup) with secondary drives collapsed.
    let mut shown = Shown::of(with_more_disks, 420, 760, 1.0, true);
    let full_h = shown.ui.get_compact_content_height();
    assert_eq!(shown.ui.get_disks().row_count(), 3);
    assert_eq!(shown.ui.get_secondary_disks_count(), 0);

    // Collapsing secondary drives keeps C: as the sole full Disk card and
    // groups D: + E: into the expandable OTHER DRIVES summary row.
    shown.ui.set_collapse_secondary_disks(true);
    let snap = with_more_disks(0);
    view::show(&shown.ui, &snap);
    shown.paint();
    assert_eq!(shown.ui.get_disks().row_count(), 1);
    assert_eq!(shown.ui.get_secondary_disks_count(), 2);
    assert_eq!(shown.ui.get_secondary_disks().row_count(), 0);
    assert_eq!(shown.ui.get_secondary_disks_band(), ReadingBand::Warning);
    let collapsed_h = shown.ui.get_compact_content_height();
    assert!(
        collapsed_h < full_h - 40.0,
        "collapsing 2 secondary drives into 1 summary card should shrink height ({collapsed_h} vs {full_h})"
    );
    shown.save("compact-secondary-drives-collapsed");

    // Expanding OTHER DRIVES populates the secondary drive rows lazily and grows content height.
    shown.ui.set_secondary_disks_open(true);
    view::show_secondary_disks(&shown.ui, &snap);
    shown.paint();
    assert_eq!(shown.ui.get_secondary_disks().row_count(), 2);
    let expanded_h = shown.ui.get_compact_content_height();
    assert!(
        expanded_h > collapsed_h + 60.0,
        "expanding OTHER DRIVES drawer should increase compact_content_height ({expanded_h} vs {collapsed_h})"
    );
    shown.save("compact-secondary-drives-expanded");

    // Hiding Platform, Services and Top Processes shrinks content height markedly.
    shown.ui.set_show_platform(false);
    shown.ui.set_show_services(false);
    shown.ui.set_show_processes(false);
    shown.paint();
    let trimmed_h = shown.ui.get_compact_content_height();
    assert!(
        trimmed_h < collapsed_h - 150.0,
        "hiding Platform/Services/Processes should shrink content height ({trimmed_h} vs {collapsed_h})"
    );
    shown.save("compact-cards-customised");

    // Hiding all cards renders the fallback empty state with clickable Show all cards.
    shown.ui.set_show_cpu(false);
    shown.ui.set_show_gpu(false);
    shown.ui.set_show_memory(false);
    shown.ui.set_show_disks(false);
    shown.ui.set_show_network(false);
    shown.ui.set_show_battery(false);
    shown.paint();
    let empty_h = shown.ui.get_compact_content_height();
    assert!(
        empty_h < 150.0,
        "empty-state card height should be compact, got {empty_h}"
    );
    shown.save("compact-all-cards-hidden");

    let restored = Rc::new(std::cell::Cell::new(false));
    shown.ui.global::<Host>().on_show_all_cards({
        let restored = restored.clone();
        move || restored.set(true)
    });
    // Button sits centred horizontally in the empty-state card (~y = 95).
    shown.click(210.0, 95.0);
    assert!(
        restored.get(),
        "clicking Show all cards should fire Host.show-all-cards"
    );
}

#[test]
fn title_bar_theme_button_cycles_dark_light_auto_and_renders_distinct_icons() {
    use crate::native::ui::ThemeMode;

    let mut shown = Shown::new(420, 420, 1.0, true);
    let requested = Rc::new(RefCell::new(Vec::<ThemeMode>::new()));
    shown.ui.global::<Host>().on_set_theme_mode({
        let requested = requested.clone();
        move |mode| requested.borrow_mut().push(mode)
    });

    // TitleBar theme button sits at x = width - 139 = 281, y = 16.
    let btn_x = 420.0 - 139.0;
    let btn_y = 16.0;

    // Starting in Dark -> click emits Light.
    shown.ui.set_theme_mode(ThemeMode::Dark);
    shown.ui.global::<Theme>().set_dark(true);
    shown.paint();
    let dark_bar = shown.frame.pixels[..32 * 420].to_vec();
    shown.click(btn_x, btn_y);

    // Switch to Light -> distinct sun glyph -> click emits Auto.
    shown.ui.set_theme_mode(ThemeMode::Light);
    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    let light_bar = shown.frame.pixels[..32 * 420].to_vec();
    assert_ne!(
        dark_bar, light_bar,
        "Light theme button icon should differ from Dark"
    );
    shown.save("compact-theme-light");
    shown.click(btn_x, btn_y);

    // Switch to Auto (Dark) -> violet circle-half-stroke pill -> click emits Dark.
    shown.ui.set_theme_mode(ThemeMode::Auto);
    shown.ui.global::<Theme>().set_dark(true);
    shown.paint();
    let auto_bar = shown.frame.pixels[..32 * 420].to_vec();
    assert_ne!(
        dark_bar, auto_bar,
        "Auto theme button icon should differ from Dark"
    );
    assert_ne!(
        light_bar, auto_bar,
        "Auto theme button icon should differ from Light"
    );
    shown.save("compact-theme-auto-dark");
    shown.click(btn_x, btn_y);

    // Auto (Light) renders the light page beneath the violet Auto pill.
    shown.ui.global::<Theme>().set_dark(false);
    shown.paint();
    shown.save("compact-theme-auto-light");

    assert_eq!(
        *requested.borrow(),
        vec![ThemeMode::Light, ThemeMode::Auto, ThemeMode::Dark]
    );
}

#[test]
fn fahrenheit_display_converts_cards_hud_and_sparklines_while_keeping_celsius_bands() {
    use crate::config::TempUnit as ConfigTempUnit;
    use crate::native::ui::{ReadingBand, TempUnit as UiTempUnit};

    fn hot_machine(second: u32) -> Snapshot {
        let mut s = snapshot(second);
        // 80 °C CPU -> Warning (>= 75 °C), 176 °F.
        // 94 °C GPU -> Critical (>= 92 °C), 201 °F.
        // 58 °C Drive -> Warning (>= 55 °C), 136 °F.
        s.cpu.temp = 80.0;
        if let Some(gpu) = s.gpu.as_mut() {
            gpu.temp = 94.0;
        }
        if let Some(first) = s.disks.first_mut() {
            first.temp = Some(58.0);
        }
        s
    }

    let mut shown = Shown::of(hot_machine, 420, 660, 1.0, true);
    shown.ui.set_temp_unit(UiTempUnit::Fahrenheit);
    shown
        .history
        .borrow_mut()
        .set_temp_unit(ConfigTempUnit::Fahrenheit);
    shown.ui.set_spark_temps(true);
    let snap = hot_machine(60);
    view::show(&shown.ui, &snap);
    view::redraw_sparklines(&shown.ui);
    shown.paint();
    shown.save("compact-fahrenheit");

    assert_eq!(shown.ui.get_cpu_temperature().as_str(), "176 °F");
    assert_eq!(shown.ui.get_cpu_temperature_band(), ReadingBand::Warning);
    assert_eq!(shown.ui.get_hud_cpu_temp().as_str(), "176°F");
    assert_eq!(shown.ui.get_gpu_temperature().as_str(), "201 °F");
    assert_eq!(shown.ui.get_gpu_temperature_band(), ReadingBand::Critical);
    assert_eq!(shown.ui.get_hud_gpu_temp().as_str(), "201°F");
    let first_disk = shown.ui.get_disks().row_data(0).expect("primary disk");
    assert_eq!(first_disk.temp.as_str(), "136 °F");
    assert_eq!(first_disk.temp_band, ReadingBand::Warning);

    // Sparkline inspection pill formats in °F too.
    let tip = shown.ui.global::<Charts>().invoke_inspect(6, -1, 0, 1.0);
    assert!(tip.as_str().contains("176 °F ("), "{tip}");

    // HUD strip in Fahrenheit renders cleanly at its wider default width (644 px for GPU+temps+net+disk).
    let mut hud = Shown::of(hot_machine, 644, 36, 1.0, true);
    hud.ui.set_temp_unit(UiTempUnit::Fahrenheit);
    hud.ui.set_hud(true);
    hud.ui.set_hud_show_temps(true);
    hud.ui.set_hud_show_net(true);
    hud.ui.set_hud_show_disk(true);
    view::show(&hud.ui, &snap);
    hud.paint();
    hud.save("compact-hud-fahrenheit");
    assert_eq!(hud.ui.get_hud_cpu_temp().as_str(), "176°F");
    assert_eq!(hud.ui.get_hud_gpu_temp().as_str(), "201°F");
}
