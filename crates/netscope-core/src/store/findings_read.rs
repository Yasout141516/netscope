//! Findings reads: the latest check's findings for one network.

use rusqlite::{Connection, OptionalExtension};

use crate::security::{Finding, FindingDetail, FindingKind, FindingStatus, Severity};

use super::{ReadPool, StoreError};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct StoredFinding {
    pub finding: Finding,
    pub status: FindingStatus,
    pub first_seen_ms: i64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct SecurityRecord {
    pub checked_ms: i64,
    pub findings: Vec<StoredFinding>,
}

impl ReadPool {
    /// The network's latest check and the findings it saw, Review first, then
    /// by kind and target. `None` when no check has been recorded.
    pub async fn security_record(
        &self,
        network_id: &str,
    ) -> Result<Option<SecurityRecord>, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| record_sync(c, &id)).await
    }

    /// How many of the latest check's Review findings are still open; 0
    /// before any check. Reads one number, for the sidebar badge.
    pub async fn open_review_count(&self, network_id: &str) -> Result<u32, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| {
            let n = c
                .prepare_cached(
                    "SELECT COUNT(*) FROM findings f \
                     JOIN security_checks s \
                       ON s.network_id = f.network_id AND f.last_seen = s.checked_ms \
                     WHERE f.network_id = ?1 AND f.severity = ?2 AND f.status = ?3",
                )?
                .query_row(
                    rusqlite::params![id, Severity::Review.as_str(), FindingStatus::Open.as_str()],
                    |r| r.get(0),
                )?;
            Ok(n)
        })
        .await
    }
}

fn record_sync(c: &Connection, network_id: &str) -> Result<Option<SecurityRecord>, StoreError> {
    let checked: Option<i64> = c
        .prepare_cached("SELECT checked_ms FROM security_checks WHERE network_id = ?1")?
        .query_row([network_id], |r| r.get(0))
        .optional()?;
    let Some(checked_ms) = checked else {
        return Ok(None);
    };
    // The severity names in the ORDER BY must match `Severity::as_str`.
    let mut stmt = c.prepare_cached(
        "SELECT kind, target, severity, status, detail, first_seen FROM findings \
         WHERE network_id = ?1 AND last_seen = ?2 \
         ORDER BY CASE severity WHEN 'review' THEN 0 WHEN 'info' THEN 1 ELSE 2 END, kind, target",
    )?;
    let rows = stmt.query_map(rusqlite::params![network_id, checked_ms], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
        ))
    })?;
    let mut findings = Vec::new();
    for row in rows {
        let (kind, target, severity, status, detail, first_seen_ms) = row?;
        // A row this build can't read (a newer kind, say) is skipped.
        let (Some(kind), Some(severity), Some(status), Ok(detail)) = (
            FindingKind::parse(&kind),
            Severity::parse(&severity),
            FindingStatus::parse(&status),
            serde_json::from_str::<FindingDetail>(&detail),
        ) else {
            continue;
        };
        findings.push(StoredFinding {
            finding: Finding {
                kind,
                target,
                severity,
                detail,
            },
            status,
            first_seen_ms,
        });
    }
    Ok(Some(SecurityRecord {
        checked_ms,
        findings,
    }))
}

#[cfg(test)]
mod tests {
    use super::super::device_write::fixtures::{fx, Fx, NET};
    use super::*;

    const MAC: &str = "AA:BB:CC:DD:EE:FF";

    fn finding(kind: FindingKind, target: &str, severity: Severity) -> Finding {
        Finding {
            kind,
            target: target.into(),
            severity,
            detail: FindingDetail::default(),
        }
    }

    fn private(macs: &[&str]) -> Finding {
        Finding {
            detail: FindingDetail {
                macs: macs.iter().map(|m| m.to_string()).collect(),
                count: Some(macs.len() as u32),
                ..FindingDetail::default()
            },
            ..finding(FindingKind::PrivateDevices, "private", Severity::Info)
        }
    }

    fn record(f: &Fx, net: &str, ts: i64, findings: Vec<Finding>) {
        f.w.record_findings(net, ts, findings);
        f.w.flush();
    }

    fn set(f: &Fx, kind: FindingKind, target: &str, status: FindingStatus) {
        f.w.set_finding_status(NET, kind, target, status);
        f.w.flush();
    }

    async fn get(f: &Fx) -> SecurityRecord {
        ReadPool::open(&f.path)
            .unwrap()
            .security_record(NET)
            .await
            .unwrap()
            .unwrap()
    }

