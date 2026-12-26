use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::time::Instant;

use sysinfo::Networks;

use crate::snapshot::{NetIfaceStats, NetInterface, Throughput};

/// Every counted interface's byte counters as they stood at the last
/// reading, by name, for the next reading to take its rates from.
#[derive(Clone, Debug)]
pub struct NetIoPrev {
    at: Instant,
    counters: HashMap<OsString, Counters>,
}

/// An interface's bytes received and sent, as its running totals.
#[derive(Clone, Copy, Debug)]
struct Counters {
    recv: u64,
    sent: u64,
}

/// Total and per-interface live byte rates from a single counter pass.
#[derive(Clone, Debug, Default)]
pub struct NetRates {
    pub total: Throughput,
    pub per_iface: HashMap<OsString, Throughput>,
}

/// Loopback by name (``lo`` on Linux, ``lo0`` on macOS/BSD), or by every
/// address on it being a loopback address, which also catches renamed or
/// aliased loopbacks. Windows never reaches this with its loopback: sysinfo
/// drops interfaces without a hardware address there.
fn is_loopback(name: &OsStr, data: &sysinfo::NetworkData) -> bool {
    if name == "lo" || name == "lo0" {
        return true;
    }
    let ips = data.ip_networks();
    !ips.is_empty() && ips.iter().all(|n| n.addr.is_loopback())
}

/// Per-adapter counters and link speed harvested from Windows'
/// ``GetIfTable2`` pass or macOS's ``NET_RT_IFLIST2`` ``sysctl`` pass without
/// extra syscalls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IfaceExtra {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub dropin: u64,
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub dropout: u64,
    pub speed_mbps: Option<u64>,
}

/// Interfaces to leave out of every network figure plus per-adapter extras
/// gathered in the same OS pass.
///
/// On Windows, NDIS *filter* interfaces ("WiFi-VirtualBox NDIS Light-Weight
/// Filter-0000", "Ethernet-WFP Native MAC Layer LightWeight Filter-0000", …)
/// mirror an underlying adapter's counters, so summing them double-counts
/// its traffic. They have their own GUID and MAC, so sysinfo's de-duplication
/// doesn't catch them; ``GetIfTable2``'s ``FilterInterface`` flag does. The
/// same ``MIB_IF_ROW2`` rows also carry ``InDiscards``, ``OutDiscards``, and
/// link speed at zero extra syscall cost.
#[derive(Default)]
pub struct InterfaceTable {
    hidden: HashSet<OsString>,
    extra: HashMap<OsString, IfaceExtra>,
}

impl InterfaceTable {
    fn is_hidden(&self, name: &OsStr) -> bool {
        self.hidden.contains(name)
    }

    fn extra(&self, name: &OsStr) -> IfaceExtra {
        self.extra.get(name).copied().unwrap_or_default()
    }
}

/// Converts Windows ``TransmitLinkSpeed`` / ``ReceiveLinkSpeed`` (bits/sec,
/// with ``0`` or ``u64::MAX`` meaning unknown) into Mbps.
#[cfg(any(windows, test))]
fn link_speed_mbps(tx_bps: u64, rx_bps: u64) -> Option<u64> {
    let valid = |bps: u64| (bps > 0 && bps != u64::MAX).then_some(bps);
    let bps = match (valid(tx_bps), valid(rx_bps)) {
        (Some(t), Some(r)) => t.max(r),
        (Some(t), None) => t,
        (None, Some(r)) => r,
        (None, None) => return None,
    };
    let mbps = bps / 1_000_000;
    (mbps > 0).then_some(mbps)
}

