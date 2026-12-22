use rusqlite_migration::{Migrations, M};

const V1: &str = "
CREATE TABLE samples(
    network_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    ts_ms INTEGER NOT NULL,
    value REAL,
    ok INTEGER NOT NULL,
    PRIMARY KEY(network_id, kind, ts_ms)
) WITHOUT ROWID;

CREATE TABLE rollup_1m(
    network_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    minute_ms INTEGER NOT NULL,
    n INTEGER NOT NULL,
    lost INTEGER NOT NULL,
    p50 REAL,
    p95 REAL,
    max REAL,
    PRIMARY KEY(network_id, kind, minute_ms)
) WITHOUT ROWID;

CREATE TABLE monitor_state(
    network_id TEXT PRIMARY KEY,
    updated_at_ms INTEGER NOT NULL,
    states_json TEXT NOT NULL
);

CREATE TABLE incidents(
    id INTEGER PRIMARY KEY,
    network_id TEXT NOT NULL,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER,
    worst_kind TEXT NOT NULL,
    culprit TEXT,
    confidence REAL,
    peak_loss_pct REAL NOT NULL DEFAULT 0,
    peak_rtt_ms REAL NOT NULL DEFAULT 0,
    notes TEXT
);
CREATE INDEX incidents_network_start ON incidents(network_id, start_ms);

CREATE TABLE networks(
    network_id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    profile TEXT NOT NULL,
    first_seen_ms INTEGER NOT NULL,
    last_seen_ms INTEGER NOT NULL
);

CREATE TABLE settings(
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

const V2: &str = "
CREATE TABLE traces(
    network_id TEXT NOT NULL,
    ts_ms INTEGER NOT NULL,
    hops_json TEXT NOT NULL,
    PRIMARY KEY(network_id, ts_ms)
) WITHOUT ROWID;

ALTER TABLE incidents ADD COLUMN vpn INTEGER NOT NULL DEFAULT 0;
";

/// The verdict stored when an incident closes: the answer of record once its
/// raw samples have aged out (roll-ups alone can judge it differently).
const V3: &str = "
ALTER TABLE incidents ADD COLUMN verdict_json TEXT;
";

/// LAN devices: one row per MAC per network, their open ports, one row per
/// scan, and a short event feed.
const V4: &str = "
CREATE TABLE devices(
    network_id TEXT NOT NULL, mac TEXT NOT NULL,
    first_seen_ms INTEGER NOT NULL, last_seen_ms INTEGER NOT NULL,
    ip TEXT NOT NULL, vendor TEXT, hostname TEXT, name_origin TEXT,
    services_json TEXT NOT NULL DEFAULT '[]', user_name TEXT,
    kind TEXT NOT NULL DEFAULT 'unknown', private_mac INTEGER NOT NULL,
    known INTEGER NOT NULL DEFAULT 0, is_new INTEGER NOT NULL DEFAULT 0,
    ports_checked_ms INTEGER,
    PRIMARY KEY(network_id, mac)) WITHOUT ROWID;
CREATE TABLE device_ports(network_id TEXT NOT NULL, mac TEXT NOT NULL, port INTEGER NOT NULL,
    seen_ms INTEGER NOT NULL, PRIMARY KEY(network_id, mac, port)) WITHOUT ROWID;
CREATE TABLE device_scans(network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL, kind TEXT NOT NULL,
    sweep_ms INTEGER NOT NULL, found INTEGER NOT NULL, addresses INTEGER NOT NULL,
    capped_from INTEGER, PRIMARY KEY(network_id, ts_ms)) WITHOUT ROWID;
CREATE TABLE device_events(id INTEGER PRIMARY KEY, network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL,
    kind TEXT NOT NULL, ip TEXT, mac TEXT, detail TEXT NOT NULL);
CREATE INDEX device_events_network_ts ON device_events(network_id, ts_ms);
";

const V5: &str = "
CREATE TABLE wifi_scan_runs(network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL, duration_ms INTEGER NOT NULL,
    your_ssid TEXT, your_bssid TEXT, PRIMARY KEY(network_id, ts_ms)) WITHOUT ROWID;
CREATE TABLE wifi_scans(network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL, bssid TEXT NOT NULL, ssid TEXT,
    channel INTEGER NOT NULL, band TEXT NOT NULL, center_mhz INTEGER NOT NULL, width_mhz INTEGER NOT NULL,
    rssi INTEGER NOT NULL, security TEXT NOT NULL, wps INTEGER NOT NULL,
    PRIMARY KEY(network_id, ts_ms, bssid)) WITHOUT ROWID;
";

const V6: &str = "
CREATE TABLE findings(
    network_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    target TEXT NOT NULL,
    severity TEXT NOT NULL,
    status TEXT NOT NULL,
    detail TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    PRIMARY KEY (network_id, kind, target)
) WITHOUT ROWID;
CREATE TABLE security_checks(
    network_id TEXT PRIMARY KEY,
    checked_ms INTEGER NOT NULL
);
";

pub fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(V1),
        M::up(V2),
        M::up(V3),
        M::up(V4),
        M::up(V5),
        M::up(V6),
    ])
}

#[cfg(test)]
mod tests {
    use super::{Migrations, M};
    use rusqlite::Connection;

    #[test]
    fn migrations_are_valid() {
        super::migrations().validate().unwrap();
    }

