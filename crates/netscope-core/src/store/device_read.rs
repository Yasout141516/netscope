//! Device reads for the Devices screen and the scan planner.

use std::collections::HashMap;
use std::net::Ipv4Addr;

use rusqlite::{params, params_from_iter, CachedStatement, Connection, OptionalExtension};

use crate::discover::kind::{explain, DeviceKind, KindFacts, NameOrigin};
use crate::discover::mac::{format_mac, parse_mac};
use crate::discover::ports::port_label;
use crate::discover::ScanKind;

use super::device_write::ScanRecord;
use super::rollup::DAY_MS;
use super::{ReadPool, StoreError};

/// Unseen this long, an unnamed device that is not marked known is hidden.
const HIDE_AFTER_MS: i64 = 30 * DAY_MS;
const RECENT_EVENTS: i64 = 20;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    pub port: u16,
    pub label: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    pub mac: String,
    pub ip: String,
    pub vendor: Option<String>,
    pub hostname: Option<String>,
    pub name_origin: Option<NameOrigin>,
    pub user_name: Option<String>,
    pub display_name: String,
    pub kind: DeviceKind,
    pub private_mac: bool,
    pub known: bool,
    pub is_new: bool,
    pub first_seen_ms: i64,
    pub last_seen_ms: i64,
    pub online: bool,
    pub hidden: bool,
    pub services: Vec<String>,
    pub ports: Vec<PortInfo>,
    pub ports_checked_ms: Option<i64>,
    pub identified_by: String,
}

impl DeviceRow {
    /// Whether the last port check found `port` open.
    pub fn has_port(&self, port: u16) -> bool {
        self.ports.iter().any(|p| p.port == port)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct DeviceEventRow {
    pub ts_ms: i64,
    pub kind: String,
    pub ip: Option<String>,
    pub mac: Option<String>,
    pub detail: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct DeviceList {
    pub network_id: String,
    /// Sorted by numeric IP; hidden devices are included and flagged.
    pub devices: Vec<DeviceRow>,
    pub last_scan: Option<ScanRecord>,
    /// The newest 20, newest first.
    pub events: Vec<DeviceEventRow>,
    pub online: u32,
    pub new_count: u32,
}

impl DeviceList {
    /// The router's row, online or not, hidden or not.
    pub fn router(&self) -> Option<&DeviceRow> {
        self.devices.iter().find(|d| d.kind == DeviceKind::Router)
    }
}

/// What the scan planner remembers about a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownDevice {
    pub mac: [u8; 6],
    pub ip: Ipv4Addr,
    pub vendor: Option<String>,
    pub hostname: Option<String>,
    pub origin: Option<NameOrigin>,
    pub services: Vec<String>,
    pub ports: Vec<u16>,
    pub private_mac: bool,
    pub last_seen_ms: i64,
    pub ports_checked_ms: Option<i64>,
}

impl ReadPool {
    /// An empty list is not an error.
    pub async fn devices(&self, network_id: &str, now_ms: i64) -> Result<DeviceList, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| devices_sync(c, &id, now_ms)).await
    }

    /// `NotFound` for a MAC that is not on this network (or does not parse).
    pub async fn device(
        &self,
        network_id: &str,
        mac: &str,
        now_ms: i64,
    ) -> Result<DeviceRow, StoreError> {
        let id = network_id.to_string();
        let mac = parse_mac(mac).map(format_mac);
        self.run(move |c| {
            let mac = mac.ok_or(StoreError::NotFound)?;
            let newest_scan = c
                .prepare_cached("SELECT MAX(ts_ms) FROM device_scans WHERE network_id = ?1")?
                .query_row([&id], |r| r.get(0))?;
            device_rows(c, &id, now_ms, newest_scan, Some(&mac))?
                .pop()
                .ok_or(StoreError::NotFound)
        })
        .await
    }

