use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Layer {
    Pc,
    Wifi,
    Router,
    Dns,
    Isp,
    Internet,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SampleKind {
    Router,
    Isp,
    Internet,
    Dns,
    WifiRssi,
    Throughput,
}

impl SampleKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SampleKind::Router => "router",
            SampleKind::Isp => "isp",
            SampleKind::Internet => "internet",
            SampleKind::Dns => "dns",
            SampleKind::WifiRssi => "wifi_rssi",
            SampleKind::Throughput => "throughput",
        }
    }

    pub fn parse(s: &str) -> Option<SampleKind> {
        match s {
            "router" => Some(SampleKind::Router),
            "isp" => Some(SampleKind::Isp),
            "internet" => Some(SampleKind::Internet),
            "dns" => Some(SampleKind::Dns),
            "wifi_rssi" => Some(SampleKind::WifiRssi),
            "throughput" => Some(SampleKind::Throughput),
            _ => None,
        }
    }
}

pub type NetworkId = String;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub network_id: NetworkId,
    pub kind: SampleKind,
    pub ts_ms: i64,
    pub value: Option<f64>,
    pub ok: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Obs {
    Rtt(f64),
    Timeout,
    Missing,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayerState {
    Ok,
    Slow,
    Down,
    Asleep,
    NotUsed,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Profile {
    Unknown,
    Home,
    NotMine,
}

impl Profile {
    pub fn allows_scanning(&self) -> bool {
        matches!(self, Profile::Home)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MonitorHealth {
    Running,
    Paused { reason: String },
    Stalled,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Range {
    H1,
    H24,
    D7,
}

impl Range {
    pub fn duration_ms(&self) -> i64 {
        match self {
            Range::H1 => 3_600_000,
            Range::H24 => 86_400_000,
            Range::D7 => 604_800_000,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_kind_round_trips() {
        for k in [
            SampleKind::Router,
            SampleKind::Isp,
            SampleKind::Internet,
            SampleKind::Dns,
            SampleKind::WifiRssi,
            SampleKind::Throughput,
        ] {
            assert_eq!(SampleKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(SampleKind::parse("nope"), None);
    }

    #[test]
    fn only_home_allows_scanning() {
        assert!(Profile::Home.allows_scanning());
        assert!(!Profile::NotMine.allows_scanning());
        assert!(!Profile::Unknown.allows_scanning());
    }

    #[test]
    fn range_durations() {
        assert_eq!(Range::H1.duration_ms(), 3_600_000);
        assert_eq!(Range::H24.duration_ms(), 86_400_000);
        assert_eq!(Range::D7.duration_ms(), 604_800_000);
    }
}
