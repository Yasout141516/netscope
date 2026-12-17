//! MAC address formatting, classification and vendor lookup.

/// Uppercase with colons, e.g. `28:87:BA:4C:10:A2`.
pub fn format_mac(m: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    )
}

/// Accepts `:` or `-` separators in any case.
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let mut parts = s.split([':', '-']);
    for byte in &mut out {
        let p = parts.next()?;
        if p.len() != 2 {
            return None;
        }
        *byte = u8::from_str_radix(p, 16).ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// The locally-administered bit: phones randomise their MAC with it set.
pub fn is_private_mac(m: [u8; 6]) -> bool {
    m[0] & 0x02 != 0
}

/// False for the zero, broadcast and multicast addresses.
pub fn is_device_mac(m: [u8; 6]) -> bool {
    m != [0u8; 6] && m != [0xFF; 6] && m[0] & 0x01 == 0
}

/// Manufacturer from the IEEE OUI registry; never for private MACs.
pub fn vendor(m: [u8; 6]) -> Option<&'static str> {
    if is_private_mac(m) {
        return None;
    }
    oui_data::lookup(&format_mac(m)).map(|r| r.organization())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TPLINK: [u8; 6] = [0x28, 0x87, 0xBA, 0x4C, 0x10, 0xA2];

    #[test]
    fn mac_formats_upper_with_colons_and_parses_both_separators() {
        assert_eq!(format_mac(TPLINK), "28:87:BA:4C:10:A2");
        assert_eq!(parse_mac("28:87:BA:4C:10:A2"), Some(TPLINK));
        assert_eq!(parse_mac("28-87-ba-4c-10-a2"), Some(TPLINK));
        assert_eq!(parse_mac("28:87"), None);
    }

    #[test]
    fn locally_administered_bit_marks_a_private_mac() {
        assert!(is_private_mac([0x6A, 0x0C, 0xB1, 0x93, 0x5E, 0xF4]));
        assert!(!is_private_mac(TPLINK));
    }

    #[test]
    fn multicast_broadcast_and_zero_macs_are_not_devices() {
        assert!(!is_device_mac([0x01, 0x00, 0x5E, 0x00, 0x00, 0xFB]));
        assert!(!is_device_mac([0xFF; 6]));
        assert!(!is_device_mac([0; 6]));
        assert!(is_device_mac(TPLINK));
    }

    #[test]
    fn vendor_comes_from_oui_and_is_hidden_for_private_macs() {
        let v = vendor(TPLINK).expect("TP-Link is in the registry");
        assert!(v.to_lowercase().contains("tp-link"), "{v}");
        assert_eq!(vendor([0x6A, 0x0C, 0xB1, 0x93, 0x5E, 0xF4]), None);
    }
}
