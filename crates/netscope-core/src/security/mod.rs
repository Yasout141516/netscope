//! Shared types for the read-only security checks.

pub mod rules;
pub mod upnp;
pub mod words;

use serde::{Deserialize, Serialize};

use crate::discover::kind::DeviceKind;
use crate::store::DeviceRow;
use crate::wifi::{Bss, Security};

/// How much a finding matters. Ordered `Review > Info > Ok` for "worst".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Ok,
    Info,
    Review,
}

impl Severity {
    /// The snake_case name, as stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Ok => "ok",
            Severity::Info => "info",
            Severity::Review => "review",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "ok" => Severity::Ok,
            "info" => Severity::Info,
            "review" => Severity::Review,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Open,
    Known,
    Ignored,
}

impl FindingStatus {
    /// The snake_case name, as stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            FindingStatus::Open => "open",
            FindingStatus::Known => "known",
            FindingStatus::Ignored => "ignored",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "open" => FindingStatus::Open,
            "known" => FindingStatus::Known,
            "ignored" => FindingStatus::Ignored,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    UpnpOn,
    UpnpOff,
    UpnpMapping,
    WpsOn,
    WpsOff,
    WifiSecurity,
    AdminHttp,
    AdminHttps,
    PortTelnet,
    PortSmb,
    PortFtp,
    PortRdp,
    PortsOk,
    UnknownDevice,
    PrivateDevices,
}