    #[test]
    fn migration_v3_adds_verdict_json_and_keeps_v2_rows() {
        // The real database is already at user_version 2.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v2.db");
        {
            let mut c = Connection::open(&path).unwrap();
            Migrations::new(vec![M::up(super::V1), M::up(super::V2)])
                .to_latest(&mut c)
                .unwrap();
            c.execute(
                "INSERT INTO incidents(network_id, start_ms, end_ms, worst_kind, culprit, confidence, vpn) \
                 VALUES ('n', 5, 9, 'dns', 'dns', 1.0, 1)",
                [],
            )
            .unwrap();
            c.execute("INSERT INTO traces VALUES ('n', 7, '[]')", [])
                .unwrap();
            c.execute("INSERT INTO samples VALUES ('n','router',1,1.0,1)", [])
                .unwrap();
        }
        let (w, _) = crate::store::open_store(&path, 0).unwrap();
        w.flush();
        let c = Connection::open(&path).unwrap();
        let version: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 6);
        let row: (i64, Option<i64>, String, i64, Option<String>) = c
            .query_row(
                "SELECT start_ms, end_ms, culprit, vpn, verdict_json FROM incidents",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(row, (5, Some(9), "dns".into(), 1, None));
        for table in ["traces", "samples"] {
            let n: i64 = c
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1, "{table}");
        }
    }

    #[test]
    fn migration_v4_adds_device_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v3.db");
        {
            let mut c = Connection::open(&path).unwrap();
            Migrations::new(vec![M::up(super::V1), M::up(super::V2), M::up(super::V3)])
                .to_latest(&mut c)
                .unwrap();
            c.execute(
                "INSERT INTO incidents(network_id, start_ms, end_ms, worst_kind, culprit, confidence, vpn) \
                 VALUES ('n', 5, 9, 'dns', 'dns', 1.0, 0)",
                [],
            )
            .unwrap();
        }
        let (w, _) = crate::store::open_store(&path, 0).unwrap();
        w.flush();
        let c = Connection::open(&path).unwrap();
        let version: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 6);
        for table in ["devices", "device_ports", "device_scans", "device_events"] {
            let n: i64 = c
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0, "{table}");
        }
        let start: i64 = c
            .query_row("SELECT start_ms FROM incidents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(start, 5);
    }

    #[test]
    fn migration_v5_adds_wifi_tables_and_keeps_v4_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v4.db");
        {
            let mut c = Connection::open(&path).unwrap();
            Migrations::new(vec![
                M::up(super::V1),
                M::up(super::V2),
                M::up(super::V3),
                M::up(super::V4),
            ])
            .to_latest(&mut c)
            .unwrap();
            c.execute(
                "INSERT INTO device_scans VALUES ('n', 7, 'sweep', 1, 2, 3, NULL)",
                [],
            )
            .unwrap();
        }
        let (w, _) = crate::store::open_store(&path, 0).unwrap();
        w.flush();
        let c = Connection::open(&path).unwrap();
        let version: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 6);
        for table in ["wifi_scan_runs", "wifi_scans"] {
            let n: i64 = c
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0, "{table}");
        }
        let kept: i64 = c
            .query_row("SELECT COUNT(*) FROM device_scans", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1);
    }

    #[test]
    fn migration_v6_adds_findings_and_security_checks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v5.db");
        {
            let mut c = Connection::open(&path).unwrap();
            Migrations::new(vec![
                M::up(super::V1),
                M::up(super::V2),
                M::up(super::V3),
                M::up(super::V4),
                M::up(super::V5),
            ])
            .to_latest(&mut c)
            .unwrap();
            c.execute(
                "INSERT INTO wifi_scan_runs VALUES ('n', 7, 1, NULL, NULL)",
                [],
            )
            .unwrap();
        }
        let (w, _) = crate::store::open_store(&path, 0).unwrap();
        w.flush();
        let c = Connection::open(&path).unwrap();
        let version: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 6);
        for table in ["findings", "security_checks"] {
            let n: i64 = c
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0, "{table}");
        }
        let kept: i64 = c
            .query_row("SELECT COUNT(*) FROM wifi_scan_runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1);
    }

    #[test]
    fn migration_v2_adds_traces_and_incident_vpn() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v1.db");
        {
            let mut c = Connection::open(&path).unwrap();
            let v1_only = Migrations::new(vec![M::up(super::V1)]);
            v1_only.to_latest(&mut c).unwrap();
            c.execute(
                "INSERT INTO incidents(network_id, start_ms, worst_kind) VALUES ('n', 5, 'dns')",
                [],
            )
            .unwrap();
            c.execute("INSERT INTO samples VALUES ('n','router',1,1.0,1)", [])
                .unwrap();
        }
        let (w, _) = crate::store::open_store(&path, 0).unwrap();
        w.flush();
        let c = Connection::open(&path).unwrap();
        let (start, vpn): (i64, i64) = c
            .query_row("SELECT start_ms, vpn FROM incidents", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(
            (start, vpn),
            (5, 0),
            "existing row survives, vpn defaults to 0"
        );
        let samples: i64 = c
            .query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))
            .unwrap();
        assert_eq!(samples, 1);
        let traces: i64 = c
            .query_row("SELECT COUNT(*) FROM traces", [], |r| r.get(0))
            .unwrap();
        assert_eq!(traces, 0);
    }
}
