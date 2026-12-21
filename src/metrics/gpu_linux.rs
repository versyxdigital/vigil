//! Graphics cards on Linux: DRM sysfs (``/sys/class/drm/card*/device``)
//! merged with the optional NVIDIA NVML reader (``gpu_nvidia_linux.rs``).
//!
//! DRM sysfs reads:
//! - ``gpu_busy_percent``: how busy the card is
//! - ``mem_info_vram_total`` and ``mem_info_vram_used``: its memory, bytes
//! - ``hwmon/hwmon*/temp1_input``: its temperature, thousandths of a °C
//!
//! Today that covers AMD (``amdgpu``) cards directly via plain sysfs files
//! (no root), while NVIDIA cards are polled on a dedicated background thread
//! via ``dlopen("libnvidia-ml.so.1")`` (respecting kernel runtime suspend).
//! Intel's kernel drivers publish no utilisation percentage here yet.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::gpu::memory;
use super::gpu_nvidia_linux;
use crate::snapshot::Gpu;

const CARDS: &str = "/sys/class/drm";
/// Where distributions keep the list of what each PCI device is called.
const PCI_IDS: [&str; 2] = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"];

pub struct Reader {
    cards: PathBuf,
    /// Cached device names keyed by sysfs device path so ``pci.ids`` is
    /// searched at most once per card.
    named: HashMap<PathBuf, String>,
    /// Optional NVIDIA NVML background reader (dormant on non-NVIDIA hosts).
    nvidia: Option<gpu_nvidia_linux::Reader>,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            cards: PathBuf::from(CARDS),
            named: HashMap::new(),
            nvidia: Some(gpu_nvidia_linux::Reader::start()),
        }
    }

    #[cfg(test)]
    fn over(cards: &Path) -> Self {
        Self {
            cards: cards.to_path_buf(),
            named: HashMap::new(),
            nvidia: None,
        }
    }

    /// Every readable graphics card on Linux (DRM sysfs + optional NVML),
    /// ordered by total video memory descending, then card number ascending.
    pub fn read_all(&mut self) -> Vec<Gpu> {
        let mut entries: Vec<(u64, u32, Gpu)> = Vec::new();

        if let Ok(rd) = fs::read_dir(&self.cards) {
            let drm_cards = rd.flatten().filter_map(|entry| {
                let card = card_number(&entry.file_name().to_string_lossy())?;
                let device = entry.path().join("device");
                if !device.join("gpu_busy_percent").exists() {
                    return None;
                }
                let total = number(&device.join("mem_info_vram_total")).unwrap_or(0);
                Some((card, device, total))
            });

            for (card, device, total) in drm_cards {
                let name = self
                    .named
                    .entry(device.clone())
                    .or_insert_with(|| name_of(&device))
                    .clone();

                // A card the kernel has powered down (a laptop's second one) is
                // left asleep: reading its figures would wake it.
                let asleep = fs::read_to_string(device.join("power/runtime_status"))
                    .is_ok_and(|status| status.trim() == "suspended");
                let gpu = if asleep {
                    Gpu {
                        name,
                        usage: 0.0,
                        temp: 0.0,
                        mem: memory(total, 0),
                        power_watts: None,
                        fan_rpm: None,
                    }
                } else {
                    let Some(busy) = number(&device.join("gpu_busy_percent")) else {
                        continue;
                    };
                    let (temp, power_watts, fan_rpm) = hwmon_sensors(&device);
                    Gpu {
                        name,
                        usage: busy.min(100) as f64,
                        temp: temp.unwrap_or(0.0),
                        mem: memory(
                            total,
                            number(&device.join("mem_info_vram_used")).unwrap_or(0),
                        ),
                        power_watts,
                        fan_rpm,
                    }
                };
                entries.push((total, card, gpu));
            }
        }

        if let Some(nvidia) = &self.nvidia {
            for (idx, gpu) in nvidia.read_all().into_iter().enumerate() {
                let approx_bytes = (gpu.mem.total * (1024.0_f64.powi(3))) as u64;
                entries.push((approx_bytes, u32::MAX / 2 + idx as u32, gpu));
            }
        }

        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        entries.into_iter().map(|(_, _, gpu)| gpu).collect()
    }

    /// The card with the most memory, of those that say how busy they are.
    #[cfg(test)]
    pub fn read(&mut self) -> Option<Gpu> {
        self.read_all().into_iter().next()
    }
}

