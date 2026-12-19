//! The WLAN API: this PC's own Wi-Fi link and the networks its radio hears.
//!
//! `WlanSession` is shared with `net::link::WinLinkReader`, which reads the
//! link for the monitor and the live diagnosis. Logs here carry counts,
//! durations and error codes only, never a network name or a BSSID.

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ops::Range;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::time::{Duration, Instant};

use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_any, wlan_interface_state_connected, wlan_intf_opcode_channel_number,
    wlan_intf_opcode_current_connection, wlan_intf_opcode_rssi,
    wlan_notification_acm_scan_complete, wlan_notification_acm_scan_fail, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanGetNetworkBssList, WlanOpenHandle, WlanQueryInterface,
    WlanRegisterNotification, WlanScan, L2_NOTIFICATION_DATA, WLAN_BSS_ENTRY, WLAN_BSS_LIST,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST, WLAN_INTF_OPCODE,
    WLAN_NOTIFICATION_SOURCE_ACM, WLAN_NOTIFICATION_SOURCE_NONE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::ie::{parse_ies, ssid_from_bytes};
use super::{band_of_channel, band_of_mhz, channel_of_mhz, Bss, CurrentLink, WifiApi};
use crate::discover::mac::format_mac;
use crate::net::link::{default_route_row, WifiUnavailable};
use crate::probe::WinApiError;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;

/// The Location page of Windows Settings. A constant: nothing from the UI
/// reaches `ShellExecuteW`.
const LOCATION_SETTINGS: PCWSTR = w!("ms-settings:privacy-location");

/// Owns memory allocated by the WLAN API and frees it with `WlanFreeMemory`.
pub(crate) struct WlanMem(*mut c_void);

impl WlanMem {
    pub(crate) fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for WlanMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer was returned by a WLAN API call and is freed once.
            unsafe { WlanFreeMemory(self.0) };
        }
    }
}

/// True when a buffer of `size` bytes holds a whole `T`.
pub(crate) fn fits<T>(size: u32) -> bool {
    usize::try_from(size).is_ok_and(|s| s >= size_of::<T>())
}

/// With several connected WLAN interfaces, the one on the default route;
/// otherwise the first connected one.
pub(crate) fn pick_wlan(connected: &[GUID], default: Option<GUID>) -> Option<GUID> {
    default
        .filter(|d| connected.contains(d))
        .or_else(|| connected.first().copied())
}

/// Where an entry's IEs lie in a BSS list of `total` bytes: `ie_size` bytes
/// at `ie_off` from the entry, which starts `entry_off` bytes into the list.
/// `None` when any of it lies past the end.
pub(crate) fn ie_slice(
    total: u32,
    entry_off: usize,
    ie_off: u32,
    ie_size: u32,
) -> Option<Range<usize>> {
    let start = entry_off.checked_add(usize::try_from(ie_off).ok()?)?;
    let end = start.checked_add(usize::try_from(ie_size).ok()?)?;
    (end <= usize::try_from(total).ok()?).then_some(start..end)
}

/// The `i`th entry's offset in a BSS list of `total` bytes, when the whole
/// entry lies inside it.
fn entry_offset(total: u32, i: usize) -> Option<usize> {
    let size = size_of::<WLAN_BSS_ENTRY>();
    let at = offset_of!(WLAN_BSS_LIST, wlanBssEntries).checked_add(i.checked_mul(size)?)?;
    (at.checked_add(size)? <= usize::try_from(total).ok()?).then_some(at)
}

/// One BSS list entry as a `Bss`; `None` when its frequency is in no band.
pub(crate) fn bss_from_entry(e: &WLAN_BSS_ENTRY, ies: &[u8]) -> Option<Bss> {
    let mhz = e.ulChCenterFrequency / 1000;
    let band = band_of_mhz(mhz)?;
    let channel = channel_of_mhz(mhz)?;
    let facts = parse_ies(ies, e.usCapabilityInformation, mhz, band);
    let len = (e.dot11Ssid.uSSIDLength as usize).min(e.dot11Ssid.ucSSID.len());
    Some(Bss {
        ssid: ssid_from_bytes(&e.dot11Ssid.ucSSID[..len]),
        bssid: format_mac(e.dot11Bssid),
        channel,
        band,
        center_mhz: facts.center_mhz,
        width_mhz: facts.width_mhz,
        rssi_dbm: e.lRssi,
        security: facts.security,
        wps: facts.wps,
    })
}

