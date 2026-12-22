//! What a device probably is, and why we think so.

use serde::{Deserialize, Serialize};

use super::ports::port_label;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum DeviceKind {
    Router,
    ThisPc,
    Computer,
    Phone,
    Tv,
    Printer,
    Camera,
    Nas,
    Unknown,
}

impl DeviceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceKind::Router => "router",
            DeviceKind::ThisPc => "this_pc",
            DeviceKind::Computer => "computer",
            DeviceKind::Phone => "phone",
            DeviceKind::Tv => "tv",
            DeviceKind::Printer => "printer",
            DeviceKind::Camera => "camera",
            DeviceKind::Nas => "nas",
            DeviceKind::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "router" => DeviceKind::Router,
            "this_pc" => DeviceKind::ThisPc,
            "computer" => DeviceKind::Computer,
            "phone" => DeviceKind::Phone,
            "tv" => DeviceKind::Tv,
            "printer" => DeviceKind::Printer,
            "camera" => DeviceKind::Camera,
            "nas" => DeviceKind::Nas,
            "unknown" => DeviceKind::Unknown,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Router => "Router",
            DeviceKind::ThisPc => "This PC",
            DeviceKind::Computer => "Computer",
            DeviceKind::Phone => "Phone",
            DeviceKind::Tv => "TV or streamer",
            DeviceKind::Printer => "Printer",
            DeviceKind::Camera => "Camera",
            DeviceKind::Nas => "NAS",
            DeviceKind::Unknown => "Unknown",
        }
    }
}

/// Where a device's hostname came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum NameOrigin {
    Mdns,
    Netbios,
    ReverseDns,
}

impl NameOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            NameOrigin::Mdns => "mdns",
            NameOrigin::Netbios => "netbios",
            NameOrigin::ReverseDns => "rdns",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "mdns" => Some(NameOrigin::Mdns),
            "netbios" => Some(NameOrigin::Netbios),
            "rdns" => Some(NameOrigin::ReverseDns),
            _ => None,
        }
    }
}

pub struct KindFacts<'a> {
    pub is_gateway: bool,
    pub is_this_pc: bool,
    pub vendor: Option<&'a str>,
    pub private_mac: bool,
    pub hostname: Option<&'a str>,
    pub origin: Option<NameOrigin>,
    pub services: &'a [String],
    pub ports: &'a [u16],
}

impl KindFacts<'_> {
    fn has_port(&self, p: u16) -> bool {
        self.ports.contains(&p)
    }

    /// Services are short forms such as `_googlecast._tcp`; match on the prefix.
    fn has_service(&self, prefix: &str) -> bool {
        self.services.iter().any(|s| s.starts_with(prefix))
    }
}

fn contains_ci(text: Option<&str>, needle: &str) -> bool {
    text.is_some_and(|t| t.to_lowercase().contains(needle))
}

pub fn guess_kind(f: &KindFacts) -> DeviceKind {
    if f.is_gateway {
        return DeviceKind::Router;
    }
    if f.is_this_pc {
        return DeviceKind::ThisPc;
    }
    if f.has_port(9100)
        || f.has_service("_ipp")
        || f.has_service("_printer")
        || f.has_service("_pdl-datastream")
    {
        return DeviceKind::Printer;
    }
    if f.has_port(554) {
        return DeviceKind::Camera;
    }
    let desktop = f.has_port(445) || f.has_port(3389);
    if f.has_port(8001)
        || f.has_port(8008)
        || ((f.has_service("_googlecast") || f.has_service("_airplay")) && !desktop)
    {
        return DeviceKind::Tv;
    }
    if contains_ci(f.vendor, "synology") || contains_ci(f.vendor, "qnap") {
        return DeviceKind::Nas;
    }
    if desktop || f.has_service("_workstation") || f.has_service("_smb") {
        return DeviceKind::Computer;
    }
    if ["iphone", "ipad", "android", "galaxy", "pixel"]
        .iter()
        .any(|n| contains_ci(f.hostname, n))
    {
        return DeviceKind::Phone;
    }
    DeviceKind::Unknown
}