#[cfg(windows)]
pub fn inspect_interfaces() -> InterfaceTable {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;

    // Bit 1 of InterfaceAndOperStatusFlags (HardwareInterface is bit 0).
    const FILTER_INTERFACE: u8 = 1 << 1;

    let mut hidden = HashSet::new();
    let mut extra = HashMap::new();
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: GetIfTable2 allocates the table and stores its address in
    // ``table``; on success it holds ``NumEntries`` rows laid out
    // contiguously from ``Table``, and is released with FreeMibTable.
    unsafe {
        if GetIfTable2(&mut table) != 0 || table.is_null() {
            return InterfaceTable::default();
        }
        let n = (*table).NumEntries as usize;
        let rows: &[MIB_IF_ROW2] =
            std::slice::from_raw_parts(std::ptr::addr_of!((*table).Table).cast(), n);
        for row in rows {
            let len = row
                .Alias
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(row.Alias.len());
            let alias = OsString::from_wide(&row.Alias[..len]);
            if row.InterfaceAndOperStatusFlags._bitfield & FILTER_INTERFACE != 0 {
                hidden.insert(alias);
            } else {
                let speed_mbps = if row.OperStatus == IfOperStatusUp {
                    link_speed_mbps(row.TransmitLinkSpeed, row.ReceiveLinkSpeed)
                } else {
                    None
                };
                extra
                    .entry(alias)
                    .and_modify(|existing: &mut IfaceExtra| {
                        // Prefer an active ``Up`` row if two rows share an alias.
                        if speed_mbps.is_some() {
                            existing.dropin = row.InDiscards;
                            existing.dropout = row.OutDiscards;
                            existing.speed_mbps = speed_mbps;
                        }
                    })
                    .or_insert(IfaceExtra {
                        dropin: row.InDiscards,
                        dropout: row.OutDiscards,
                        speed_mbps,
                    });
            }
        }
        FreeMibTable(table.cast());
    }
    InterfaceTable { hidden, extra }
}

/// Converts macOS ``if_data64.ifi_baudrate`` (bits/sec, with ``0`` or
/// ``u64::MAX`` meaning unknown) into Mbps.
#[cfg(any(target_os = "macos", test))]
fn mac_speed_mbps(baudrate: u64) -> Option<u64> {
    if baudrate == 0 || baudrate == u64::MAX {
        return None;
    }
    let mbps = baudrate / 1_000_000;
    (mbps > 0).then_some(mbps)
}

/// Converts a macOS ``if_msghdr2`` entry's flags, 64-bit baudrate, input queue
/// drops, and send-queue drops into ``IfaceExtra``.
#[cfg(any(target_os = "macos", test))]
fn mac_iface_extra(
    flags: i32,
    up_flag: i32,
    running_flag: i32,
    baudrate: u64,
    iqdrops: u64,
    snd_drops: i32,
) -> IfaceExtra {
    let active = (flags & (up_flag | running_flag)) == (up_flag | running_flag);
    IfaceExtra {
        dropin: iqdrops,
        dropout: u64::try_from(snd_drops).unwrap_or(0),
        speed_mbps: if active {
            mac_speed_mbps(baudrate)
        } else {
            None
        },
    }
}

/// Walks a raw BSD routing-message buffer (such as macOS ``NET_RT_IFLIST2``),
/// invoking ``on_msg`` for each complete message matching ``expected_type``
/// whose length is at least ``min_len``. Stops immediately on malformed
/// ``msglen < 4`` or truncated trailing frames.
#[cfg(any(target_os = "macos", test))]
fn iter_routing_messages<'a>(
    buf: &'a [u8],
    expected_type: u8,
    min_len: usize,
    mut on_msg: impl FnMut(&'a [u8]),
) {
    let mut offset = 0usize;
    // Every BSD routing message starts with ``(msglen: u16, version: u8, type: u8)``.
    while offset + 4 <= buf.len() {
        let msglen = u16::from_ne_bytes([buf[offset], buf[offset + 1]]) as usize;
        if msglen < 4 || offset + msglen > buf.len() {
            break;
        }
        let msg_type = buf[offset + 3];
        if msg_type == expected_type && msglen >= min_len {
            on_msg(&buf[offset..offset + msglen]);
        }
        offset += msglen;
    }
}