/// The number of a card: 0 for ``card0``, and none for ``card0-DP-1``
/// (one of its outputs) or ``renderD128``.
fn card_number(name: &str) -> Option<u32> {
    name.strip_prefix("card")
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))?
        .parse()
        .ok()
}

fn number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Reads the card's temperature (°C), power draw (W) and cooling fan (RPM)
/// from a single scan of its ``hwmon`` directory.
fn hwmon_sensors(device: &Path) -> (Option<f64>, Option<f64>, Option<u32>) {
    let Ok(sensors) = fs::read_dir(device.join("hwmon")) else {
        return (None, None, None);
    };
    let mut temps = Vec::new();
    let mut power_watts = None;
    let mut fan_rpm = None;
    for sensor in sensors.flatten() {
        let dir = sensor.path();
        if let Some(milli) = number(&dir.join("temp1_input")) {
            temps.push(milli);
        }
        if power_watts.is_none() {
            power_watts = number(&dir.join("power1_average"))
                .or_else(|| number(&dir.join("power1_input")))
                .and_then(plausible_power_uw);
        }
        if fan_rpm.is_none() {
            fan_rpm = number(&dir.join("fan1_input")).and_then(plausible_fan_rpm);
        }
    }
    (first_plausible(temps), power_watts, fan_rpm)
}

fn plausible_power_uw(microwatts: u64) -> Option<f64> {
    let watts = super::round1(microwatts as f64 / 1_000_000.0);
    (0.5..=2000.0).contains(&watts).then_some(watts)
}

fn plausible_fan_rpm(rpm: u64) -> Option<u32> {
    let rpm = u32::try_from(rpm).ok()?;
    (1..=20_000).contains(&rpm).then_some(rpm)
}

/// The first of some readings, in thousandths of a °C, that a card could
/// really be at, in °C. A sensor that reads 0, or hundreds of degrees,
/// is passed over for the next, not taken and then thrown away.
fn first_plausible(readings: impl IntoIterator<Item = u64>) -> Option<f64> {
    readings
        .into_iter()
        .map(|milli| super::round1(milli as f64 / 1000.0))
        .find(|celsius| (5.0..=125.0).contains(celsius))
}

/// What the card is called: its maker, and its model where the system
/// has the list that says.
fn name_of(device: &Path) -> String {
    let id = |file: &str| {
        let text = fs::read_to_string(device.join(file)).ok()?;
        u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
    };
    let (Some(vendor), Some(model)) = (id("vendor"), id("device")) else {
        return "Graphics card".to_string();
    };
    let listed = PCI_IDS
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .and_then(|ids| model_in(&ids, vendor, model));
    name_from(vendor, listed.as_deref())
}

fn name_from(vendor: u16, model: Option<&str>) -> String {
    let maker = match vendor {
        0x1002 => "AMD",
        0x10de => "NVIDIA",
        0x8086 => "Intel",
        _ => "",
    };
    match (maker, model) {
        ("", None) => "Graphics card".to_string(),
        ("", Some(model)) => model.to_string(),
        (maker, None) => format!("{maker} graphics"),
        (maker, Some(model)) => format!("{maker} {model}"),
    }
}

