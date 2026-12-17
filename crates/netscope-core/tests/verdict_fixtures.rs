//! End-to-end scenarios: recorded samples in, expected verdict out.

use netscope_core::diagnose::{
    evidence, verdict, Confidence, Culprit, EvidenceInput, Mode, PcFacts,
};
use netscope_core::model::{Sample, SampleKind};
use netscope_core::monitor::Thresholds;
use serde_json::Value;

fn load_samples(v: &Value, file: &str) -> Vec<Sample> {
    v["samples"]
        .as_array()
        .unwrap_or_else(|| panic!("{file}: samples"))
        .iter()
        .map(|row| {
            let kind = row[0].as_str().and_then(SampleKind::parse);
            Sample {
                network_id: "fixture".into(),
                kind: kind.unwrap_or_else(|| panic!("{file}: bad kind {}", row[0])),
                ts_ms: row[1].as_i64().unwrap_or_else(|| panic!("{file}: ts")),
                value: row[2].as_f64(),
                ok: row[3].as_bool().unwrap_or_else(|| panic!("{file}: ok")),
            }
        })
        .collect()
}

#[test]
fn every_fixture_matches_its_expected_verdict() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/verdict");
    let mut count = 0;
    for entry in std::fs::read_dir(&dir).expect("fixture dir") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let samples = load_samples(&v, &name);
        let input = EvidenceInput {
            samples: &samples,
            rollups: &[],
            thresholds: Thresholds::default(),
            is_wifi: v["is_wifi"].as_bool().unwrap(),
            isp_hop_known: v["isp_hop_known"].as_bool().unwrap(),
            vpn: v["vpn"].as_bool().unwrap(),
            peak_throughput_7d: v["peak_throughput_7d"].as_f64(),
            pc: PcFacts {
                connected: true,
                ..Default::default()
            },
        };
        let got = verdict(&evidence(&input), Mode::Now);
        let want_culprit = Culprit::parse(v["expect"]["culprit"].as_str().unwrap())
            .unwrap_or_else(|| panic!("{name}: bad expected culprit"));
        let want_conf = match v["expect"]["confidence"].as_str().unwrap() {
            "High" => Confidence::High,
            "Low" => Confidence::Low,
            other => panic!("{name}: bad confidence {other}"),
        };
        assert_eq!(got.culprit, want_culprit, "{name}: culprit");
        assert_eq!(got.confidence, want_conf, "{name}: confidence");
        count += 1;
    }
    assert_eq!(count, 8, "expected 8 fixtures");
}

// ---- Recorded real incidents (`NETSCOPE_RECORD=1` dumps) ----

use netscope_core::model::Obs;
use netscope_core::monitor::record::load_fixture;
use netscope_core::monitor::{Detector, DetectorEvent};
use std::path::Path;

fn tick_samples(ticks: &[netscope_core::monitor::Tick]) -> Vec<Sample> {
    let mut out = Vec::new();
    for t in ticks {
        let mut push = |kind: SampleKind, value: Option<f64>, ok: bool| {
            out.push(Sample {
                network_id: "fixture".into(),
                kind,
                ts_ms: t.ts_ms,
                value,
                ok,
            });
        };
        for (kind, obs) in [
            (SampleKind::Router, t.router),
            (SampleKind::Isp, t.isp),
            (SampleKind::Internet, t.internet),
            (SampleKind::Dns, t.dns),
        ] {
            match obs {
                Obs::Rtt(v) => push(kind, Some(v), true),
                Obs::Timeout => push(kind, None, false),
                Obs::Missing => {}
            }
        }
        if let Some(r) = t.wifi_rssi {
            push(SampleKind::WifiRssi, Some(f64::from(r)), true);
        }
    }
    out
}

