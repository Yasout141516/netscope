//! Scriptable Wi-Fi source for tests, in this crate and in the app.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::{Band, Bss, CurrentLink, Security, WifiApi};
use crate::net::link::WifiUnavailable;

pub struct FakeWifi {
    current: Mutex<Result<CurrentLink, WifiUnavailable>>,
    networks: Mutex<Vec<Bss>>,
    location_off: AtomicBool,
    delay: Mutex<Duration>,
    scans: AtomicUsize,
}

impl FakeWifi {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(Err(WifiUnavailable::NoAdapter)),
            networks: Mutex::new(Vec::new()),
            location_off: AtomicBool::new(false),
            delay: Mutex::new(Duration::ZERO),
            scans: AtomicUsize::new(0),
        }
    }

    pub fn current(self, c: Result<CurrentLink, WifiUnavailable>) -> Self {
        *self.current.lock().unwrap() = c;
        self
    }

    pub fn networks(self, n: Vec<Bss>) -> Self {
        *self.networks.lock().unwrap() = n;
        self
    }

    /// Every `bss_list` call then returns `Err(LocationOff)`.
    pub fn location_off(self) -> Self {
        self.location_off.store(true, Ordering::SeqCst);
        self
    }

    pub fn location_on(self) -> Self {
        self.location_off.store(false, Ordering::SeqCst);
        self
    }

    /// Flip Location on a shared fake.
    pub fn set_location_on(&self, on: bool) {
        self.location_off.store(!on, Ordering::SeqCst);
    }

    pub fn set_networks(&self, bss: Vec<Bss>) {
        *self.networks.lock().unwrap() = bss;
    }

    pub fn set_current(&self, c: Result<CurrentLink, WifiUnavailable>) {
        *self.current.lock().unwrap() = c;
    }

    /// How long a scan (`scan_first = true`) takes.
    pub fn scan_delay(self, d: Duration) -> Self {
        *self.delay.lock().unwrap() = d;
        self
    }

    /// Radio scans so far. A cached-list read (`scan_first = false`) is not
    /// one.
    pub fn scan_calls(&self) -> usize {
        self.scans.load(Ordering::SeqCst)
    }
}

impl Default for FakeWifi {
    fn default() -> Self {
        Self::new()
    }
}

impl WifiApi for FakeWifi {
    fn current(&self) -> Result<CurrentLink, WifiUnavailable> {
        self.current.lock().unwrap().clone()
    }

    fn bss_list(&self, scan_first: bool, _wait: Duration) -> Result<Vec<Bss>, WifiUnavailable> {
        if scan_first {
            self.scans.fetch_add(1, Ordering::SeqCst);
            let d = *self.delay.lock().unwrap();
            if !d.is_zero() {
                std::thread::sleep(d);
            }
        }
        if self.location_off.load(Ordering::SeqCst) {
            return Err(WifiUnavailable::LocationOff);
        }
        Ok(self.networks.lock().unwrap().clone())
    }
}

/// A WPA2 access point with a 20 MHz range. The band and center follow from
/// the channel (14 or lower is 2.4 GHz).
pub fn test_bss(ssid: Option<&str>, bssid: &str, channel: u16, rssi_dbm: i32) -> Bss {
    let (band, center_mhz) = if channel == 14 {
        (Band::Ghz24, 2484)
    } else if channel < 14 {
        (Band::Ghz24, 2407 + 5 * u32::from(channel))
    } else {
        (Band::Ghz5, 5000 + 5 * u32::from(channel))
    };
    Bss {
        ssid: ssid.map(str::to_string),
        bssid: bssid.to_string(),
        channel,
        band,
        center_mhz,
        width_mhz: 20,
        rssi_dbm,
        security: Security::Wpa2,
        wps: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::SCAN_WAIT;

    #[test]
    fn fake_wifi_location_off_refuses_every_list() {
        let w = FakeWifi::new()
            .networks(vec![test_bss(Some("a"), "AA:00:00:00:00:01", 1, -50)])
            .location_off();
        assert_eq!(
            w.bss_list(false, SCAN_WAIT),
            Err(WifiUnavailable::LocationOff)
        );
        assert_eq!(
            w.bss_list(true, SCAN_WAIT),
            Err(WifiUnavailable::LocationOff)
        );
        assert_eq!(w.scan_calls(), 1, "only the radio scan counts");
    }

    #[test]
    fn fake_wifi_lists_networks_when_location_is_on() {
        let w = FakeWifi::new()
            .location_off()
            .location_on()
            .networks(vec![test_bss(None, "AA:00:00:00:00:01", 36, -60)]);
        let list = w.bss_list(true, SCAN_WAIT).unwrap();
        assert_eq!(list[0].band, Band::Ghz5);
        assert_eq!(list[0].center_mhz, 5180);
    }

    #[test]
    fn shared_fake_changes_location_networks_and_link_at_runtime() {
        let fake = std::sync::Arc::new(FakeWifi::new());
        let api: &dyn WifiApi = fake.as_ref();
        assert_eq!(api.bss_list(false, SCAN_WAIT), Ok(vec![]));
        fake.set_location_on(false);
        assert_eq!(
            api.bss_list(false, SCAN_WAIT),
            Err(WifiUnavailable::LocationOff)
        );
        fake.set_location_on(true);
        fake.set_networks(vec![test_bss(None, "AA:00:00:00:00:01", 6, -55)]);
        assert_eq!(api.bss_list(false, SCAN_WAIT).unwrap().len(), 1);
        assert_eq!(api.current(), Err(WifiUnavailable::NoAdapter));
        fake.set_current(Err(WifiUnavailable::NotConnected));
        assert_eq!(api.current(), Err(WifiUnavailable::NotConnected));
    }
}
