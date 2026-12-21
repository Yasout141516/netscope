//! The device inventory as CSV, for Excel and other spreadsheets: UTF-8 with
//! a BOM, CRLF line ends, RFC 4180 quoting, and formula-looking cells made
//! inert.

use super::words::local_time;
use crate::store::DeviceRow;

const BOM: &str = "\u{FEFF}";
const HEADER: &str = "Name,IP,MAC,Brand,Kind,Private MAC,First seen,Last seen,Open ports";

/// One cell: a leading `=`, `+`, `-`, `@`, tab or CR gets a `'` so a
/// spreadsheet doesn't run it as a formula, then RFC 4180 quoting.
pub(crate) fn cell(value: &str) -> String {
    let inert = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_string()
    };
    if inert.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", inert.replace('"', "\"\""))
    } else {
        inert
    }
}

/// `YYYY-MM-DD HH:MM`, local.
fn date(ms: i64, tz_offset_min: i32) -> String {
    local_time(ms, tz_offset_min)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// The devices the Devices screen shows (hidden ones skipped), one per row.
pub fn inventory_csv(devices: &[DeviceRow], tz_offset_min: i32) -> String {
    let mut out = format!("{BOM}{HEADER}\r\n");
    for d in devices.iter().filter(|d| !d.hidden) {
        let ports = d
            .ports
            .iter()
            .map(|p| p.port.to_string())
            .collect::<Vec<_>>()
            .join(";");
        let row = [
            d.display_name.as_str(),
            &d.ip,
            &d.mac,
            d.vendor.as_deref().unwrap_or(""),
            d.kind.label(),
            if d.private_mac { "Yes" } else { "No" },
            &date(d.first_seen_ms, tz_offset_min),
            &date(d.last_seen_ms, tz_offset_min),
            &ports,
        ];
        let cells: Vec<String> = row.iter().map(|v| cell(v)).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::test_support::at;
    use super::*;
    use crate::discover::kind::DeviceKind;
    use crate::store::{DeviceRow, PortInfo};

    fn device(name: &str) -> DeviceRow {
        DeviceRow {
            mac: "AA:BB:CC:DD:EE:FF".into(),
            ip: "192.168.1.20".into(),
            vendor: Some("Dell".into()),
            hostname: None,
            name_origin: None,
            user_name: None,
            display_name: name.into(),
            kind: DeviceKind::Computer,
            private_mac: false,
            known: true,
            is_new: false,
            first_seen_ms: at(12, 1, 8, 5),
            last_seen_ms: at(12, 12, 21, 31),
            online: true,
            hidden: false,
            services: vec![],
            ports: vec![
                PortInfo {
                    port: 80,
                    label: "web page".into(),
                },
                PortInfo {
                    port: 443,
                    label: "secure web page".into(),
                },
            ],
            ports_checked_ms: None,
            identified_by: String::new(),
        }
    }

    /// The data rows, without the BOM and header.
    fn rows(csv: &str) -> Vec<&str> {
        let body = csv.strip_prefix('\u{FEFF}').unwrap();
        let mut lines: Vec<&str> = body.split_terminator("\r\n").collect();
        lines.remove(0);
        lines
    }

    #[test]
    fn csv_quotes_commas_quotes_and_newlines() {
        let csv = inventory_csv(&[device("Living room, \"TV\"\nupstairs")], 0);
        assert_eq!(
            rows(&csv),
            vec![
                "\"Living room, \"\"TV\"\"\nupstairs\",192.168.1.20,AA:BB:CC:DD:EE:FF,Dell,\
                 Computer,No,2026-12-01 08:05,2026-12-12 21:31,80;443"
            ]
        );
        assert_eq!(cell("a\rb"), "\"a\rb\"");
        assert_eq!(cell("plain"), "plain");
        assert_eq!(cell(""), "");
    }

    #[test]
    fn csv_neutralises_formula_cells() {
        assert_eq!(cell("=cmd|' /C calc'!A0"), "'=cmd|' /C calc'!A0");
        assert_eq!(cell("+1"), "'+1");
        assert_eq!(cell("-1"), "'-1");
        assert_eq!(cell("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(cell("\tx"), "'\tx");
        assert_eq!(cell("\rx"), "\"'\rx\"");
        assert_eq!(cell("=1,2"), "\"'=1,2\"");
        assert_eq!(cell("a=1"), "a=1");

        let mut d = device("=HYPERLINK(\"http://x\")");
        d.vendor = Some("@evil".into());
        let csv = inventory_csv(&[d], 0);
        let row = rows(&csv)[0];
        assert!(row.starts_with(
            "\"'=HYPERLINK(\"\"http://x\"\")\",192.168.1.20,AA:BB:CC:DD:EE:FF,'@evil,"
        ));
    }

    #[test]
    fn csv_skips_hidden_devices_and_uses_local_time() {
        let mut hidden = device("Old phone");
        hidden.hidden = true;
        let mut phone = device("Pixel");
        phone.vendor = None;
        phone.kind = DeviceKind::Phone;
        phone.private_mac = true;
        phone.ports = vec![];
        let csv = inventory_csv(&[device("Laptop"), hidden, phone], 330);
        assert!(csv.starts_with(
            "\u{FEFF}Name,IP,MAC,Brand,Kind,Private MAC,First seen,Last seen,Open ports\r\n"
        ));
        assert!(csv.ends_with("\r\n"));
        assert!(!csv.contains("Old phone"));
        assert_eq!(
            rows(&csv),
            vec![
                "Laptop,192.168.1.20,AA:BB:CC:DD:EE:FF,Dell,Computer,No,\
                 2026-12-01 13:35,2026-12-13 03:01,80;443",
                "Pixel,192.168.1.20,AA:BB:CC:DD:EE:FF,,Phone,Yes,\
                 2026-12-01 13:35,2026-12-13 03:01,",
            ]
        );
        assert_eq!(
            inventory_csv(&[], 0),
            "\u{FEFF}Name,IP,MAC,Brand,Kind,Private MAC,First seen,Last seen,Open ports\r\n"
        );
    }
}
