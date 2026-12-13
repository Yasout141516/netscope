//! THROWAWAY M0 spike: TTL trace and Wi-Fi link info without admin.
use std::ffi::c_void;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{
    IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho2, ICMP_ECHO_REPLY, IP_OPTION_INFORMATION,
};
use windows::Win32::NetworkManagement::WiFi::*;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("trace") => trace(),
        Some("wifi") => wifi(),
        _ => eprintln!("usage: m0 trace|wifi"),
    }
}

fn trace() {
    unsafe {
        let h = match IcmpCreateFile() {
            Ok(h) => h,
            Err(e) => {
                println!("IcmpCreateFile failed: {e:?}");
                return;
            }
        };
        let dest = u32::from_ne_bytes([1, 1, 1, 1]);
        let payload = [0u8; 32];
        for ttl in 1u8..=10 {
            let opts = IP_OPTION_INFORMATION {
                Ttl: ttl,
                ..Default::default()
            };
            let mut buf = [0u64; 64];
            let n = IcmpSendEcho2(
                h,
                None,
                None,
                None,
                dest,
                payload.as_ptr() as *const c_void,
                payload.len() as u16,
                Some(&opts),
                buf.as_mut_ptr() as *mut c_void,
                std::mem::size_of_val(&buf) as u32,
                1000,
            );
            if n == 0 {
                let err = windows::Win32::Foundation::GetLastError().0;
                println!("ttl={ttl:2} no reply (GetLastError={err}; 11010 = timeout)");
                continue;
            }
            let r = &*(buf.as_ptr() as *const ICMP_ECHO_REPLY);
            let a = r.Address.to_ne_bytes();
            println!(
                "ttl={ttl:2} status={} addr={}.{}.{}.{} rtt={}ms",
                r.Status, a[0], a[1], a[2], a[3], r.RoundTripTime
            );
            if r.Status == 0 {
                break;
            }
        }
        let _ = IcmpCloseHandle(h);
    }
}

fn wifi() {
    unsafe {
        let mut ver = 0u32;
        let mut h = HANDLE::default();
        let rc = WlanOpenHandle(2, None, &mut ver, &mut h);
        println!("WlanOpenHandle rc={rc}");
        if rc != 0 {
            return;
        }
        let mut ifs: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let rc = WlanEnumInterfaces(h, None, &mut ifs);
        println!("WlanEnumInterfaces rc={rc}");
        if rc != 0 {
            WlanCloseHandle(h, None);
            return;
        }
        let n = (*ifs).dwNumberOfItems as usize;
        println!("interfaces: {n}");
        let infos = std::slice::from_raw_parts((*ifs).InterfaceInfo.as_ptr(), n);
        for info in infos {
            let guid = info.InterfaceGuid;
            println!("interface state={:?}", info.isState);

            // current connection
            let mut size = 0u32;
            let mut data: *mut c_void = std::ptr::null_mut();
            let rc = WlanQueryInterface(
                h,
                &guid,
                wlan_intf_opcode_current_connection,
                None,
                &mut size,
                &mut data,
                None,
            );
            println!("WlanQueryInterface(current_connection) rc={rc}");
            if rc == 0 {
                let c = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                let a = &c.wlanAssociationAttributes;
                let len = (a.dot11Ssid.uSSIDLength as usize).min(32);
                let ssid = String::from_utf8_lossy(&a.dot11Ssid.ucSSID[..len]).to_string();
                println!(
                    "  ssid={ssid:?} signalQuality={} rxRate={} txRate={}",
                    a.wlanSignalQuality, a.ulRxRate, a.ulTxRate
                );
                WlanFreeMemory(data);
            }

            // rssi
            let mut size = 0u32;
            let mut data: *mut c_void = std::ptr::null_mut();
            let rc = WlanQueryInterface(
                h,
                &guid,
                wlan_intf_opcode_rssi,
                None,
                &mut size,
                &mut data,
                None,
            );
            println!("WlanQueryInterface(rssi) rc={rc}");
            if rc == 0 {
                println!("  rssi={} dBm", *(data as *const i32));
                WlanFreeMemory(data);
            }
        }
        WlanFreeMemory(ifs as _);
        WlanCloseHandle(h, None);
    }
}