/// Looks a device up in ``pci.ids``: makers start a line with their id,
/// and their devices follow, each on a line indented by one tab. The
/// marketing name is the part in square brackets, where there is one:
/// "Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]".
fn model_in(ids: &str, vendor: u16, model: u16) -> Option<String> {
    let vendor = format!("{vendor:04x}  ");
    let model = format!("\t{model:04x}  ");
    let line = ids
        .lines()
        .skip_while(|line| !line.starts_with(&vendor))
        .skip(1)
        .take_while(|line| line.starts_with('\t') || line.starts_with('#'))
        .find(|line| line.starts_with(&model))?;
    let described = line[model.len()..].trim();
    let name = match (described.find('['), described.rfind(']')) {
        (Some(open), Some(close)) if open < close => &described[open + 1..close],
        _ => described,
    };
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::{Reader, card_number, first_plausible, model_in, name_from};

    /// A made-up ``/sys/class/drm`` in the temporary folder, removed
    /// again when dropped.
    struct Cards(PathBuf);

    impl Cards {
        fn new(test: &str) -> Cards {
            let root =
                std::env::temp_dir().join(format!("vigil-gpu-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Cards(root)
        }

        fn write(&self, file: &str, text: &str) {
            let path = self.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// A card that reports the way ``amdgpu`` does.
        fn card(&self, name: &str, busy: u32, total_gib: u64, used_gib: u64) {
            let gib = 1024 * 1024 * 1024;
            self.write(
                &format!("{name}/device/gpu_busy_percent"),
                &format!("{busy}\n"),
            );
            self.write(
                &format!("{name}/device/mem_info_vram_total"),
                &format!("{}\n", total_gib * gib),
            );
            self.write(
                &format!("{name}/device/mem_info_vram_used"),
                &format!("{}\n", used_gib * gib),
            );
            // An id no list of devices has, so the name doesn't depend
            // on what this machine has installed.
            self.write(&format!("{name}/device/vendor"), "0x1002\n");
            self.write(&format!("{name}/device/device"), "0xffff\n");
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Cards {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_whole_cards_are_cards() {
        assert_eq!(card_number("card0"), Some(0));
        assert_eq!(card_number("card12"), Some(12));
        assert_eq!(card_number("card0-DP-1"), None);
        assert_eq!(card_number("renderD128"), None);
        assert_eq!(card_number("card"), None);
        assert_eq!(card_number("card+1"), None);
        assert_eq!(card_number("version"), None);
    }

    #[test]
    fn reads_a_card_the_way_amdgpu_reports_it() {
        let cards = Cards::new("reads");
        cards.card("card0", 37, 16, 4);
        cards.write("card0/device/hwmon/hwmon3/temp1_input", "61500\n");
        cards.write("card0/device/hwmon/hwmon3/power1_average", "142600000\n");
        cards.write("card0/device/hwmon/hwmon3/fan1_input", "1450\n");
        // One of its outputs, which is not a card.
        cards.write("card0-DP-1/status", "connected\n");
        let gpu = Reader::over(cards.path()).read().expect("a card");
        assert_eq!(gpu.name, "AMD graphics");
        assert_eq!(gpu.usage, 37.0);
        assert_eq!(gpu.temp, 61.5);
        assert_eq!(gpu.power_watts, Some(142.6));
        assert_eq!(gpu.fan_rpm, Some(1450));
        assert_eq!(
            (gpu.mem.total, gpu.mem.used, gpu.mem.percent),
            (16.0, 4.0, 25.0)
        );
    }

    #[test]
    fn the_card_with_the_most_memory_is_the_one_shown() {
        let cards = Cards::new("most");
        cards.card("card0", 5, 2, 1);
        cards.card("card1", 80, 12, 6);
        let all = Reader::over(cards.path()).read_all();
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].usage, all[0].mem.total), (80.0, 12.0));
        assert_eq!((all[1].usage, all[1].mem.total), (5.0, 2.0));
        let gpu = Reader::over(cards.path()).read().expect("a card");
        assert_eq!((gpu.usage, gpu.mem.total), (80.0, 12.0));
    }

    #[test]
    fn of_two_cards_alike_the_lowest_numbered_is_shown() {
        let cards = Cards::new("tie");
        // card10 comes before card2 by name, not by number.
        cards.card("card10", 70, 8, 1);
        cards.card("card2", 20, 8, 1);
        let gpu = Reader::over(cards.path()).read().expect("a card");
        assert_eq!(gpu.usage, 20.0);
    }

    #[test]
    fn a_card_that_does_not_say_how_busy_it_is_is_no_reading() {
        let cards = Cards::new("silent");
        // What Intel's driver leaves: a card, and nothing to read on it.
        cards.write("card0/device/vendor", "0x8086\n");
        assert_eq!(Reader::over(cards.path()).read(), None);
        // And a machine with no cards at all, or no such folder.
        assert_eq!(Reader::over(&cards.path().join("none")).read(), None);
    }

    #[test]
    fn a_sleeping_card_is_not_woken() {
        let cards = Cards::new("asleep");
        cards.card("card1", 99, 8, 3);
        cards.write("card1/device/power/runtime_status", "suspended\n");
        let gpu = Reader::over(cards.path()).read().expect("a card");
        assert_eq!((gpu.usage, gpu.mem.used, gpu.mem.total), (0.0, 0.0, 8.0));
    }

    #[test]
    fn a_missing_temperature_is_none() {
        let cards = Cards::new("cold");
        cards.card("card0", 1, 8, 1);
        assert_eq!(Reader::over(cards.path()).read().unwrap().temp, 0.0);
    }

    #[test]
    fn the_first_plausible_reading_is_the_temperature() {
        // In the order given, which a folder's listing can't shuffle.
        assert_eq!(first_plausible([0, 254_000, 48_000]), Some(48.0));
        assert_eq!(first_plausible([48_000, 61_500]), Some(48.0));
        assert_eq!(first_plausible([0, 254_000]), None);
        assert_eq!(first_plausible([]), None);
        // Rounded to a tenth first, then held to 5 °C to 125 °C.
        assert_eq!(first_plausible([4_949, 125_100]), None);
        assert_eq!(first_plausible([4_950]), Some(5.0));
        assert_eq!(first_plausible([125_000]), Some(125.0));
    }

    #[test]
    fn a_sensor_that_reads_nonsense_is_passed_over() {
        // Which sensor the folder lists first is up to the filesystem;
        // ``the_first_plausible_reading_is_the_temperature`` fixes the
        // order. This checks the card's sensors reach it.
        let cards = Cards::new("sensors");
        cards.card("card0", 1, 8, 1);
        cards.write("card0/device/hwmon/hwmon0/temp1_input", "0\n");
        cards.write("card0/device/hwmon/hwmon1/temp1_input", "254000\n");
        cards.write("card0/device/hwmon/hwmon2/temp1_input", "48000\n");
        assert_eq!(Reader::over(cards.path()).read().unwrap().temp, 48.0);
        // And none that make sense is no temperature.
        cards.write("card0/device/hwmon/hwmon2/temp1_input", "0\n");
        assert_eq!(Reader::over(cards.path()).read().unwrap().temp, 0.0);
    }

    const IDS: &str = "\
# a comment
1002  Advanced Micro Devices, Inc. [AMD/ATI]
\t73bf  Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]
\t\t1002 0e3a  Radeon RX 6900 XT
\t7480  Navi 33
10de  NVIDIA Corporation
\t73bf  Not the one
";

    #[test]
    fn models_are_looked_up_under_their_maker() {
        assert_eq!(
            model_in(IDS, 0x1002, 0x73bf).as_deref(),
            Some("Radeon RX 6800/6800 XT / 6900 XT")
        );
        assert_eq!(model_in(IDS, 0x1002, 0x7480).as_deref(), Some("Navi 33"));
        assert_eq!(
            model_in(IDS, 0x10de, 0x73bf).as_deref(),
            Some("Not the one")
        );
        assert_eq!(model_in(IDS, 0x1002, 0x0001), None);
        assert_eq!(model_in(IDS, 0x8086, 0x73bf), None);
    }

    #[test]
    fn names_fall_back_to_the_maker() {
        assert_eq!(
            name_from(0x1002, Some("Radeon RX 6800")),
            "AMD Radeon RX 6800"
        );
        assert_eq!(name_from(0x1002, None), "AMD graphics");
        assert_eq!(name_from(0x1234, None), "Graphics card");
    }
}
