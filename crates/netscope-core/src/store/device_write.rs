//! Device writes: every job is one transaction on the writer's connection.
//! Nothing here logs a MAC, an IP or a hostname.

use std::fmt;
use std::net::Ipv4Addr;

use rusqlite::{params, Connection, OptionalExtension};

use crate::discover::enrich::DeviceFacts;
use crate::discover::kind::{DeviceKind, NameOrigin};
use crate::discover::mac::{format_mac, parse_mac};
use crate::discover::ScanKind;
use crate::model::NetworkId;

/// Events and scans older than this are pruned when a sweep is applied.
const RETENTION_MS: i64 = 30 * 86_400_000;

/// What a sweep saw of one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceUpsert {
    pub mac: [u8; 6],
    pub ip: Ipv4Addr,
    pub vendor: Option<String>,
    pub private_mac: bool,
    /// Only the gateway and this PC are known at sweep time.
    pub kind: Option<DeviceKind>,
    /// Applies only when the row is inserted.
    pub insert_known: bool,
    /// Applies only when the row is inserted.
    pub insert_new: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEvent {
    pub ts_ms: i64,
    /// `scan.complete`, `device.joined`, `device.seen` or `name.unknown`.
    pub kind: String,
    pub ip: Option<String>,
    pub mac: Option<String>,
    pub detail: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ScanRecord {
    pub ts_ms: i64,
    pub kind: ScanKind,
    pub sweep_ms: u32,
    pub found: u32,
    pub addresses: u32,
    pub capped_from: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepPlan {
    pub upserts: Vec<DeviceUpsert>,
    pub new_macs: Vec<[u8; 6]>,
    /// The first sweep that found devices on this network: nothing is new.
    pub baseline: bool,
    pub events: Vec<DeviceEvent>,
    pub scan: ScanRecord,
}

/// A private-MAC device that came back under a new address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rotation {
    pub old_mac: [u8; 6],
    pub new_mac: [u8; 6],
}

/// Work on the device tables. `Debug` prints the variant name only, so a job
/// that fails never puts a MAC, IP or name in the log.
#[derive(Clone)]
pub enum DeviceJob {
    ApplySweep {
        network_id: NetworkId,
        plan: SweepPlan,
    },
    ApplyFacts {
        network_id: NetworkId,
        now_ms: i64,
        facts: Vec<DeviceFacts>,
        rotations: Vec<Rotation>,
        events: Vec<DeviceEvent>,
    },
    Rename {
        network_id: NetworkId,
        mac: [u8; 6],
        name: Option<String>,
    },
    SetKnown {
        network_id: NetworkId,
        mac: [u8; 6],
        known: bool,
    },
    /// MACs as formatted text; an unknown MAC makes this a no-op.
    Merge {
        network_id: NetworkId,
        a: String,
        b: String,
    },
}

impl fmt::Debug for DeviceJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DeviceJob::ApplySweep { .. } => "ApplySweep",
            DeviceJob::ApplyFacts { .. } => "ApplyFacts",
            DeviceJob::Rename { .. } => "Rename",
            DeviceJob::SetKnown { .. } => "SetKnown",
            DeviceJob::Merge { .. } => "Merge",
        })
    }
}

pub(super) fn scan_kind_str(k: ScanKind) -> &'static str {
    match k {
        ScanKind::Manual => "manual",
        ScanKind::Join => "join",
        ScanKind::Light => "light",
    }
}

pub(super) fn parse_scan_kind(s: &str) -> ScanKind {
    match s {
        "join" => ScanKind::Join,
        "light" => ScanKind::Light,
        _ => ScanKind::Manual,
    }
}

