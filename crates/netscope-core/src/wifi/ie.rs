//! Beacon information elements: channel width, security and WPS.
//!
//! Access points send malformed elements now and then, so nothing here may
//! panic or index past the data it was given.

use super::{Band, Security};
use crate::discover::clean_name;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IeFacts {
    pub center_mhz: u32,
    pub width_mhz: u16,
    pub security: Security,
    pub wps: bool,
}

const OUI_WIFI_ALLIANCE: [u8; 3] = [0x00, 0x50, 0xF2];

/// What the elements say, by `ies` (raw bytes), `cap` (the capability field),
/// the primary channel's frequency and its band.
pub fn parse_ies(ies: &[u8], cap: u16, primary_mhz: u32, band: Band) -> IeFacts {
    let mut ht = None;
    let mut vht = None;
    let mut he = None;
    let mut rsn = None;
    let mut wpa = false;
    let mut wps = false;

    let mut pos = 0;
    while pos + 2 <= ies.len() {
        let (id, len) = (ies[pos], usize::from(ies[pos + 1]));
        if pos + 2 + len > ies.len() {
            break;
        }
        let data = &ies[pos + 2..pos + 2 + len];
        pos += 2 + len;
        match id {
            61 => ht = ht.or(Some(data)),
            192 => vht = vht.or(Some(data)),
            255 if data.first() == Some(&36) => he = he.or(Some(&data[1..])),
            48 => rsn = rsn.or(Some(data)),
            221 if data.len() >= 4 && data[..3] == OUI_WIFI_ALLIANCE => match data[3] {
                1 => wpa = true,
                4 => wps = true,
                _ => {}
            },
            _ => {}
        }
    }

    let (mut width_mhz, mut center_mhz) = (20u16, primary_mhz);
    if let Some(&[_, info, ..]) = ht {
        // Secondary channel above (1) or below (3), and a wider channel allowed.
        if info & 0x04 != 0 {
            match info & 0x03 {
                1 => (width_mhz, center_mhz) = (40, primary_mhz + 10),
                3 => (width_mhz, center_mhz) = (40, primary_mhz.saturating_sub(10)),
                _ => {}
            }
        }
    }
    if band == Band::Ghz5 {
        if let Some(&[width, ccfs0, ccfs1, ..]) = vht {
            let at = |ccfs: u8| 5000 + 5 * u32::from(ccfs);
            match width {
                1 if ccfs1 == 0 => (width_mhz, center_mhz) = (80, at(ccfs0)),
                1 if ccfs0.abs_diff(ccfs1) == 8 => (width_mhz, center_mhz) = (160, at(ccfs1)),
                1 | 3 => (width_mhz, center_mhz) = (80, at(ccfs0)),
                2 => (width_mhz, center_mhz) = (160, at(ccfs0)),
                _ => {}
            }
        }
    }
    if band == Band::Ghz6 {
        if let Some((width, ccfs0, ccfs1)) = he.and_then(he_6ghz) {
            let ccfs = if width == 160 && ccfs1 != 0 {
                ccfs1
            } else {
                ccfs0
            };
            (width_mhz, center_mhz) = (width, 5950 + 5 * u32::from(ccfs));
        }
    }

    let security = match rsn {
        Some(rsn) => rsn_security(rsn),
        None if wpa => Security::Wpa,
        None if cap & 0x0010 != 0 => Security::Wep,
        None => Security::Open,
    };

    IeFacts {
        center_mhz,
        width_mhz,
        security,
        wps,
    }
}

/// Width, CCFS0 and CCFS1 from an HE Operation element (after its extension
/// byte). `None` when it has no 6 GHz information or is cut short.
fn he_6ghz(d: &[u8]) -> Option<(u16, u8, u8)> {
    let params = u32::from_le_bytes([*d.first()?, *d.get(1)?, *d.get(2)?, 0]);
    if params & (1 << 17) == 0 {
        return None;
    }
    // Parameters (3), BSS colour (1), basic MCS (2), then the optional parts.
    let mut at = 6;
    if params & (1 << 14) != 0 {
        at += 3;
    }
    if params & (1 << 15) != 0 {
        at += 1;
    }
    let info = d.get(at..at + 5)?;
    let width = match info[1] & 0x03 {
        0 => 20,
        1 => 40,
        2 => 80,
        _ => 160,
    };
    Some((width, info[2], info[3]))
}

