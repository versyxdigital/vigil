//! The graphics card on Windows.
//!
//! A background thread reads, once a second:
//!
//! - how busy each engine of each card is, per process, and how much of
//!   each card's memory is in use, from the "GPU Engine" and "GPU Adapter
//!   Memory" performance counters (Windows 10 1709 and later). These are
//!   kept by Windows' own graphics scheduler, so they cover every make of
//!   card, and they are what Task Manager shows.
//! - the card's temperature, which its driver reports to Windows (WDDM
//!   2.4 and later; integrated graphics mostly don't).
//!
//! What each card is called and how much memory it has is asked of it
//! now and then (``kmt``). The thread keeps a slow counter read from
//! stalling the sampler, which only ever loads the newest reading.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use super::gpu_counters::{self, Adapter};
use super::pdh::Pdh;
use crate::snapshot::Gpu;

const POLL_EVERY: Duration = Duration::from_secs(1);
/// How many polls pass between looks at which cards there are, and
/// between tries at opening the counters that couldn't be opened.
const LOOK_EVERY: u64 = 30;
/// Consecutive missed samples before assuming a driver reset (TDR) broke
/// an open PDH query and reopening it. The first poll of a rate counter
/// always misses once, so 3 leaves a clean margin.
const REOPEN_AFTER: u32 = 3;

const ENGINES: &str = "\\GPU Engine(*)\\Utilization Percentage";
const DEDICATED: &str = "\\GPU Adapter Memory(*)\\Dedicated Usage";
const SHARED: &str = "\\GPU Adapter Memory(*)\\Shared Usage";

/// What the thread last read.
#[derive(Default)]
struct Latest {
    /// Every readable adapter, primary first (most dedicated memory first).
    gpus: Vec<Gpu>,
    /// Percent of a card by pid; ``None`` until the counters have been
    /// read, and on a PC that hasn't got them.
    by_process: Option<HashMap<u32, f64>>,
}

/// The newest reading, kept fresh by a background thread that stops once
/// this is dropped.
pub struct Reader {
    latest: Arc<Mutex<Latest>>,
}

impl Reader {
    pub fn start() -> Self {
        let latest = Arc::new(Mutex::new(Latest::default()));
        let weak = Arc::downgrade(&latest);
        if let Err(e) = std::thread::Builder::new()
            .name("gpu".into())
            .spawn(move || poll(weak))
        {
            tracing::warn!("GPU readings disabled: could not start their thread: {}", e);
        }
        Self { latest }
    }

    pub fn read_all(&self) -> Vec<Gpu> {
        self.latest
            .lock()
            .map(|guard| guard.gpus.clone())
            .unwrap_or_default()
    }

    pub fn by_process(&self) -> Option<HashMap<u32, f64>> {
        self.latest.lock().ok()?.by_process.clone()
    }
}

/// The counters, opened together: without the first there is nothing to
/// show, and the other two are the memory, either of which may be missing.
struct Counters {
    engines: Pdh,
    dedicated: Option<Pdh>,
    shared: Option<Pdh>,
    dedicated_misses: u32,
    shared_misses: u32,
}

impl Counters {
    fn open() -> Option<Counters> {
        Some(Counters {
            engines: Pdh::open(ENGINES)?,
            dedicated: Pdh::open(DEDICATED),
            shared: Pdh::open(SHARED),
            dedicated_misses: 0,
            shared_misses: 0,
        })
    }

    /// Tries again at the memory counters that couldn't be opened, so a
    /// card's memory doesn't read as none in use for good.
    fn open_missing(&mut self) {
        if self.dedicated.is_none() {
            self.dedicated = Pdh::open(DEDICATED);
            self.dedicated_misses = 0;
        }
        if self.shared.is_none() {
            self.shared = Pdh::open(SHARED);
            self.shared_misses = 0;
        }
    }

    /// Samples one optional memory counter, dropping it after
    /// ``REOPEN_AFTER`` consecutive failures so ``open_missing`` reopens it
    /// after a driver reset.
    fn sample_memory(slot: &mut Option<Pdh>, misses: &mut u32) -> Option<Vec<(String, f64)>> {
        let pdh = slot.as_mut()?;
        match pdh.sample() {
            Some(values) => {
                *misses = 0;
                Some(values)
            }
            None => {
                *misses = misses.saturating_add(1);
                if *misses >= REOPEN_AFTER {
                    *slot = None;
                    *misses = 0;
                }
                None
            }
        }
    }
}

