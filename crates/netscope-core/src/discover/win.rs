//! Windows link-layer access: `SendARP` and the IP neighbour table.

use std::ffi::c_void;
use std::net::Ipv4Addr;

use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIpNetTable2, SendARP, MIB_IPNET_TABLE2,
};
use windows::Win32::Networking::WinSock::{NlnsReachable, AF_INET};

use super::{ArpResult, LanAccess, NeighborEntry};
use crate::probe::WinApiError;

const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_BAD_NET_NAME: u32 = 67;
const ERROR_NOT_FOUND: u32 = 1168;

pub struct WinLan;

fn ip_to_u32(ip: Ipv4Addr) -> u32 {
    u32::from_ne_bytes(ip.octets())
}

/// Maps a `SendARP` outcome: no device at the address is not an error.
fn arp_outcome(code: u32, mac: [u8; 6], len: u32) -> ArpResult {
    match code {
        0 if len == 6 => ArpResult::Found(mac),
        0 | ERROR_BAD_NET_NAME | ERROR_GEN_FAILURE | ERROR_NOT_FOUND => ArpResult::Absent,
        code => ArpResult::Error(WinApiError {
            call: "SendARP",
            code,
        }),
    }
}

impl LanAccess for WinLan {
    fn resolve(&self, target: Ipv4Addr, src: Ipv4Addr) -> ArpResult {
        // SendARP writes a 6-byte MAC into an 8-byte buffer and its length.
        let mut buf = [0u8; 8];
        let mut len: u32 = buf.len() as u32;
        // SAFETY: `buf` and `len` outlive the call; `len` is the buffer size.
        let code = unsafe {
            SendARP(
                ip_to_u32(target),
                ip_to_u32(src),
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
            )
        };
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&buf[..6]);
        arp_outcome(code, mac, len)
    }

    fn neighbors(&self) -> Result<Vec<NeighborEntry>, WinApiError> {
        let mut table: *mut MIB_IPNET_TABLE2 = std::ptr::null_mut();
        // SAFETY: on success the OS allocates `table`, which is freed below.
        let status = unsafe { GetIpNetTable2(AF_INET, &mut table) };
        if status.0 != 0 || table.is_null() {
            return Err(WinApiError {
                call: "GetIpNetTable2",
                code: status.0,
            });
        }
        // SAFETY: `table` is valid until `FreeMibTable`; `Table` holds
        // `NumEntries` contiguous rows.
        let out = unsafe {
            let t = &*table;
            let rows = std::slice::from_raw_parts(t.Table.as_ptr(), t.NumEntries as usize);
            rows.iter()
                .filter(|r| r.PhysicalAddressLength == 6)
                .map(|r| {
                    let mut mac = [0u8; 6];
                    mac.copy_from_slice(&r.PhysicalAddress[..6]);
                    NeighborEntry {
                        ip: Ipv4Addr::from(r.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes()),
                        mac,
                        reachable: r.State == NlnsReachable,
                    }
                })
                .collect()
        };
        // SAFETY: `table` came from GetIpNetTable2 and is freed once.
        unsafe { FreeMibTable(table as *const c_void) };
        Ok(out)
    }

    fn own_mac(&self) -> Option<[u8; 6]> {
        let iface = netdev::get_default_interface().ok()?;
        iface.mac_addr.map(|m| m.octets())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arp_codes_map_to_found_absent_or_error() {
        let mac = [1, 2, 3, 4, 5, 6];
        assert_eq!(arp_outcome(0, mac, 6), ArpResult::Found(mac));
        for code in [67, 31, 1168] {
            assert_eq!(arp_outcome(code, mac, 0), ArpResult::Absent);
        }
        assert_eq!(
            arp_outcome(87, mac, 0),
            ArpResult::Error(WinApiError {
                call: "SendARP",
                code: 87
            })
        );
    }

    #[test]
    fn ipv4_is_passed_in_network_byte_order() {
        let ip = Ipv4Addr::new(192, 168, 0, 1);
        assert_eq!(ip_to_u32(ip).to_ne_bytes(), [192, 168, 0, 1]);
    }
}