/// What `wlan_intf_opcode_current_connection` says, copied out of the WLAN
/// buffer.
pub(crate) struct Connection {
    /// Raw SSID bytes, at most the 32 the structure holds.
    pub ssid: Vec<u8>,
    pub bssid: [u8; 6],
    /// The receive rate, else the transmit rate, in kbps; 0 when neither is
    /// known.
    pub kbps: u32,
}

/// What a scan notification said: the interface and the ACM code.
type ScanNote = (GUID, u32);

/// The callback's context: a boxed sender, freed only after the handle that
/// can call back with it is closed.
struct NotifyCtx(*mut SyncSender<ScanNote>);

impl Drop for NotifyCtx {
    fn drop(&mut self) {
        // SAFETY: the pointer came from Box::into_raw and is reclaimed once.
        // `WlanSession::drop` has already unregistered and closed the handle,
        // and WlanCloseHandle waits for a running callback to return, so no
        // callback can still be using it.
        unsafe { drop(Box::from_raw(self.0)) };
    }
}

/// Runs on a WLAN service thread. It must not block or panic: it only copies
/// the interface and code of a scan's end into the channel, if there is room.
unsafe extern "system" fn on_acm_note(data: *mut L2_NOTIFICATION_DATA, ctx: *mut c_void) {
    // SAFETY: Windows passes a notification valid for this call, or null.
    // `ctx` is the `SyncSender` registered with this callback; it stays alive
    // until the handle is closed (see `NotifyCtx`). `SyncSender` is `Sync`,
    // so a shared reference from this thread is sound.
    let (Some(d), Some(tx)) = (unsafe { data.as_ref() }, unsafe {
        (ctx as *const SyncSender<ScanNote>).as_ref()
    }) else {
        return;
    };
    let ends = [
        wlan_notification_acm_scan_complete.0 as u32,
        wlan_notification_acm_scan_fail.0 as u32,
    ];
    if d.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM && ends.contains(&d.NotificationCode) {
        let _ = tx.try_send((d.InterfaceGuid, d.NotificationCode));
    }
}

/// An open WLAN client handle and the interface it reads. On drop it
/// unregisters notifications, closes the handle, and only then frees the
/// callback's context.
pub(crate) struct WlanSession {
    handle: HANDLE,
    guid: GUID,
    // Declared last on purpose: fields drop after `Drop::drop` has closed the
    // handle.
    notify: Option<NotifyCtx>,
}

impl Drop for WlanSession {
    fn drop(&mut self) {
        // SAFETY: the handle came from WlanOpenHandle and is closed once.
        // Unregistering first stops new callbacks; WlanCloseHandle waits for
        // one that is running. `notify` drops after this, so the callback's
        // context outlives every call that could use it.
        unsafe {
            if self.notify.is_some() {
                WlanRegisterNotification(
                    self.handle,
                    WLAN_NOTIFICATION_SOURCE_NONE,
                    true,
                    None,
                    None,
                    None,
                    None,
                );
            }
            WlanCloseHandle(self.handle, None);
        }
    }
}

impl WlanSession {
    /// Opens a handle, lists the interfaces, and lets `pick` choose one from
    /// the connected ones and all of them.
    fn open_with(
        pick: impl FnOnce(&[GUID], &[GUID]) -> Option<GUID>,
        none: impl FnOnce(usize) -> WifiUnavailable,
    ) -> Result<Self, WifiUnavailable> {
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
        let mut session = WlanSession {
            handle: raw,
            guid: GUID::zeroed(),
            notify: None,
        };

        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        // SAFETY: `list` is a live out-pointer; the result is freed by WlanMem.
        let rc = unsafe { WlanEnumInterfaces(session.handle, None, &mut list) };
        let list_mem = WlanMem(list as *mut c_void);
        if rc != 0 || list.is_null() {
            return Err(WifiUnavailable::NoAdapter);
        }
        // SAFETY: on success `list` points to a WLAN_INTERFACE_INFO_LIST
        // whose `dwNumberOfItems` entries follow inline; it lives until
        // `list_mem` drops, and the guids are copied out before then.
        let (connected, all): (Vec<GUID>, Vec<GUID>) = unsafe {
            let n = (*list).dwNumberOfItems as usize;
            let infos = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
            let connected = infos
                .iter()
                .filter(|i| i.isState == wlan_interface_state_connected)
                .map(|i| i.InterfaceGuid)
                .collect();
            (connected, infos.iter().map(|i| i.InterfaceGuid).collect())
        };
        drop(list_mem);
        session.guid = pick(&connected, &all).ok_or_else(|| none(all.len()))?;
        Ok(session)
    }