pub(crate) fn apply(conn: &mut Connection, job: &DeviceJob) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    match job {
        DeviceJob::ApplySweep { network_id, plan } => apply_sweep(&tx, network_id, plan)?,
        DeviceJob::ApplyFacts {
            network_id,
            now_ms,
            facts,
            rotations,
            events,
        } => {
            for f in facts {
                apply_fact(&tx, network_id, *now_ms, f)?;
            }
            for r in rotations {
                merge(
                    &tx,
                    network_id,
                    &format_mac(r.old_mac),
                    &format_mac(r.new_mac),
                )?;
            }
            insert_events(&tx, network_id, events)?;
        }
        DeviceJob::Rename {
            network_id,
            mac,
            name,
        } => {
            tx.execute(
                "UPDATE devices SET user_name = ?3, is_new = CASE WHEN ?3 IS NULL THEN is_new ELSE 0 END \
                 WHERE network_id = ?1 AND mac = ?2",
                params![network_id, format_mac(*mac), name],
            )?;
        }
        DeviceJob::SetKnown {
            network_id,
            mac,
            known,
        } => {
            tx.execute(
                "UPDATE devices SET known = ?3, is_new = CASE WHEN ?3 THEN 0 ELSE is_new END \
                 WHERE network_id = ?1 AND mac = ?2",
                params![network_id, format_mac(*mac), known],
            )?;
        }
        DeviceJob::Merge { network_id, a, b } => merge(&tx, network_id, a, b)?,
    }
    tx.commit()
}

fn apply_sweep(conn: &Connection, network_id: &str, plan: &SweepPlan) -> rusqlite::Result<()> {
    let ts = plan.scan.ts_ms;
    let mut upsert = conn.prepare_cached(
        "INSERT INTO devices(network_id, mac, first_seen_ms, last_seen_ms, ip, vendor, private_mac, \
                             kind, known, is_new) \
         VALUES (:net, :mac, :ts, :ts, :ip, :vendor, :private, COALESCE(:kind, 'unknown'), :known, :new) \
         ON CONFLICT(network_id, mac) DO UPDATE SET \
             ip = excluded.ip, \
             last_seen_ms = MAX(last_seen_ms, excluded.last_seen_ms), \
             vendor = excluded.vendor, \
             private_mac = excluded.private_mac, \
             kind = COALESCE(:kind, kind)",
    )?;
    for u in &plan.upserts {
        upsert.execute(rusqlite::named_params! {
            ":net": network_id,
            ":mac": format_mac(u.mac),
            ":ts": ts,
            ":ip": u.ip.to_string(),
            ":vendor": u.vendor,
            ":private": u.private_mac,
            ":kind": u.kind.map(DeviceKind::as_str),
            ":known": u.insert_known,
            ":new": u.insert_new,
        })?;
    }
    let s = &plan.scan;
    conn.execute(
        "INSERT OR REPLACE INTO device_scans(network_id, ts_ms, kind, sweep_ms, found, addresses, capped_from) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            network_id,
            s.ts_ms,
            scan_kind_str(s.kind),
            s.sweep_ms,
            s.found,
            s.addresses,
            s.capped_from
        ],
    )?;
    insert_events(conn, network_id, &plan.events)?;
    let cutoff = ts - RETENTION_MS;
    conn.execute(
        "DELETE FROM device_events WHERE network_id = ?1 AND ts_ms < ?2",
        params![network_id, cutoff],
    )?;
    conn.execute(
        "DELETE FROM device_scans WHERE network_id = ?1 AND ts_ms < ?2",
        params![network_id, cutoff],
    )?;
    Ok(())
}

fn insert_events(
    conn: &Connection,
    network_id: &str,
    events: &[DeviceEvent],
) -> rusqlite::Result<()> {
    let mut ins = conn.prepare_cached(
        "INSERT INTO device_events(network_id, ts_ms, kind, ip, mac, detail) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for e in events {
        ins.execute(params![network_id, e.ts_ms, e.kind, e.ip, e.mac, e.detail])?;
    }
    Ok(())
}

