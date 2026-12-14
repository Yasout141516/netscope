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