    /// The connected interface, preferring the one on the default route.
    pub(crate) fn open_connected() -> Result<Self, WifiUnavailable> {
        Self::open_with(
            |connected, _| pick_wlan(connected, default_route_row().map(|r| r.InterfaceGuid)),
            // An adapter that exists but is not connected is a different fact
            // from no adapter at all: the diagnosis blames Wi-Fi for one and
            // the PC for the other.
            |total| {
                if total > 0 {
                    WifiUnavailable::NotConnected
                } else {
                    WifiUnavailable::NoAdapter
                }
            },
        )
    }

    /// A connected interface if there is one, else the first. Scans use it.
    pub(crate) fn open_any() -> Result<Self, WifiUnavailable> {
        Self::open_with(
            |connected, all| {
                pick_wlan(connected, default_route_row().map(|r| r.InterfaceGuid))
                    .or_else(|| all.first().copied())
            },
            |_| WifiUnavailable::NoAdapter,
        )
    }

    /// Queries one interface opcode whose data is a `T`; returns the owned
    /// buffer only when the call succeeded and the buffer is big enough to
    /// read a `T` from.
    pub(crate) fn query<T>(&self, opcode: WLAN_INTF_OPCODE) -> Option<WlanMem> {
        let mut size = 0u32;
        let mut data: *mut c_void = std::ptr::null_mut();
        // SAFETY: all out-pointers reference live locals; `self.guid` is
        // valid for the call. On success `data` is a WLAN allocation owned by
        // WlanMem.
        let rc = unsafe {
            WlanQueryInterface(
                self.handle,
                &self.guid,
                opcode,
                None,
                &mut size,
                &mut data,
                None,
            )
        };
        let mem = WlanMem(data);
        (rc == 0 && !mem.0.is_null() && fits::<T>(size)).then_some(mem)
    }

    /// The signal in dBm. Windows gives it with Location off too.
    pub(crate) fn rssi(&self) -> Option<i32> {
        self.query::<i32>(wlan_intf_opcode_rssi).map(|m| {
            // SAFETY: the rssi opcode returns a LONG (i32) buffer, and
            // `query` checked it holds at least one.
            unsafe { *(m.as_ptr() as *const i32) }
        })
    }

    /// The current connection's attributes. `None` when Windows denies them
    /// (Location off) or the call fails.
    pub(crate) fn connection(&self) -> Option<Connection> {
        let m = self.query::<WLAN_CONNECTION_ATTRIBUTES>(wlan_intf_opcode_current_connection)?;
        // SAFETY: the current_connection opcode returns a
        // WLAN_CONNECTION_ATTRIBUTES, `query` checked the buffer holds a whole
        // one, and it is valid until `m` drops; everything is copied out.
        let a = unsafe {
            &(*(m.as_ptr() as *const WLAN_CONNECTION_ATTRIBUTES)).wlanAssociationAttributes
        };
        let len = (a.dot11Ssid.uSSIDLength as usize).min(a.dot11Ssid.ucSSID.len());
        Some(Connection {
            ssid: a.dot11Ssid.ucSSID[..len].to_vec(),
            bssid: a.dot11Bssid,
            kbps: if a.ulRxRate > 0 {
                a.ulRxRate
            } else {
                a.ulTxRate
            },
        })
    }

    fn channel(&self) -> Option<u16> {
        self.query::<u32>(wlan_intf_opcode_channel_number)
            .and_then(|m| {
                // SAFETY: the channel_number opcode returns a ULONG (u32)
                // buffer, and `query` checked it holds at least one.
                u16::try_from(unsafe { *(m.as_ptr() as *const u32) }).ok()
            })
    }

