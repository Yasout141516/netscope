//! End-to-end scenarios: recorded samples in, expected verdict out.

use netscope_core::diagnose::{
    evidence, incident_evidence_window, verdict, Confidence, Culprit, EvidenceInput, Mode, PcFacts,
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
            burst: false,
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
use netscope_core::monitor::record::{load_fixture, load_throughput};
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
fn replay_verdict(
    path: &Path,
    vpn: bool,
    peak_throughput_7d: Option<f64>,
) -> netscope_core::diagnose::Verdict {
    let ticks = load_fixture(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut det = Detector::new(Thresholds::default());
    let mut start = None;
    let mut end = None;
    let mut opened = 0;
    for t in &ticks {
        for ev in det.observe(t) {
            match ev {
                DetectorEvent::IncidentOpened { start_ms, .. } => {
                    opened += 1;
                    start.get_or_insert(start_ms);
                }
                DetectorEvent::IncidentClosed { end_ms, .. } => end = Some(end_ms),
                _ => {}
            }
        }
    }
    assert!(
        opened <= 1,
        "{}: one incident per recording (found {opened})",
        path.display()
    );
    let start = start.unwrap_or_else(|| panic!("{}: no incident in fixture", path.display()));
    let end = end.unwrap_or_else(|| ticks.last().map_or(start, |t| t.ts_ms));
    let mut all = tick_samples(&ticks);
    // Old recordings have no throughput key: no samples.
    let throughput = load_throughput(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    all.extend(throughput.into_iter().map(|(ts_ms, v)| Sample {
        network_id: "fixture".into(),
        kind: SampleKind::Throughput,
        ts_ms,
        value: Some(v),
        ok: true,
    }));
    all.sort_by_key(|s| s.ts_ms);
    // The same window the writer judges at close.
    let (from, to) = incident_evidence_window(start, end, &all, &Thresholds::default());
    let samples: Vec<Sample> = all
        .into_iter()
        .filter(|s| s.ts_ms >= from && s.ts_ms <= to)
        .collect();
    let has = |k: SampleKind| samples.iter().any(|s| s.kind == k);
    let is_wifi = has(SampleKind::WifiRssi);
    let input = EvidenceInput {
        burst: false,
        samples: &samples,
        rollups: &[],
        thresholds: Thresholds::default(),
        is_wifi,
        isp_hop_known: has(SampleKind::Isp),
        vpn,
        peak_throughput_7d,
        pc: PcFacts {
            connected: true,
            wifi_adapter_present: is_wifi,
            ..Default::default()
        },
    };
    verdict(&evidence(&input), Mode::Past)
}

/// Replays every `real-*.json` in `dir` against its `real-*.expect.json`
/// (`{ "culprit": "...", "confidence": "...", "vpn": false, "peak_throughput_7d": null }`;
/// only `culprit` is required). `vpn` and `peak_throughput_7d` are the incident's
/// stored VPN flag and 7-day throughput peak, which the writer feeds into the
/// same evidence. Returns the case count.
fn check_recorded(dir: &Path) -> usize {
    let mut count = 0;
    for entry in std::fs::read_dir(dir).expect("fixture dir") {
        let path = entry.expect("entry").path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("real-") && name.ends_with(".expect.json") {
            let recording = dir.join(name.replace(".expect.json", ".json"));
            assert!(recording.exists(), "{name}: expect file has no recording");
            continue;
        }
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
        let vpn = expect["vpn"].as_bool().unwrap_or(false);
        let got = replay_verdict(&path, vpn, expect["peak_throughput_7d"].as_f64());
        let culprit = expect["culprit"]
            .as_str()
            .unwrap_or_else(|| panic!("{name}: expect file needs a string \"culprit\""));
        let want =
            Culprit::parse(culprit).unwrap_or_else(|| panic!("{name}: bad expected culprit"));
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

fn temp_case(expect: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handmade_router_outage.json");
    std::fs::copy(&src, dir.path().join("real-sample.json")).unwrap();
    std::fs::write(dir.path().join("real-sample.expect.json"), expect).unwrap();
    dir
}

#[test]
fn recorded_hook_applies_the_stored_vpn_flag() {
    let high = temp_case(r#"{ "culprit": "router", "confidence": "High" }"#);
    assert_eq!(check_recorded(high.path()), 1);
    let low = temp_case(r#"{ "culprit": "router", "confidence": "Low", "vpn": true }"#);
    assert_eq!(check_recorded(low.path()), 1);
}

#[test]
#[should_panic(expected = "real-sample.json: confidence")]
fn recorded_hook_vpn_is_not_ignored() {
    let d = temp_case(r#"{ "culprit": "router", "confidence": "High", "vpn": true }"#);
    check_recorded(d.path());
}

#[test]
fn a_recorded_two_tick_outage_replays_over_the_production_window() {
    // I3: judged over [start, end] it read as "none, High".
    let ticks: Vec<Value> = (0..80i64)
        .map(|i| {
            let bad = i == 30 || i == 31;
            let v = |x: f64| if bad { Value::Null } else { x.into() };
            serde_json::json!({
                "ts_ms": 1_000_000 + i * 5_000,
                "router": v(4.0), "isp": v(12.0), "internet": v(19.0), "dns": v(12.0)
            })
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("real-blip.json"),
        serde_json::json!({ "network_id": "x", "ticks": ticks }).to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("real-blip.expect.json"),
        r#"{ "culprit": "router" }"#,
    )
    .unwrap();
    assert_eq!(check_recorded(dir.path()), 1);
}

#[test]
fn recorded_throughput_replays_heavy_own_traffic() {
    // Minor 3: a recording's throughput and its 7-day peak make it Low.
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handmade_router_outage.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(src).unwrap()).unwrap();
    for t in v["ticks"].as_array_mut().unwrap() {
        t["throughput"] = 9e6.into();
    }
    let case = |expect: &str| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("real-sample.json"), v.to_string()).unwrap();
        std::fs::write(dir.path().join("real-sample.expect.json"), expect).unwrap();
        check_recorded(dir.path());
    };
    case(r#"{ "culprit": "router", "confidence": "High", "peak_throughput_7d": 50e6 }"#);
    case(r#"{ "culprit": "router", "confidence": "Low", "peak_throughput_7d": 10e6 }"#);
}

#[test]
#[should_panic(expected = "needs a string \"culprit\"")]
fn recorded_hook_needs_a_culprit_key() {
    let d = temp_case(r#"{ "culpt": "router" }"#);
    check_recorded(d.path());
}

#[test]
#[should_panic(expected = "expect file has no recording")]
fn recorded_hook_rejects_an_orphan_expect_file() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("real-x.expect.json"),
        r#"{ "culprit": "dns" }"#,
    )
    .unwrap();
    check_recorded(d.path());
}

#[test]
#[should_panic(expected = "missing")]
fn recorded_hook_rejects_a_recording_without_expect() {
    let d = temp_case("{}");
    std::fs::remove_file(d.path().join("real-sample.expect.json")).unwrap();
    check_recorded(d.path());
}

#[test]
#[should_panic(expected = "one incident per recording")]
fn recorded_hook_rejects_two_incidents() {
    let d = tempfile::tempdir().unwrap();
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handmade_router_outage.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(src).unwrap()).unwrap();
    let ticks = v["ticks"].as_array().unwrap();
    let span = ticks.last().unwrap()["ts_ms"].as_i64().unwrap() + 600_000;
    let mut all = ticks.clone();
    for t in ticks {
        let mut t = t.clone();
        t["ts_ms"] = (t["ts_ms"].as_i64().unwrap() + span).into();
        all.push(t);
    }
    std::fs::write(
        d.path().join("real-two.json"),
        serde_json::json!({ "network_id": "x", "ticks": all }).to_string(),
    )
    .unwrap();
    std::fs::write(
        d.path().join("real-two.expect.json"),
        r#"{ "culprit": "router" }"#,
    )
    .unwrap();
    check_recorded(d.path());
}