fn apply_fact(
    conn: &Connection,
    network_id: &str,
    now_ms: i64,
    f: &DeviceFacts,
) -> rusqlite::Result<()> {
    let mac = format_mac(f.mac);
    let services = serde_json::to_string(&f.services)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    // A name is only ever replaced by another name, never erased.
    conn.execute(
        "UPDATE devices SET \
             hostname = COALESCE(?3, hostname), \
             name_origin = CASE WHEN ?3 IS NULL THEN name_origin ELSE ?4 END, \
             services_json = ?5, kind = ?6 \
         WHERE network_id = ?1 AND mac = ?2",
        params![
            network_id,
            mac,
            f.hostname,
            f.origin.map(NameOrigin::as_str),
            services,
            f.kind.as_str()
        ],
    )?;
    if let Some(ports) = &f.open_ports {
        conn.execute(
            "DELETE FROM device_ports WHERE network_id = ?1 AND mac = ?2",
            params![network_id, mac],
        )?;
        let mut ins = conn.prepare_cached(
            "INSERT OR REPLACE INTO device_ports(network_id, mac, port, seen_ms) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for p in ports {
            ins.execute(params![network_id, mac, p, now_ms])?;
        }
        conn.execute(
            "UPDATE devices SET ports_checked_ms = ?3 WHERE network_id = ?1 AND mac = ?2",
            params![network_id, mac, now_ms],
        )?;
    }
    Ok(())
}

struct MergeRow {
    mac: String,
    first_seen_ms: i64,
    last_seen_ms: i64,
    user_name: Option<String>,
    known: bool,
    is_new: bool,
}

fn merge_row(conn: &Connection, network_id: &str, mac: &str) -> rusqlite::Result<Option<MergeRow>> {
    conn.query_row(
        "SELECT first_seen_ms, last_seen_ms, user_name, known, is_new \
         FROM devices WHERE network_id = ?1 AND mac = ?2",
        params![network_id, mac],
        |r| {
            Ok(MergeRow {
                mac: mac.to_string(),
                first_seen_ms: r.get(0)?,
                last_seen_ms: r.get(1)?,
                user_name: r.get(2)?,
                known: r.get(3)?,
                is_new: r.get(4)?,
            })
        },
    )
    .optional()
}

/// Folds two rows into the one seen most recently. A MAC that does not parse
/// or has no row makes this a no-op.
fn merge(conn: &Connection, network_id: &str, a: &str, b: &str) -> rusqlite::Result<()> {
    let (Some(a), Some(b)) = (parse_mac(a), parse_mac(b)) else {
        return Ok(());
    };
    let (a, b) = (format_mac(a), format_mac(b));
    if a == b {
        return Ok(());
    }
    let (Some(ra), Some(rb)) = (
        merge_row(conn, network_id, &a)?,
        merge_row(conn, network_id, &b)?,
    ) else {
        return Ok(());
    };
    // On a tie the second MAC survives (for a rotation, the new one).
    let (keep, gone) = if ra.last_seen_ms > rb.last_seen_ms {
        (ra, rb)
    } else {
        (rb, ra)
    };
    conn.execute(
        "UPDATE devices SET user_name = ?3, known = ?4, first_seen_ms = ?5, last_seen_ms = ?6, is_new = ?7 \
         WHERE network_id = ?1 AND mac = ?2",
        params![
            network_id,
            keep.mac,
            keep.user_name.or(gone.user_name),
            keep.known || gone.known,
            keep.first_seen_ms.min(gone.first_seen_ms),
            keep.last_seen_ms.max(gone.last_seen_ms),
            keep.is_new && gone.is_new,
        ],
    )?;
    conn.execute(
        "INSERT INTO device_ports(network_id, mac, port, seen_ms) \
         SELECT network_id, ?3, port, seen_ms FROM device_ports WHERE network_id = ?1 AND mac = ?2 \
         ON CONFLICT(network_id, mac, port) DO UPDATE SET seen_ms = MAX(seen_ms, excluded.seen_ms)",
        params![network_id, gone.mac, keep.mac],
    )?;
    conn.execute(
        "DELETE FROM device_ports WHERE network_id = ?1 AND mac = ?2",
        params![network_id, gone.mac],
    )?;
    conn.execute(
        "DELETE FROM devices WHERE network_id = ?1 AND mac = ?2",
        params![network_id, gone.mac],
    )?;
    Ok(())
}
#[cfg(test)]
pub(super) mod fixtures {
    use std::net::Ipv4Addr;
    use std::path::PathBuf;

    use super::*;
    use crate::discover::ScanKind;
    use crate::store::{open_store, StoreWriter};

    pub const NET: &str = "n";
    pub const DAY: i64 = 86_400_000;