    /// Registers for scan notifications. `None` when Windows refuses; the
    /// caller then waits out the whole time instead.
    fn watch_scans(&mut self) -> Option<Receiver<ScanNote>> {
        let (tx, rx) = sync_channel::<ScanNote>(8);
        let ctx = Box::into_raw(Box::new(tx));
        // SAFETY: the handle is open; `on_acm_note` matches the callback
        // type; `ctx` stays valid until `NotifyCtx` drops after the handle is
        // closed.
        let rc = unsafe {
            WlanRegisterNotification(
                self.handle,
                WLAN_NOTIFICATION_SOURCE_ACM,
                true,
                Some(on_acm_note),
                Some(ctx as *const c_void),
                None,
                None,
            )
        };
        if rc != 0 {
            // SAFETY: registration failed, so Windows holds no copy of `ctx`;
            // it is reclaimed once, here.
            unsafe { drop(Box::from_raw(ctx)) };
            tracing::debug!(code = rc, "WLAN notification registration failed");
            return None;
        }
        debug_assert!(
            self.notify.is_none(),
            "watch_scans runs once per session; a second call would leak the first context"
        );
        self.notify = Some(NotifyCtx(ctx));
        Some(rx)
    }

    /// Asks the radio to scan and waits up to `wait` for it to end.
    fn scan(&mut self, wait: Duration) -> Result<(), WifiUnavailable> {
        let started = Instant::now();
        let notes = self.watch_scans();
        // SAFETY: the handle is open and `self.guid` is valid for the call.
        let rc = unsafe { WlanScan(self.handle, &self.guid, None, None, None) };
        if rc == ERROR_ACCESS_DENIED {
            return Err(WifiUnavailable::LocationOff);
        }
        if rc != 0 {
            // The cached list may still be useful; read it without waiting.
            tracing::debug!(code = rc, "WlanScan failed");
            return Ok(());
        }
        match notes {
            Some(rx) => {
                let code = wait_for_scan(&rx, self.guid, started + wait);
                tracing::debug!(
                    ms = started.elapsed().as_millis() as u64,
                    code,
                    "wifi scan ended"
                );
            }
            None => std::thread::sleep(wait),
        }
        Ok(())
    }

    /// Windows' BSS list for this interface: the cached one, or a fresh one
    /// right after a scan.
    fn read_bss_list(&self) -> Result<Vec<Bss>, WifiUnavailable> {
        let mut list: *mut WLAN_BSS_LIST = std::ptr::null_mut();
        // SAFETY: the handle is open, `self.guid` is valid for the call and
        // `list` is a live out-pointer; the result is freed by WlanMem.
        let rc = unsafe {
            WlanGetNetworkBssList(
                self.handle,
                &self.guid,
                None,
                dot11_BSS_type_any,
                false,
                None,
                &mut list,
            )
        };
        let mem = WlanMem(list as *mut c_void);
        if rc == ERROR_ACCESS_DENIED {
            return Err(WifiUnavailable::LocationOff);
        }
        if rc != 0 || list.is_null() {
            // The adapter exists (it was enumerated) but gives no list: its
            // radio is off, or it is going away.
            tracing::debug!(code = rc, "WlanGetNetworkBssList failed");
            return Err(WifiUnavailable::NotConnected);
        }
        let base = mem.as_ptr() as *const u8;
        // SAFETY: on success `list` points to a WLAN_BSS_LIST header.
        let (total, n) = unsafe { ((*list).dwTotalSize, (*list).dwNumberOfItems as usize) };
        // `dwNumberOfItems` is not trusted for the allocation: the entries
        // cannot outnumber what `dwTotalSize` bytes can hold.
        let mut out = Vec::with_capacity(n.min(total as usize / size_of::<WLAN_BSS_ENTRY>()));
        for i in 0..n {
            let Some(at) = entry_offset(total, i) else {
                break;
            };
            // SAFETY: `entry_offset` checked the whole entry lies inside the
            // list's `dwTotalSize` bytes, which live until `mem` drops. The
            // entry is plain data, copied out.
            let e: WLAN_BSS_ENTRY = unsafe { std::ptr::read_unaligned(base.add(at).cast()) };
            let ies: &[u8] = match ie_slice(total, at, e.ulIeOffset, e.ulIeSize) {
                // SAFETY: `ie_slice` checked the range lies inside the list,
                // and the slice is not used after `mem` drops.
                Some(r) => unsafe { std::slice::from_raw_parts(base.add(r.start), r.len()) },
                None => &[],
            };
            out.extend(bss_from_entry(&e, ies));
        }
        Ok(out)
    }
}

/// Waits until `deadline` for the end of a scan on `guid`. The ACM code
/// (complete or fail) when it came, else `None`.
fn wait_for_scan(rx: &Receiver<ScanNote>, guid: GUID, deadline: Instant) -> Option<u32> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((g, code)) if g == guid => return Some(code),
            Ok(_) => continue,
            Err(_) => return None,
        }
    }
}

