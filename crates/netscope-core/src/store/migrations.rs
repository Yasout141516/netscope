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

pub fn migrations() -> Migrations<'static> {
    Migrations::new(vec![M::up(V1)])
}

#[cfg(test)]
mod tests {
    #[test]
    fn migrations_are_valid() {
        super::migrations().validate().unwrap();
    }
}
