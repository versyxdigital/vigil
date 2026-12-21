//! Minimal pure-stdlib ``systemd`` readiness and watchdog notification
//! client (``sd_notify(3)``).
//!
//! Completely inert on non-Linux platforms and on Linux hosts without
//! ``NOTIFY_SOCKET`` set — zero extra dependencies, zero background work when
//! not running under a notify/watchdog-enabled unit.

use std::time::Duration;

/// Parses ``WATCHDOG_USEC`` into a recommended ping period (half the configured
/// timeout, matching ``sd_notify(3)`` guidance).
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub fn parse_watchdog_usec(raw: &str) -> Option<Duration> {
    let usec: u64 = raw.trim().parse().ok()?;
    if usec == 0 {
        return None;
    }
    Some(Duration::from_micros((usec / 2).max(1)))
}

/// Returns the interval at which Vigil should send ``WATCHDOG=1`` pings, or
/// ``None`` when ``WATCHDOG_USEC`` is unset or not applicable.
#[cfg(target_os = "linux")]
pub fn watchdog_interval() -> Option<Duration> {
    std::env::var_os("NOTIFY_SOCKET")?;
    let raw = std::env::var("WATCHDOG_USEC").ok()?;
    parse_watchdog_usec(&raw)
}

#[cfg(not(target_os = "linux"))]
pub fn watchdog_interval() -> Option<Duration> {
    None
}

/// Tells ``systemd`` that Vigil has bound its listener and started sampling.
pub fn notify_ready() {
    send("READY=1");
}

/// Tells ``systemd`` that Vigil's sampler is still healthy.
pub fn notify_watchdog() {
    send("WATCHDOG=1");
}

/// Tells ``systemd`` that Vigil is beginning a clean shutdown.
pub fn notify_stopping() {
    send("STOPPING=1");
}

#[cfg(target_os = "linux")]
fn send(payload: &str) {
    let Some(raw) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let _ = send_to_socket(&raw, payload);
}

#[cfg(not(target_os = "linux"))]
fn send(_payload: &str) {}

#[cfg(target_os = "linux")]
fn send_to_socket(raw: &std::ffi::OsStr, payload: &str) -> std::io::Result<()> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    use std::path::Path;

    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return Ok(());
    }
    let sock = UnixDatagram::unbound()?;
    if bytes[0] == b'@' {
        let addr = SocketAddr::from_abstract_name(&bytes[1..])?;
        sock.send_to_addr(payload.as_bytes(), &addr)?;
    } else {
        sock.send_to(payload.as_bytes(), Path::new(raw))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::parse_watchdog_usec;

    #[test]
    fn parses_watchdog_usec_to_half_interval() {
        assert_eq!(
            parse_watchdog_usec("30000000"),
            Some(Duration::from_secs(15))
        );
        assert_eq!(
            parse_watchdog_usec(" 2000000 \n"),
            Some(Duration::from_secs(1))
        );
        assert_eq!(parse_watchdog_usec("1"), Some(Duration::from_micros(1)));
        assert_eq!(parse_watchdog_usec("0"), None);
        assert_eq!(parse_watchdog_usec(""), None);
        assert_eq!(parse_watchdog_usec("not-a-number"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn delivers_datagram_to_unix_socket_path() {
        use std::os::unix::net::UnixDatagram;

        let dir = std::env::temp_dir().join(format!("vigil-sd-notify-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("notify.sock");
        let _ = std::fs::remove_file(&path);
        let server = UnixDatagram::bind(&path).unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        super::send_to_socket(path.as_os_str(), "READY=1").unwrap();
        let mut buf = [0u8; 32];
        let n = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }
}
