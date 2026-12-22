//! The words for each finding: calm, generic, no brand menu paths.
//! Built here so the UI shows them verbatim.

use crate::discover::kind::DeviceKind;
use crate::wifi::Security;

use super::{Finding, FindingCopy, FindingKind, Severity};

const NOTHING: &str = "Nothing to do.";

pub fn security_name(s: Security) -> &'static str {
    match s {
        Security::Open => "Open (no password)",
        Security::Wep => "WEP",
        Security::Wpa => "WPA",
        Security::Owe => "Enhanced Open",
        Security::Wpa2 => "WPA2",
        Security::Wpa2Wpa3 => "WPA2/WPA3",
        Security::Wpa3 => "WPA3",
        Security::Enterprise => "WPA2/WPA3 Enterprise",
    }
}

fn mapping_what(f: &Finding) -> String {
    match &f.detail.mapping {
        Some(m) => format!(
            "{} {} → {}:{}",
            m.protocol, m.external_port, m.internal_client, m.internal_port
        ),
        None => String::new(),
    }
}

pub fn copy(f: &Finding) -> FindingCopy {
    let d = &f.detail;
    let device = d.device.as_ref().map(|r| r.name.as_str()).unwrap_or("");
    let ip = d.device.as_ref().map(|r| r.ip.as_str()).unwrap_or("");
    let router_place = format!("Router {ip}");
    let device_place = format!("{device} {ip}");
    let s = |x: &str| x.to_string();
    let wifi_place = format!("Wi-Fi {}", d.ssid.as_deref().unwrap_or(""));
    let wifi_place = wifi_place.trim_end().to_string();

    let (title, place, what, why, todo) = match f.kind {
        FindingKind::UpnpOn => {
            let rules = if d.upnp_read_failed {
                s("NetScope couldn't read its rules.")
            } else {
                let n = d.mappings.unwrap_or(0);
                format!("Your router lists {n} open {}.", if n == 1 { "rule" } else { "rules" })
            };
            (
                s("UPnP is on"),
                router_place,
                format!("A router feature that lets apps on your network open ports to the internet on their own. {rules}"),
                s("Any app or device on your network can open a way in through your router without asking. Malware can use this too."),
                s("In your router's admin page, look for UPnP (often under Advanced or NAT Forwarding) and turn it off. A game or app may then need one manual port rule."),
            )
        }
        FindingKind::UpnpMapping => {
            let (proto, ext, client, int, desc) = match &d.mapping {
                Some(m) => (
                    m.protocol.as_str(),
                    m.external_port,
                    m.internal_client.as_str(),
                    m.internal_port,
                    m.description.as_str(),
                ),
                None => ("", 0, "", 0, ""),
            };
            (
                format!("A UPnP rule exposes {} to the internet", mapping_what(f)),
                router_place,
                format!("A UPnP rule forwards {proto} port {ext} from the internet to {client}:{int}. Description: \"{desc}\"."),
                s("Telnet, file sharing, Remote Desktop and the router's own admin page should not be reachable from the internet."),
                s("Close the app or device that asked for it, then turn UPnP off in your router's admin page so it can't come back."),
            )
        }
        FindingKind::UpnpOff => (
            s("UPnP looks off"),
            router_place,
            s("Your router didn't answer UPnP discovery."),
            s("Apps on your network can't open ports on their own."),
            s(NOTHING),
        ),
        FindingKind::WpsOn => (
            s("WPS is on"),
            wifi_place,
            s("A shortcut for joining Wi-Fi with a button or an 8-digit PIN."),
            s("If the PIN method is enabled, the PIN can be guessed, which gets around your Wi-Fi password."),
            s("In your router's admin page, look for WPS (often under Wireless) and turn it off. You can still join with the Wi-Fi password."),
        ),
        FindingKind::WpsOff => (
            s("WPS is off"),
            wifi_place,
            s("None of your Wi-Fi access points advertise WPS."),
            s("There is no PIN shortcut around your Wi-Fi password."),
            s(NOTHING),
        ),
        FindingKind::WifiSecurity => {
            let sec = d.security.unwrap_or(Security::Open);
            let name = security_name(sec);
            let title = format!("Wi-Fi uses {name}");
            let (what, why, todo) = match f.severity {
                Severity::Review => (
                    format!("Your Wi-Fi uses {name}."),
                    format!("{name} is old or open, so people nearby could read or join your Wi-Fi traffic."),
                    s("In your router's admin page, set Wi-Fi security to WPA2 or WPA3 (often under Wireless › Security)."),
                ),
                Severity::Info => (
                    s("Your Wi-Fi uses Enhanced Open: encrypted, but anyone can join."),
                    s("Traffic is private from other people on the network, but there is no password."),
                    s("If this is your home Wi-Fi, set a WPA2 or WPA3 password."),
                ),
                Severity::Ok => (
                    s("The encryption type protecting your Wi-Fi."),
                    s("Your traffic over the air is encrypted."),
                    s(NOTHING),
                ),
            };
            (title, wifi_place, what, why, todo)
        }
        FindingKind::AdminHttp => (
            s("Router admin page has no HTTPS"),
            router_place,
            s("The router's admin page is served over plain HTTP on port 80, and HTTPS isn't offered."),
            s("Your router password travels unencrypted when you log in, so someone on your Wi-Fi could read it."),
            s("In your router's admin page, look for HTTPS or Local Management and enable HTTPS. Log in only from your own devices."),
        ),
        FindingKind::AdminHttps => (
            s("Router admin page offers HTTPS"),
            router_place,
            s("The router's admin page is available over HTTPS."),
            s("Your router password can be sent encrypted."),
            s(NOTHING),
        ),
        FindingKind::PortTelnet => (
            format!("{device} accepts Telnet"),
            device_place,
            format!("{device} accepts Telnet on port 23."),
            s("Telnet sends passwords in plain text and is a common way into devices."),
            s("Turn Telnet off in the device's settings, or ask its maker how. If you don't recognise the device, check it on the Devices screen."),
        ),
        FindingKind::PortSmb => {
            let unknown = d.device.as_ref().is_some_and(|r| r.kind == DeviceKind::Unknown);
            let why = if unknown {
                "This may be a PC or NAS NetScope couldn't recognise. If so, this is normal."
            } else {
                "File sharing on a phone, TV, camera or printer is unusual and worth checking."
            };
            (
                format!("{device} shares files over SMB"),
                device_place,
                format!("{device} shares files over SMB on port 445."),
                s(why),
                s("If you didn't set this up, turn file sharing off on the device."),
            )
        }
        FindingKind::PortFtp => (
            format!("{device} runs an FTP server"),
            device_place,
            format!("{device} runs an FTP server on port 21."),
            s("FTP sends passwords in plain text. It's fine inside your home if you use it on purpose."),
            s("If you don't use it, turn it off in the device's settings."),
        ),
        FindingKind::PortRdp => (
            format!("{device} accepts Remote Desktop"),
            device_place,
            format!("{device} accepts Remote Desktop on port 3389."),
            s("This is normal if you use Remote Desktop to reach this device. Keep its password strong."),
            s("If you don't use Remote Desktop, turn it off in Windows Settings › System › Remote Desktop."),
        ),
        FindingKind::PortsOk => (
            s("No device exposes Telnet or file sharing"),
            s("All devices"),
            s("Ports 23 and 445 were closed on every device that shouldn't have them."),
            s("These services are common ways into a network."),
            s(NOTHING),
        ),
        FindingKind::UnknownDevice => (
            format!("New device: {device}"),
            device_place,
            format!("A device you haven't marked as known: {device}, {}.", d.vendor.as_deref().filter(|v| !v.trim().is_empty()).unwrap_or("maker unknown")),
            s("Probably something of yours or a visitor's, but worth a look."),
            s("Name it on the Devices screen or mark it as known. If you don't recognise it, change your Wi-Fi password."),
        ),
        FindingKind::PrivateDevices => {
            let n = d.count.unwrap_or(d.macs.len() as u32);
            let (uses, hides, them) = if n == 1 {
                ("device uses a private address", "device hides its", "Name it on the Devices screen so it stays recognised.")
            } else {
                ("devices use private addresses", "devices hide their", "Name them on the Devices screen so they stay recognised.")
            };
            (
                format!("{n} {uses}"),
                d.ips.join(", "),
                format!("{n} {hides} real hardware address on purpose (a private address)."),
                s("Phones and laptops often do this. It's normal, but it means NetScope can't tell their maker."),
                s(them),
            )
        }
    };
    FindingCopy {
        title,
        place,
        what,
        why,
        todo,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{DeviceRef, FindingDetail, PortMapping};

    fn dref(kind: DeviceKind) -> DeviceRef {
        DeviceRef {
            name: "Den TV".into(),
            ip: "192.168.1.9".into(),
            mac: "AA".into(),
            kind,
        }
    }

    fn f(kind: FindingKind, severity: Severity, detail: FindingDetail) -> Finding {
        Finding {
            kind,
            target: "t".into(),
            severity,
            detail,
        }
    }

    fn dev_detail(kind: DeviceKind) -> FindingDetail {
        FindingDetail {
            device: Some(dref(kind)),
            ..FindingDetail::default()
        }
    }

    fn mapping_detail() -> FindingDetail {
        FindingDetail {
            device: Some(DeviceRef {
                name: "Router".into(),
                ip: "192.168.1.1".into(),
                mac: "R".into(),
                kind: DeviceKind::Router,
            }),
            mapping: Some(PortMapping {
                protocol: "TCP".into(),
                external_port: 8080,
                internal_client: "192.168.1.9".into(),
                internal_port: 23,
                description: "Cam".into(),
                enabled: true,
            }),
            ..FindingDetail::default()
        }
    }

    fn check(c: FindingCopy, t: &str, p: &str, w: &str, y: &str, d: &str) {
        assert_eq!(c.title, t);
        assert_eq!(c.place, p);
        assert_eq!(c.what, w);
        assert_eq!(c.why, y);
        assert_eq!(c.todo, d);
    }

    #[test]
    fn copy_matches_the_table_for_every_kind() {
        let router = FindingDetail {
            device: mapping_detail().device,
            mappings: Some(3),
            ..FindingDetail::default()
        };
        check(
            copy(&f(FindingKind::UpnpOn, Severity::Review, router.clone())),
            "UPnP is on",
            "Router 192.168.1.1",
            "A router feature that lets apps on your network open ports to the internet on their own. Your router lists 3 open rules.",
            "Any app or device on your network can open a way in through your router without asking. Malware can use this too.",
            "In your router's admin page, look for UPnP (often under Advanced or NAT Forwarding) and turn it off. A game or app may then need one manual port rule.",
        );
        let failed = FindingDetail {
            upnp_read_failed: true,
            ..router.clone()
        };
        assert!(copy(&f(FindingKind::UpnpOn, Severity::Review, failed))
            .what
            .ends_with("on their own. NetScope couldn't read its rules."));
        check(
            copy(&f(FindingKind::UpnpMapping, Severity::Review, mapping_detail())),
            "A UPnP rule exposes TCP 8080 → 192.168.1.9:23 to the internet",
            "Router 192.168.1.1",
            "A UPnP rule forwards TCP port 8080 from the internet to 192.168.1.9:23. Description: \"Cam\".",
            "Telnet, file sharing, Remote Desktop and the router's own admin page should not be reachable from the internet.",
            "Close the app or device that asked for it, then turn UPnP off in your router's admin page so it can't come back.",
        );
        check(
            copy(&f(FindingKind::UpnpOff, Severity::Ok, router.clone())),
            "UPnP looks off",
            "Router 192.168.1.1",
            "Your router didn't answer UPnP discovery.",
            "Apps on your network can't open ports on their own.",
            "Nothing to do.",
        );
        let none = FindingDetail::default;
        let home = || FindingDetail {
            ssid: Some("Home".into()),
            ..none()
        };
        check(
            copy(&f(FindingKind::WpsOn, Severity::Review, home())),
            "WPS is on",
            "Wi-Fi Home",
            "A shortcut for joining Wi-Fi with a button or an 8-digit PIN.",
            "If the PIN method is enabled, the PIN can be guessed, which gets around your Wi-Fi password.",
            "In your router's admin page, look for WPS (often under Wireless) and turn it off. You can still join with the Wi-Fi password.",
        );
        check(
            copy(&f(FindingKind::WpsOff, Severity::Ok, home())),
            "WPS is off",
            "Wi-Fi Home",
            "None of your Wi-Fi access points advertise WPS.",
            "There is no PIN shortcut around your Wi-Fi password.",
            "Nothing to do.",
        );
        let sec = |s| FindingDetail {
            security: Some(s),
            ..home()
        };
        check(
            copy(&f(FindingKind::WifiSecurity, Severity::Review, sec(Security::Wep))),
            "Wi-Fi uses WEP",
            "Wi-Fi Home",
            "Your Wi-Fi uses WEP.",
            "WEP is old or open, so people nearby could read or join your Wi-Fi traffic.",
            "In your router's admin page, set Wi-Fi security to WPA2 or WPA3 (often under Wireless › Security).",
        );
        check(
            copy(&f(
                FindingKind::WifiSecurity,
                Severity::Info,
                sec(Security::Owe),
            )),
            "Wi-Fi uses Enhanced Open",
            "Wi-Fi Home",
            "Your Wi-Fi uses Enhanced Open: encrypted, but anyone can join.",
            "Traffic is private from other people on the network, but there is no password.",
            "If this is your home Wi-Fi, set a WPA2 or WPA3 password.",
        );
        check(
            copy(&f(
                FindingKind::WifiSecurity,
                Severity::Ok,
                sec(Security::Enterprise),
            )),
            "Wi-Fi uses WPA2/WPA3 Enterprise",
            "Wi-Fi Home",
            "The encryption type protecting your Wi-Fi.",
            "Your traffic over the air is encrypted.",
            "Nothing to do.",
        );
        check(
            copy(&f(FindingKind::AdminHttp, Severity::Review, router.clone())),
            "Router admin page has no HTTPS",
            "Router 192.168.1.1",
            "The router's admin page is served over plain HTTP on port 80, and HTTPS isn't offered.",
            "Your router password travels unencrypted when you log in, so someone on your Wi-Fi could read it.",
            "In your router's admin page, look for HTTPS or Local Management and enable HTTPS. Log in only from your own devices.",
        );
        check(
            copy(&f(FindingKind::AdminHttps, Severity::Ok, router)),
            "Router admin page offers HTTPS",
            "Router 192.168.1.1",
            "The router's admin page is available over HTTPS.",
            "Your router password can be sent encrypted.",
            "Nothing to do.",
        );
        let tv = dev_detail(DeviceKind::Tv);
        check(
            copy(&f(FindingKind::PortTelnet, Severity::Review, tv.clone())),
            "Den TV accepts Telnet",
            "Den TV 192.168.1.9",
            "Den TV accepts Telnet on port 23.",
            "Telnet sends passwords in plain text and is a common way into devices.",
            "Turn Telnet off in the device's settings, or ask its maker how. If you don't recognise the device, check it on the Devices screen.",
        );
        check(
            copy(&f(FindingKind::PortSmb, Severity::Review, tv.clone())),
            "Den TV shares files over SMB",
            "Den TV 192.168.1.9",
            "Den TV shares files over SMB on port 445.",
            "File sharing on a phone, TV, camera or printer is unusual and worth checking.",
            "If you didn't set this up, turn file sharing off on the device.",
        );
        assert_eq!(
            copy(&f(
                FindingKind::PortSmb,
                Severity::Info,
                dev_detail(DeviceKind::Unknown)
            ))
            .why,
            "This may be a PC or NAS NetScope couldn't recognise. If so, this is normal."
        );
        check(
            copy(&f(FindingKind::PortFtp, Severity::Info, tv.clone())),
            "Den TV runs an FTP server",
            "Den TV 192.168.1.9",
            "Den TV runs an FTP server on port 21.",
            "FTP sends passwords in plain text. It's fine inside your home if you use it on purpose.",
            "If you don't use it, turn it off in the device's settings.",
        );
        check(
            copy(&f(FindingKind::PortRdp, Severity::Info, tv.clone())),
            "Den TV accepts Remote Desktop",
            "Den TV 192.168.1.9",
            "Den TV accepts Remote Desktop on port 3389.",
            "This is normal if you use Remote Desktop to reach this device. Keep its password strong.",
            "If you don't use Remote Desktop, turn it off in Windows Settings › System › Remote Desktop.",
        );
        check(
            copy(&f(FindingKind::PortsOk, Severity::Ok, none())),
            "No device exposes Telnet or file sharing",
            "All devices",
            "Ports 23 and 445 were closed on every device that shouldn't have them.",
            "These services are common ways into a network.",
            "Nothing to do.",
        );
        let with_vendor = FindingDetail {
            vendor: Some("Acme".into()),
            ..tv.clone()
        };
        check(
            copy(&f(FindingKind::UnknownDevice, Severity::Info, with_vendor)),
            "New device: Den TV",
            "Den TV 192.168.1.9",
            "A device you haven't marked as known: Den TV, Acme.",
            "Probably something of yours or a visitor's, but worth a look.",
            "Name it on the Devices screen or mark it as known. If you don't recognise it, change your Wi-Fi password.",
        );
        let blank_vendor = FindingDetail {
            vendor: Some("  ".into()),
            ..tv.clone()
        };
        assert!(
            copy(&f(FindingKind::UnknownDevice, Severity::Info, blank_vendor))
                .what
                .ends_with("Den TV, maker unknown.")
        );
        check(
            copy(&f(FindingKind::UnknownDevice, Severity::Info, tv)),
            "New device: Den TV",
            "Den TV 192.168.1.9",
            "A device you haven't marked as known: Den TV, maker unknown.",
            "Probably something of yours or a visitor's, but worth a look.",
            "Name it on the Devices screen or mark it as known. If you don't recognise it, change your Wi-Fi password.",
        );
        let group = FindingDetail {
            count: Some(2),
            macs: vec!["A".into(), "B".into()],
            ips: vec!["192.168.1.20".into(), "192.168.1.21".into()],
            ..none()
        };
        check(
            copy(&f(FindingKind::PrivateDevices, Severity::Info, group)),
            "2 devices use private addresses",
            "192.168.1.20, 192.168.1.21",
            "2 devices hide their real hardware address on purpose (a private address).",
            "Phones and laptops often do this. It's normal, but it means NetScope can't tell their maker.",
            "Name them on the Devices screen so they stay recognised.",
        );
    }

    #[test]
    fn counts_of_one_read_in_the_singular() {
        let router = FindingDetail {
            device: mapping_detail().device,
            mappings: Some(1),
            ..FindingDetail::default()
        };
        assert!(copy(&f(FindingKind::UpnpOn, Severity::Review, router))
            .what
            .ends_with("on their own. Your router lists 1 open rule."));
        let one = FindingDetail {
            count: Some(1),
            macs: vec!["A".into()],
            ips: vec!["192.168.1.20".into()],
            ..FindingDetail::default()
        };
        check(
            copy(&f(FindingKind::PrivateDevices, Severity::Info, one)),
            "1 device uses a private address",
            "192.168.1.20",
            "1 device hides its real hardware address on purpose (a private address).",
            "Phones and laptops often do this. It's normal, but it means NetScope can't tell their maker.",
            "Name it on the Devices screen so it stays recognised.",
        );
        let none = FindingDetail {
            mappings: Some(0),
            ..FindingDetail::default()
        };
        assert!(copy(&f(FindingKind::UpnpOn, Severity::Review, none))
            .what
            .ends_with("Your router lists 0 open rules."));
    }

    #[test]
    fn security_names_are_the_plain_ones() {
        assert_eq!(security_name(Security::Open), "Open (no password)");
        assert_eq!(security_name(Security::Wpa2Wpa3), "WPA2/WPA3");
        assert_eq!(security_name(Security::Owe), "Enhanced Open");
    }

    #[test]
    fn copy_never_says_at_risk() {
        let kinds = [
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
        for k in kinds {
            for sev in [Severity::Review, Severity::Info, Severity::Ok] {
                let mut d = mapping_detail();
                d.security = Some(Security::Wep);
                let c = copy(&f(k, sev, d));
                let all = format!("{} {} {} {} {}", c.title, c.place, c.what, c.why, c.todo)
                    .to_lowercase();
                assert!(!all.contains("at risk"), "{k:?}: {all}");
            }
        }
    }
}
