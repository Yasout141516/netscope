//! Windows prober: ICMP via `IcmpSendEcho2`, TCP via `connect_timeout`,
//! DNS over a fresh UDP socket per call.

use std::ffi::c_void;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{GetLastError, HANDLE};
use windows::Win32::NetworkManagement::IpHelper::{
    IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho2, ICMP_ECHO_REPLY, IP_OPTION_INFORMATION,
};

use super::dns::{build_query, parse_response};
use super::{ProbeResult, Prober, WinApiError};

const IP_SUCCESS: u32 = 0;
const IP_DEST_NET_UNREACHABLE: u32 = 11002;
const IP_DEST_PORT_UNREACHABLE: u32 = 11005;
const IP_REQ_TIMED_OUT: u32 = 11010;
const IP_TTL_EXPIRED_TRANSIT: u32 = 11013;
const WSAEAFNOSUPPORT: u32 = 10047;
const ICMP_CALL: &str = "IcmpSendEcho2";

/// Owns an ICMP handle from `IcmpCreateFile`.
struct IcmpHandle(HANDLE);

// SAFETY: per MSDN, `IcmpSendEcho2` may be called concurrently from several
// threads on one handle; each synchronous call uses its own reply buffer. The
// handle is only closed in `Drop`, which has exclusive access.
unsafe impl Send for IcmpHandle {}
unsafe impl Sync for IcmpHandle {}

impl Drop for IcmpHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from IcmpCreateFile and is closed exactly once.
        unsafe {
            let _ = IcmpCloseHandle(self.0);
        }
    }
}

pub struct WinProber {
    icmp: IcmpHandle,
}

