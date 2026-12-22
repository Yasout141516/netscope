//! Wi-Fi: the radio's view of this PC's link and its neighbours.

pub mod analyze;
pub mod fake;
pub mod ie;
#[cfg(windows)]
mod win;

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::net::link::WifiUnavailable;

pub use analyze::{
    analyze, Advice, AdviceStatus, Analysis, BandView, ChannelBar, NeighbourWord, NetworkGroup,
    Yours,
};
pub use fake::{test_bss, FakeWifi};
#[cfg(windows)]
pub(crate) use win::WlanSession;
#[cfg(windows)]
pub use win::{open_location_settings, WinWifi};

/// How long a scan may take before the cached list is read.
pub const SCAN_WAIT: Duration = Duration::from_secs(4);

/// Signals below this (dBm) are weak. The Diagnose verdict shares it.
pub const WEAK_BELOW_DBM: i32 = -75;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Band {
    Ghz24,
    Ghz5,
    Ghz6,
}

impl Band {
    /// Every band, lowest first (the order `Ord` uses).
    pub const ALL: [Band; 3] = [Band::Ghz24, Band::Ghz5, Band::Ghz6];

    pub fn as_str(self) -> &'static str {
        match self {
            Band::Ghz24 => "2.4",
            Band::Ghz5 => "5",
            Band::Ghz6 => "6",
        }
    }

    pub fn parse(s: &str) -> Option<Band> {
        match s {
            "2.4" => Some(Band::Ghz24),
            "5" => Some(Band::Ghz5),
            "6" => Some(Band::Ghz6),
            _ => None,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Security {
    Open,
    Owe,
    Wep,
    Wpa,
    Wpa2,
    Wpa3,
    Wpa2Wpa3,
    Enterprise,
}

impl Security {
    pub fn as_str(self) -> &'static str {
        match self {
            Security::Open => "open",
            Security::Owe => "owe",
            Security::Wep => "wep",
            Security::Wpa => "wpa",
            Security::Wpa2 => "wpa2",
            Security::Wpa3 => "wpa3",
            Security::Wpa2Wpa3 => "wpa2wpa3",
            Security::Enterprise => "enterprise",
        }
    }

    pub fn parse(s: &str) -> Option<Security> {
        Some(match s {
            "open" => Security::Open,
            "owe" => Security::Owe,
            "wep" => Security::Wep,
            "wpa" => Security::Wpa,
            "wpa2" => Security::Wpa2,
            "wpa3" => Security::Wpa3,
            "wpa2wpa3" => Security::Wpa2Wpa3,
            "enterprise" => Security::Enterprise,
            _ => return None,
        })
    }
}

/// One access point (BSS) seen in a scan.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bss {
    /// `None` for a hidden network.
    pub ssid: Option<String>,
    /// Uppercase with colons.
    pub bssid: String,
    pub channel: u16,
    pub band: Band,
    pub center_mhz: u32,
    pub width_mhz: u16,
    pub rssi_dbm: i32,
    pub security: Security,
    pub wps: bool,
}

impl Bss {
    /// Test helper: set the width and the center it is measured around.
    pub fn with_width(mut self, width_mhz: u16, center_mhz: u32) -> Self {
        self.width_mhz = width_mhz;
        self.center_mhz = center_mhz;
        self
    }
}

/// The connection this PC has right now.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CurrentLink {
    pub ssid: Option<String>,
    pub bssid: Option<String>,
    pub rssi_dbm: i32,
    pub link_mbps: Option<u32>,
    pub channel: Option<u16>,
    pub band: Option<Band>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LocationState {
    On,
    Off,
    Unknown,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SignalQuality {
    Excellent,
    Good,
    Fair,
    Weak,
}

pub fn signal_quality(rssi_dbm: i32) -> SignalQuality {
    match rssi_dbm {
        r if r >= -50 => SignalQuality::Excellent,
        r if r >= -67 => SignalQuality::Good,
        r if r >= WEAK_BELOW_DBM => SignalQuality::Fair,
        _ => SignalQuality::Weak,
    }
}

pub fn band_of_mhz(mhz: u32) -> Option<Band> {
    match mhz {
        2400..=2500 => Some(Band::Ghz24),
        5150..=5895 => Some(Band::Ghz5),
        5925..=7125 => Some(Band::Ghz6),
        _ => None,
    }
}

pub fn channel_of_mhz(mhz: u32) -> Option<u16> {
    let ch = match band_of_mhz(mhz)? {
        Band::Ghz24 if mhz == 2484 => 14,
        Band::Ghz24 => mhz.checked_sub(2407)? / 5,
        Band::Ghz5 => (mhz - 5000) / 5,
        Band::Ghz6 if mhz == 5935 => 2,
        Band::Ghz6 => mhz.checked_sub(5950)? / 5,
    };
    u16::try_from(ch).ok()
}

/// Center frequency of a channel (the inverse of `channel_of_mhz`).
pub fn center_mhz(band: Band, ch: u16) -> u32 {
    let ch32 = u32::from(ch);
    match band {
        Band::Ghz24 if ch == 14 => 2484,
        Band::Ghz24 => 2407 + 5 * ch32,
        Band::Ghz5 => 5000 + 5 * ch32,
        Band::Ghz6 if ch == 2 => 5935,
        Band::Ghz6 => 5950 + 5 * ch32,
    }
}

/// The band of a channel number, only when the number alone settles it.
/// 6 GHz numbers (1, 5, 9, ... 233) collide with 2.4 GHz 1/5/9/13 and 5 GHz
/// 149-177, so those give `None`. 6 GHz channel 2 is told apart by frequency.
pub fn band_of_channel(ch: u16) -> Option<Band> {
    match ch {
        2 | 3 | 4 | 6 | 7 | 8 | 10 | 11 | 12 | 14 => Some(Band::Ghz24),
        36..=64 | 100..=144 if ch.is_multiple_of(4) => Some(Band::Ghz5),
        1..=233 if ch % 4 == 1 && !matches!(ch, 1 | 5 | 9 | 13 | 149..=177) => Some(Band::Ghz6),
        _ => None,
    }
}

/// The spectrum a BSS occupies, in MHz: `center +- width / 2`.
pub fn range_mhz(b: &Bss) -> (u32, u32) {
    let half = u32::from(b.width_mhz) / 2;
    (b.center_mhz.saturating_sub(half), b.center_mhz + half)
}

/// MHz shared by two ranges; 0 when they only touch or are apart.
pub fn overlap_mhz(a: (u32, u32), b: (u32, u32)) -> u32 {
    a.1.min(b.1).saturating_sub(a.0.max(b.0))
}

pub trait WifiApi: Send + Sync + 'static {
    fn current(&self) -> Result<CurrentLink, WifiUnavailable>;
    /// With `scan_first` false this is Windows' cached list: cheap, and how
    /// the app checks Location without using the radio.
    fn bss_list(&self, scan_first: bool, wait: Duration) -> Result<Vec<Bss>, WifiUnavailable>;
}