    /// Every device on the network, hidden ones included.
    pub async fn known_devices(&self, network_id: &str) -> Result<Vec<KnownDevice>, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| known_sync(c, &id, None)).await
    }

    /// One device as the scan planner remembers it; `None` when it is not on
    /// this network.
    pub async fn known_device(
        &self,
        network_id: &str,
        mac: [u8; 6],
    ) -> Result<Option<KnownDevice>, StoreError> {
        let id = network_id.to_string();
        let mac = format_mac(mac);
        self.run(move |c| Ok(known_sync(c, &id, Some(&mac))?.pop()))
            .await
    }

    /// Whether the device is stored for this network.
    pub async fn has_device(&self, network_id: &str, mac: [u8; 6]) -> Result<bool, StoreError> {
        let id = network_id.to_string();
        let mac = format_mac(mac);
        self.run(move |c| {
            Ok(c.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM devices WHERE network_id = ?1 AND mac = ?2)",
            )?
            .query_row(params![id, mac], |r| r.get(0))?)
        })
        .await
    }
}

fn devices_sync(c: &Connection, network_id: &str, now_ms: i64) -> Result<DeviceList, StoreError> {
    let last_scan = c
        .prepare_cached(
            "SELECT ts_ms, kind, sweep_ms, found, addresses, capped_from FROM device_scans \
             WHERE network_id = ?1 ORDER BY ts_ms DESC LIMIT 1",
        )?
        .query_row([network_id], |r| {
            Ok(ScanRecord {
                ts_ms: r.get(0)?,
                kind: ScanKind::parse(&r.get::<_, String>(1)?).unwrap_or(ScanKind::Manual),
                sweep_ms: r.get(2)?,
                found: r.get(3)?,
                addresses: r.get(4)?,
                capped_from: r.get(5)?,
            })
        })
        .optional()?;
    let devices = device_rows(
        c,
        network_id,
        now_ms,
        last_scan.as_ref().map(|s| s.ts_ms),
        None,
    )?;
    let events = c
        .prepare_cached(
            "SELECT ts_ms, kind, ip, mac, detail FROM device_events WHERE network_id = ?1 \
             ORDER BY ts_ms DESC, id DESC LIMIT ?2",
        )?
        .query_map(params![network_id, RECENT_EVENTS], |r| {
            Ok(DeviceEventRow {
                ts_ms: r.get(0)?,
                kind: r.get(1)?,
                ip: r.get(2)?,
                mac: r.get(3)?,
                detail: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let online = devices.iter().filter(|d| d.online).count() as u32;
    let new_count = devices.iter().filter(|d| d.is_new && !d.hidden).count() as u32;
    Ok(DeviceList {
        network_id: network_id.to_string(),
        devices,
        last_scan,
        events,
        online,
        new_count,
    })
}

fn ip_key(ip: &str) -> u32 {
    ip.parse::<Ipv4Addr>().map_or(u32::MAX, u32::from)
}

/// `select` (ending in `WHERE network_id = ?1`), limited to the MAC in `?2`
/// when `only` is set, then `order`. Bind it with [`scope`].
fn scoped<'c>(
    c: &'c Connection,
    select: &str,
    order: &str,
    only: Option<&str>,
) -> rusqlite::Result<CachedStatement<'c>> {
    let mac = if only.is_some() { " AND mac = ?2" } else { "" };
    c.prepare_cached(&format!("{select}{mac}{order}"))
}

/// The parameters for a [`scoped`] statement.
fn scope<'a>(network_id: &'a str, only: Option<&'a str>) -> impl rusqlite::Params + 'a {
    params_from_iter(std::iter::once(network_id).chain(only))
}

/// Open ports per MAC, ascending; `only` limits it to one device.
fn open_ports(
    c: &Connection,
    network_id: &str,
    only: Option<&str>,
) -> rusqlite::Result<HashMap<String, Vec<u16>>> {
    let mut by_mac: HashMap<String, Vec<u16>> = HashMap::new();
    let mut s = scoped(
        c,
        "SELECT mac, port FROM device_ports WHERE network_id = ?1",
        " ORDER BY port",
        only,
    )?;
    let rows = s.query_map(scope(network_id, only), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, u16>(1)?))
    })?;
    for row in rows {
        let (mac, port) = row?;
        by_mac.entry(mac).or_default().push(port);
    }
    Ok(by_mac)
}