/// Reads Wi-Fi through the WLAN API. Stateless: each call opens and closes
/// its own handle.
pub struct WinWifi;

impl WifiApi for WinWifi {
    fn current(&self) -> Result<CurrentLink, WifiUnavailable> {
        let s = WlanSession::open_connected()?;
        // RSSI works with Location off; if it fails too, report LocationOff.
        let rssi_dbm = s.rssi().ok_or(WifiUnavailable::LocationOff)?;
        // Denied with Location off: the name, BSSID and rate are then unknown.
        let conn = s.connection();
        let channel = s.channel();
        let bssid = conn.as_ref().map(|c| format_mac(c.bssid));
        let listed_band = bssid.as_ref().and_then(|b| {
            let list = s.read_bss_list().ok()?;
            list.into_iter().find(|x| &x.bssid == b).map(|x| x.band)
        });
        // A channel number alone is ambiguous (6 GHz reuses 1/5/9.. and 149+),
        // so a guess it cannot settle stays unknown.
        let band = listed_band.or_else(|| channel.and_then(band_of_channel));
        Ok(CurrentLink {
            ssid: conn.as_ref().and_then(|c| ssid_from_bytes(&c.ssid)),
            bssid,
            rssi_dbm,
            link_mbps: conn.and_then(|c| (c.kbps > 0).then_some(c.kbps / 1000)),
            channel,
            band,
        })
    }

    fn bss_list(&self, scan_first: bool, wait: Duration) -> Result<Vec<Bss>, WifiUnavailable> {
        let started = Instant::now();
        let mut s = WlanSession::open_any()?;
        if scan_first {
            s.scan(wait)?;
        }
        let list = s.read_bss_list();
        if let Ok(l) = &list {
            tracing::debug!(
                networks = l.len(),
                scanned = scan_first,
                ms = started.elapsed().as_millis() as u64,
                "wifi bss list read"
            );
        }
        list
    }
}