impl WinProber {
    pub fn new() -> Result<Self, WinApiError> {
        // SAFETY: plain FFI call with no arguments.
        let h = unsafe { IcmpCreateFile() }.map_err(|e| WinApiError {
            call: "IcmpCreateFile",
            code: e.code().0 as u32,
        })?;
        Ok(Self {
            icmp: IcmpHandle(h),
        })
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn next_id() -> u16 {
    static COUNTER: AtomicU16 = AtomicU16::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
    ((nanos ^ (nanos >> 16)) as u16) ^ c.wrapping_mul(0x9E37)
}

fn icmp_v4(handle: &IcmpHandle, target: Ipv4Addr, ttl: u8, timeout: Duration) -> ProbeResult {
    let dest = u32::from_ne_bytes(target.octets());
    let payload = [0u8; 32];
    let opts = IP_OPTION_INFORMATION {
        Ttl: ttl,
        ..Default::default()
    };
    // The reply buffer must be 8-byte aligned (a [u8; N] panics), hence u64.
    let mut buf = [0u64; 64];
    let timeout_ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
    let started = Instant::now();
    // SAFETY: payload/opts/buf outlive the synchronous call, sizes are passed
    // accurately, and the handle is valid for the lifetime of `handle`.
    let n = unsafe {
        IcmpSendEcho2(
            handle.0,
            None,
            None,
            None,
            dest,
            payload.as_ptr() as *const c_void,
            payload.len() as u16,
            Some(&opts),
            buf.as_mut_ptr() as *mut c_void,
            std::mem::size_of_val(&buf) as u32,
            timeout_ms,
        )
    };
    let elapsed = started.elapsed();
    if n == 0 {
        // SAFETY: reads the calling thread's last-error value.
        let code = unsafe { GetLastError() }.0;
        return match code {
            IP_REQ_TIMED_OUT => ProbeResult::Timeout,
            c => ProbeResult::Error(WinApiError {
                call: ICMP_CALL,
                code: c,
            }),
        };
    }
    // SAFETY: n > 0 means the buffer starts with an ICMP_ECHO_REPLY; it is
    // 8-byte aligned and large enough.
    let r = unsafe { &*(buf.as_ptr() as *const ICMP_ECHO_REPLY) };
    let from = IpAddr::V4(Ipv4Addr::from(r.Address.to_ne_bytes()));
    let rtt_ms = if r.RoundTripTime == 0 {
        ms(elapsed)
    } else {
        r.RoundTripTime as f64
    };
    match r.Status {
        IP_SUCCESS => ProbeResult::Reply { rtt_ms, from },
        IP_TTL_EXPIRED_TRANSIT => ProbeResult::TtlExpired { rtt_ms, from },
        // The target (or a router on the way) said it can't be reached: no answer.
        IP_REQ_TIMED_OUT | IP_DEST_NET_UNREACHABLE..=IP_DEST_PORT_UNREACHABLE => {
            ProbeResult::Timeout
        }
        code => ProbeResult::Error(WinApiError {
            call: ICMP_CALL,
            code,
        }),
    }
}

fn dns_probe(server: IpAddr, name: &str, timeout: Duration) -> ProbeResult {
    let bind: SocketAddr = match server {
        IpAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        IpAddr::V6(_) => (std::net::Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let timeout = timeout.max(Duration::from_millis(1));
    let started = Instant::now();
    let sock = match UdpSocket::bind(bind) {
        Ok(s) => s,
        Err(e) => return io_error("bind", &e),
    };
    // A socket that cannot even be set up (e.g. a link-local IPv6 resolver
    // without a scope id) is a local error, not a server that went quiet.
    if let Err(e) = sock.set_read_timeout(Some(timeout)) {
        return io_error("set_read_timeout", &e);
    }
    if let Err(e) = sock.set_write_timeout(Some(timeout)) {
        return io_error("set_write_timeout", &e);
    }
    if let Err(e) = sock.connect((server, 53)) {
        return io_error("connect", &e);
    }
    let id = next_id();
    if sock.send(&build_query(id, name)).is_err() {
        return ProbeResult::Timeout;
    }
    let mut buf = [0u8; 1500];
    loop {
        let left = timeout.saturating_sub(started.elapsed());
        if left.is_zero() || sock.set_read_timeout(Some(left)).is_err() {
            return ProbeResult::Timeout;
        }
        match sock.recv(&mut buf) {
            // Any well-formed response with our id means the server answered.
            Ok(n) => {
                if parse_response(id, &buf[..n]).is_ok() {
                    return ProbeResult::Reply {
                        rtt_ms: ms(started.elapsed()),
                        from: server,
                    };
                }
                // stray or malformed packet: keep waiting
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return ProbeResult::Timeout
            }
            // e.g. WSAECONNRESET from an ICMP port-unreachable: not an answer.
            Err(_) => return ProbeResult::Timeout,
        }
    }
}

/// A refused connection (the host sent RST) proves the host is up and
/// answering, so it counts as a reply with its RTT. Timed out or any other
/// failure: no reply.
fn tcp_result(outcome: Result<(), ErrorKind>, rtt_ms: f64, from: IpAddr) -> ProbeResult {
    match outcome {
        Ok(()) | Err(ErrorKind::ConnectionRefused) => ProbeResult::Reply { rtt_ms, from },
        Err(_) => ProbeResult::Timeout,
    }
}

fn io_error(call: &'static str, e: &std::io::Error) -> ProbeResult {
    ProbeResult::Error(WinApiError {
        call,
        code: e.raw_os_error().unwrap_or(0) as u32,
    })
}

impl Prober for WinProber {
    fn icmp(&self, target: IpAddr, ttl: u8, timeout: Duration) -> ProbeResult {
        match target {
            IpAddr::V4(v4) => icmp_v4(&self.icmp, v4, ttl, timeout),
            IpAddr::V6(_) => ProbeResult::Error(WinApiError {
                call: ICMP_CALL,
                code: WSAEAFNOSUPPORT,
            }),
        }
    }

    fn tcp_connect(&self, addr: SocketAddr, timeout: Duration) -> ProbeResult {
        let started = Instant::now();
        let outcome = TcpStream::connect_timeout(&addr, timeout.max(Duration::from_millis(1)))
            .map(|_| ())
            .map_err(|e| e.kind());
        tcp_result(outcome, ms(started.elapsed()), addr.ip())
    }

    fn dns(&self, server: IpAddr, name: &str, timeout: Duration) -> ProbeResult {
        dns_probe(server, name, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_tcp_connect_is_a_reply() {
        let ip: IpAddr = "192.168.0.1".parse().unwrap();
        assert_eq!(
            tcp_result(Err(ErrorKind::ConnectionRefused), 3.0, ip),
            ProbeResult::Reply {
                rtt_ms: 3.0,
                from: ip
            }
        );
        assert_eq!(
            tcp_result(Ok(()), 2.0, ip),
            ProbeResult::Reply {
                rtt_ms: 2.0,
                from: ip
            }
        );
        assert_eq!(
            tcp_result(Err(ErrorKind::TimedOut), 1000.0, ip),
            ProbeResult::Timeout
        );
    }

    #[test]
    fn dns_socket_that_cannot_connect_is_an_error_not_a_timeout() {
        // Windows refuses to connect a socket to the unspecified address;
        // the probe must report that as a local error (Missing upstream).
        let r = dns_probe(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            "example.com",
            Duration::from_millis(200),
        );
        assert!(
            matches!(
                r,
                ProbeResult::Error(WinApiError {
                    call: "connect",
                    ..
                })
            ),
            "{r:?}"
        );
    }

    #[test]
    fn win_prober_is_send_sync() {
        fn assert_ss<T: Send + Sync + 'static>() {}
        assert_ss::<WinProber>();
    }
}