/// Replays a record-mode fixture: the detector finds the incident window, then
/// the same `evidence` + `verdict` path as production judges it as a past incident.
fn replay_verdict(path: &Path) -> netscope_core::diagnose::Verdict {
    let ticks = load_fixture(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut det = Detector::new(Thresholds::default());
    let mut start = None;
    let mut end = None;
    for t in &ticks {
        for ev in det.observe(t) {
            match ev {
                DetectorEvent::IncidentOpened { start_ms, .. } => {
                    start.get_or_insert(start_ms);
                }
                DetectorEvent::IncidentClosed { end_ms, .. } => end = Some(end_ms),
                _ => {}
            }
        }
    }
    let start = start.unwrap_or_else(|| panic!("{}: no incident in fixture", path.display()));
    let end = end.unwrap_or_else(|| ticks.last().map_or(start, |t| t.ts_ms));
    let all = tick_samples(&ticks);
    let samples: Vec<Sample> = all
        .into_iter()
        .filter(|s| s.ts_ms >= start && s.ts_ms <= end)
        .collect();
    let has = |k: SampleKind| samples.iter().any(|s| s.kind == k);
    let is_wifi = has(SampleKind::WifiRssi);
    let input = EvidenceInput {
        samples: &samples,
        rollups: &[],
        thresholds: Thresholds::default(),
        is_wifi,
        isp_hop_known: has(SampleKind::Isp),
        vpn: false,
        peak_throughput_7d: None,
        pc: PcFacts {
            connected: true,
            wifi_adapter_present: is_wifi,
            ..Default::default()
        },
    };
    verdict(&evidence(&input), Mode::Past)
}

/// Replays every `real-*.json` in `dir` against its `real-*.expect.json`
/// (`{ "culprit": "...", "confidence": "..." }`). Returns the case count.
fn check_recorded(dir: &Path) -> usize {
    let mut count = 0;
    for entry in std::fs::read_dir(dir).expect("fixture dir") {
        let path = entry.expect("entry").path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("real-") || !name.ends_with(".json") || name.ends_with(".expect.json")
        {
            continue;
        }
        let expect_path = path.with_extension("expect.json");
        let expect: Value = serde_json::from_str(
            &std::fs::read_to_string(&expect_path)
                .unwrap_or_else(|_| panic!("{name}: missing {}", expect_path.display())),
        )
        .unwrap_or_else(|e| panic!("{name}: expect file: {e}"));
        let got = replay_verdict(&path);
        let want = Culprit::parse(expect["culprit"].as_str().unwrap())
            .unwrap_or_else(|| panic!("{name}: bad expected culprit"));
        assert_eq!(got.culprit, want, "{name}: culprit");
        if let Some(c) = expect["confidence"].as_str() {
            let want_conf = match c {
                "High" => Confidence::High,
                "Low" => Confidence::Low,
                other => panic!("{name}: bad confidence {other}"),
            };
            assert_eq!(got.confidence, want_conf, "{name}: confidence");
        }
        count += 1;
    }
    count
}

#[test]
fn every_recorded_incident_has_a_stable_verdict() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let n = check_recorded(&dir);
    eprintln!("replayed {n} recorded incident(s)");
}

#[test]
fn recorded_hook_replays_a_fixture_and_its_expect_file() {
    let dir = tempfile::tempdir().unwrap();
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handmade_router_outage.json");
    std::fs::copy(&src, dir.path().join("real-sample.json")).unwrap();
    std::fs::write(
        dir.path().join("real-sample.expect.json"),
        r#"{ "culprit": "router", "confidence": "High" }"#,
    )
    .unwrap();
    assert_eq!(check_recorded(dir.path()), 1);
}

#[test]
#[should_panic(expected = "real-sample.json: culprit")]
fn recorded_hook_fails_on_a_wrong_expectation() {
    let dir = tempfile::tempdir().unwrap();
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handmade_router_outage.json");
    std::fs::copy(&src, dir.path().join("real-sample.json")).unwrap();
    std::fs::write(
        dir.path().join("real-sample.expect.json"),
        r#"{ "culprit": "dns" }"#,
    )
    .unwrap();
    check_recorded(dir.path());
}
