//! The security rules: stored facts plus a UPnP probe in, findings out.
//! Pure; no I/O. Severities and tables follow the M6 design §5.1–§5.6.

use crate::discover::kind::DeviceKind;
use crate::store::DeviceRow;
use crate::wifi::Security;

use super::{
    DeviceRef, Finding, FindingDetail, FindingKind, PortMapping, SecurityFacts, Severity,
    UpnpOutcome,
};

const RISKY_MAPPING_PORTS: [u16; 3] = [23, 445, 3389];

fn device_ref(d: &DeviceRow) -> DeviceRef {
    DeviceRef {
        name: d.display_name.clone(),
        ip: d.ip.clone(),
        mac: d.mac.clone(),
        kind: d.kind,
    }
}

fn ssid_detail(ssid: &str) -> FindingDetail {
    FindingDetail {
        ssid: Some(ssid.to_string()),
        ..FindingDetail::default()
    }
}

fn finding(kind: FindingKind, target: &str, severity: Severity, detail: FindingDetail) -> Finding {
    Finding {
        kind,
        target: target.to_string(),
        severity,
        detail,
    }
}

/// Weakest first. Enterprise counts as OK, so it sorts with the strong ones.
fn strength(s: Security) -> u8 {
    match s {
        Security::Open => 0,
        Security::Wep => 1,
        Security::Wpa => 2,
        Security::Owe => 3,
        Security::Wpa2 => 4,
        Security::Wpa2Wpa3 => 5,
        Security::Wpa3 => 6,
        Security::Enterprise => 7,
    }
}

fn security_severity(s: Security) -> Severity {
    match s {
        Security::Open | Security::Wep | Security::Wpa => Severity::Review,
        Security::Owe => Severity::Info,
        _ => Severity::Ok,
    }
}

fn mapping_is_risky(m: &PortMapping, gateway_ip: &str) -> bool {
    m.internal_client == gateway_ip || RISKY_MAPPING_PORTS.contains(&m.internal_port)
}

/// SMB severity by kind; `None` means normal and not worth a finding.
fn smb_severity(kind: DeviceKind) -> Option<Severity> {
    match kind {
        DeviceKind::Phone
        | DeviceKind::Tv
        | DeviceKind::Printer
        | DeviceKind::Camera
        | DeviceKind::Router => Some(Severity::Review),
        DeviceKind::Unknown => Some(Severity::Info),
        DeviceKind::ThisPc | DeviceKind::Computer | DeviceKind::Nas => None,
    }
}