    pub struct Fx {
        pub _dir: tempfile::TempDir,
        pub path: PathBuf,
        pub w: StoreWriter,
    }

    pub fn fx() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        Fx { _dir: dir, path, w }
    }

    pub fn mac(n: u8) -> [u8; 6] {
        [0x28, 0x87, 0xBA, 0x4C, 0x10, n]
    }

    pub fn up(n: u8, known: bool, new: bool) -> DeviceUpsert {
        DeviceUpsert {
            mac: mac(n),
            ip: Ipv4Addr::new(192, 168, 1, n),
            vendor: Some("Acme".into()),
            private_mac: false,
            kind: None,
            insert_known: known,
            insert_new: new,
        }
    }

    pub fn event(ts_ms: i64, kind: &str, detail: &str) -> DeviceEvent {
        DeviceEvent {
            ts_ms,
            kind: kind.into(),
            ip: None,
            mac: None,
            detail: detail.into(),
        }
    }

    pub fn plan(ts_ms: i64, upserts: Vec<DeviceUpsert>, events: Vec<DeviceEvent>) -> SweepPlan {
        let found = upserts.len() as u32;
        SweepPlan {
            new_macs: vec![],
            baseline: false,
            upserts,
            events,
            scan: ScanRecord {
                ts_ms,
                kind: ScanKind::Manual,
                sweep_ms: 900,
                found,
                addresses: 254,
                capped_from: None,
            },
        }
    }

    pub fn sweep(f: &Fx, net: &str, p: SweepPlan) {
        f.w.device_job(DeviceJob::ApplySweep {
            network_id: net.into(),
            plan: p,
        });
        f.w.flush();
    }

    pub fn job(f: &Fx, j: DeviceJob) {
        f.w.device_job(j);
        f.w.flush();
    }

    pub fn facts(n: u8, hostname: Option<&str>, ports: Option<Vec<u16>>) -> DeviceFacts {
        DeviceFacts {
            mac: mac(n),
            ip: Ipv4Addr::new(192, 168, 1, n),
            hostname: hostname.map(String::from),
            origin: hostname.map(|_| NameOrigin::Mdns),
            services: vec!["_airplay._tcp".into()],
            open_ports: ports,
            kind: DeviceKind::Tv,
        }
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::fixtures::*;
    use super::*;
    use crate::discover::mac::format_mac;
    use crate::store::open_store;

    type Row = (String, i64, i64, Option<String>, bool, bool);

    fn row(f: &Fx, n: u8) -> Option<Row> {
        let c = Connection::open(&f.path).unwrap();
        c.query_row(
            "SELECT ip, first_seen_ms, last_seen_ms, user_name, known, is_new \
             FROM devices WHERE network_id = 'n' AND mac = ?1",
            [format_mac(mac(n))],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .ok()
    }

    fn count(f: &Fx, table: &str) -> i64 {
        Connection::open(&f.path)
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn ports(f: &Fx, n: u8) -> Vec<(u16, i64)> {
        let c = Connection::open(&f.path).unwrap();
        let mut s = c
            .prepare("SELECT port, seen_ms FROM device_ports WHERE mac = ?1 ORDER BY port")
            .unwrap();
        let v = s
            .query_map([format_mac(mac(n))], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        v
    }

    #[test]
    fn apply_sweep_inserts_new_and_updates_seen_devices() {
        let f = fx();
        let ev = event(1000, "scan.complete", "2 devices");
        sweep(
            &f,
            NET,
            plan(1000, vec![up(5, true, false), up(6, false, true)], vec![ev]),
        );
        assert_eq!(
            row(&f, 5),
            Some(("192.168.1.5".into(), 1000, 1000, None, true, false))
        );
        assert_eq!(
            row(&f, 6),
            Some(("192.168.1.6".into(), 1000, 1000, None, false, true))
        );
        assert_eq!(
            (count(&f, "device_scans"), count(&f, "device_events")),
            (1, 1)
        );

        let mut again = up(6, true, false);
        again.vendor = Some("Other".into());
        sweep(&f, NET, plan(2000, vec![again], vec![]));
        let r = row(&f, 6).unwrap();
        assert_eq!((r.1, r.2), (1000, 2000), "first_seen kept, last_seen moved");
        assert_eq!(
            (r.4, r.5),
            (false, true),
            "insert flags do not apply to existing rows"
        );
        let vendor: String = Connection::open(&f.path)
            .unwrap()
            .query_row(
                "SELECT vendor FROM devices WHERE mac = ?1",
                [format_mac(mac(6))],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(vendor, "Other");
        assert_eq!(count(&f, "device_scans"), 2);
    }

    #[test]
    fn user_fields_survive_a_later_sweep() {
        let f = fx();
        sweep(&f, NET, plan(1000, vec![up(5, false, true)], vec![]));
        job(
            &f,
            DeviceJob::Rename {
                network_id: NET.into(),
                mac: mac(5),
                name: Some("Laptop".into()),
            },
        );
        job(
            &f,
            DeviceJob::SetKnown {
                network_id: NET.into(),
                mac: mac(5),
                known: true,
            },
        );
        let mut moved = up(5, false, true);
        moved.ip = Ipv4Addr::new(192, 168, 1, 77);
        sweep(&f, NET, plan(2000, vec![moved], vec![]));
        assert_eq!(
            row(&f, 5),
            Some((
                "192.168.1.77".into(),
                1000,
                2000,
                Some("Laptop".into()),
                true,
                false
            ))
        );
    }

    #[test]
    fn rename_survives_reopen() {
        let f = fx();
        sweep(&f, NET, plan(1000, vec![up(5, false, false)], vec![]));
        job(
            &f,
            DeviceJob::Rename {
                network_id: NET.into(),
                mac: mac(5),
                name: Some("Kitchen TV".into()),
            },
        );
        let Fx { _dir, path, w } = f;
        drop(w);
        let (w2, _) = open_store(&path, 0).unwrap();
        w2.flush();
        let name: Option<String> = Connection::open(&path)
            .unwrap()
            .query_row("SELECT user_name FROM devices", [], |r| r.get(0))
            .unwrap();
        assert_eq!(name.as_deref(), Some("Kitchen TV"));
    }

    #[test]
    fn naming_or_marking_known_clears_new() {
        let f = fx();
        sweep(
            &f,
            NET,
            plan(
                1000,
                vec![up(5, false, true), up(6, false, true), up(7, false, true)],
                vec![],
            ),
        );
        job(
            &f,
            DeviceJob::Rename {
                network_id: NET.into(),
                mac: mac(5),
                name: Some("A".into()),
            },
        );
        job(
            &f,
            DeviceJob::SetKnown {
                network_id: NET.into(),
                mac: mac(6),
                known: true,
            },
        );
        job(
            &f,
            DeviceJob::Rename {
                network_id: NET.into(),
                mac: mac(7),
                name: None,
            },
        );
        assert!(!row(&f, 5).unwrap().5);
        let six = row(&f, 6).unwrap();
        assert!(six.4 && !six.5);
        assert!(row(&f, 7).unwrap().5, "clearing a name leaves is_new alone");
    }

    #[test]
    fn facts_never_erase_a_known_hostname() {
        let f = fx();
        sweep(&f, NET, plan(1000, vec![up(5, false, false)], vec![]));
        let apply = |fa: DeviceFacts| {
            job(
                &f,
                DeviceJob::ApplyFacts {
                    network_id: NET.into(),
                    now_ms: 1500,
                    facts: vec![fa],
                    rotations: vec![],
                    events: vec![],
                },
            );
        };
        apply(facts(5, Some("tv"), None));
        let mut later = facts(5, None, None);
        later.services = vec!["_googlecast._tcp".into()];
        later.kind = DeviceKind::Phone;
        apply(later);
        let (host, origin, services, kind): (String, String, String, String) =
            Connection::open(&f.path)
                .unwrap()
                .query_row(
                    "SELECT hostname, name_origin, services_json, kind FROM devices",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
        assert_eq!((host.as_str(), origin.as_str()), ("tv", "mdns"));
        assert_eq!(services, "[\"_googlecast._tcp\"]");
        assert_eq!(kind, "phone");
    }

    #[test]
    fn port_check_replaces_the_port_set() {
        let f = fx();
        sweep(&f, NET, plan(1000, vec![up(5, false, false)], vec![]));
        let apply = |now: i64, p: Option<Vec<u16>>| {
            job(
                &f,
                DeviceJob::ApplyFacts {
                    network_id: NET.into(),
                    now_ms: now,
                    facts: vec![facts(5, None, p)],
                    rotations: vec![],
                    events: vec![],
                },
            );
        };
        apply(1500, Some(vec![80, 443]));
        assert_eq!(ports(&f, 5), vec![(80, 1500), (443, 1500)]);
        apply(1700, None);
        assert_eq!(ports(&f, 5).len(), 2, "not checked keeps the old set");
        apply(2000, Some(vec![80]));
        assert_eq!(ports(&f, 5), vec![(80, 2000)]);
        let checked: Option<i64> = Connection::open(&f.path)
            .unwrap()
            .query_row("SELECT ports_checked_ms FROM devices", [], |r| r.get(0))
            .unwrap();
        assert_eq!(checked, Some(2000));
    }

    #[test]
    fn merge_keeps_name_known_earliest_first_seen_and_union_ports() {
        let f = fx();
        // Older device: named, known. Newer device: not new-flag-free.
        sweep(&f, NET, plan(100, vec![up(5, true, false)], vec![]));
        sweep(&f, NET, plan(200, vec![up(5, true, false)], vec![]));
        sweep(&f, NET, plan(400, vec![up(6, false, true)], vec![]));
        sweep(&f, NET, plan(500, vec![up(6, false, true)], vec![]));
        job(
            &f,
            DeviceJob::Rename {
                network_id: NET.into(),
                mac: mac(5),
                name: Some("Phone".into()),
            },
        );
        {
            let c = Connection::open(&f.path).unwrap();
            for (m, port, seen) in [(5u8, 80, 200), (5, 443, 150), (6, 80, 500), (6, 22, 450)] {
                c.execute(
                    "INSERT INTO device_ports VALUES ('n', ?1, ?2, ?3)",
                    rusqlite::params![format_mac(mac(m)), port, seen],
                )
                .unwrap();
            }
        }
        let merge = |a: String, b: String| {
            job(
                &f,
                DeviceJob::Merge {
                    network_id: NET.into(),
                    a,
                    b,
                },
            );
        };
        merge(format_mac(mac(5)), "00:00:00:00:00:99".into());
        assert_eq!(count(&f, "devices"), 2, "an unknown MAC is a no-op");

        merge(format_mac(mac(5)), format_mac(mac(6)));
        assert!(row(&f, 5).is_none(), "the older MAC is gone");
        let r = row(&f, 6).unwrap();
        assert_eq!(r.1, 100, "earliest first_seen");
        assert_eq!(r.2, 500, "latest last_seen");
        assert_eq!(
            r.3.as_deref(),
            Some("Phone"),
            "name comes from the older row"
        );
        assert!(r.4, "known is the OR");
        assert!(!r.5, "is_new is the AND");
        assert_eq!(ports(&f, 6), vec![(22, 450), (80, 500), (443, 150)]);
        assert!(ports(&f, 5).is_empty());
    }

    #[test]
    fn rotation_in_facts_merges_the_old_row_into_the_new() {
        let f = fx();
        sweep(&f, NET, plan(100, vec![up(5, true, false)], vec![]));
        sweep(&f, NET, plan(900, vec![up(6, false, true)], vec![]));
        job(
            &f,
            DeviceJob::ApplyFacts {
                network_id: NET.into(),
                now_ms: 950,
                facts: vec![],
                rotations: vec![Rotation {
                    old_mac: mac(5),
                    new_mac: mac(6),
                }],
                events: vec![event(950, "device.seen", "rotated")],
            },
        );
        assert!(row(&f, 5).is_none());
        assert!(row(&f, 6).unwrap().4);
        assert_eq!(count(&f, "device_events"), 1);
    }

    #[test]
    fn debug_prints_only_the_variant_name() {
        let j = DeviceJob::Rename {
            network_id: "secret-net".into(),
            mac: mac(5),
            name: Some("Alice's phone".into()),
        };
        assert_eq!(format!("{j:?}"), "Rename");
    }
}