/// Tracks missed engine samples so a GPU driver reset (TDR) reopens broken
/// PDH handles promptly without churning handles on machines that have no
/// GPU engines at all.
#[derive(Default)]
struct EngineHealth {
    had_reading: bool,
    misses: u32,
}

impl EngineHealth {
    fn on_fresh(&mut self) {
        self.had_reading = true;
        self.misses = 0;
    }

    /// Records a missed engine sample and says whether to reopen counters
    /// right away (true after ``REOPEN_AFTER`` misses on a reader that had
    /// previously produced readings).
    fn on_miss(&mut self) -> bool {
        self.misses = self.misses.saturating_add(1);
        if self.had_reading && self.misses >= REOPEN_AFTER {
            self.had_reading = false;
            self.misses = 0;
            return true;
        }
        false
    }

    /// On the periodic look tick, says whether an open counter that has
    /// been silent for at least ``REOPEN_AFTER`` polls should be reopened.
    fn should_reopen_on_look(&mut self) -> bool {
        if self.misses >= REOPEN_AFTER {
            self.misses = 0;
            return true;
        }
        false
    }
}

fn poll(latest: Weak<Mutex<Latest>>) {
    let mut counters: Option<Counters> = None;
    let mut adapters: Vec<Adapter> = Vec::new();
    let mut health = EngineHealth::default();
    // What the log last said was being read, so it says so once.
    let mut said: Option<Option<String>> = None;
    let mut tick: u64 = 0;

    loop {
        let Some(out) = latest.upgrade() else {
            return;
        };

        if tick.is_multiple_of(LOOK_EVERY) {
            adapters = kmt::adapters();
            if counters.is_some() && health.should_reopen_on_look() {
                counters = None;
            }
            match counters.as_mut() {
                Some(open) => open.open_missing(),
                None => counters = Counters::open(),
            }
        }
        tick = tick.wrapping_add(1);

        let mut reading = read(counters.as_mut(), &adapters);
        match &reading {
            Read::Fresh(_, _) if counters.is_some() => health.on_fresh(),
            Read::NotYet if counters.is_some() && health.on_miss() => {
                // A driver reset invalidates both adapter LUIDs and PDH
                // handles; refresh both straight away.
                tracing::debug!("GPU engine counters stopped answering; reopening");
                adapters = kmt::adapters();
                counters = Counters::open();
                if counters.is_none() {
                    reading = Read::Fresh(Vec::new(), None);
                }
            }
            _ => {}
        }

        // The first sample of a rate has no value: keep what is shown
        // rather than flash an empty card.
        if let Read::Fresh(gpus, by_process) = reading {
            let names = (!gpus.is_empty()).then(|| {
                gpus.iter()
                    .map(|g| g.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            if said.as_ref() != Some(&names) {
                match &names {
                    Some(names) => tracing::info!("GPU: reading {}", names),
                    None => tracing::info!("GPU: no graphics card to read"),
                }
                said = Some(names);
            }
            if let Ok(mut latest) = out.lock() {
                *latest = Latest { gpus, by_process };
            }
        }
        drop(out);

        std::thread::sleep(POLL_EVERY);
    }
}

enum Read {
    /// Readings for every adapter (primary first), or empty when none exist.
    Fresh(Vec<Gpu>, Option<HashMap<u32, f64>>),
    /// Nothing new this time.
    NotYet,
}

fn read(counters: Option<&mut Counters>, adapters: &[Adapter]) -> Read {
    let Some(counters) = counters else {
        return Read::Fresh(Vec::new(), None);
    };
    let Some(engines) = counters.engines.sample() else {
        return Read::NotYet;
    };
    let by_process = Some(gpu_counters::usage_by_process(&engines));
    let ordered = gpu_counters::ordered(adapters);
    if ordered.is_empty() {
        return Read::Fresh(Vec::new(), by_process);
    }
    let dedicated =
        Counters::sample_memory(&mut counters.dedicated, &mut counters.dedicated_misses);
    let shared = Counters::sample_memory(&mut counters.shared, &mut counters.shared_misses);

    let gpus = ordered
        .into_iter()
        .map(|adapter| {
            // Compute engine usage once per adapter and leave a laptop's
            // sleeping discrete card asleep: asking its driver for the
            // temperature could wake it, so that waits until something uses it.
            let adapter_usage = gpu_counters::usage(&engines, adapter.luid);
            let awake = !adapter.sleeps || adapter_usage > 0.0;
            let perf = awake
                .then(|| kmt::perf_data(adapter.luid))
                .flatten()
                .unwrap_or_default();
            gpu_counters::reading_with_usage(
                adapter,
                adapter_usage,
                dedicated.as_deref(),
                shared.as_deref(),
                perf,
            )
        })
        .collect();
    Read::Fresh(gpus, by_process)
}

/// What the cards say about themselves, asked through the kernel's
/// graphics interface (the ``D3DKMT`` calls in gdi32), which needs no
/// Direct3D device and no admin rights.
mod kmt {
    use std::ffi::c_void;

    use windows_sys::Wdk::Graphics::Direct3D::{
        D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTERINFO, D3DKMT_ADAPTERREGISTRYINFO,
        D3DKMT_ADAPTERTYPE, D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS2, D3DKMT_OPENADAPTERFROMLUID,
        D3DKMT_QUERYADAPTERINFO, D3DKMT_SEGMENTSIZEINFO, D3DKMTCloseAdapter, D3DKMTEnumAdapters2,
        D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, KMTQAITYPE_ADAPTERPERFDATA,
        KMTQAITYPE_ADAPTERREGISTRYINFO, KMTQAITYPE_ADAPTERTYPE, KMTQAITYPE_GETSEGMENTSIZE,
        KMTQUERYADAPTERINFOTYPE,
    };
    use windows_sys::Win32::Foundation::LUID;

    use super::super::gpu_counters::{Adapter, Luid, PerfReading};

    /// Bits of ``D3DKMT_ADAPTERTYPE``.
    const RENDERS: u32 = 1 << 0;
    const SOFTWARE: u32 = 1 << 2;
    const HYBRID_DISCRETE: u32 = 1 << 4;
    const INDIRECT_DISPLAY: u32 = 1 << 6;

    /// Asks an open adapter for one fixed-size answer.
    ///
    /// # Safety
    /// ``T`` must be the structure ``kind`` answers with.
    unsafe fn ask<T>(adapter: u32, kind: KMTQUERYADAPTERINFOTYPE, answer: &mut T) -> bool {
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: adapter,
            Type: kind,
            pPrivateDriverData: (answer as *mut T).cast::<c_void>(),
            PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
        };
        // SAFETY: the answer is a live, writable ``T`` of the size given.
        unsafe { D3DKMTQueryAdapterInfo(&mut query) == 0 }
    }

    fn close(adapter: u32) {
        let close = D3DKMT_CLOSEADAPTER { hAdapter: adapter };
        // SAFETY: a handle this module opened, closed once.
        unsafe { D3DKMTCloseAdapter(&close) };
    }

    /// The real graphics cards: not Windows' software renderer, and not
    /// the display-only adapters remote desktops and virtual screens add.
    pub fn adapters() -> Vec<Adapter> {
        let mut list = D3DKMT_ENUMADAPTERS2::default();
        // SAFETY: asked with no buffer, it only counts.
        if unsafe { D3DKMTEnumAdapters2(&mut list) } != 0 || list.NumAdapters == 0 {
            return Vec::new();
        }
        let mut found = vec![D3DKMT_ADAPTERINFO::default(); list.NumAdapters as usize];
        list.pAdapters = found.as_mut_ptr();
        // SAFETY: the buffer holds the ``NumAdapters`` entries it says.
        if unsafe { D3DKMTEnumAdapters2(&mut list) } != 0 {
            return Vec::new();
        }
        found.truncate(list.NumAdapters as usize);

        let mut adapters = Vec::new();
        for info in found {
            // Every adapter listed comes open, and is closed again here.
            let adapter = describe(&info);
            close(info.hAdapter);
            adapters.extend(adapter);
        }
        adapters
    }

    fn describe(info: &D3DKMT_ADAPTERINFO) -> Option<Adapter> {
        let handle = info.hAdapter;
        let mut kind = D3DKMT_ADAPTERTYPE::default();
        // SAFETY: each structure is the one its query answers with, and a
        // union of plain integers is read as the integer.
        let kind = unsafe {
            if !ask(handle, KMTQAITYPE_ADAPTERTYPE, &mut kind) {
                return None;
            }
            kind.Anonymous.Value
        };
        if kind & RENDERS == 0 || kind & (SOFTWARE | INDIRECT_DISPLAY) != 0 {
            return None;
        }
        let mut memory = D3DKMT_SEGMENTSIZEINFO::default();
        let mut registry = D3DKMT_ADAPTERREGISTRYINFO::default();
        // SAFETY: as above.
        let named = unsafe {
            if !ask(handle, KMTQAITYPE_GETSEGMENTSIZE, &mut memory) {
                return None;
            }
            ask(handle, KMTQAITYPE_ADAPTERREGISTRYINFO, &mut registry)
        };
        let name = named
            .then(|| {
                let text = &registry.AdapterString;
                let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
                super::super::without_marks(&String::from_utf16_lossy(&text[..end]))
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Graphics card".to_string());
        Some(Adapter {
            luid: Luid {
                high: info.AdapterLuid.HighPart as u32,
                low: info.AdapterLuid.LowPart,
            },
            name,
            // Integrated graphics count their token memory as one or the
            // other of these.
            dedicated: memory
                .DedicatedVideoMemorySize
                .saturating_add(memory.DedicatedSystemMemorySize),
            shared: memory.SharedSystemMemorySize,
            sleeps: kind & HYBRID_DISCRETE != 0,
        })
    }

    /// The card's temperature in °C and fan speed in RPM from a single
    /// ``D3DKMT_ADAPTER_PERFDATA`` query. Note that ``data.Power`` is in
    /// tenths of a percent of TDP rather than watts, so ``power_watts`` is
    /// left ``None`` here to avoid mislabelled units.
    pub fn perf_data(luid: Luid) -> Option<PerfReading> {
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: LUID {
                LowPart: luid.low,
                HighPart: luid.high as i32,
            },
            hAdapter: 0,
        };
        // SAFETY: a plain call filling in the handle.
        if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) } != 0 {
            return None;
        }
        let mut data = D3DKMT_ADAPTER_PERFDATA::default();
        // SAFETY: the structure this query answers with.
        let answered = unsafe { ask(open.hAdapter, KMTQAITYPE_ADAPTERPERFDATA, &mut data) };
        close(open.hAdapter);
        answered.then(|| PerfReading {
            // Tenths of a degree.
            temp_c: Some(f64::from(data.Temperature) / 10.0),
            power_watts: None,
            fan_rpm: (data.FanRPM > 0).then_some(data.FanRPM),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Counters, EngineHealth, REOPEN_AFTER, kmt, read};

    #[test]
    fn engine_health_reopens_promptly_after_driver_reset_without_churn_when_empty() {
        let mut health = EngineHealth::default();
        // Before any reading has ever arrived (e.g. a GPU-less VM), misses
        // wait for the periodic look tick rather than churning handles.
        for _ in 0..REOPEN_AFTER {
            assert!(!health.on_miss());
        }
        assert!(health.should_reopen_on_look());
        assert!(!health.should_reopen_on_look());

        // Once readings have arrived, REOPEN_AFTER consecutive misses
        // trigger an immediate reopen (e.g. after a GPU driver reset).
        health.on_fresh();
        for _ in 1..REOPEN_AFTER {
            assert!(!health.on_miss());
        }
        assert!(health.on_miss());
        // If reopening still gets no data, subsequent misses back off to
        // the periodic look tick.
        for _ in 0..REOPEN_AFTER {
            assert!(!health.on_miss());
        }
        assert!(health.should_reopen_on_look());
    }

    /// Whatever this machine has (a build server has no card, and Wine
    /// has no counters), looking must neither fail nor hang.
    #[test]
    fn looking_for_a_card_is_safe_on_any_machine() {
        let adapters = kmt::adapters();
        for adapter in &adapters {
            assert!(!adapter.name.is_empty());
            let _ = kmt::perf_data(adapter.luid);
        }
        let mut counters = Counters::open();
        for _ in 0..2 {
            let _ = read(counters.as_mut(), &adapters);
        }
    }

    /// A memory counter that couldn't be opened is opened at the next try,
    /// where this machine has it.
    #[test]
    fn a_memory_counter_that_failed_is_tried_again() {
        let Some(mut counters) = Counters::open() else {
            return;
        };
        let had = (counters.dedicated.is_some(), counters.shared.is_some());
        counters.dedicated = None;
        counters.shared = None;
        counters.open_missing();
        assert_eq!(
            (counters.dedicated.is_some(), counters.shared.is_some()),
            had
        );
        // And the ones that are open are left as they are.
        counters.open_missing();
        assert_eq!(
            (counters.dedicated.is_some(), counters.shared.is_some()),
            had
        );
    }
}