fn rsn_security(d: &[u8]) -> Security {
    // Version (2), group cipher (4), pairwise count (2) and suites, then the
    // AKM count (2) and suites. A cut-off element counts as WPA2.
    let akm_types = || -> Option<Vec<u8>> {
        let pairwise = usize::from(u16::from_le_bytes([*d.get(6)?, *d.get(7)?]));
        let at = 8 + 4 * pairwise;
        let count = usize::from(u16::from_le_bytes([*d.get(at)?, *d.get(at + 1)?]));
        let mut akms = Vec::new();
        for i in 0..count {
            let s = d.get(at + 2 + 4 * i..at + 6 + 4 * i)?;
            if s[..3] == [0x00, 0x0F, 0xAC] {
                akms.push(s[3]);
            }
        }
        Some(akms)
    };
    let Some(akms) = akm_types() else {
        return Security::Wpa2;
    };
    let has = |set: &[u8]| akms.iter().any(|a| set.contains(a));
    if has(&[1, 3, 5, 11, 12, 13]) {
        Security::Enterprise
    } else if has(&[8, 9, 24, 25]) {
        if has(&[2, 4, 6]) {
            Security::Wpa2Wpa3
        } else {
            Security::Wpa3
        }
    } else if has(&[18]) && !has(&[2, 4, 6]) {
        Security::Owe
    } else {
        Security::Wpa2
    }
}

