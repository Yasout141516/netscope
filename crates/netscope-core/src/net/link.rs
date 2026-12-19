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
    use std::ffi::c_void;
    use std::net::Ipv4Addr;

    use windows::core::GUID;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::NetworkManagement::IpHelper::{GetBestInterface, GetIfEntry2, MIB_IF_ROW2};
    use windows::Win32::NetworkManagement::WiFi::{
        wlan_interface_state_connected, wlan_intf_opcode_current_connection, wlan_intf_opcode_rssi,
        WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
        WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST,
    };

    use super::{LinkReader, WifiLink, WifiUnavailable};

    const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;

    /// Owns a WLAN client handle and closes it on drop.
    struct WlanHandle(HANDLE);

    impl Drop for WlanHandle {
        fn drop(&mut self) {
            // SAFETY: the handle came from WlanOpenHandle and is closed once.
            unsafe {
                WlanCloseHandle(self.0, None);
            }
        }
    }

    /// Owns memory allocated by the WLAN API and frees it with `WlanFreeMemory`.
    struct WlanMem(*mut c_void);

    impl Drop for WlanMem {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the pointer was returned by a WLAN API call and is freed once.
                unsafe { WlanFreeMemory(self.0) };
            }
        }
    }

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

    /// True when a buffer of `size` bytes holds a whole `T`.
    pub(super) fn fits<T>(size: u32) -> bool {
        usize::try_from(size).is_ok_and(|s| s >= std::mem::size_of::<T>())
    }

    /// Queries one interface opcode whose data is a `T`; returns the owned
    /// buffer only when the call succeeded and the buffer is big enough to
    /// read a `T` from.
    fn query<T>(
        h: &WlanHandle,
        guid: &windows::core::GUID,
        opcode: windows::Win32::NetworkManagement::WiFi::WLAN_INTF_OPCODE,
    ) -> Option<WlanMem> {
        let mut size = 0u32;
        let mut data: *mut c_void = std::ptr::null_mut();
        // SAFETY: all out-pointers reference live locals; `guid` is valid for
        // the call. On success `data` is a WLAN allocation owned by WlanMem.
        let rc = unsafe { WlanQueryInterface(h.0, guid, opcode, None, &mut size, &mut data, None) };
        let mem = WlanMem(data);
        (rc == 0 && !mem.0.is_null() && fits::<T>(size)).then_some(mem)
    }

    impl LinkReader for WinLinkReader {
        fn wifi(&self) -> Result<WifiLink, WifiUnavailable> {
            let mut ver = 0u32;
            let mut raw = HANDLE::default();
            // SAFETY: out-pointers reference live locals.
            let rc = unsafe { WlanOpenHandle(2, None, &mut ver, &mut raw) };
            if rc == ERROR_SERVICE_NOT_ACTIVE {
                return Err(WifiUnavailable::ServiceStopped);
            }
            if rc != 0 {
                return Err(WifiUnavailable::NoAdapter);
            }
            let h = WlanHandle(raw);

            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            // SAFETY: `list` is a live out-pointer; the result is freed by WlanMem.
            let rc = unsafe { WlanEnumInterfaces(h.0, None, &mut list) };
            let list_mem = WlanMem(list as *mut c_void);
            if rc != 0 || list.is_null() {
                return Err(WifiUnavailable::NoAdapter);
            }
            // SAFETY: on success `list` points to a WLAN_INTERFACE_INFO_LIST
            // whose `dwNumberOfItems` entries follow inline; it lives until
            // `list_mem` drops, and the guids are copied out before then.
            let (connected, total): (Vec<GUID>, usize) = unsafe {
                let n = (*list).dwNumberOfItems as usize;
                let infos = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
                let connected = infos
                    .iter()
                    .filter(|i| i.isState == wlan_interface_state_connected)
                    .map(|i| i.InterfaceGuid)
                    .collect();
                (connected, n)
            };
            drop(list_mem);
            let default = default_route_row().map(|r| r.InterfaceGuid);
            // An adapter that exists but is not connected is a different fact from no
            // adapter at all: the diagnosis blames Wi-Fi for one and the PC for the other.
            let guid = pick_wlan(&connected, default).ok_or(if total > 0 {
                WifiUnavailable::NotConnected
            } else {
                WifiUnavailable::NoAdapter
            })?;

            // RSSI works with Location off; if it fails too, report LocationOff.
            let rssi_dbm = query::<i32>(&h, &guid, wlan_intf_opcode_rssi)
                .map(|m| {
                    // SAFETY: the rssi opcode returns a LONG (i32) buffer, and
                    // `query` checked it holds at least one.
                    unsafe { *(m.0 as *const i32) }
                })
                .ok_or(WifiUnavailable::LocationOff)?;

            // Errors here (access denied with Location off) are not fatal.
            let conn =
                query::<WLAN_CONNECTION_ATTRIBUTES>(&h, &guid, wlan_intf_opcode_current_connection);
            let (ssid, link_mbps) = match conn {
                Some(m) => {
                    // SAFETY: the current_connection opcode returns a
                    // WLAN_CONNECTION_ATTRIBUTES, `query` checked the buffer
                    // holds a whole one, and it is valid until `m` drops.
                    let a = unsafe {
                        &(*(m.0 as *const WLAN_CONNECTION_ATTRIBUTES)).wlanAssociationAttributes
                    };
                    let len = (a.dot11Ssid.uSSIDLength as usize).min(a.dot11Ssid.ucSSID.len());
                    let ssid = (len > 0)
                        .then(|| String::from_utf8_lossy(&a.dot11Ssid.ucSSID[..len]).into_owned());
                    let kbps = if a.ulRxRate > 0 {
                        a.ulRxRate
                    } else {
                        a.ulTxRate
                    };
                    (ssid, (kbps > 0).then_some(kbps / 1000))
                }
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
    fn default_route_row() -> Option<MIB_IF_ROW2> {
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

    /// With several connected WLAN interfaces, the one on the default route;
    /// otherwise the first connected one.
    pub(super) fn pick_wlan(connected: &[GUID], default: Option<GUID>) -> Option<GUID> {
        default
            .filter(|d| connected.contains(d))
            .or_else(|| connected.first().copied())
    }
}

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
    fn wlan_buffers_must_hold_the_whole_type() {
        use windows::Win32::NetworkManagement::WiFi::WLAN_CONNECTION_ATTRIBUTES;
        assert!(!win::fits::<i32>(0));
        assert!(!win::fits::<i32>(3));
        assert!(win::fits::<i32>(4));
        let full = std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() as u32;
        assert!(!win::fits::<WLAN_CONNECTION_ATTRIBUTES>(full - 1));
        assert!(win::fits::<WLAN_CONNECTION_ATTRIBUTES>(full));
    }

    #[cfg(windows)]
    #[test]
    fn wlan_on_the_default_route_wins() {
        use windows::core::GUID;
        let (a, b, c) = (GUID::from_u128(1), GUID::from_u128(2), GUID::from_u128(3));
        assert_eq!(win::pick_wlan(&[a, b], Some(b)), Some(b));
        assert_eq!(win::pick_wlan(&[a, b], Some(c)), Some(a));
        assert_eq!(win::pick_wlan(&[a, b], None), Some(a));
        assert_eq!(win::pick_wlan(&[], Some(c)), None);
    }

    #[cfg(windows)]
    #[test]
    fn win_link_reader_is_send_sync() {
        fn assert_ss<T: Send + Sync + 'static>() {}
        assert_ss::<WinLinkReader>();
    }
}
