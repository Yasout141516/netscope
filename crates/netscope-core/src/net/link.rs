//! Wi-Fi link and adapter counters.

use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub struct WifiLink {
    /// `None` when Windows hides it (Location services off).
    pub ssid: Option<String>,
    pub rssi_dbm: i32,
    pub link_mbps: Option<u32>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum WifiUnavailable {
    LocationOff,
    ServiceStopped,
    /// No WLAN adapter, or the WLAN API could not be opened.
    NoAdapter,
    /// A WLAN adapter exists but is not connected to a network (Wi-Fi off,
    /// or not joined).
    NotConnected,
}

pub trait LinkReader: Send + Sync + 'static {
    fn wifi(&self) -> Result<WifiLink, WifiUnavailable>;
    /// Default-route adapter's in-octets plus out-octets.
    fn bytes_total(&self) -> Option<u64>;
}

/// Bytes per second from `(ts_ms, bytes)` pairs. `None` when time does not
/// advance or the counter went backwards (reset or wrap).
pub fn throughput_bps(prev: (i64, u64), now: (i64, u64)) -> Option<f64> {
    let dt_ms = now.0.checked_sub(prev.0)?;
    if dt_ms <= 0 || now.1 < prev.1 {
        return None;
    }
    Some((now.1 - prev.1) as f64 * 1000.0 / dt_ms as f64)
}

/// Scriptable reader for tests.
pub struct FakeLinkReader {
    pub wifi: Mutex<Result<WifiLink, WifiUnavailable>>,
    pub bytes: Mutex<Option<u64>>,
}

impl FakeLinkReader {
    pub fn new() -> Self {
        Self {
            wifi: Mutex::new(Err(WifiUnavailable::NoAdapter)),
            bytes: Mutex::new(None),
        }
    }
}

impl Default for FakeLinkReader {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkReader for FakeLinkReader {
    fn wifi(&self) -> Result<WifiLink, WifiUnavailable> {
        self.wifi
            .lock()
            .map(|g| g.clone())
            .unwrap_or(Err(WifiUnavailable::NoAdapter))
    }

    fn bytes_total(&self) -> Option<u64> {
        self.bytes.lock().ok().and_then(|g| *g)
    }
}

#[cfg(windows)]
mod win {
    use std::net::Ipv4Addr;

    use windows::Win32::NetworkManagement::IpHelper::{GetBestInterface, GetIfEntry2, MIB_IF_ROW2};

    use super::{LinkReader, WifiLink, WifiUnavailable};
    use crate::wifi::WlanSession;

    /// Reads Wi-Fi state via the WLAN API and counters via IP Helper. Stateless:
    /// a WLAN handle is opened and closed per call.
    pub struct WinLinkReader;

    impl WinLinkReader {
        pub fn new() -> WinLinkReader {
            WinLinkReader
        }
    }

    impl Default for WinLinkReader {
        fn default() -> Self {
            Self::new()
        }
    }

    impl LinkReader for WinLinkReader {
        fn wifi(&self) -> Result<WifiLink, WifiUnavailable> {
            // Service stopped, no adapter, or an adapter that is not connected.
            let s = WlanSession::open_connected()?;

            // RSSI works with Location off; if it fails too, report LocationOff.
            let rssi_dbm = s.rssi().ok_or(WifiUnavailable::LocationOff)?;

            // Errors here (access denied with Location off) are not fatal.
            let (ssid, link_mbps) = match s.connection() {
                Some(c) => (
                    (!c.ssid.is_empty()).then(|| String::from_utf8_lossy(&c.ssid).into_owned()),
                    (c.kbps > 0).then_some(c.kbps / 1000),
                ),
                None => (None, None),
            };
            Ok(WifiLink {
                ssid,
                rssi_dbm,
                link_mbps,
            })
        }

        fn bytes_total(&self) -> Option<u64> {
            let row = default_route_row()?;
            row.InOctets.checked_add(row.OutOctets)
        }
    }

    /// The interface row of the adapter that carries the default route.
    pub(crate) fn default_route_row() -> Option<MIB_IF_ROW2> {
        let dest = crate::probe::ip_to_u32(Ipv4Addr::new(1, 1, 1, 1));
        let mut index = 0u32;
        // SAFETY: `index` is a live out-pointer.
        if unsafe { GetBestInterface(dest, &mut index) } != 0 {
            return None;
        }
        // SAFETY: MIB_IF_ROW2 is plain data; all-zero is a valid value.
        let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
        row.InterfaceIndex = index;
        // SAFETY: `row` is a live, correctly sized MIB_IF_ROW2 with the index set.
        if unsafe { GetIfEntry2(&mut row) }.0 != 0 {
            return None;
        }
        Some(row)
    }
}

#[cfg(windows)]
pub(crate) use win::default_route_row;
#[cfg(windows)]
pub use win::WinLinkReader;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throughput_from_counter_deltas() {
        assert_eq!(throughput_bps((0, 1_000), (5_000, 6_000)), Some(1_000.0));
        assert_eq!(throughput_bps((5_000, 6_000), (0, 9_000)), None);
        assert_eq!(throughput_bps((0, 9_000), (5_000, 1_000)), None);
        assert_eq!(throughput_bps((1_000, 5), (1_000, 50)), None);
    }

    #[test]
    fn fake_reader_returns_settable_values() {
        let f = FakeLinkReader::new();
        assert_eq!(f.wifi(), Err(WifiUnavailable::NoAdapter));
        assert_eq!(f.bytes_total(), None);
        *f.wifi.lock().unwrap() = Ok(WifiLink {
            ssid: None,
            rssi_dbm: -60,
            link_mbps: Some(433),
        });
        *f.bytes.lock().unwrap() = Some(42);
        assert_eq!(f.wifi().unwrap().rssi_dbm, -60);
        assert_eq!(f.bytes_total(), Some(42));
    }

    #[cfg(windows)]
    #[test]
    fn win_link_reader_is_send_sync() {
        fn assert_ss<T: Send + Sync + 'static>() {}
        assert_ss::<WinLinkReader>();
    }
}