pub fn evaluate(facts: &SecurityFacts) -> Vec<Finding> {
    let mut out = Vec::new();
    let gateway = facts.gateway();

    // 5.1 UPnP. Skipped and Failed make no claim.
    if let Some(gw) = gateway {
        match &facts.upnp {
            UpnpOutcome::Skipped | UpnpOutcome::Failed => {}
            UpnpOutcome::NotFound => out.push(finding(
                FindingKind::UpnpOff,
                "router",
                Severity::Ok,
                FindingDetail {
                    device: Some(device_ref(gw)),
                    ..FindingDetail::default()
                },
            )),
            UpnpOutcome::Found {
                mappings,
                read_failed,
            } => {
                // A disabled rule forwards nothing: not counted, not blamed.
                let open: Vec<&PortMapping> = mappings.iter().filter(|m| m.enabled).collect();
                out.push(finding(
                    FindingKind::UpnpOn,
                    "router",
                    Severity::Review,
                    FindingDetail {
                        device: Some(device_ref(gw)),
                        mappings: Some(open.len() as u32),
                        upnp_read_failed: *read_failed,
                        ..FindingDetail::default()
                    },
                ));
                for m in open.into_iter().filter(|m| mapping_is_risky(m, &gw.ip)) {
                    let target = format!("{}:{}", m.protocol.to_lowercase(), m.external_port);
                    out.push(finding(
                        FindingKind::UpnpMapping,
                        &target,
                        Severity::Review,
                        FindingDetail {
                            device: Some(device_ref(gw)),
                            mapping: Some(m.clone()),
                            ..FindingDetail::default()
                        },
                    ));
                }
            }
        }
    }

    // 5.2 WPS and 5.3 Wi-Fi encryption.
    if let Some(wifi) = facts.wifi.as_ref().filter(|w| !w.bss.is_empty()) {
        if wifi.bss.iter().any(|b| b.wps) {
            out.push(finding(
                FindingKind::WpsOn,
                "wifi",
                Severity::Review,
                ssid_detail(&wifi.ssid),
            ));
        } else {
            out.push(finding(
                FindingKind::WpsOff,
                "wifi",
                Severity::Ok,
                ssid_detail(&wifi.ssid),
            ));
        }
        if let Some(weakest) = wifi
            .bss
            .iter()
            .map(|b| b.security)
            .min_by_key(|s| strength(*s))
        {
            out.push(finding(
                FindingKind::WifiSecurity,
                "wifi",
                security_severity(weakest),
                FindingDetail {
                    security: Some(weakest),
                    ..ssid_detail(&wifi.ssid)
                },
            ));
        }
    }

    // 5.4 Router admin page.
    if let Some(gw) = gateway {
        let detail = FindingDetail {
            device: Some(device_ref(gw)),
            ..FindingDetail::default()
        };
        if gw.has_port(443) {
            out.push(finding(
                FindingKind::AdminHttps,
                "router",
                Severity::Ok,
                FindingDetail {
                    port: Some(443),
                    ..detail
                },
            ));
        } else if gw.has_port(80) {
            out.push(finding(
                FindingKind::AdminHttp,
                "router",
                Severity::Review,
                FindingDetail {
                    port: Some(80),
                    ..detail
                },
            ));
        }
    }

    // 5.5 Risky ports, on present devices only.
    let mut nothing_risky = true;
    let mut checked_any = false;
    for d in facts.present() {
        checked_any = true;
        let mut push = |kind, port: u16, sev| {
            out.push(finding(
                kind,
                &d.mac,
                sev,
                FindingDetail {
                    device: Some(device_ref(d)),
                    port: Some(port),
                    ..FindingDetail::default()
                },
            ));
        };
        if d.has_port(23) {
            nothing_risky = false;
            push(FindingKind::PortTelnet, 23, Severity::Review);
        }
        if d.has_port(445) {
            if let Some(sev) = smb_severity(d.kind) {
                if sev == Severity::Review {
                    nothing_risky = false;
                }
                push(FindingKind::PortSmb, 445, sev);
            }
        }
        if d.has_port(21) {
            push(FindingKind::PortFtp, 21, Severity::Info);
        }
        if d.has_port(3389) {
            push(FindingKind::PortRdp, 3389, Severity::Info);
        }
    }
    if checked_any && nothing_risky {
        out.push(finding(
            FindingKind::PortsOk,
            "devices",
            Severity::Ok,
            FindingDetail::default(),
        ));
    }

    // 5.6 Unknown devices.
    let mut private: Vec<&DeviceRow> = Vec::new();
    for d in facts.unapproved() {
        if d.private_mac {
            private.push(d);
        } else {
            out.push(finding(
                FindingKind::UnknownDevice,
                &d.mac,
                Severity::Info,
                FindingDetail {
                    device: Some(device_ref(d)),
                    vendor: d.vendor.clone().filter(|v| !v.trim().is_empty()),
                    ..FindingDetail::default()
                },
            ));
        }
    }
    if !private.is_empty() {
        out.push(finding(
            FindingKind::PrivateDevices,
            "private",
            Severity::Info,
            FindingDetail {
                count: Some(private.len() as u32),
                macs: private.iter().map(|d| d.mac.clone()).collect(),
                ips: private.iter().map(|d| d.ip.clone()).collect(),
                ..FindingDetail::default()
            },
        ));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::WifiFacts;
    use crate::store::PortInfo;
    use crate::wifi::{Band, Bss};

    fn dev(mac: &str, ip: &str, kind: DeviceKind, ports: &[u16]) -> DeviceRow {
        DeviceRow {
            mac: mac.into(),
            ip: ip.into(),
            vendor: None,
            hostname: None,
            name_origin: None,
            user_name: None,
            display_name: format!("Dev {ip}"),
            kind,
            private_mac: false,
            known: true,
            is_new: false,
            first_seen_ms: 0,
            last_seen_ms: 0,
            online: true,
            hidden: false,
            services: vec![],
            ports: ports
                .iter()
                .map(|p| PortInfo {
                    port: *p,
                    label: String::new(),
                })
                .collect(),
            ports_checked_ms: Some(1),
            identified_by: String::new(),
        }
    }

    fn bss(sec: Security, wps: bool) -> Bss {
        Bss {
            ssid: Some("Home".into()),
            bssid: "AA:AA:AA:AA:AA:01".into(),
            channel: 1,
            band: Band::Ghz24,
            center_mhz: 2412,
            width_mhz: 20,
            rssi_dbm: -50,
            security: sec,
            wps,
        }
    }

    fn facts(devices: Vec<DeviceRow>) -> SecurityFacts {
        SecurityFacts {
            devices,
            wifi: None,
            upnp: UpnpOutcome::Skipped,
        }
    }

    fn wifi(bss: Vec<Bss>) -> Option<WifiFacts> {
        Some(WifiFacts {
            ssid: "Home".into(),
            bss,
        })
    }

    fn of_kind(f: &[Finding], k: FindingKind) -> Vec<&Finding> {
        f.iter().filter(|x| x.kind == k).collect()
    }

    fn one(f: &[Finding], k: FindingKind) -> &Finding {
        let v = of_kind(f, k);
        assert_eq!(v.len(), 1, "{k:?} in {f:?}");
        v[0]
    }

    fn mapping_on(external: u16, client: &str, internal: u16) -> PortMapping {
        PortMapping {
            protocol: "TCP".into(),
            external_port: external,
            internal_client: client.into(),
            internal_port: internal,
            description: "x".into(),
            enabled: true,
        }
    }

    #[test]
    fn smb_severity_follows_the_device_kind() {
        // `None`: file sharing is normal on it, so no finding.
        for (kind, want) in [
            (DeviceKind::Nas, None),
            (DeviceKind::Computer, None),
            (DeviceKind::ThisPc, None),
            (DeviceKind::Unknown, Some(Severity::Info)),
            (DeviceKind::Camera, Some(Severity::Review)),
            (DeviceKind::Phone, Some(Severity::Review)),
            (DeviceKind::Tv, Some(Severity::Review)),
            (DeviceKind::Printer, Some(Severity::Review)),
            (DeviceKind::Router, Some(Severity::Review)),
        ] {
            let f = evaluate(&facts(vec![dev("D", "192.168.1.5", kind, &[445])]));
            let smb: Vec<_> = of_kind(&f, FindingKind::PortSmb)
                .iter()
                .map(|s| s.severity)
                .collect();
            assert_eq!(smb, want.into_iter().collect::<Vec<_>>(), "{kind:?}");
            // Only a Review rules out "nothing risky".
            assert_eq!(
                of_kind(&f, FindingKind::PortsOk).is_empty(),
                want == Some(Severity::Review),
                "{kind:?}"
            );
        }
        // An unrecognised device may be a PC or NAS, and the copy says so.
        let f = evaluate(&facts(vec![dev(
            "U",
            "192.168.1.4",
            DeviceKind::Unknown,
            &[445],
        )]));
        assert!(crate::security::words::copy(one(&f, FindingKind::PortSmb))
            .why
            .contains("may be a PC or NAS"));
    }

    #[test]
    fn rdp_on_this_pc_is_info() {
        let f = evaluate(&facts(vec![dev(
            "P",
            "192.168.1.2",
            DeviceKind::ThisPc,
            &[3389],
        )]));
        let r = one(&f, FindingKind::PortRdp);
        assert_eq!(r.severity, Severity::Info);
        assert_eq!(r.target, "P");
        assert_eq!(r.detail.port, Some(3389));
    }

    #[test]
    fn a_tv_with_remote_ports_is_not_flagged() {
        let f = evaluate(&facts(vec![dev(
            "T",
            "192.168.1.3",
            DeviceKind::Tv,
            &[8001, 8008, 7000, 554, 9100, 1900, 5000],
        )]));
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].kind, FindingKind::PortsOk);
    }

    #[test]
    fn telnet_anywhere_is_review_including_the_router() {
        let router = dev("R", "192.168.1.1", DeviceKind::Router, &[23]);
        let pc = dev("P", "192.168.1.2", DeviceKind::Computer, &[23]);
        let f = evaluate(&facts(vec![router, pc]));
        let t = of_kind(&f, FindingKind::PortTelnet);
        assert_eq!(t.len(), 2);
        assert!(t.iter().all(|x| x.severity == Severity::Review));
    }

    #[test]
    fn wpa2_wpa3_and_enterprise_are_ok() {
        for s in [
            Security::Wpa2,
            Security::Wpa2Wpa3,
            Security::Wpa3,
            Security::Enterprise,
        ] {
            let mut fx = facts(vec![]);
            fx.wifi = wifi(vec![bss(s, false)]);
            let f = evaluate(&fx);
            assert_eq!(
                one(&f, FindingKind::WifiSecurity).severity,
                Severity::Ok,
                "{s:?}"
            );
        }
        let mut fx = facts(vec![]);
        fx.wifi = wifi(vec![bss(Security::Owe, false)]);
        assert_eq!(
            one(&evaluate(&fx), FindingKind::WifiSecurity).severity,
            Severity::Info
        );
    }

    #[test]
    fn the_weakest_bss_decides_wifi_security() {
        let mut fx = facts(vec![]);
        fx.wifi = wifi(vec![
            bss(Security::Wpa3, false),
            bss(Security::Wpa, false),
            bss(Security::Wpa2, false),
        ]);
        let f = evaluate(&fx);
        let w = one(&f, FindingKind::WifiSecurity);
        assert_eq!(w.severity, Severity::Review);
        assert_eq!(w.detail.security, Some(Security::Wpa));

        for (set, want) in [
            (vec![Security::Enterprise, Security::Wpa2], Security::Wpa2),
            (vec![Security::Owe, Security::Wpa2], Security::Owe),
            (vec![Security::Wep, Security::Open], Security::Open),
        ] {
            fx.wifi = wifi(set.into_iter().map(|s| bss(s, false)).collect());
            assert_eq!(
                one(&evaluate(&fx), FindingKind::WifiSecurity)
                    .detail
                    .security,
                Some(want)
            );
        }
    }

    #[test]
    fn wps_on_any_home_bss_is_review() {
        let mut fx = facts(vec![]);
        fx.wifi = wifi(vec![bss(Security::Wpa2, false), bss(Security::Wpa2, true)]);
        let f = evaluate(&fx);
        assert_eq!(one(&f, FindingKind::WpsOn).severity, Severity::Review);
        assert!(of_kind(&f, FindingKind::WpsOff).is_empty());
        fx.wifi = wifi(vec![bss(Security::Wpa2, false)]);
        let f = evaluate(&fx);
        assert_eq!(one(&f, FindingKind::WpsOff).severity, Severity::Ok);
    }

    fn with_gateway(upnp: UpnpOutcome) -> SecurityFacts {
        SecurityFacts {
            devices: vec![dev("R", "192.168.1.1", DeviceKind::Router, &[])],
            wifi: None,
            upnp,
        }
    }

    #[test]
    fn upnp_on_lists_the_rule_count_and_a_read_failure() {
        let f = evaluate(&with_gateway(UpnpOutcome::Found {
            mappings: vec![
                mapping_on(8080, "192.168.1.9", 80),
                mapping_on(8081, "192.168.1.9", 81),
            ],
            read_failed: true,
        }));
        let u = one(&f, FindingKind::UpnpOn);
        assert_eq!(u.severity, Severity::Review);
        assert_eq!(u.detail.mappings, Some(2));
        assert!(u.detail.upnp_read_failed);
        let f = evaluate(&with_gateway(UpnpOutcome::NotFound));
        assert_eq!(one(&f, FindingKind::UpnpOff).severity, Severity::Ok);
    }

    #[test]
    fn a_mapping_to_the_router_or_a_risky_port_is_review() {
        let f = evaluate(&with_gateway(UpnpOutcome::Found {
            mappings: vec![
                mapping_on(1001, "192.168.1.1", 80),
                mapping_on(1002, "192.168.1.9", 3389),
                mapping_on(1003, "192.168.1.9", 445),
                mapping_on(1004, "192.168.1.9", 23),
                mapping_on(1005, "192.168.1.9", 8080),
            ],
            read_failed: false,
        }));
        let m = of_kind(&f, FindingKind::UpnpMapping);
        assert_eq!(m.len(), 4);
        assert!(m.iter().all(|x| x.severity == Severity::Review));
        let targets: Vec<&str> = m.iter().map(|x| x.target.as_str()).collect();
        assert_eq!(targets, ["tcp:1001", "tcp:1002", "tcp:1003", "tcp:1004"]);
        assert_eq!(one(&f, FindingKind::UpnpOn).detail.mappings, Some(5));
    }

    #[test]
    fn a_skipped_or_failed_probe_makes_no_upnp_claim() {
        for outcome in [UpnpOutcome::Skipped, UpnpOutcome::Failed] {
            let f = evaluate(&with_gateway(outcome.clone()));
            for k in [
                FindingKind::UpnpOn,
                FindingKind::UpnpOff,
                FindingKind::UpnpMapping,
            ] {
                assert!(of_kind(&f, k).is_empty(), "{outcome:?}: {k:?}");
            }
        }
    }

    #[test]
    fn no_gateway_means_no_router_or_upnp_findings() {
        let mut fx = facts(vec![]);
        fx.upnp = UpnpOutcome::NotFound;
        let f = evaluate(&fx);
        for k in [
            FindingKind::UpnpOn,
            FindingKind::UpnpOff,
            FindingKind::UpnpMapping,
            FindingKind::AdminHttp,
            FindingKind::AdminHttps,
        ] {
            assert!(of_kind(&f, k).is_empty(), "{k:?}");
        }
    }

    #[test]
    fn no_wifi_facts_means_no_wifi_findings() {
        let f = evaluate(&facts(vec![]));
        for k in [
            FindingKind::WpsOn,
            FindingKind::WpsOff,
            FindingKind::WifiSecurity,
        ] {
            assert!(of_kind(&f, k).is_empty(), "{k:?}");
        }
    }

    #[test]
    fn admin_http_only_is_review_and_https_is_ok() {
        let router =
            |ports: &[u16]| facts(vec![dev("R", "192.168.1.1", DeviceKind::Router, ports)]);
        let f = evaluate(&router(&[80]));
        assert_eq!(one(&f, FindingKind::AdminHttp).severity, Severity::Review);

        let f = evaluate(&router(&[80, 443]));
        assert_eq!(one(&f, FindingKind::AdminHttps).severity, Severity::Ok);
        assert!(of_kind(&f, FindingKind::AdminHttp).is_empty());

        let f = evaluate(&router(&[22]));
        assert!(of_kind(&f, FindingKind::AdminHttp).is_empty());
        assert!(of_kind(&f, FindingKind::AdminHttps).is_empty());
    }

    #[test]
    fn private_mac_devices_are_grouped_and_vendor_macs_listed_singly() {
        let mut a = dev("A", "192.168.1.20", DeviceKind::Phone, &[]);
        let mut b = dev("B", "192.168.1.21", DeviceKind::Phone, &[]);
        let mut c = dev("C", "192.168.1.22", DeviceKind::Unknown, &[]);
        let d = dev("D", "192.168.1.23", DeviceKind::Unknown, &[]); // known: skipped
        let mut e = dev("E", "192.168.1.24", DeviceKind::Unknown, &[]);
        for x in [&mut a, &mut b, &mut c, &mut e] {
            x.known = false;
        }
        a.private_mac = true;
        b.private_mac = true;
        e.hidden = true;
        let f = evaluate(&facts(vec![a, b, c, d, e]));
        let g = one(&f, FindingKind::PrivateDevices);
        assert_eq!(g.target, "private");
        assert_eq!(g.severity, Severity::Info);
        assert_eq!(g.detail.macs, vec!["A".to_string(), "B".to_string()]);
        assert_eq!(g.detail.count, Some(2));
        let u = one(&f, FindingKind::UnknownDevice);
        assert_eq!(u.target, "C");
        assert_eq!(u.severity, Severity::Info);
    }

    #[test]
    fn ports_ok_appears_only_when_nothing_risky_is_open() {
        let clean = evaluate(&facts(vec![
            dev("P", "192.168.1.2", DeviceKind::Computer, &[445, 3389, 21]),
            dev("U", "192.168.1.4", DeviceKind::Unknown, &[445]),
        ]));
        let ok = one(&clean, FindingKind::PortsOk);
        assert_eq!(ok.target, "devices");
        assert_eq!(ok.severity, Severity::Ok);
        let bad = evaluate(&facts(vec![dev("P", "192.168.1.2", DeviceKind::Tv, &[23])]));
        assert!(of_kind(&bad, FindingKind::PortsOk).is_empty());
    }

    #[test]
    fn nothing_checked_means_no_ports_ok() {
        assert!(of_kind(&evaluate(&facts(vec![])), FindingKind::PortsOk).is_empty());
        let router = dev("R", "192.168.1.1", DeviceKind::Router, &[]);
        assert!(!of_kind(&evaluate(&facts(vec![router])), FindingKind::PortsOk).is_empty());
    }

    #[test]
    fn an_offline_router_gets_no_upnp_admin_or_port_findings() {
        // Its row keeps the ports it had when last seen; the probe is skipped.
        let mut gw = dev("R", "192.168.1.1", DeviceKind::Router, &[23, 80]);
        gw.online = false;
        gw.known = false;
        let mut fx = facts(vec![gw, dev("T", "192.168.1.2", DeviceKind::Tv, &[])]);
        assert_eq!(fx.gateway(), None);
        fx.upnp = UpnpOutcome::NotFound;
        let f = evaluate(&fx);
        for k in [
            FindingKind::UpnpOn,
            FindingKind::UpnpOff,
            FindingKind::UpnpMapping,
            FindingKind::AdminHttp,
            FindingKind::AdminHttps,
            FindingKind::PortTelnet,
            // Still the router: never a new device.
            FindingKind::UnknownDevice,
            FindingKind::PrivateDevices,
        ] {
            assert!(of_kind(&f, k).is_empty(), "{k:?} in {f:?}");
        }
        assert_eq!(one(&f, FindingKind::PortsOk).severity, Severity::Ok);
    }

    #[test]
    fn hidden_devices_are_neither_present_nor_unapproved() {
        let mut gw = dev("R", "192.168.1.1", DeviceKind::Router, &[23]);
        gw.hidden = true;
        let mut cam = dev("C", "192.168.1.6", DeviceKind::Camera, &[23]);
        cam.hidden = true;
        cam.known = false;
        let fx = facts(vec![gw, cam]);
        assert_eq!(fx.present().count(), 0);
        assert_eq!(fx.gateway(), None);
        assert_eq!(fx.unapproved().count(), 0);
        assert!(evaluate(&fx).is_empty());
    }

    #[test]
    fn a_private_mac_gateway_is_not_a_new_or_private_device() {
        let mut gw = dev("R", "192.168.1.1", DeviceKind::Router, &[]);
        gw.known = false;
        gw.private_mac = true;
        let f = evaluate(&facts(vec![gw]));
        assert!(of_kind(&f, FindingKind::UnknownDevice).is_empty());
        assert!(of_kind(&f, FindingKind::PrivateDevices).is_empty());
    }

    #[test]
    fn wifi_findings_carry_the_ssid() {
        let mut fx = facts(vec![]);
        fx.wifi = wifi(vec![bss(Security::Wpa2, true)]);
        let f = evaluate(&fx);
        for k in [FindingKind::WpsOn, FindingKind::WifiSecurity] {
            assert_eq!(one(&f, k).detail.ssid.as_deref(), Some("Home"), "{k:?}");
        }
    }

    #[test]
    fn unknown_devices_carry_a_vendor_and_private_groups_carry_ips() {
        let mut a = dev("A", "192.168.1.20", DeviceKind::Phone, &[]);
        let mut b = dev("B", "192.168.1.21", DeviceKind::Phone, &[]);
        let mut c = dev("C", "192.168.1.22", DeviceKind::Unknown, &[]);
        let mut e = dev("E", "192.168.1.23", DeviceKind::Unknown, &[]);
        for x in [&mut a, &mut b, &mut c, &mut e] {
            x.known = false;
        }
        a.private_mac = true;
        b.private_mac = true;
        c.vendor = Some("Acme".into());
        e.vendor = Some(" ".into());
        let f = evaluate(&facts(vec![a, b, c, e]));
        assert_eq!(
            one(&f, FindingKind::PrivateDevices).detail.ips,
            ["192.168.1.20", "192.168.1.21"]
        );
        let u: Vec<_> = of_kind(&f, FindingKind::UnknownDevice);
        assert_eq!(u[0].detail.vendor.as_deref(), Some("Acme"));
        assert_eq!(u[1].detail.vendor, None);
    }

    #[test]
    fn offline_devices_feed_no_port_rules_but_still_count_as_unknown() {
        // An offline row keeps the ports it had when last seen: stale, so no finding.
        let mut gone = dev(
            "G",
            "192.168.1.30",
            DeviceKind::Camera,
            &[23, 445, 21, 3389],
        );
        gone.online = false;
        gone.known = false;
        let mut phone = dev("P", "192.168.1.31", DeviceKind::Phone, &[]);
        phone.online = false;
        phone.known = false;
        phone.private_mac = true;
        let f = evaluate(&facts(vec![gone.clone(), phone.clone()]));
        for k in [
            FindingKind::PortTelnet,
            FindingKind::PortSmb,
            FindingKind::PortFtp,
            FindingKind::PortRdp,
            // Nothing online was checked, so nothing can be said to be fine either.
            FindingKind::PortsOk,
        ] {
            assert!(of_kind(&f, k).is_empty(), "{k:?} in {f:?}");
        }
        // Still a device the owner hasn't approved, and still in the private group.
        assert_eq!(one(&f, FindingKind::UnknownDevice).target, "G");
        assert_eq!(one(&f, FindingKind::PrivateDevices).detail.macs, ["P"]);
    }

    #[test]
    fn a_disabled_mapping_is_not_blamed() {
        let mut off = mapping_on(2323, "192.168.1.9", 23);
        off.enabled = false;
        let on = mapping_on(3389, "192.168.1.9", 3389);
        let f = evaluate(&with_gateway(UpnpOutcome::Found {
            mappings: vec![off, on],
            read_failed: false,
        }));
        assert_eq!(one(&f, FindingKind::UpnpMapping).target, "tcp:3389");
        // Nor is it counted as an open rule.
        assert_eq!(one(&f, FindingKind::UpnpOn).detail.mappings, Some(1));
    }

    #[test]
    fn the_gateway_is_never_a_new_device() {
        let mut gw = dev("R", "192.168.1.1", DeviceKind::Router, &[]);
        gw.known = false;
        assert!(of_kind(&evaluate(&facts(vec![gw])), FindingKind::UnknownDevice).is_empty());
    }
}