/// Opens Windows Settings at the Location page.
pub fn open_location_settings() -> Result<(), WinApiError> {
    // SAFETY: every string is a static NUL-terminated literal; no window is
    // passed.
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            LOCATION_SETTINGS,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 mean success; the rest are error codes.
    let code = r.0 as usize;
    if code <= 32 {
        return Err(WinApiError {
            call: "ShellExecuteW",
            code: code as u32,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "live")]
    use crate::wifi::SCAN_WAIT;
    use crate::wifi::{Band, Security};

    #[test]
    fn wlan_buffers_must_hold_the_whole_type() {
        assert!(!fits::<i32>(0));
        assert!(!fits::<i32>(3));
        assert!(fits::<i32>(4));
        let full = std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() as u32;
        assert!(!fits::<WLAN_CONNECTION_ATTRIBUTES>(full - 1));
        assert!(fits::<WLAN_CONNECTION_ATTRIBUTES>(full));
    }

    #[test]
    fn wlan_on_the_default_route_wins() {
        let (a, b, c) = (GUID::from_u128(1), GUID::from_u128(2), GUID::from_u128(3));
        assert_eq!(pick_wlan(&[a, b], Some(b)), Some(b));
        assert_eq!(pick_wlan(&[a, b], Some(c)), Some(a));
        assert_eq!(pick_wlan(&[a, b], None), Some(a));
        assert_eq!(pick_wlan(&[], Some(c)), None);
    }

    #[test]
    fn win_wifi_is_send_sync() {
        fn assert_ss<T: Send + Sync + 'static>() {}
        assert_ss::<WinWifi>();
    }

    #[test]
    fn ie_slice_outside_the_list_is_ignored() {
        assert_eq!(ie_slice(1000, 8, 400, 100), Some(408..508));
        assert_eq!(ie_slice(1000, 8, 400, 592), Some(408..1000));
        assert_eq!(ie_slice(1000, 8, 400, 593), None, "one byte past the end");
        assert_eq!(ie_slice(1000, 900, 400, 10), None, "starts past the end");
        assert_eq!(ie_slice(u32::MAX, usize::MAX, u32::MAX, u32::MAX), None);
    }

    fn entry(mhz: u32, ssid: &[u8], ies_cap: u16) -> WLAN_BSS_ENTRY {
        let mut e = WLAN_BSS_ENTRY {
            ulChCenterFrequency: mhz * 1000,
            lRssi: -61,
            usCapabilityInformation: ies_cap,
            dot11Bssid: [0x0a, 0xbb, 0xcc, 0x01, 0x02, 0xff],
            ..Default::default()
        };
        e.dot11Ssid.uSSIDLength = ssid.len() as u32;
        e.dot11Ssid.ucSSID[..ssid.len()].copy_from_slice(ssid);
        e
    }

    #[test]
    fn bss_entries_become_bss_with_their_band_channel_and_ies() {
        // HT operation: secondary channel above, any width allowed.
        let mut ht = vec![61, 22, 6, 0x05];
        ht.resize(24, 0);
        let b = bss_from_entry(&entry(2437, b"Home", 0), &ht).unwrap();
        assert_eq!(b.ssid.as_deref(), Some("Home"));
        assert_eq!(b.bssid, "0A:BB:CC:01:02:FF");
        assert_eq!((b.band, b.channel), (Band::Ghz24, 6));
        assert_eq!((b.width_mhz, b.center_mhz), (40, 2447));
        assert_eq!(
            (b.rssi_dbm, b.security, b.wps),
            (-61, Security::Open, false)
        );

        let b = bss_from_entry(&entry(5180, &[0; 4], 0x0010), &[]).unwrap();
        assert_eq!((b.ssid, b.band, b.channel), (None, Band::Ghz5, 36));
        assert_eq!(b.security, Security::Wep);

        assert_eq!(bss_from_entry(&entry(3000, b"x", 0), &[]), None);
    }

    #[test]
    fn ssid_length_past_the_buffer_is_clamped() {
        let mut e = entry(2412, b"abc", 0);
        e.dot11Ssid.uSSIDLength = 200;
        assert!(bss_from_entry(&e, &[]).is_some());
    }

    #[cfg(feature = "live")]
    #[test]
    fn live_wifi_reads_the_current_link() {
        match WinWifi.current() {
            Ok(c) => {
                eprintln!(
                    "live current: rssi {} dBm, channel {:?}, band {:?}, ssid known {}, bssid known {}, {:?} Mbps",
                    c.rssi_dbm,
                    c.channel,
                    c.band,
                    c.ssid.is_some(),
                    c.bssid.is_some(),
                    c.link_mbps
                );
                assert!((-100..=-20).contains(&c.rssi_dbm), "{}", c.rssi_dbm);
            }
            Err(e @ (WifiUnavailable::NoAdapter | WifiUnavailable::NotConnected)) => {
                eprintln!("live current: {e:?}");
            }
            Err(e) => panic!("unexpected {e:?}"),
        }
    }

    #[cfg(feature = "live")]
    #[test]
    fn live_wifi_scan_returns_networks_or_location_off() {
        let t = std::time::Instant::now();
        let r = WinWifi.bss_list(true, SCAN_WAIT);
        let took = t.elapsed();
        match &r {
            Ok(list) => eprintln!(
                "live scan: {} networks in {} ms",
                list.len(),
                took.as_millis()
            ),
            Err(e) => eprintln!("live scan: {e:?} in {} ms", took.as_millis()),
        }
        assert!(took < Duration::from_secs(6), "{took:?}");
        match r {
            Ok(list) => assert!(!list.is_empty()),
            Err(e) => assert_eq!(e, WifiUnavailable::LocationOff),
        }
    }

    /// The no-scan read the view uses to tell whether Location is on. The
    /// result depends on this PC's Location setting, so any expected value
    /// passes; the output records which one it was.
    #[cfg(feature = "live")]
    #[test]
    fn live_wifi_cached_list_reports_location_off() {
        let t = std::time::Instant::now();
        let r = WinWifi.bss_list(false, Duration::ZERO);
        let took = t.elapsed();
        match &r {
            Ok(list) => eprintln!(
                "live cached list: Ok, {} networks in {} ms",
                list.len(),
                took.as_millis()
            ),
            Err(e) => eprintln!("live cached list: {e:?} in {} ms", took.as_millis()),
        }
        assert!(took < Duration::from_secs(2), "{took:?}");
        match r {
            Ok(_)
            | Err(
                WifiUnavailable::LocationOff
                | WifiUnavailable::NoAdapter
                | WifiUnavailable::NotConnected,
            ) => {}
            Err(e) => panic!("unexpected {e:?}"),
        }
    }
}
