//! Findings writes: every job is one transaction on the writer's connection.
//! Nothing here logs a MAC, an IP, a name or a mapping description.

use std::collections::HashMap;
use std::fmt;

use rusqlite::{params, Connection};

use crate::security::{Finding, FindingDetail, FindingKind, FindingStatus};

/// Work on the findings tables. `Debug` prints the variant name only, so a
/// job that fails never puts device or router details in the log.
#[derive(Clone)]
pub enum SecurityJob {
    RecordFindings {
        network_id: String,
        checked_ms: i64,
        findings: Vec<Finding>,
    },
    SetStatus {
        network_id: String,
        kind: FindingKind,
        target: String,
        status: FindingStatus,
    },
}

impl fmt::Debug for SecurityJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SecurityJob::RecordFindings { .. } => "RecordFindings",
            SecurityJob::SetStatus { .. } => "SetStatus",
        })
    }
}

pub(crate) fn apply(conn: &mut Connection, job: &SecurityJob) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    match job {
        SecurityJob::RecordFindings {
            network_id,
            checked_ms,
            findings,
        } => record(&tx, network_id, *checked_ms, findings)?,
        SecurityJob::SetStatus {
            network_id,
            kind,
            target,
            status,
        } => {
            tx.execute(
                "UPDATE findings SET status = ?4 WHERE network_id = ?1 AND kind = ?2 AND target = ?3",
                params![network_id, kind.as_str(), target, status.as_str()],
            )?;
        }
    }
    tx.commit()
}

fn record(
    conn: &Connection,
    network_id: &str,
    checked_ms: i64,
    findings: &[Finding],
) -> rusqlite::Result<()> {
    // Every stored row's status, in one read. Only the grouped private row
    // needs its detail, to tell whether a MAC is new.
    let existing: HashMap<(String, String), (String, Option<String>)> = conn
        .prepare_cached(
            "SELECT kind, target, status, CASE WHEN kind = ?2 THEN detail END \
             FROM findings WHERE network_id = ?1",
        )?
        .query_map(
            params![network_id, FindingKind::PrivateDevices.as_str()],
            |r| Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?))),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let mut upsert = conn.prepare_cached(
        "INSERT INTO findings(network_id, kind, target, severity, status, detail, first_seen, last_seen) \
         VALUES (?1, ?2, ?3, ?4, 'open', ?5, ?6, ?6) \
         ON CONFLICT(network_id, kind, target) DO UPDATE SET \
             severity = excluded.severity, detail = excluded.detail, \
             last_seen = excluded.last_seen, status = ?7",
    )?;
    for f in findings {
        let detail = serde_json::to_string(&f.detail)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        let open = FindingStatus::Open.as_str();
        let status = match existing.get(&(f.kind.as_str().to_string(), f.target.clone())) {
            None => open,
            Some((status, old_detail)) => {
                let reopen = match f.kind {
                    FindingKind::PrivateDevices => {
                        status.as_str() != open
                            && has_new_mac(old_detail.as_deref().unwrap_or_default(), &f.detail)
                    }
                    // Made only for a device that isn't approved, so a stored
                    // Known is stale: the approval was taken back elsewhere.
                    // Ignored is a choice about the finding and stays.
                    FindingKind::UnknownDevice => status.as_str() == FindingStatus::Known.as_str(),
                    _ => false,
                };
                if reopen {
                    open
                } else {
                    status.as_str()
                }
            }
        };
        upsert.execute(params![
            network_id,
            f.kind.as_str(),
            f.target,
            f.severity.as_str(),
            detail,
            checked_ms,
            status,
        ])?;
    }
    conn.execute(
        "INSERT INTO security_checks(network_id, checked_ms) VALUES (?1, ?2) \
         ON CONFLICT(network_id) DO UPDATE SET checked_ms = excluded.checked_ms",
        params![network_id, checked_ms],
    )?;
    Ok(())
}

/// True when `new` lists a MAC the stored detail didn't. An unreadable stored
/// detail counts as "nothing known", so the row reopens.
fn has_new_mac(old_json: &str, new: &FindingDetail) -> bool {
    let old: Vec<String> = serde_json::from_str::<FindingDetail>(old_json)
        .map(|d| d.macs)
        .unwrap_or_default();
    new.macs.iter().any(|m| !old.contains(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::Severity;

    #[test]
    fn security_job_debug_redacts_details() {
        let detail = FindingDetail {
            device: Some(crate::security::DeviceRef {
                name: "Alice's TV".into(),
                ip: "192.168.1.77".into(),
                mac: "AA:BB:CC:DD:EE:FF".into(),
                kind: crate::discover::kind::DeviceKind::Tv,
            }),
            macs: vec!["AA:BB:CC:DD:EE:FF".into()],
            mapping: Some(crate::security::PortMapping {
                protocol: "TCP".into(),
                external_port: 8080,
                internal_client: "192.168.1.77".into(),
                internal_port: 80,
                description: "SecretDesc".into(),
                enabled: true,
            }),
            ..FindingDetail::default()
        };
        let jobs = [
            SecurityJob::RecordFindings {
                network_id: "n".into(),
                checked_ms: 1,
                findings: vec![Finding {
                    kind: FindingKind::UnknownDevice,
                    target: "AA:BB:CC:DD:EE:FF".into(),
                    severity: Severity::Info,
                    detail,
                }],
            },
            SecurityJob::SetStatus {
                network_id: "n".into(),
                kind: FindingKind::UnknownDevice,
                target: "AA:BB:CC:DD:EE:FF".into(),
                status: FindingStatus::Known,
            },
        ];
        for job in jobs {
            let s = format!("{job:?}");
            for secret in ["AA:BB", "192.168", "Alice", "SecretDesc", "8080"] {
                assert!(!s.contains(secret), "{s}");
            }
        }
        assert_eq!(
            format!(
                "{:?}",
                SecurityJob::SetStatus {
                    network_id: "n".into(),
                    kind: FindingKind::WpsOn,
                    target: "router".into(),
                    status: FindingStatus::Ignored,
                }
            ),
            "SetStatus"
        );
    }
}