/// A network name from its raw bytes. Empty or all-zero means hidden, and so
/// does a name with nothing printable left.
pub fn ssid_from_bytes(b: &[u8]) -> Option<String> {
    if b.iter().all(|&x| x == 0) {
        return None;
    }
    clean_name(&String::from_utf8_lossy(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(id: u8, data: &[u8]) -> Vec<u8> {
        let mut v = vec![id, data.len() as u8];
        v.extend_from_slice(data);
        v
    }

    fn rsn(akms: &[u8]) -> Vec<u8> {
        let mut d = vec![1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 4];
        d.extend_from_slice(&(akms.len() as u16).to_le_bytes());
        for a in akms {
            d.extend_from_slice(&[0x00, 0x0F, 0xAC, *a]);
        }
        el(48, &d)
    }

    fn sec(ies: &[u8], cap: u16) -> Security {
        parse_ies(ies, cap, 2437, Band::Ghz24).security
    }

    fn ht_facts(info: u8) -> (u16, u32) {
        let mut d = vec![6, info];
        d.resize(22, 0);
        let f = parse_ies(&el(61, &d), 0, 2437, Band::Ghz24);
        (f.width_mhz, f.center_mhz)
    }

    #[test]
    fn ht_operation_sets_40_mhz_above_or_below() {
        assert_eq!(ht_facts(0x05), (40, 2447));
        assert_eq!(ht_facts(0x07), (40, 2427));
        assert_eq!(ht_facts(0x01), (20, 2437));
    }

    #[test]
    fn vht_operation_sets_80_and_160() {
        let f = |d: &[u8], band| parse_ies(&el(192, d), 0, 5180, band);
        let r = f(&[1, 42, 0], Band::Ghz5);
        assert_eq!((r.width_mhz, r.center_mhz), (80, 5210));
        let r = f(&[1, 42, 50], Band::Ghz5);
        assert_eq!((r.width_mhz, r.center_mhz), (160, 5250));
        let r = f(&[1, 42, 100], Band::Ghz5);
        assert_eq!((r.width_mhz, r.center_mhz), (80, 5210));
        let r = f(&[1, 42, 0], Band::Ghz24);
        assert_eq!((r.width_mhz, r.center_mhz), (20, 5180));
    }

    #[test]
    fn he_operation_sets_6_ghz_width() {
        // Extension ID 36, params (bit 17), colour, basic MCS, 6 GHz info.
        let d = [36, 0x00, 0x00, 0x02, 0, 0, 0, 1, 2, 7, 0, 0];
        let f = parse_ies(&el(255, &d), 0, 5955, Band::Ghz6);
        assert_eq!((f.width_mhz, f.center_mhz), (80, 5985));
    }

    #[test]
    fn rsn_akm_suites_map_to_security() {
        assert_eq!(sec(&rsn(&[2]), 0), Security::Wpa2);
        assert_eq!(sec(&rsn(&[8]), 0), Security::Wpa3);
        assert_eq!(sec(&rsn(&[2, 8]), 0), Security::Wpa2Wpa3);
        assert_eq!(sec(&rsn(&[24]), 0), Security::Wpa3);
        assert_eq!(sec(&rsn(&[25]), 0), Security::Wpa3);
        assert_eq!(sec(&rsn(&[2, 24]), 0), Security::Wpa2Wpa3);
        assert_eq!(sec(&rsn(&[1]), 0), Security::Enterprise);
        assert_eq!(sec(&rsn(&[18]), 0), Security::Owe);
    }

    #[test]
    fn wpa_vendor_ie_wep_bit_and_open() {
        let wpa = el(221, &[0x00, 0x50, 0xF2, 1, 1, 0]);
        assert_eq!(sec(&wpa, 0), Security::Wpa);
        assert_eq!(sec(&[], 0x0010), Security::Wep);
        assert_eq!(sec(&[], 0), Security::Open);
    }

    #[test]
    fn wps_vendor_ie_is_detected() {
        let f = parse_ies(&el(221, &[0x00, 0x50, 0xF2, 4, 0x10]), 0, 2437, Band::Ghz24);
        assert!(f.wps);
        assert!(!parse_ies(&[], 0, 2437, Band::Ghz24).wps);
    }

    #[test]
    fn truncated_ies_fall_back_to_20_mhz_without_panicking() {
        // An HT element claiming 200 bytes with 5 left.
        let mut cut = vec![61, 200];
        cut.extend_from_slice(&[6, 5, 0, 0, 0]);
        let f = parse_ies(&cut, 0, 2437, Band::Ghz24);
        assert_eq!(
            (f.width_mhz, f.center_mhz, f.security),
            (20, 2437, Security::Open)
        );

        // An RSN whose AKM list is cut mid-suite is still WPA2.
        let mut d = vec![1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 4, 2, 0];
        d.extend_from_slice(&[0x00, 0x0F, 0xAC, 8, 0x00, 0x0F]);
        assert_eq!(sec(&el(48, &d), 0), Security::Wpa2);

        let f = parse_ies(&[], 0, 2437, Band::Ghz24);
        assert_eq!(
            f,
            IeFacts {
                center_mhz: 2437,
                width_mhz: 20,
                security: Security::Open,
                wps: false
            }
        );
        // Short HT, VHT and HE bodies are ignored too.
        let short = [el(61, &[6]), el(192, &[1, 42]), el(255, &[36, 0, 0, 2])].concat();
        assert_eq!(parse_ies(&short, 0, 5955, Band::Ghz6).width_mhz, 20);
        assert_eq!(parse_ies(&short, 0, 5180, Band::Ghz5).width_mhz, 20);
    }

    #[test]
    fn ssid_bytes_are_cleaned_and_empty_means_hidden() {
        assert_eq!(ssid_from_bytes(b""), None);
        assert_eq!(ssid_from_bytes(&[0; 8]), None);
        assert_eq!(
            ssid_from_bytes("Home\u{202E}Net".as_bytes()).as_deref(),
            Some("HomeNet")
        );
        assert_eq!(ssid_from_bytes(&[0xFF, b'A']).as_deref(), Some("\u{FFFD}A"));
    }
}