fn services_of(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

struct Stored {
    mac: String,
    ip: String,
    vendor: Option<String>,
    hostname: Option<String>,
    origin: Option<NameOrigin>,
    user_name: Option<String>,
    kind: DeviceKind,
    private_mac: bool,
    known: bool,
    is_new: bool,
    first_seen_ms: i64,
    last_seen_ms: i64,
    services: Vec<String>,
    ports_checked_ms: Option<i64>,
}

fn stored_rows(
    c: &Connection,
    network_id: &str,
    only: Option<&str>,
) -> rusqlite::Result<Vec<Stored>> {
    scoped(
        c,
        "SELECT mac, ip, vendor, hostname, name_origin, user_name, kind, private_mac, known, is_new, \
                first_seen_ms, last_seen_ms, services_json, ports_checked_ms \
         FROM devices WHERE network_id = ?1",
        "",
        only,
    )?
    .query_map(scope(network_id, only), |r| {
        Ok(Stored {
            mac: r.get(0)?,
            ip: r.get(1)?,
            vendor: r.get(2)?,
            hostname: r.get(3)?,
            origin: r
                .get::<_, Option<String>>(4)?
                .and_then(|s| NameOrigin::parse(&s)),
            user_name: r.get(5)?,
            kind: DeviceKind::parse(&r.get::<_, String>(6)?).unwrap_or(DeviceKind::Unknown),
            private_mac: r.get(7)?,
            known: r.get(8)?,
            is_new: r.get(9)?,
            first_seen_ms: r.get(10)?,
            last_seen_ms: r.get(11)?,
            services: services_of(&r.get::<_, String>(12)?),
            ports_checked_ms: r.get(13)?,
        })
    })?
    .collect()
}

fn display_name(s: &Stored) -> String {
    if let Some(n) = &s.user_name {
        return n.clone();
    }
    if let Some(h) = &s.hostname {
        return h.clone();
    }
    match s.kind {
        DeviceKind::Router => "Router",
        DeviceKind::ThisPc => "This PC",
        _ => "Unknown device",
    }
    .to_string()
}

fn device_rows(
    c: &Connection,
    network_id: &str,
    now_ms: i64,
    newest_scan: Option<i64>,
    only: Option<&str>,
) -> Result<Vec<DeviceRow>, StoreError> {
    let mut ports = open_ports(c, network_id, only)?;
    let mut rows: Vec<DeviceRow> = stored_rows(c, network_id, only)?
        .into_iter()
        .map(|s| {
            let open = ports.remove(&s.mac).unwrap_or_default();
            let identified_by = explain(
                &KindFacts {
                    is_gateway: s.kind == DeviceKind::Router,
                    is_this_pc: s.kind == DeviceKind::ThisPc,
                    vendor: s.vendor.as_deref(),
                    private_mac: s.private_mac,
                    hostname: s.hostname.as_deref(),
                    origin: s.origin,
                    services: &s.services,
                    ports: &open,
                },
                s.kind,
            );
            DeviceRow {
                display_name: display_name(&s),
                online: newest_scan.is_some_and(|t| s.last_seen_ms >= t),
                hidden: s.user_name.is_none()
                    && !s.known
                    && now_ms - s.last_seen_ms >= HIDE_AFTER_MS,
                ports: open
                    .iter()
                    .map(|&port| PortInfo {
                        port,
                        label: port_label(port).to_string(),
                    })
                    .collect(),
                identified_by,
                mac: s.mac,
                ip: s.ip,
                vendor: s.vendor,
                hostname: s.hostname,
                name_origin: s.origin,
                user_name: s.user_name,
                kind: s.kind,
                private_mac: s.private_mac,
                known: s.known,
                is_new: s.is_new,
                first_seen_ms: s.first_seen_ms,
                last_seen_ms: s.last_seen_ms,
                services: s.services,
                ports_checked_ms: s.ports_checked_ms,
            }
        })
        .collect();
    rows.sort_by(|a, b| ip_key(&a.ip).cmp(&ip_key(&b.ip)).then(a.mac.cmp(&b.mac)));
    Ok(rows)
}

fn known_sync(
    c: &Connection,
    network_id: &str,
    only: Option<&str>,
) -> Result<Vec<KnownDevice>, StoreError> {
    let mut ports = open_ports(c, network_id, only)?;
    Ok(stored_rows(c, network_id, only)?
        .into_iter()
        .filter_map(|s| {
            Some(KnownDevice {
                mac: parse_mac(&s.mac)?,
                ip: s.ip.parse().ok()?,
                ports: ports.remove(&s.mac).unwrap_or_default(),
                vendor: s.vendor,
                hostname: s.hostname,
                origin: s.origin,
                services: s.services,
                private_mac: s.private_mac,
                last_seen_ms: s.last_seen_ms,
                ports_checked_ms: s.ports_checked_ms,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::store::device_write::fixtures::*;
    use crate::store::device_write::{DeviceJob, DeviceUpsert};
    use crate::store::ReadPool;

    fn is_not_found<T>(r: Result<T, StoreError>) -> bool {
        matches!(r, Err(StoreError::NotFound))
    }

    #[tokio::test]
    async fn device_list_marks_online_from_the_latest_scan() {
        let f = fx();
        let mut routerish = up(10, true, false);
        routerish.kind = Some(DeviceKind::Router);
        sweep(
            &f,
            NET,
            plan(
                1000,
                vec![routerish, up(9, false, true)],
                vec![event(1000, "scan.complete", "2 devices")],
            ),
        );
        sweep(
            &f,
            NET,
            plan(
                2000,
                vec![up(9, false, true)],
                vec![event(2000, "scan.complete", "1 device")],
            ),
        );
        let pool = ReadPool::open(&f.path).unwrap();
        let list = pool.devices(NET, 3000).await.unwrap();
        let ips: Vec<&str> = list.devices.iter().map(|d| d.ip.as_str()).collect();
        assert_eq!(ips, ["192.168.1.9", "192.168.1.10"], "numeric IP order");
        assert_eq!(
            list.devices.iter().map(|d| d.online).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!((list.online, list.new_count), (1, 1));
        assert_eq!(list.last_scan.as_ref().map(|s| s.ts_ms), Some(2000));
        assert_eq!(list.events[0].ts_ms, 2000, "newest first");
        assert_eq!(list.devices[1].display_name, "Router");
        assert_eq!(list.devices[0].display_name, "Unknown device");
        assert!(!list.devices[0].identified_by.is_empty());
        assert_eq!(list.devices[0].mac, "28:87:BA:4C:10:09");
    }

    #[tokio::test]
    async fn unseen_for_30_days_is_hidden_unless_named_or_known() {
        let f = fx();
        sweep(
            &f,
            NET,
            plan(
                1000,
                vec![
                    up(5, false, false),
                    up(6, false, false),
                    up(7, true, false),
                    up(8, false, false),
                ],
                vec![],
            ),
        );
        job(
            &f,
            DeviceJob::Rename {
                network_id: NET.into(),
                mac: mac(6),
                name: Some("Printer".into()),
            },
        );
        // Device 8 is seen again two days in; the rest are silent from then on.
        sweep(
            &f,
            NET,
            plan(1000 + 2 * DAY, vec![up(8, false, false)], vec![]),
        );
        let pool = ReadPool::open(&f.path).unwrap();
        let list = pool.devices(NET, 1000 + 31 * DAY).await.unwrap();
        let hidden: Vec<(String, bool)> = list
            .devices
            .iter()
            .map(|d| (d.ip.clone(), d.hidden))
            .collect();
        assert_eq!(
            hidden,
            [
                ("192.168.1.5".to_string(), true),
                ("192.168.1.6".to_string(), false),
                ("192.168.1.7".to_string(), false),
                ("192.168.1.8".to_string(), false),
            ]
        );
        // The boundary: exactly 30 days counts as unseen for 30 days.
        let edge = pool.devices(NET, 1000 + 30 * DAY).await.unwrap();
        assert!(edge.devices[0].hidden);
        let before = pool.devices(NET, 1000 + 30 * DAY - 1).await.unwrap();
        assert!(!before.devices[0].hidden);
    }

    #[tokio::test]
    async fn device_list_is_scoped_to_the_network() {
        let f = fx();
        sweep(
            &f,
            "a",
            plan(
                1000,
                vec![up(5, false, false)],
                vec![event(1000, "scan.complete", "x")],
            ),
        );
        sweep(
            &f,
            "b",
            plan(1000, vec![up(6, false, false), up(7, false, false)], vec![]),
        );
        let pool = ReadPool::open(&f.path).unwrap();
        let a = pool.devices("a", 2000).await.unwrap();
        let b = pool.devices("b", 2000).await.unwrap();
        assert_eq!((a.devices.len(), a.events.len()), (1, 1));
        assert_eq!((b.devices.len(), b.events.len()), (2, 0));
        assert_eq!(a.network_id, "a");
        assert_eq!(pool.known_devices("a").await.unwrap().len(), 1);
        assert!(is_not_found(
            pool.device("b", "28:87:BA:4C:10:05", 2000).await
        ));
    }

    #[tokio::test]
    async fn events_and_scans_older_than_30_days_are_pruned() {
        let f = fx();
        sweep(
            &f,
            NET,
            plan(
                1000,
                vec![up(5, false, false)],
                vec![event(1000, "scan.complete", "old")],
            ),
        );
        sweep(
            &f,
            NET,
            plan(
                1000 + 31 * DAY,
                vec![up(5, false, false)],
                vec![event(1000 + 31 * DAY, "scan.complete", "new")],
            ),
        );
        let pool = ReadPool::open(&f.path).unwrap();
        let list = pool.devices(NET, 1000 + 31 * DAY).await.unwrap();
        assert_eq!(list.events.len(), 1);
        assert_eq!(list.events[0].detail, "new");
        let scans: i64 = Connection::open(&f.path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM device_scans", [], |r| r.get(0))
            .unwrap();
        assert_eq!(scans, 1);
        assert_eq!(list.devices.len(), 1, "device rows are never pruned");
    }

    #[tokio::test]
    async fn unknown_device_is_not_found() {
        let f = fx();
        let pool = ReadPool::open(&f.path).unwrap();
        let empty = pool.devices(NET, 1000).await.unwrap();
        assert!(empty.devices.is_empty() && empty.last_scan.is_none());
        assert!(pool.known_devices(NET).await.unwrap().is_empty());
        assert!(is_not_found(
            pool.device(NET, "28:87:BA:4C:10:05", 1000).await
        ));
        assert!(is_not_found(pool.device(NET, "garbage", 1000).await));

        let mut d: DeviceUpsert = up(5, false, false);
        d.private_mac = true;
        sweep(&f, NET, plan(1000, vec![d], vec![]));
        let row = pool.device(NET, "28:87:ba:4c:10:05", 1000).await.unwrap();
        assert_eq!(row.ip, "192.168.1.5");
        assert!(row.private_mac && row.online);
        let known = pool.known_devices(NET).await.unwrap();
        assert_eq!(known[0].mac, mac(5));
        assert_eq!(known[0].ip, Ipv4Addr::new(192, 168, 1, 5));
    }
}