/// Queries macOS 64-bit interface statistics via unprivileged ``sysctl``
/// ``NET_RT_IFLIST2`` (``if_msghdr2`` / ``if_data64``), capturing input/output
/// queue drops and active link speeds (including 10 GbE+ links beyond 32-bit
/// ``if_data``) in one pass.
#[cfg(target_os = "macos")]
pub fn inspect_interfaces() -> InterfaceTable {
    let mut mib: [libc::c_int; 6] = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
    let mut len: usize = 0;
    // SAFETY: querying required byte length with null output buffer.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || len == 0
    {
        return InterfaceTable::default();
    }

    // Add headroom in case an interface appears between the size probe and read.
    let mut buf = vec![0u8; len.saturating_add(4096)];
    let mut actual_len = buf.len();
    // SAFETY: ``buf`` has ``actual_len`` writable bytes matching the out-pointer.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr().cast::<libc::c_void>(),
            &mut actual_len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || actual_len == 0 {
        return InterfaceTable::default();
    }
    let valid_len = actual_len.min(buf.len());

    let mut extra = HashMap::new();
    let hdr_size = std::mem::size_of::<libc::if_msghdr2>();

    iter_routing_messages(
        &buf[..valid_len],
        libc::RTM_IFINFO2 as u8,
        hdr_size,
        |msg| {
            // SAFETY: ``msg.len() >= hdr_size`` is guaranteed by ``iter_routing_messages``
            // and ``read_unaligned`` tolerates arbitrary routing-message alignment.
            let ifm = unsafe { std::ptr::read_unaligned(msg.as_ptr().cast::<libc::if_msghdr2>()) };
            let mut name_buf = [0 as libc::c_char; libc::IFNAMSIZ];
            // SAFETY: ``name_buf`` has capacity ``IFNAMSIZ`` as required by POSIX.
            let ptr =
                unsafe { libc::if_indextoname(u32::from(ifm.ifm_index), name_buf.as_mut_ptr()) };
            if !ptr.is_null() {
                name_buf[name_buf.len() - 1] = 0;
                // SAFETY: ``if_indextoname`` NUL-terminates ``name_buf`` on non-null return.
                let cstr = unsafe { std::ffi::CStr::from_ptr(name_buf.as_ptr()) };
                let name = OsString::from(cstr.to_string_lossy().into_owned());
                extra.insert(
                    name,
                    mac_iface_extra(
                        ifm.ifm_flags,
                        libc::IFF_UP,
                        libc::IFF_RUNNING,
                        ifm.ifm_data.ifi_baudrate,
                        ifm.ifm_data.ifi_iqdrops,
                        ifm.ifm_snd_drops,
                    ),
                );
            }
        },
    );

    InterfaceTable {
        hidden: HashSet::new(),
        extra,
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn inspect_interfaces() -> InterfaceTable {
    InterfaceTable::default()
}

/// Read negotiated link speeds (Mbps) from ``/sys/class/net/<iface>/speed``
/// on Linux. Called on the slow cadence and cached by the sampler so fast
/// ticks incur zero extra sysfs reads.
#[cfg(target_os = "linux")]
pub fn read_linux_speeds(networks: &Networks) -> HashMap<String, u64> {
    let mut speeds = HashMap::new();
    for name in networks.keys() {
        let iface = name.to_string_lossy();
        let path = format!("/sys/class/net/{iface}/speed");
        if let Ok(raw) = std::fs::read_to_string(path)
            && let Some(mbps) = parse_linux_speed(&raw)
        {
            speeds.insert(iface.into_owned(), mbps);
        }
    }
    speeds
}

#[cfg(not(target_os = "linux"))]
pub fn read_linux_speeds(_networks: &Networks) -> HashMap<String, u64> {
    HashMap::new()
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_speed(raw: &str) -> Option<u64> {
    let speed = raw.trim().parse::<i64>().ok()?;
    (speed > 0).then_some(speed as u64)
}

/// Aggregate (non-loopback) and per-interface live rx/tx bytes/sec over all
/// non-hidden interfaces. Loopback interfaces receive their own ``per_iface``
/// rates for ``GET /network`` while staying excluded from ``total``. The first
/// call (no previous reading) returns zeros.
pub fn collect_rates(
    networks: &Networks,
    table: &InterfaceTable,
    prev: &mut Option<NetIoPrev>,
) -> NetRates {
    let mut counters = HashMap::new();
    let mut loopbacks = HashSet::new();
    for (name, data) in networks.iter() {
        if table.is_hidden(name) {
            continue;
        }
        if is_loopback(name, data) {
            loopbacks.insert(name.clone());
        }
        counters.insert(
            name.clone(),
            Counters {
                recv: data.total_received(),
                sent: data.total_transmitted(),
            },
        );
    }
    rates_from(counters, &loopbacks, Instant::now(), prev)
}

/// The aggregate and per-interface rates from ``prev`` to ``counters``, read
/// at ``now``, which then become ``prev``. Only interfaces in both readings
/// count. Interfaces in ``loopbacks`` are excluded from ``total`` while still
/// populating ``per_iface``. One that has just appeared adds nothing yet:
/// Windows drops a disconnected adapter from the list and adds it again on
/// reconnect, and its running total would otherwise read as one tick's
/// traffic. One that has gone takes nothing away from the others. A counter
/// that went backwards (an adapter reset) counts as nothing.
fn rates_from(
    counters: HashMap<OsString, Counters>,
    loopbacks: &HashSet<OsString>,
    now: Instant,
    prev: &mut Option<NetIoPrev>,
) -> NetRates {
    let mut total = Throughput::default();
    let mut per_iface = HashMap::with_capacity(counters.len());
    if let Some(last) = prev.as_ref() {
        let elapsed = now.duration_since(last.at).as_secs_f64();
        if elapsed > 0.0 {
            let mut recv = 0u64;
            let mut sent = 0u64;
            for (name, current) in &counters {
                let Some(before) = last.counters.get(name) else {
                    per_iface.insert(name.clone(), Throughput::default());
                    continue;
                };
                let d_recv = current.recv.saturating_sub(before.recv);
                let d_sent = current.sent.saturating_sub(before.sent);
                if !loopbacks.contains(name) {
                    recv = recv.saturating_add(d_recv);
                    sent = sent.saturating_add(d_sent);
                }
                per_iface.insert(
                    name.clone(),
                    Throughput {
                        rx_bytes_per_sec: (d_recv as f64 / elapsed).round() as u64,
                        tx_bytes_per_sec: (d_sent as f64 / elapsed).round() as u64,
                    },
                );
            }
            total = Throughput {
                rx_bytes_per_sec: (recv as f64 / elapsed).round() as u64,
                tx_bytes_per_sec: (sent as f64 / elapsed).round() as u64,
            };
        }
    }
    *prev = Some(NetIoPrev { at: now, counters });
    NetRates { total, per_iface }
}

/// Interface names, sorted so ``/network`` lists them in a stable order
/// (sysinfo stores them in a HashMap) that matches ``statistics``.
pub fn interface_names(networks: &Networks, table: &InterfaceTable) -> Vec<String> {
    let mut names: Vec<String> = networks
        .keys()
        .filter(|name| !table.is_hidden(name))
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

/// Per-interface statistics for ``/network`` and live adapter summaries for
/// ``/system`` and WebSocket frames, built together so ``/proc/net/dev`` is
/// read at most once per tick on Linux.
pub fn statistics_and_live(
    networks: &Networks,
    table: &InterfaceTable,
    rates: &NetRates,
    linux_speeds: &HashMap<String, u64>,
) -> (BTreeMap<String, NetIfaceStats>, Vec<NetInterface>) {
    #[cfg(target_os = "linux")]
    let linux_drops = read_proc_net_drops().unwrap_or_default();

    let mut stats_map = BTreeMap::new();
    let mut live_list = Vec::new();

    for (name, d) in networks.iter() {
        if table.is_hidden(name) {
            continue;
        }
        let key = name.to_string_lossy().into_owned();
        let extra = table.extra(name);
        let iface_rate = rates.per_iface.get(name).cloned().unwrap_or_default();

        #[cfg(target_os = "linux")]
        let (dropin, dropout) = linux_drops.get(&key).copied().unwrap_or((0, 0));
        #[cfg(not(target_os = "linux"))]
        let (dropin, dropout) = (extra.dropin, extra.dropout);

        let speed_mbps = extra.speed_mbps.or_else(|| linux_speeds.get(&key).copied());

        let stats = NetIfaceStats {
            mb_sent: d.total_transmitted() as f64 / (1024.0 * 1024.0),
            mb_received: d.total_received() as f64 / (1024.0 * 1024.0),
            pk_sent: d.total_packets_transmitted(),
            pk_received: d.total_packets_received(),
            error_in: d.total_errors_on_received(),
            error_out: d.total_errors_on_transmitted(),
            dropin,
            dropout,
            rx_bytes_per_sec: iface_rate.rx_bytes_per_sec,
            tx_bytes_per_sec: iface_rate.tx_bytes_per_sec,
            speed_mbps,
        };

        if !is_loopback(name, d) {
            live_list.push(NetInterface {
                name: key.clone(),
                rx_bytes_per_sec: stats.rx_bytes_per_sec,
                tx_bytes_per_sec: stats.tx_bytes_per_sec,
                speed_mbps: stats.speed_mbps,
                error_in: stats.error_in,
                error_out: stats.error_out,
                dropin: stats.dropin,
                dropout: stats.dropout,
            });
        }
        stats_map.insert(key, stats);
    }

    live_list.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    (stats_map, live_list)
}

#[cfg(target_os = "linux")]
fn read_proc_net_drops() -> Option<BTreeMap<String, (u64, u64)>> {
    // /proc/net/dev format:
    //   Inter-|   Receive ...                            |  Transmit ...
    //    face | bytes packets errs drop fifo frame compressed multicast | bytes ...
    let raw = std::fs::read_to_string("/proc/net/dev").ok()?;
    let mut out = BTreeMap::new();
    for line in raw.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        let iface = iface.trim().to_string();
        let cols: Vec<&str> = rest.split_whitespace().collect();
        // Receive columns 0..7, Transmit columns 8..15. We want
        // receive[3] (rx drop) and transmit[3] (tx drop, i.e. cols[11]).
        if cols.len() >= 12 {
            let din: u64 = cols[3].parse().unwrap_or(0);
            let dout: u64 = cols[11].parse().unwrap_or(0);
            out.insert(iface, (din, dout));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::ffi::OsString;
    use std::time::{Duration, Instant};

    use super::{
        Counters, IfaceExtra, NetIoPrev, NetRates, iter_routing_messages, link_speed_mbps,
        mac_iface_extra, mac_speed_mbps, parse_linux_speed, rates_from,
    };

    /// One reading: each interface's name and its bytes received and sent.
    fn reading(interfaces: &[(&str, u64, u64)]) -> HashMap<OsString, Counters> {
        interfaces
            .iter()
            .map(|&(name, recv, sent)| (OsString::from(name), Counters { recv, sent }))
            .collect()
    }

    /// The rates over ``readings``, taken a second apart: the last pair's.
    fn rates_all(readings: &[&[(&str, u64, u64)]]) -> NetRates {
        let start = Instant::now();
        let mut prev: Option<NetIoPrev> = None;
        let mut last = NetRates::default();
        let loopbacks = HashSet::from([OsString::from("lo")]);
        for (second, interfaces) in readings.iter().enumerate() {
            let at = start + Duration::from_secs(second as u64);
            last = rates_from(reading(interfaces), &loopbacks, at, &mut prev);
        }
        last
    }

    fn rates(readings: &[&[(&str, u64, u64)]]) -> (u64, u64) {
        let t = rates_all(readings).total;
        (t.rx_bytes_per_sec, t.tx_bytes_per_sec)
    }

    #[test]
    fn the_first_reading_has_nothing_to_measure_from() {
        assert_eq!(rates(&[&[("Ethernet", 5_000, 3_000)]]), (0, 0));
    }

    #[test]
    fn throughput_is_each_interfaces_change_added_up_and_kept_per_adapter() {
        let res = rates_all(&[
            &[("Ethernet", 1_000, 500), ("Wi-Fi", 10_000, 2_000)],
            &[("Ethernet", 3_000, 900), ("Wi-Fi", 14_000, 2_400)],
        ]);
        assert_eq!(
            (res.total.rx_bytes_per_sec, res.total.tx_bytes_per_sec),
            (6_000, 800)
        );
        let eth = &res.per_iface[&OsString::from("Ethernet")];
        let wifi = &res.per_iface[&OsString::from("Wi-Fi")];
        assert_eq!((eth.rx_bytes_per_sec, eth.tx_bytes_per_sec), (2_000, 400));
        assert_eq!((wifi.rx_bytes_per_sec, wifi.tx_bytes_per_sec), (4_000, 400));

        // Per second, over the time between the two.
        let start = Instant::now();
        let mut prev = None;
        let no_lo = HashSet::new();
        rates_from(reading(&[("Ethernet", 0, 0)]), &no_lo, start, &mut prev);
        let t = rates_from(
            reading(&[("Ethernet", 8_000, 4_000)]),
            &no_lo,
            start + Duration::from_secs(4),
            &mut prev,
        )
        .total;
        assert_eq!((t.rx_bytes_per_sec, t.tx_bytes_per_sec), (2_000, 1_000));

        // Loopback gets per-iface rates without inflating the aggregate total.
        let with_lo = rates_all(&[
            &[("Ethernet", 1_000, 500), ("lo", 10_000, 10_000)],
            &[("Ethernet", 2_000, 800), ("lo", 25_000, 25_000)],
        ]);
        assert_eq!(
            (
                with_lo.total.rx_bytes_per_sec,
                with_lo.total.tx_bytes_per_sec
            ),
            (1_000, 300)
        );
        assert_eq!(
            with_lo.per_iface[&OsString::from("lo")].rx_bytes_per_sec,
            15_000
        );
    }

    #[test]
    fn an_adapter_that_comes_back_is_no_spike() {
        let wifi_total = 50_000_000_000;
        assert_eq!(
            rates(&[
                &[("Ethernet", 1_000, 1_000)],
                &[
                    ("Ethernet", 2_000, 1_500),
                    ("Wi-Fi", wifi_total, wifi_total)
                ],
            ]),
            (1_000, 500)
        );
        assert_eq!(
            rates(&[
                &[("Ethernet", 1_000, 1_000)],
                &[
                    ("Ethernet", 2_000, 1_500),
                    ("Wi-Fi", wifi_total, wifi_total)
                ],
                &[
                    ("Ethernet", 2_000, 1_500),
                    ("Wi-Fi", wifi_total + 4_000, wifi_total + 1_000)
                ],
            ]),
            (4_000, 1_000)
        );
    }

    #[test]
    fn an_adapter_that_goes_leaves_the_others_counted() {
        assert_eq!(
            rates(&[
                &[("Ethernet", 1_000, 1_000), ("Wi-Fi", 90_000, 90_000)],
                &[("Ethernet", 3_000, 2_000)],
            ]),
            (2_000, 1_000)
        );
    }

    #[test]
    fn a_counter_that_starts_again_counts_as_nothing() {
        assert_eq!(
            rates(&[
                &[("Ethernet", 5_000, 5_000), ("Wi-Fi", 1_000, 1_000)],
                &[("Ethernet", 100, 100), ("Wi-Fi", 2_000, 3_000)],
            ]),
            (1_000, 2_000)
        );
        let start = Instant::now();
        let mut prev = None;
        let no_lo = HashSet::new();
        rates_from(reading(&[("Ethernet", 0, 0)]), &no_lo, start, &mut prev);
        let t = rates_from(
            reading(&[("Ethernet", 9_000, 9_000)]),
            &no_lo,
            start,
            &mut prev,
        )
        .total;
        assert_eq!((t.rx_bytes_per_sec, t.tx_bytes_per_sec), (0, 0));
    }

    #[test]
    fn link_speed_conversions_ignore_unknown_values() {
        assert_eq!(link_speed_mbps(1_000_000_000, 1_000_000_000), Some(1000));
        assert_eq!(link_speed_mbps(866_700_000, 433_300_000), Some(866));
        assert_eq!(link_speed_mbps(u64::MAX, 2_500_000_000), Some(2500));
        assert_eq!(link_speed_mbps(0, u64::MAX), None);
        assert_eq!(link_speed_mbps(0, 0), None);
        assert_eq!(parse_linux_speed("1000\n"), Some(1000));
        assert_eq!(parse_linux_speed("-1\n"), None);
        assert_eq!(parse_linux_speed("0\n"), None);

        assert_eq!(mac_speed_mbps(1_000_000_000), Some(1000));
        assert_eq!(mac_speed_mbps(10_000_000_000), Some(10_000));
        assert_eq!(mac_speed_mbps(500_000), None);
        assert_eq!(mac_speed_mbps(0), None);
        assert_eq!(mac_speed_mbps(u64::MAX), None);

        // Active macOS link reports speed + drops; down link omits speed and clamps negative drops.
        const UP: i32 = 0x1;
        const RUNNING: i32 = 0x40;
        assert_eq!(
            mac_iface_extra(UP | RUNNING, UP, RUNNING, 2_500_000_000, 12, 4),
            IfaceExtra {
                dropin: 12,
                dropout: 4,
                speed_mbps: Some(2500),
            }
        );
        assert_eq!(
            mac_iface_extra(UP, UP, RUNNING, 1_000_000_000, 3, -5),
            IfaceExtra {
                dropin: 3,
                dropout: 0,
                speed_mbps: None,
            }
        );

        // Routing-message framing skips non-matching types, enforces min_len,
        // and stops cleanly on malformed lengths (< 4) or truncated tails.
        let mut buf = Vec::new();
        // 1) Non-matching message (type 12, len 8) -> skipped.
        buf.extend_from_slice(&8u16.to_ne_bytes());
        buf.extend_from_slice(&[5, 12, 0, 0, 0, 0]);
        // 2) Matching message too short (type 18, len 6 < min_len 8) -> skipped.
        buf.extend_from_slice(&6u16.to_ne_bytes());
        buf.extend_from_slice(&[5, 18, 0, 0]);
        // 3) Valid matching message (type 18, len 10, payload marker 0xAB).
        buf.extend_from_slice(&10u16.to_ne_bytes());
        buf.extend_from_slice(&[5, 18, 0xAB, 0, 0, 0, 0, 0]);
        // 4) Malformed msglen = 2 (< 4) -> stops loop immediately.
        buf.extend_from_slice(&2u16.to_ne_bytes());
        buf.extend_from_slice(&[5, 18, 0xCD, 0, 0, 0]);

        let mut seen = Vec::new();
        iter_routing_messages(&buf, 18, 8, |msg| seen.push((msg.len(), msg[4])));
        assert_eq!(seen, vec![(10, 0xAB)]);

        // Truncated trailing message stops cleanly without panicking.
        let mut truncated = Vec::new();
        truncated.extend_from_slice(&20u16.to_ne_bytes());
        truncated.extend_from_slice(&[5, 18, 0, 0]);
        let mut trunc_seen = 0usize;
        iter_routing_messages(&truncated, 18, 8, |_| trunc_seen += 1);
        assert_eq!(trunc_seen, 0);
    }
}