#[cfg(test)]
mod tests {
    #[test]
    fn security_round_trips_through_json() {
        for s in [
            Security::Open,
            Security::Owe,
            Security::Wep,
            Security::Wpa,
            Security::Wpa2,
            Security::Wpa3,
            Security::Wpa2Wpa3,
            Security::Enterprise,
        ] {
            let json = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<Security>(&json).unwrap(), s);
        }
        assert_eq!(serde_json::to_string(&Security::Wpa2).unwrap(), "\"Wpa2\"");
    }

    use super::*;

    #[test]
    fn frequencies_map_to_band_and_channel() {
        let f = |m| (band_of_mhz(m), channel_of_mhz(m));
        assert_eq!(f(2412), (Some(Band::Ghz24), Some(1)));
        assert_eq!(f(2437).1, Some(6));
        assert_eq!(f(2484).1, Some(14));
        assert_eq!(f(5180), (Some(Band::Ghz5), Some(36)));
        assert_eq!(f(5745).1, Some(149));
        assert_eq!(f(5955), (Some(Band::Ghz6), Some(1)));
        assert_eq!(f(3000), (None, None));
    }

    #[test]
    fn six_ghz_channel_two_maps_both_ways() {
        assert_eq!(band_of_mhz(5935), Some(Band::Ghz6));
        assert_eq!(channel_of_mhz(5935), Some(2));
        assert_eq!(band_of_channel(2), Some(Band::Ghz24));
        assert_eq!(center_mhz(Band::Ghz6, 2), 5935);
        assert_eq!(center_mhz(Band::Ghz6, 1), 5955);
    }

    #[test]
    fn band_of_channel_only_when_unambiguous() {
        for c in [2, 3, 4, 6, 7, 8, 10, 11, 12, 14] {
            assert_eq!(band_of_channel(c), Some(Band::Ghz24), "{c}");
        }
        for c in (36..=64).step_by(4).chain((100..=144).step_by(4)) {
            assert_eq!(band_of_channel(c), Some(Band::Ghz5), "{c}");
        }
        for c in [17, 21, 37, 101, 181, 233] {
            assert_eq!(band_of_channel(c), Some(Band::Ghz6), "{c}");
        }
        for c in [1, 5, 9, 13, 149, 153, 157, 161, 165, 169, 173, 177] {
            assert_eq!(band_of_channel(c), None, "{c}");
        }
        for c in [0, 15, 20, 35, 66, 99, 146, 237, 1000] {
            assert_eq!(band_of_channel(c), None, "{c}");
        }
    }

    #[test]
    fn signal_quality_thresholds() {
        use SignalQuality::*;
        let q = signal_quality;
        assert_eq!(q(-50), Excellent);
        assert_eq!(q(-51), Good);
        assert_eq!(q(-67), Good);
        assert_eq!(q(-68), Fair);
        assert_eq!(q(-75), Fair);
        assert_eq!(q(-76), Weak);
    }

    #[test]
    fn ranges_overlap_only_when_they_share_spectrum() {
        let r = |ch| range_mhz(&test_bss(None, "AA:BB:CC:00:00:01", ch, -60));
        assert_eq!(overlap_mhz(r(1), r(6)), 0);
        assert_eq!(overlap_mhz(r(1), r(4)), 5);
        let wide = test_bss(None, "AA:BB:CC:00:00:01", 36, -60).with_width(80, 5210);
        assert_eq!(overlap_mhz(range_mhz(&wide), r(44)), 20);
    }

    #[test]
    fn storage_names_round_trip() {
        for b in Band::ALL {
            assert_eq!(Band::parse(b.as_str()), Some(b));
        }
        for s in [
            Security::Open,
            Security::Owe,
            Security::Wep,
            Security::Wpa,
            Security::Wpa2,
            Security::Wpa3,
            Security::Wpa2Wpa3,
            Security::Enterprise,
        ] {
            assert_eq!(Security::parse(s.as_str()), Some(s));
        }
        assert_eq!(Security::parse("nope"), None);
    }
}
