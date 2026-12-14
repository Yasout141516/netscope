#![cfg(all(windows, feature = "live"))]
//! The right-now test against the real network. Run with `--features live`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use netscope_core::diagnose::live::{run_now, LiveConfig, LiveDeps};
use netscope_core::diagnose::Judgement;
use netscope_core::model::Layer;
use netscope_core::monitor::SystemIface;
use netscope_core::net::link::WinLinkReader;
use netscope_core::probe::win::WinProber;

#[test]
fn live_run_now_on_this_pc() {
    let deps = LiveDeps {
        prober: Arc::new(WinProber::new().unwrap()),
        link: Arc::new(WinLinkReader::new()),
        iface: Arc::new(SystemIface),
        known_trace: None,
    };
    let start = Instant::now();
    let (verdict, _trace) = run_now(&LiveConfig::default(), &deps, None, &|_| {});
    assert!(start.elapsed() < Duration::from_secs(25));
    let pc = verdict
        .layers
        .iter()
        .find(|l| l.layer == Layer::Pc)
        .unwrap();
    assert_eq!(pc.judgement, Judgement::Good);
}