    fn one(rec: &SecurityRecord, kind: FindingKind, target: &str) -> StoredFinding {
        rec.findings
            .iter()
            .find(|s| s.finding.kind == kind && s.finding.target == target)
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn record_keeps_status_and_first_seen() {
        let f = fx();
        record(
            &f,
            NET,
            100,
            vec![finding(FindingKind::WpsOn, "router", Severity::Review)],
        );
        set(&f, FindingKind::WpsOn, "router", FindingStatus::Known);
        record(
            &f,
            NET,
            200,
            vec![finding(FindingKind::WpsOn, "router", Severity::Info)],
        );
        let rec = get(&f).await;
        assert_eq!(rec.checked_ms, 200);
        let s = one(&rec, FindingKind::WpsOn, "router");
        assert_eq!(s.status, FindingStatus::Known);
        assert_eq!(s.first_seen_ms, 100);
        assert_eq!(s.finding.severity, Severity::Info);
    }

    #[tokio::test]
    async fn an_ignored_finding_stays_ignored_after_it_disappears_and_returns() {
        let f = fx();
        let wps = finding(FindingKind::WpsOn, "router", Severity::Review);
        record(&f, NET, 100, vec![wps.clone()]);
        set(&f, FindingKind::WpsOn, "router", FindingStatus::Ignored);
        record(
            &f,
            NET,
            200,
            vec![finding(FindingKind::WpsOff, "router", Severity::Ok)],
        );
        assert!(get(&f)
            .await
            .findings
            .iter()
            .all(|s| s.finding.kind != FindingKind::WpsOn));
        record(&f, NET, 300, vec![wps]);
        let s = one(&get(&f).await, FindingKind::WpsOn, "router");
        assert_eq!(s.status, FindingStatus::Ignored);
        assert_eq!(s.first_seen_ms, 100);
    }

    #[tokio::test]
    async fn device_findings_keep_status_when_the_ip_changes() {
        let f = fx();
        let at = |ip: &str| Finding {
            detail: FindingDetail {
                device: Some(crate::security::DeviceRef {
                    name: "Cam".into(),
                    ip: ip.into(),
                    mac: MAC.into(),
                    kind: crate::discover::kind::DeviceKind::Camera,
                }),
                ..FindingDetail::default()
            },
            ..finding(FindingKind::PortTelnet, MAC, Severity::Review)
        };
        record(&f, NET, 100, vec![at("192.168.1.5")]);
        set(&f, FindingKind::PortTelnet, MAC, FindingStatus::Known);
        record(&f, NET, 200, vec![at("192.168.1.9")]);
        let s = one(&get(&f).await, FindingKind::PortTelnet, MAC);
        assert_eq!(s.status, FindingStatus::Known);
        assert_eq!(s.finding.detail.device.unwrap().ip, "192.168.1.9");
    }

    #[tokio::test]
    async fn a_new_device_found_again_is_open_unless_ignored() {
        // A new-device finding is only made for a device that isn't approved,
        // so a stored Known on it is stale: the owner took the approval back
        // on the Devices screen.
        let f = fx();
        let new = || finding(FindingKind::UnknownDevice, MAC, Severity::Info);
        record(&f, NET, 100, vec![new()]);
        set(&f, FindingKind::UnknownDevice, MAC, FindingStatus::Known);
        record(&f, NET, 200, vec![new()]);
        let s = one(&get(&f).await, FindingKind::UnknownDevice, MAC);
        assert_eq!(s.status, FindingStatus::Open);
        assert_eq!(s.first_seen_ms, 100);
        // Ignored is the owner's choice about the finding: it stays.
        set(&f, FindingKind::UnknownDevice, MAC, FindingStatus::Ignored);
        record(&f, NET, 300, vec![new()]);
        let s = one(&get(&f).await, FindingKind::UnknownDevice, MAC);
        assert_eq!(s.status, FindingStatus::Ignored);
    }

    #[tokio::test]
    async fn a_new_private_mac_reopens_the_grouped_row() {
        let f = fx();
        let mut macs = vec!["02:00:00:00:00:01".to_string()];
        let mut ts = 100;
        record(&f, NET, ts, vec![private(&["02:00:00:00:00:01"])]);
        for (status, new_mac) in [
            (FindingStatus::Known, "02:00:00:00:00:02"),
            (FindingStatus::Ignored, "02:00:00:00:00:03"),
        ] {
            set(&f, FindingKind::PrivateDevices, "private", status);
            macs.push(new_mac.to_string());
            ts += 100;
            let refs: Vec<&str> = macs.iter().map(String::as_str).collect();
            record(&f, NET, ts, vec![private(&refs)]);
            let s = one(&get(&f).await, FindingKind::PrivateDevices, "private");
            assert_eq!(s.status, FindingStatus::Open, "{status:?}");
            assert_eq!(s.finding.detail.macs, macs);
        }
    }

    #[tokio::test]
    async fn a_known_grouped_row_stays_known_when_no_new_mac_appears() {
        let f = fx();
        record(
            &f,
            NET,
            100,
            vec![private(&["02:00:00:00:00:01", "02:00:00:00:00:02"])],
        );
        set(
            &f,
            FindingKind::PrivateDevices,
            "private",
            FindingStatus::Known,
        );
        // A subset, then the same set: neither is a new MAC.
        record(&f, NET, 200, vec![private(&["02:00:00:00:00:01"])]);
        assert_eq!(
            one(&get(&f).await, FindingKind::PrivateDevices, "private").status,
            FindingStatus::Known
        );
        record(&f, NET, 300, vec![private(&["02:00:00:00:00:01"])]);
        assert_eq!(
            one(&get(&f).await, FindingKind::PrivateDevices, "private").status,
            FindingStatus::Known
        );
    }

    #[tokio::test]
    async fn the_record_lists_only_the_latest_check() {
        let f = fx();
        record(
            &f,
            NET,
            100,
            vec![
                finding(FindingKind::PortsOk, "devices", Severity::Ok),
                finding(FindingKind::WpsOn, "router", Severity::Review),
            ],
        );
        record(
            &f,
            NET,
            200,
            vec![
                finding(FindingKind::UpnpOff, "router", Severity::Ok),
                finding(FindingKind::PortSmb, MAC, Severity::Info),
                finding(FindingKind::PortTelnet, MAC, Severity::Review),
                finding(FindingKind::AdminHttp, "router", Severity::Review),
            ],
        );
        let rec = get(&f).await;
        assert_eq!(rec.checked_ms, 200);
        let order: Vec<_> = rec.findings.iter().map(|s| s.finding.kind).collect();
        assert_eq!(
            order,
            vec![
                FindingKind::AdminHttp,
                FindingKind::PortTelnet,
                FindingKind::PortSmb,
                FindingKind::UpnpOff,
            ]
        );
    }

    #[tokio::test]
    async fn the_badge_counts_the_latest_checks_open_review_findings() {
        let f = fx();
        let pool = ReadPool::open(&f.path).unwrap();
        assert_eq!(
            pool.open_review_count(NET).await.unwrap(),
            0,
            "no check yet"
        );
        // An older check's Review row and another network's don't count.
        record(
            &f,
            NET,
            100,
            vec![finding(FindingKind::WpsOn, "router", Severity::Review)],
        );
        record(
            &f,
            "other",
            200,
            vec![finding(FindingKind::AdminHttp, "router", Severity::Review)],
        );
        record(
            &f,
            NET,
            200,
            vec![
                finding(FindingKind::AdminHttp, "router", Severity::Review),
                finding(FindingKind::PortTelnet, MAC, Severity::Review),
                finding(FindingKind::PortSmb, MAC, Severity::Review),
                finding(FindingKind::UnknownDevice, MAC, Severity::Info),
                finding(FindingKind::UpnpOff, "router", Severity::Ok),
            ],
        );
        set(&f, FindingKind::PortSmb, MAC, FindingStatus::Ignored);
        set(&f, FindingKind::PortTelnet, MAC, FindingStatus::Known);
        assert_eq!(pool.open_review_count(NET).await.unwrap(), 1);
        assert_eq!(pool.open_review_count("never").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn another_networks_findings_are_not_listed() {
        let f = fx();
        record(
            &f,
            "other",
            100,
            vec![finding(FindingKind::WpsOn, "router", Severity::Review)],
        );
        record(
            &f,
            NET,
            100,
            vec![finding(FindingKind::UpnpOff, "router", Severity::Ok)],
        );
        let rec = get(&f).await;
        assert_eq!(rec.findings.len(), 1);
        assert_eq!(rec.findings[0].finding.kind, FindingKind::UpnpOff);
        let pool = ReadPool::open(&f.path).unwrap();
        assert!(pool.security_record("never").await.unwrap().is_none());
    }
}