impl FindingKind {
    /// The snake_case name, as stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            FindingKind::UpnpOn => "upnp_on",
            FindingKind::UpnpOff => "upnp_off",
            FindingKind::UpnpMapping => "upnp_mapping",
            FindingKind::WpsOn => "wps_on",
            FindingKind::WpsOff => "wps_off",
            FindingKind::WifiSecurity => "wifi_security",
            FindingKind::AdminHttp => "admin_http",
            FindingKind::AdminHttps => "admin_https",
            FindingKind::PortTelnet => "port_telnet",
            FindingKind::PortSmb => "port_smb",
            FindingKind::PortFtp => "port_ftp",
            FindingKind::PortRdp => "port_rdp",
            FindingKind::PortsOk => "ports_ok",
            FindingKind::UnknownDevice => "unknown_device",
            FindingKind::PrivateDevices => "private_devices",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "upnp_on" => FindingKind::UpnpOn,
            "upnp_off" => FindingKind::UpnpOff,
            "upnp_mapping" => FindingKind::UpnpMapping,
            "wps_on" => FindingKind::WpsOn,
            "wps_off" => FindingKind::WpsOff,
            "wifi_security" => FindingKind::WifiSecurity,
            "admin_http" => FindingKind::AdminHttp,
            "admin_https" => FindingKind::AdminHttps,
            "port_telnet" => FindingKind::PortTelnet,
            "port_smb" => FindingKind::PortSmb,
            "port_ftp" => FindingKind::PortFtp,
            "port_rdp" => FindingKind::PortRdp,
            "ports_ok" => FindingKind::PortsOk,
            "unknown_device" => FindingKind::UnknownDevice,
            "private_devices" => FindingKind::PrivateDevices,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct DeviceRef {
    pub name: String,
    pub ip: String,
    pub mac: String,
    pub kind: DeviceKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct PortMapping {
    pub protocol: String,
    pub external_port: u16,
    pub internal_client: String,
    pub internal_port: u16,
    pub description: String,
    pub enabled: bool,
}

/// What a check learnt about UPnP. Only `NotFound` and `Found` say anything
/// about the router.
#[derive(Debug, Clone, PartialEq)]
pub enum UpnpOutcome {
    /// No gateway, so no probe ran.
    Skipped,
    /// The probe couldn't run (no socket, no search sent, a panicked task).
    Failed,
    /// The search went out and the gateway didn't answer.
    NotFound,
    Found {
        mappings: Vec<PortMapping>,
        read_failed: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct FindingDetail {
    pub device: Option<DeviceRef>,
    pub port: Option<u16>,
    pub mapping: Option<PortMapping>,
    pub mappings: Option<u32>,
    pub upnp_read_failed: bool,
    pub security: Option<Security>,
    pub macs: Vec<String>,
    pub count: Option<u32>,
    #[serde(default)]
    pub ssid: Option<String>,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub ips: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Finding {
    pub kind: FindingKind,
    pub target: String,
    pub severity: Severity,
    pub detail: FindingDetail,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct FindingCopy {
    pub title: String,
    pub place: String,
    pub what: String,
    pub why: String,
    pub todo: String,
}

/// The BSSes of the network we're on. Input to the rules; never stored.
#[derive(Debug, Clone, PartialEq)]
pub struct WifiFacts {
    pub ssid: String,
    pub bss: Vec<Bss>,
}

/// Everything the rules look at. Input only; never stored or sent to the UI.
#[derive(Debug, Clone, PartialEq)]
pub struct SecurityFacts {
    /// The network's stored devices, hidden and offline ones included. The
    /// methods below pick which of them each rule looks at.
    pub devices: Vec<DeviceRow>,
    pub wifi: Option<WifiFacts>,
    pub upnp: UpnpOutcome,
}

impl SecurityFacts {
    /// The devices the check's scan just saw. See [`present`].
    pub fn present(&self) -> impl Iterator<Item = &DeviceRow> {
        present(&self.devices)
    }

    /// The router, when it is present. See [`gateway`].
    pub fn gateway(&self) -> Option<&DeviceRow> {
        gateway(&self.devices)
    }

    /// Devices the owner hasn't marked known, offline ones included: a device
    /// that isn't approved stays unapproved while it is away, and a phone that
    /// drops off for one check must not reopen a Known group. Hidden devices
    /// and the router are never "new".
    pub fn unapproved(&self) -> impl Iterator<Item = &DeviceRow> {
        self.devices
            .iter()
            .filter(|d| !d.known && !d.hidden && d.kind != DeviceKind::Router)
    }
}

/// Online and not hidden. Only these are judged on their ports: an offline
/// row keeps the ports it had when last seen, and a check's scan refreshes
/// only the devices it finds.
pub fn present(devices: &[DeviceRow]) -> impl Iterator<Item = &DeviceRow> {
    devices.iter().filter(|d| d.online && !d.hidden)
}

/// The router, only when it is present: an offline router is neither probed
/// nor judged on its stale ports.
pub fn gateway(devices: &[DeviceRow]) -> Option<&DeviceRow> {
    present(devices).find(|d| d.kind == DeviceKind::Router)
}

/// Every finding kind, for tests that cover them all.
#[cfg(test)]
pub(crate) const ALL_KINDS: [FindingKind; 15] = [
    FindingKind::UpnpOn,
    FindingKind::UpnpOff,
    FindingKind::UpnpMapping,
    FindingKind::WpsOn,
    FindingKind::WpsOff,
    FindingKind::WifiSecurity,
    FindingKind::AdminHttp,
    FindingKind::AdminHttps,
    FindingKind::PortTelnet,
    FindingKind::PortSmb,
    FindingKind::PortFtp,
    FindingKind::PortRdp,
    FindingKind::PortsOk,
    FindingKind::UnknownDevice,
    FindingKind::PrivateDevices,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// `as_str` gives the serde name, and `parse` reads it back.
    fn names_round_trip<T>(all: &[T], as_str: fn(T) -> &'static str, parse: fn(&str) -> Option<T>)
    where
        T: Copy + PartialEq + std::fmt::Debug + Serialize + serde::de::DeserializeOwned,
    {
        for &v in all {
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{}\"", as_str(v)));
            assert_eq!(serde_json::from_str::<T>(&json).unwrap(), v);
            assert_eq!(parse(as_str(v)), Some(v));
        }
        assert_eq!(parse("nope"), None);
    }

    #[test]
    fn finding_kind_names_round_trip() {
        names_round_trip(&ALL_KINDS, FindingKind::as_str, FindingKind::parse);
        names_round_trip(
            &[Severity::Ok, Severity::Info, Severity::Review],
            Severity::as_str,
            Severity::parse,
        );
        names_round_trip(
            &[
                FindingStatus::Open,
                FindingStatus::Known,
                FindingStatus::Ignored,
            ],
            FindingStatus::as_str,
            FindingStatus::parse,
        );
    }

    #[test]
    fn severity_orders_review_above_info_above_ok() {
        assert!(Severity::Review > Severity::Info && Severity::Info > Severity::Ok);
        assert_eq!(
            serde_json::to_string(&Severity::Review).unwrap(),
            "\"review\""
        );
        assert_eq!(
            serde_json::to_string(&FindingStatus::Known).unwrap(),
            "\"known\""
        );
    }

    #[test]
    fn finding_detail_round_trips_through_json() {
        let d = FindingDetail {
            device: Some(DeviceRef {
                name: "TV".into(),
                ip: "192.168.1.9".into(),
                mac: "AA:BB:CC:DD:EE:FF".into(),
                kind: DeviceKind::Tv,
            }),
            port: Some(23),
            mapping: Some(PortMapping {
                protocol: "TCP".into(),
                external_port: 8080,
                internal_client: "192.168.1.9".into(),
                internal_port: 80,
                description: "x".into(),
                enabled: true,
            }),
            security: Some(Security::Wpa2Wpa3),
            macs: vec!["AA:BB:CC:DD:EE:FF".into()],
            count: Some(1),
            ..FindingDetail::default()
        };
        let back: FindingDetail =
            serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(back, d);
        assert_eq!(FindingDetail::default().macs, Vec::<String>::new());
    }
}