/// The "How it was identified" text.
pub fn explain(f: &KindFacts, kind: DeviceKind) -> String {
    if kind == DeviceKind::Unknown
        && f.private_mac
        && f.hostname.is_none()
        && f.services.is_empty()
        && f.ports.is_empty()
    {
        return "Private MAC, no name announced, no open ports. Most likely a visitor's phone. Name it if you know it, or check your router if you do not."
            .to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    if f.is_gateway {
        parts.push("It is your gateway, where all traffic leaves the network.".to_string());
    }
    if let Some(v) = f.vendor {
        parts.push(format!("Its MAC belongs to {v}."));
    } else if f.private_mac {
        parts.push("It uses a private (random) MAC, so the brand is hidden.".to_string());
    }
    if let Some(h) = f.hostname {
        parts.push(match f.origin {
            Some(NameOrigin::Mdns) => format!("It announced the name {h} over mDNS."),
            Some(NameOrigin::Netbios) => format!("It announced the name {h} over NetBIOS."),
            _ => format!("Your router knows it as {h}."),
        });
    }
    for p in f.ports {
        parts.push(format!("Port {p} ({}) is open.", port_label(*p)));
    }
    if parts.is_empty() {
        parts.push("Nothing it announced says what it is.".to_string());
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    #[test]
    fn device_kind_round_trips_through_json() {
        for k in [
            DeviceKind::Router,
            DeviceKind::ThisPc,
            DeviceKind::Computer,
            DeviceKind::Phone,
            DeviceKind::Tv,
            DeviceKind::Printer,
            DeviceKind::Camera,
            DeviceKind::Nas,
            DeviceKind::Unknown,
        ] {
            let json = serde_json::to_string(&k).unwrap();
            assert_eq!(serde_json::from_str::<DeviceKind>(&json).unwrap(), k);
        }
        assert_eq!(
            serde_json::to_string(&DeviceKind::ThisPc).unwrap(),
            "\"ThisPc\""
        );
    }

    use super::*;

    fn facts<'a>(services: &'a [String], ports: &'a [u16]) -> KindFacts<'a> {
        KindFacts {
            is_gateway: false,
            is_this_pc: false,
            vendor: None,
            private_mac: false,
            hostname: None,
            origin: None,
            services,
            ports,
        }
    }

    type Case = (Vec<String>, Vec<u16>, Option<&'static str>, DeviceKind);

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn gateway_is_router_and_self_is_this_pc() {
        let mut f = facts(&[], &[9100]);
        f.is_gateway = true;
        f.is_this_pc = true;
        assert_eq!(guess_kind(&f), DeviceKind::Router);
        f.is_gateway = false;
        assert_eq!(guess_kind(&f), DeviceKind::ThisPc);
    }

    #[test]
    fn kind_rules_in_order() {
        let cases: Vec<Case> = vec![
            (vec![], vec![9100], None, DeviceKind::Printer),
            (vec![], vec![554], None, DeviceKind::Camera),
            (vec![], vec![8001], None, DeviceKind::Tv),
            (s(&["_googlecast._tcp"]), vec![], None, DeviceKind::Tv),
            (vec![], vec![], Some("Synology Inc."), DeviceKind::Nas),
            (vec![], vec![445], None, DeviceKind::Computer),
            (s(&["_airplay._tcp"]), vec![445], None, DeviceKind::Computer),
            (s(&["_ipp._tcp"]), vec![554], None, DeviceKind::Printer),
        ];
        for (services, ports, vendor, want) in cases {
            let mut f = facts(&services, &ports);
            f.vendor = vendor;
            assert_eq!(guess_kind(&f), want, "{services:?} {ports:?} {vendor:?}");
        }
    }

    #[test]
    fn phone_hostnames_are_phones() {
        for h in ["Galaxy-S23", "iPhone", "android-3f2a", "Pixel-7"] {
            let mut f = facts(&[], &[]);
            f.hostname = Some(h);
            assert_eq!(guess_kind(&f), DeviceKind::Phone, "{h}");
        }
    }

    #[test]
    fn private_mac_with_nothing_gives_the_visitor_sentence() {
        let mut f = facts(&[], &[]);
        f.private_mac = true;
        let kind = guess_kind(&f);
        assert_eq!(kind, DeviceKind::Unknown);
        assert_eq!(
            explain(&f, kind),
            "Private MAC, no name announced, no open ports. Most likely a visitor's phone. Name it if you know it, or check your router if you do not."
        );
    }

    #[test]
    fn explanation_names_vendor_name_source_and_ports() {
        let services = s(&["_airplay._tcp"]);
        let ports = [8001];
        let mut f = facts(&services, &ports);
        f.vendor = Some("Samsung");
        f.hostname = Some("living-room");
        f.origin = Some(NameOrigin::Mdns);
        let text = explain(&f, guess_kind(&f));
        assert!(text.contains("Samsung"), "{text}");
        assert!(text.contains("mDNS"), "{text}");
        assert!(text.contains("8001 (TV remote)"), "{text}");
    }

    #[test]
    fn enums_round_trip_through_text() {
        for k in [
            DeviceKind::Router,
            DeviceKind::ThisPc,
            DeviceKind::Computer,
            DeviceKind::Phone,
            DeviceKind::Tv,
            DeviceKind::Printer,
            DeviceKind::Camera,
            DeviceKind::Nas,
            DeviceKind::Unknown,
        ] {
            assert_eq!(DeviceKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(DeviceKind::parse("toaster"), None);
        assert_eq!(NameOrigin::parse("rdns"), Some(NameOrigin::ReverseDns));
        assert_eq!(NameOrigin::Netbios.as_str(), "netbios");
    }
}
