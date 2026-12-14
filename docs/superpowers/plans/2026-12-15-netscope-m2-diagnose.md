# NetScope M2 (Diagnose) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Diagnose screen names the layer that failed, for "right now" and for any past incident, with measured evidence, a confidence level, a latency chart and the route at that time. Every closed incident is stored with its culprit.

**Architecture:**
- A new `diagnose` module in `netscope-core` holds a pure verdict function, `verdict(&LayerEvidence, Mode) -> Verdict`. Evidence is built by pure functions from stored samples, or from `rollup_1m` rows when the raw samples have aged out.
- A live "right now" runner drives the existing `Prober` and `LinkReader` traits for about 10 s.
- The single store writer computes and saves the verdict when an incident closes. The monitor stores a route trace on each ISP discovery and when an incident opens.
- `src-tauri` exposes three commands and a progress event. The UI adds the Diagnose screen and links it from the Overview inspector.

**Tech Stack:** As M1. Rust stable (MSVC), `tokio`, `rusqlite` + `rusqlite_migration`, `serde`, `tracing`; `tauri` 2 + `tauri-specta`; React 19, TypeScript, Vite, TanStack Query, Vitest, Playwright. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-13-netscope-v1-design.md`, §5.3 (verdict engine) with the eng review's issues 1, 2 and 11, plus §5.1, §6 (screen 4), §7 and §8. The visual spec is `docs/design/mockups/Diagnose.dc.html`, and its sample copy sets the tone for verdict text.

**Builds on:** `main` after the M0+M1 merge. Execute on a new branch `feat/m2-diagnose`. Decisions taken during M0+M1 are in `docs/superpowers/plans/2026-12-13-netscope-m0-m1-rulings.md`. Several bind here: the ISP hop is never the incident's worst layer; `LayerRow.state` is `None` when stale; network ids use the gateway MAC, or the `nomac:` fallback id.

**Recorded data:** The M1 plan said to write M2 against a week of recorded fixtures. The owner chose to start M2 now. Hand-made fixtures drive the tests here, and Task 8 adds real recorded incidents as regression tests once the owner has them.

## Global Constraints

- Windows 11, normal user. Nothing may require admin rights or a driver.
- Build and test from PowerShell, with `$env:CARGO_TARGET_DIR = "D:\cargo-target\netscope"`. Git Bash's `link` shadows MSVC's. pnpm only, at `E:/pnpm/bin/pnpm`.
- Every probe times out after **1 s**. Internet anchors: **1.1.1.1** and **8.8.8.8**, from `MonitorConfig.anchors`.
- Slow thresholds (p95) come from `Thresholds::default()`: router **30 ms**, DNS **150 ms**, ISP hop **80 ms**, internet **150 ms**. Wi-Fi: `slow` below **−75 dBm** median RSSI, `ok` at or above **−70 dBm**.
- Layer judgement, over an evidence window:
  - `bad` = loss over **20%** or **3 timeouts in a row**.
  - `slow` = p95 over threshold with at least 2 samples over it, or loss of **3–20%** with at least 2 timeouts.
  - Fewer than **6** samples = `no data`.
- **Layer order:** PC → Wi-Fi (skipped on Ethernet) → Router → DNS → ISP → Internet.
- **ISP rule (eng review 1):** the ISP layer counts as bad **only** when the internet anchors are bad over the same window **and** the router is fine. Hop-only loss is shown as "hop is slow to answer pings (normal)" and ignored for blame. If the anchors are bad and the hop is clean, the culprit is "Beyond your provider".
- **Own traffic (eng review 2):** if the adapter ran above **80%** of its 7-day peak throughput during the window, confidence is low and the detail adds "Your own uploads or downloads were heavy at the time."
- **VPN (spec §7):** when a VPN is the default route, confidence is low.
- "Right now" takes **about 10 s**. It may run longer only when no route trace is known yet.
- UI rules:
  - No component library and no chart library.
  - TanStack Query is the only store.
  - Status is always text plus colour.
  - Use theme tokens only (`var(--token)`).
- Copy is calm, plain and specific, with no alarm and no emoji. "A wrong verdict is worse than no verdict": with mixed evidence the engine says "Not sure yet".
- Before each commit:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `pnpm -C ui typecheck && pnpm -C ui test`
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage explicit paths only.

**Plan-level decisions** (made here, consistent with the spec):

- **Confidence** has two levels, `High` and `Low`.
  - `High` requires all of:
    - The culprit is `bad`, or it is `slow` and every later measured layer is also `slow` or `bad` (the slowness carries downstream).
    - Every earlier layer is `good` with 6 or more samples.
    - No VPN.
    - No heavy own traffic.
  - Anything else is `Low`.
  - A culprit of `None` (every layer good) is `High`.
  - Stored in `incidents.confidence` as `1.0` (High) or `0.0` (Low).
- **DNS rule.** DNS is the culprit only while the internet anchors are fine (spec's DNS special case). When DNS and the anchors are both bad, the DNS failure is a symptom: DNS is skipped for blame and the ISP rule decides.
- **No ISP hop known.** When the ISP layer has no data because no hop was found, ISP and Internet merge: a bad internet gives culprit `BeyondRouter` (spec §7).
- **Wi-Fi turned off** (right now): there is no gateway, but a WLAN adapter exists and isn't connected, so the culprit is `Wifi`. With no WLAN adapter (or Ethernet unplugged), the culprit is `Pc` ("This PC isn't connected"). This is the M2 done-when behaviour.
- **Route traces.**
  - The hourly or on-change discovery records one probe per TTL, with loss unknown.
  - When an incident opens, the monitor records a 3-probe-per-TTL trace, at most once per incident and only when it is a Home or Unknown network. It is never run on a fallback-id network.
  - Hop names are IP addresses only (no reverse DNS), labelled "router", "your provider" (the ISP hop) and "internet" (the anchor).
- **Past incidents older than 7 days** are diagnosed from `rollup_1m` rows. Without per-sample order, "3 timeouts in a row" is unknown, so only the loss and p95 rules apply.
- **"Add to report"** from the mockup arrives in M5 and is not built here. "See the full outage log" links to `/monitor`.

## Review Focus

1. **Internet outage that also kills DNS** (the DNS server sits at the ISP). Expected: the verdict names the provider (or "beyond your router"), never DNS. Test: Task 1, `dns_failing_with_internet_down_blames_the_provider_not_dns`.
2. **ISP hop deprioritises ICMP while the internet is fine.** Expected: no culprit, and the ISP row reads "hop is slow to answer pings (normal)". Test: Task 1, `hop_only_loss_is_normal_and_blames_no_one`.
3. **The user saturates their own link** (a big upload). Expected: low confidence, and the detail names heavy own traffic. Test: Task 2, `heavy_own_traffic_lowers_confidence`.
4. **Run test now pressed twice, or while a test is running.** Expected: one live test at a time; the second call waits for and returns the same result rather than starting a second probe burst. Test: Task 6, `second_run_joins_the_running_test`.
5. **Opening a past incident whose raw samples were pruned** (older than 7 days). Expected: a verdict built from roll-ups, not an error or an empty screen. Test: Task 4, `old_incident_is_diagnosed_from_rollups`.

---

## File map

```
crates/netscope-core/src/diagnose/mod.rs       types: Judgement, LayerEvidence, Culprit, Confidence, LayerResult, Verdict, Mode
crates/netscope-core/src/diagnose/verdict.rs   verdict() — pure blame rules
crates/netscope-core/src/diagnose/copy.rs      headline / detail / per-layer evidence sentences
crates/netscope-core/src/diagnose/evidence.rs  KindStats, judge(), evidence from samples / rollups
crates/netscope-core/src/diagnose/live.rs      run_now(): the ~10 s right-now test
crates/netscope-core/src/net/isp.rs            + TraceHop, trace_route()
crates/netscope-core/src/store/migrations.rs   + V2: traces table, incidents.vpn
crates/netscope-core/src/store/writer.rs       + trace insert job, verdict on close
crates/netscope-core/src/store/diag_read.rs    incident_diagnosis(), recent_incidents(), latest_trace()
crates/netscope-core/src/monitor/runner.rs     + record traces, vpn on Open
crates/netscope-core/tests/fixtures/verdict/*.json  hand-made scenario timelines
src-tauri/src/commands.rs, events.rs, state.rs + run_diagnosis, get_incident_diagnosis, list_incidents, diagnose-progress
ui/src/screens/Diagnose.tsx (+ .module.css), ui/src/components/LatencyChart.tsx, ui/src/screens/Overview.tsx (inspector link)
ui/src/test/diagnose.test.tsx, ui/e2e/mock-ipc.ts, docs/superpowers/spikes/m2-acceptance.md
```

---

### Task 1: Verdict engine

**Files:**
- Create: `crates/netscope-core/src/diagnose/{mod.rs,verdict.rs,copy.rs}`
- Modify: `crates/netscope-core/src/lib.rs` (add `pub mod diagnose;`)

**Interfaces:**
- Consumes: `model::Layer`.
- Produces (all `Serialize` + `cfg_attr(feature = "specta", derive(specta::Type))`):
  - `enum Judgement { Good, Slow, Bad, NoData, NotUsed }`
  - `struct LayerEvidence`:
    - Per-layer `judgement: Judgement`.
    - Per-layer `value: Option<f64>` (the "Measured" figure: router/DNS/ISP/internet as p95 ms, Wi-Fi as median dBm).
    - Per-layer `loss_pct: Option<f64>` and `n: u32`.
    - For PC: `adapter: Option<String>`, `ipv4: Option<String>`, `gateway: Option<String>`.
    - Overall: `isp_hop_known: bool`, `vpn: bool`, `heavy_own_traffic: bool`, `wifi_adapter_present: bool`.
    - Shape: `layers: [LayerFacts; 6]` indexed in layer order, with `struct LayerFacts { layer: Layer, judgement, value, loss_pct, n }`, plus the extra fields as named.
  - `enum Culprit { None, Pc, Wifi, Router, Dns, Provider, BeyondProvider, BeyondRouter }` with `as_str()` and `parse()`. Strings: `none pc wifi router dns provider beyond_provider beyond_router`.
  - `enum Confidence { High, Low }` with `as_f64()` (1.0 / 0.0) and `from_f64(v) -> Confidence` (`v >= 0.5` → High).
  - `enum Mode { Now, Past }`
  - `struct LayerResult { layer: Layer, judgement: Judgement, measured: String, evidence: String, hop_normal: bool }`
  - `struct Verdict { culprit: Culprit, confidence: Confidence, badge: String, headline: String, detail: String, layers: Vec<LayerResult> }`. `layers` always has 6 entries in order.
  - `pub fn verdict(e: &LayerEvidence, mode: Mode) -> Verdict`

- [ ] **Step 1: Write the failing tests** (in `verdict.rs`, using a small builder `ev(&[(Layer, Judgement)])` that fills the rest with defaults: `isp_hop_known: true`, everything else false or None).

```rust
#[test] fn all_good_has_no_culprit_and_high_confidence()      // culprit None, High, headline (Now) "Every layer passed. Nothing is wrong right now."
#[test] fn router_down_blames_the_router()                     // Router Bad, earlier Good → Router, High
#[test] fn earlier_bad_layer_takes_the_blame()                 // Wifi Bad + Router Bad → Wifi
#[test] fn dns_bad_with_internet_good_blames_dns()             // → Dns
#[test] fn dns_failing_with_internet_down_blames_the_provider_not_dns() // Dns Bad, Isp Bad, Internet Bad, Router Good → Provider
#[test] fn isp_and_internet_bad_with_router_good_blames_the_provider()  // → Provider, High
#[test] fn internet_bad_with_clean_hop_is_beyond_the_provider()         // Isp Good, Internet Bad → BeyondProvider
#[test] fn hop_only_loss_is_normal_and_blames_no_one()         // Isp Bad, Internet Good → None; layers[Isp].hop_normal == true; its evidence contains "hop is slow to answer pings (normal)"
#[test] fn no_isp_hop_merges_into_beyond_router()              // isp_hop_known false, Isp NoData, Internet Bad → BeyondRouter
#[test] fn slow_wifi_carrying_downstream_is_high_confidence()  // Wifi Slow, Router/Dns/Internet Slow → Wifi, High
#[test] fn slow_culprit_not_carried_downstream_is_low()        // Router Slow, Dns/Internet Good → Router, Low
#[test] fn too_few_samples_before_the_culprit_is_low()         // Router NoData, Internet Bad → BeyondProvider (or BeyondRouter), Low
#[test] fn vpn_lowers_confidence()                             // Router Bad + vpn → Router, Low; detail mentions "VPN"
#[test] fn heavy_traffic_lowers_confidence_and_says_so()       // Internet Bad + heavy_own_traffic → Low; detail contains "Your own uploads or downloads were heavy at the time."
#[test] fn wifi_off_blames_wifi_and_no_adapter_blames_the_pc() // Pc Bad + wifi_adapter_present → Wifi; Pc Bad without → Pc, headline "This PC isn't connected."
#[test] fn low_confidence_says_not_sure()                      // any Low → headline starts "Not sure yet", badge "● Not sure"
#[test] fn past_mode_uses_past_tense()                         // Router Bad, Mode::Past → headline "It was your router. Your Wi-Fi was fine."
#[test] fn ethernet_skips_wifi()                               // Wifi NotUsed, Router Bad → Router; layers[Wifi].measured == "Not used (wired)"
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core diagnose::` gives compile errors (module missing).
- [ ] **Step 3: Implement the types in `mod.rs` and `verdict()` in `verdict.rs`.** The blame walk:
  1. If PC is `Bad`, the culprit is `Wifi` when `wifi_adapter_present`, else `Pc`.
  2. Walk Wi-Fi, then Router; the first that is `Slow` or `Bad` is the culprit.
  3. DNS is the culprit only if `Slow`/`Bad` while Internet is `Good`.
  4. Then the ISP rule:
     - Internet `Slow`/`Bad`, and Router not bad:
       - ISP `Slow`/`Bad` → `Provider`.
       - ISP `Good` → `BeyondProvider`.
       - ISP `NoData` and `!isp_hop_known` → `BeyondRouter`.
       - ISP `NoData` and the hop is known → `BeyondProvider`, Low.
     - Internet `Good` with ISP `Slow`/`Bad`: mark `hop_normal`, no blame.

  Then apply the confidence rule from the plan-level decisions.
- [ ] **Step 4: Implement `copy.rs`.** Exact headlines (Past / Now):
  - None: "Every layer looked fine during this period." / "Every layer passed. Nothing is wrong right now."
  - Pc: "This PC wasn't connected." / "This PC isn't connected."
  - Wifi: "It was your Wi-Fi. The internet itself was fine." / "It's your Wi-Fi. The internet itself is fine."
  - Router: "It was your router. Your Wi-Fi was fine." / "It's your router. Your Wi-Fi is fine."
  - Dns: "It was DNS. Your DNS server stopped answering." / "It's DNS. Your DNS server isn't answering."
    - When DNS is only Slow: "…was slow to answer." / "…is slow to answer."
  - Provider: "It was your provider. Your Wi-Fi and router were fine." / "It's your provider. Your Wi-Fi and router are fine."
  - BeyondProvider: "The problem was beyond your provider. Your network was fine." / "The problem is beyond your provider. Your network is fine."
  - BeyondRouter: "The problem was beyond your router. Your Wi-Fi and router were fine." / "The problem is beyond your router. Your Wi-Fi and router are fine."
  - Low confidence replaces the headline with "Not sure yet — here's what we saw." The detail then begins "The first layer that looked wrong was <layer name>, but the evidence is mixed." and adds one sentence per reason: VPN ("A VPN was on, so router and provider readings went through it."), heavy traffic (exact sentence above), or too few samples ("There were too few readings to be sure.").

  Badges:
  - "● Culprit: your Wi-Fi", "● Culprit: your router", "● Culprit: DNS", "● Culprit: your provider", "● Culprit: beyond your provider", "● Culprit: beyond your router", "● Culprit: this PC"
  - "● No culprit", "● Not sure"

  Per-layer `evidence` sentences and the detail sentence for confident verdicts are the builder's copy (spec §14). They must quote the layer's measured value and loss, follow the tone rules, and use the ISP-normal sentence above.
- [ ] **Step 5: Run to verify they pass.** `cargo test -p netscope-core diagnose::` → 18 passed. Clippy clean.
- [ ] **Step 6: Commit.** `feat(core): verdict engine with ISP, DNS and confidence rules`

---

### Task 2: Evidence from samples and roll-ups

**Files:**
- Create: `crates/netscope-core/src/diagnose/evidence.rs`, `crates/netscope-core/tests/fixtures/verdict/{clean,router_down,isp_loss,beyond_provider,hop_only,dns_only,wifi_weak,heavy_traffic}.json`, `crates/netscope-core/tests/verdict_fixtures.rs`

**Interfaces:**
- Consumes: Task 1 types; `model::{Sample, SampleKind}`; `monitor::Thresholds`.
- Produces:
  - `struct KindStats { n: u32, lost: u32, p95: Option<f64>, median: Option<f64>, over_threshold: u32, max_timeout_run: Option<u32> }`. `max_timeout_run` is `None` when built from roll-ups.
  - `pub fn stats_from_samples(samples: &[Sample], kind: SampleKind, threshold: Option<f64>) -> KindStats`. `samples` is in `ts_ms` order. p95 uses the same linear interpolation (R-7) as the detector; reuse the detector's helper by making it `pub(crate)`.
  - `pub struct RollupRow { pub kind: SampleKind, pub n: u32, pub lost: u32, pub p50: Option<f64>, pub p95: Option<f64> }`
  - `pub fn stats_from_rollups(rows: &[RollupRow], kind: SampleKind) -> KindStats`. p95 is the nearest-rank p95 over the minute p95s, as Overview does. `over_threshold` counts minutes whose p95 is over the threshold.
  - `pub fn judge(s: &KindStats, threshold: f64) -> Judgement`, with the rules from Global Constraints. RTT kinds only.
  - `pub fn judge_wifi(s: &KindStats, is_wifi: bool) -> Judgement`. `NotUsed` when not Wi-Fi. `NoData` when n < 6. Median below −75 dBm → `Slow`. No `Bad` from RSSI alone.
  - `pub struct EvidenceInput<'a> { pub samples: &'a [Sample], pub rollups: &'a [RollupRow], pub thresholds: Thresholds, pub is_wifi: bool, pub isp_hop_known: bool, pub vpn: bool, pub peak_throughput_7d: Option<f64>, pub pc: PcFacts }`
  - `pub struct PcFacts { pub connected: bool, pub adapter: Option<String>, pub ipv4: Option<String>, pub gateway: Option<String>, pub wifi_adapter_present: bool }`
  - `pub fn evidence(input: &EvidenceInput) -> LayerEvidence`:
    - It uses samples when any exist, else roll-ups.
    - `heavy_own_traffic` = the window's max Throughput sample is over `0.8 × peak_throughput_7d` (false when either is missing).
    - PC is `Good` when `connected`, else `Bad`.
- Fixture format: `{ "is_wifi": bool, "isp_hop_known": bool, "vpn": bool, "peak_throughput_7d": number|null, "samples": [[kind, ts_ms, value|null, ok], ...], "expect": { "culprit": "...", "confidence": "High"|"Low" } }`

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn stats_count_loss_runs_and_threshold_hits()   // 12 router samples incl. 3 consecutive timeouts → n 12, lost 3, max_timeout_run Some(3)
#[test] fn judge_matches_the_detector_rules()           // 3 in a row → Bad; 1 timeout of 12 → Good; 2 over 30 ms of 12 with p95 > 30 → Slow; 5 samples → NoData
#[test] fn rollups_judge_on_loss_and_p95_only()         // 10 minutes, n 12 each, lost 30 of 120 → Bad (25%); max_timeout_run None
#[test] fn wifi_median_below_minus_75_is_slow()
#[test] fn heavy_own_traffic_lowers_confidence()        // throughput max 9e6 with peak 10e6 → heavy_own_traffic, verdict Low
#[test] fn samples_win_over_rollups_when_both_exist()
```
In `tests/verdict_fixtures.rs`, `every_fixture_matches_its_expected_verdict` loads each `tests/fixtures/verdict/*.json` via `CARGO_MANIFEST_DIR`, builds `EvidenceInput` (with `PcFacts { connected: true, .. }`), and asserts the expected culprit and confidence, naming the failing file.

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core evidence` and `--test verdict_fixtures` → compile errors.
- [ ] **Step 3: Implement** `evidence.rs`, then write the 8 fixtures. Each is 120 samples per probe kind (10 min at 5 s), shaped so that:
  - clean → None/High
  - router_down → Router/High
  - isp_loss → Provider/High
  - beyond_provider → BeyondProvider/High
  - hop_only → None/High
  - dns_only → Dns/High
  - wifi_weak → Wifi/High (RSSI −80, all downstream slow)
  - heavy_traffic → BeyondProvider/Low
- [ ] **Step 4: Run to verify it passes.** `cargo test -p netscope-core` → all pass, including the 6 unit tests and the fixture test.
- [ ] **Step 5: Commit.** `feat(core): diagnosis evidence from samples and roll-ups, verdict fixtures`

---

### Task 3: Route traces and the V2 schema

**Files:**
- Modify: `crates/netscope-core/src/net/isp.rs`, `crates/netscope-core/src/store/migrations.rs`, `crates/netscope-core/src/store/writer.rs`, `crates/netscope-core/src/monitor/runner.rs` (and `tick.rs` if the Open op is built there)

**Interfaces:**
- Consumes: `Prober`, `IfaceInfo`, `in_lan`, the existing `discover_isp_hop`; `StoreWriter`, `IncidentOp`.
- Produces:
  - `#[derive(Serialize, Deserialize, specta)] pub struct TraceHop { pub ttl: u8, pub addr: Option<String>, pub rtt_ms: Option<f64>, pub loss_pct: Option<f64>, pub role: HopRole }`
  - `pub enum HopRole { Router, Lan, Provider, Transit, Internet }`. `Provider` is the discovered ISP hop; `Internet` is the anchor's reply.
  - `pub struct RouteTrace { pub ts_ms: i64, pub hops: Vec<TraceHop> }`
  - `pub fn trace_route(prober: &dyn Prober, iface: &IfaceInfo, anchor: IpAddr, probes_per_hop: u8) -> (IspDiscovery, Vec<TraceHop>)`:
    - Walks TTL 1..=15 and stops after the anchor replies.
    - A silent hop gets `addr: None`.
    - `loss_pct` is `None` when `probes_per_hop == 1`.
    - `discover_isp_hop` becomes a thin wrapper over it (`probes_per_hop = 1`), with identical results.
  - Migration `V2`:
    - `CREATE TABLE traces(network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL, hops_json TEXT NOT NULL, PRIMARY KEY(network_id, ts_ms)) WITHOUT ROWID;`
    - `ALTER TABLE incidents ADD COLUMN vpn INTEGER NOT NULL DEFAULT 0;`
    - Traces are pruned with the raw samples (7 days).
  - `StoreWriter::record_trace(&self, network_id: &str, trace: RouteTrace)`, a writer job.
  - `IncidentOp::Open` gains `vpn: bool`, written to `incidents.vpn`.
  - Runner:
    - Each ISP discovery stores its trace.
    - On `IncidentOpened`, it schedules one background `trace_route(.., 3)`. Rules: only when the network is not a fallback-id network; at most once per open incident; discarded if the network changed in the meantime (same generation check as ISP discovery).

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn trace_lists_every_ttl_until_the_anchor()           // FakeProber: ttl1 router, ttl2 silent, ttl3 10.x, ttl4 public, ttl5 anchor reply → 5 hops, hop2 addr None, roles Router/Transit?/Provider/Transit/Internet
#[test] fn three_probes_per_hop_give_loss()                    // 1 of 3 silent at ttl3 → loss_pct Some(33.3..)
#[test] fn discover_isp_hop_is_unchanged()                     // existing discovery tests still pass unmodified
#[test] fn migration_v2_adds_traces_and_incident_vpn()         // open store on a V1 db file → table + column exist, existing rows kept
#[test] fn traces_are_pruned_with_samples()
// runner tests (test_support FakeProber):
#[tokio::test] async fn discovery_stores_a_trace()
#[tokio::test] async fn incident_open_records_one_detailed_trace()  // router outage opens an incident → exactly one trace with loss_pct Some
#[tokio::test] async fn open_incident_records_vpn()                 // iface.is_vpn → incidents.vpn = 1
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core` → compile errors.
- [ ] **Step 3: Implement** as listed. The incident trace runs on `spawn_blocking` and never delays a tick.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` → all pass.
- [ ] **Step 5: Commit.** `feat(core): route traces, schema v2, vpn on incidents`

---

### Task 4: Verdict on close and diagnosis reads

**Files:**
- Create: `crates/netscope-core/src/store/diag_read.rs`
- Modify: `crates/netscope-core/src/store/writer.rs`, `crates/netscope-core/src/store/read.rs` (`IncidentRow` fields, `ReadPool` methods delegate to `diag_read`), `crates/netscope-core/src/store/mod.rs`

**Interfaces:**
- Consumes: Task 1 `verdict`, Task 2 `evidence`/`EvidenceInput`/`RollupRow`, Task 3 `traces` and `incidents.vpn`.
- Produces:
  - `IncidentRow` gains `culprit: Option<Culprit>` and `confidence: Option<Confidence>`, read from `incidents.culprit` / `incidents.confidence`.
  - Writer: after committing a `Close`, it builds the incident's evidence (window `[start_ms, end_ms]`) on the writer connection and runs `verdict(.., Mode::Past)`, then `UPDATE incidents SET culprit=?, confidence=?`.
    - Evidence inputs: `is_wifi` = any WifiRssi sample in the window; `isp_hop_known` = any Isp sample in the window; `vpn` = `incidents.vpn`; `peak_throughput_7d` = max Throughput over the 7 days before `end_ms`.
    - A failure here is logged and never fails the batch.
  - `#[derive(Serialize, specta)] pub struct Diagnosis`:
    - `verdict: Verdict`
    - `incident: Option<IncidentRow>`
    - `from_ms: i64`, `to_ms: i64`
    - `chart: Chart`, where `Chart { first: SampleKind, second: SampleKind, first_values: Vec<Option<f64>>, second_values: Vec<Option<f64>>, bucket_ms: i64 }`. 24 buckets, each the mean of the raw values; `None` when the bucket is all timeouts or empty. `first` = Router; `second` = Dns when the culprit is Dns, else Internet.
    - `trace: Option<RouteTrace>`: for a past incident, the stored trace nearest after `start_ms` (else the latest before it); for "right now", the latest.
  - `ReadPool::incident_diagnosis(&self, network_id: &str, incident_id: i64) -> Result<Diagnosis, StoreError>`:
    - Recomputes the verdict from the evidence, so engine improvements apply to old incidents.
    - Uses raw samples when the window still has them, else `rollup_1m`.
    - `NotFound` for an unknown id or another network's incident.
  - `ReadPool::recent_incidents(&self, network_id: &str, limit: u32) -> Vec<IncidentRow>`: newest first, open included.
  - `ReadPool::latest_trace(&self, network_id: &str) -> Option<RouteTrace>`
  - `ReadPool::recent_window(&self, network_id: &str, to_ms: i64, span_ms: i64) -> (Vec<Sample>, Option<f64>)`: the samples in `[to_ms − span_ms, to_ms]` plus the 7-day peak throughput. Used by Task 6 for the right-now chart and the traffic rule.

- [ ] **Step 1: Write the failing tests** (temp store, seeded through `StoreWriter` the way existing store tests do).

```rust
#[test] fn closing_an_incident_stores_its_culprit()            // seed router timeouts + Open/Close → incidents.culprit "router", confidence 1.0
#[test] fn verdict_failure_never_fails_the_batch()              // incident window with no samples → Close still committed, culprit NULL or "none", no panic
#[tokio::test] async fn incident_diagnosis_rebuilds_the_verdict_and_chart() // 24 buckets per series, trace present, verdict.culprit Router
#[tokio::test] async fn old_incident_is_diagnosed_from_rollups()            // samples pruned, rollup rows present → verdict with culprit, chart from rollup p50
#[tokio::test] async fn diagnosis_of_another_networks_incident_is_not_found()
#[tokio::test] async fn recent_incidents_include_the_open_one_first()
#[tokio::test] async fn dns_culprit_charts_dns_lookups()                    // chart.second == Dns
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core store::` → compile errors.
- [ ] **Step 3: Implement** as listed. Keep `diag_read.rs` free of writer code; the writer calls shared pure helpers from `diagnose::evidence`.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` → all pass.
- [ ] **Step 5: Commit.** `feat(core): store culprits on close; incident diagnosis reads`

---

### Task 5: Right-now test

**Files:**
- Create: `crates/netscope-core/src/diagnose/live.rs`

**Interfaces:**
- Consumes: `Prober`, `LinkReader`, `IfaceSource`, `Thresholds`, Task 2 `stats_from_samples`/`judge`/`judge_wifi`, Task 3 `trace_route`, Task 1 `verdict`.
- Produces:
  - `pub struct LiveConfig { pub anchors: [IpAddr; 2], pub thresholds: Thresholds, pub pings: u32, pub interval: Duration, pub probe_timeout: Duration }` with `Default` = `pings 20`, `interval 250 ms`, `probe_timeout 1 s`, anchors and thresholds as `MonitorConfig::default()`.
  - `pub struct LiveDeps { pub prober: Arc<dyn Prober>, pub link: Arc<dyn LinkReader>, pub iface: Arc<dyn IfaceSource>, pub known_trace: Option<RouteTrace> }`
  - `#[derive(Serialize, specta)] pub struct Progress { pub done: u32, pub total: u32, pub step: Layer }`
  - `pub fn run_now(cfg: &LiveConfig, deps: &LiveDeps, peak_throughput_7d: Option<f64>, on_progress: &(dyn Fn(Progress) + Sync)) -> (Verdict, Option<RouteTrace>)`. A blocking call; the app runs it on `spawn_blocking`.
    - PC: `iface.current()`. `Err` → PC `Bad`, `wifi_adapter_present = link.wifi() != Err(NoAdapter)`. On PC failure it returns right away with only the PC and Wi-Fi rows judged.
    - Wi-Fi: 3 reads of `link.wifi()`, 1 s apart, on Wi-Fi adapters.
    - Router, both anchors and the known ISP hop: `pings` ICMP at `interval`, run concurrently on scoped threads (`std::thread::scope`), so the whole burst takes about `pings × interval` (5 s).
    - Router fallback: if ICMP gets no replies but an anchor answered, TCP 80/443 (same rule as the monitor's C2 fix).
    - DNS: 3 rotating names (`probe::dns::DNS_NAMES`) to each configured server, judged together.
    - ISP hop: from `known_trace` (the `Provider` role hop). If there is none, run `trace_route(.., 1)` concurrently with the burst and use its hop.
    - Internet: per round, the better of the two anchors.
    - `heavy_own_traffic`: two `bytes_total()` reads at the burst's start and end give throughput, compared with `peak_throughput_7d`.
    - Progress fires after PC, Wi-Fi, and each concurrent layer as it finishes. `total = 6`.

- [ ] **Step 1: Write the failing tests** (FakeProber / FakeLinkReader / a fake `IfaceSource`; set `LiveConfig { pings: 6, interval: 1 ms, .. }` so tests run in milliseconds).

```rust
#[test] fn healthy_network_passes_every_layer()        // culprit None, progress reached 6 of 6
#[test] fn dead_router_is_the_culprit()                // router ICMP + TCP silent → Router, High
#[test] fn router_ignoring_icmp_uses_tcp_and_passes()  // ICMP silent, TCP replies, anchors fine → Router Good
#[test] fn dns_server_silent_blames_dns()
#[test] fn anchors_down_with_lossy_hop_blames_the_provider()
#[test] fn wifi_turned_off_blames_wifi()               // iface Err(NoGateway), link.wifi() Err(LocationOff)/Ok-disconnected (adapter present) → Wifi
#[test] fn no_adapter_blames_the_pc()                  // iface Err, link.wifi() Err(NoAdapter) → Pc, headline "This PC isn't connected."
#[test] fn unknown_hop_is_traced_once()                // known_trace None → one trace_route walk, returned trace Some
#[test] fn burst_runs_layers_concurrently()            // pings 20, interval 10 ms finishes in < 600 ms, not ~1 s sequential
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core live` → compile errors.
- [ ] **Step 3: Implement `run_now`.**
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` → all pass. Behind `--features live`, add `live_run_now_on_this_pc` (no assertions beyond "returns within 25 s and PC is Good"), to run manually.
- [ ] **Step 5: Commit.** `feat(core): right-now layer test`

---

### Task 6: App commands and progress event

**Files:**
- Modify: `src-tauri/src/commands.rs`, `src-tauri/src/events.rs`, `src-tauri/src/state.rs`, `src-tauri/src/lib.rs` (register and export), `src-tauri/src/monitor.rs` (share anchors/thresholds with live config), `ui/src/ipc/bindings.ts` (regenerated)

**Interfaces:**
- Consumes: Task 4 reads, Task 5 `run_now`, `AppState.current_network`.
- Produces (bindings regenerated in a debug build):
  - `run_diagnosis() -> Result<Diagnosis, String>`:
    - Runs `run_now` on `spawn_blocking` with a fresh `WinProber`, `WinLinkReader` and `SystemIface`. `known_trace` comes from `ReadPool::latest_trace`.
    - Chart: the last 24 min of monitor samples (`recent_window`).
    - `from_ms` is 24 min ago, `to_ms` is now, `incident: None`. The new trace, if one was run, is returned and stored with `record_trace`.
    - **One test at a time:** AppState holds a `tokio::sync::Mutex<Option<Shared<..>>>` or an equivalent watch/broadcast. A call made while a test runs awaits the running test and gets the same `Diagnosis`.
  - `get_incident_diagnosis(incident_id: i64) -> Result<Diagnosis, String>`: for the current network; `"No network yet"` when there is none (the UI already treats it as waiting).
  - `list_incidents(limit: u32) -> Result<Vec<IncidentRow>, String>`: `recent_incidents` for the current network; `limit` is capped at 50.
  - Event `diagnose-progress` with payload `Progress`.

- [ ] **Step 1: Write the failing tests** (the `*_impl` pattern of the existing command tests; inject a fake live runner through a `LiveRunner` trait object in `AppState` that defaults to the real one, so tests don't touch the network).

```rust
#[tokio::test] async fn get_incident_diagnosis_returns_the_stored_incident()
#[tokio::test] async fn list_incidents_caps_the_limit_at_50()
#[tokio::test] async fn run_diagnosis_returns_verdict_chart_and_trace()   // fake runner → Diagnosis with 24-bucket chart from seeded samples
#[tokio::test] async fn second_run_joins_the_running_test()               // fake runner blocks on a Notify; two concurrent calls → runner invoked once, both get equal Diagnosis
#[tokio::test] async fn diagnosis_without_a_network_says_no_network_yet()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-app` → compile errors.
- [ ] **Step 3: Implement**, then regenerate `ui/src/ipc/bindings.ts` and keep `pnpm -C ui typecheck` green.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-app` → all pass. Clippy clean.
- [ ] **Step 5: Commit.** `feat(app): diagnosis commands and progress event`

---

### Task 7: Diagnose screen

**Files:**
- Create: `ui/src/screens/Diagnose.tsx` (+ `Diagnose.module.css`), `ui/src/components/LatencyChart.tsx` (+ `.module.css`), `ui/src/test/diagnose.test.tsx`
- Modify: `ui/src/routes.tsx` (Diagnose replaces its placeholder), `ui/src/ipc/client.ts` (hooks), `ui/src/ipc/events.ts` (progress into the query cache), `ui/src/screens/Overview.tsx` (inspector culprit and link), `ui/src/test/fixtures.ts` (`diagnosisFixture(overrides?)`, `incidentsFixture()`)

**Interfaces:**
- Consumes: Task 6 commands and event; existing `Segmented`, `Button`, `Kbd`, `Inspector`, `StatusLabel` patterns.
- Produces:
  - `useIncidents(limit)` keyed `['incidents', limit]`; `useIncidentDiagnosis(id)` keyed `['diagnosis', id]`; `useRunDiagnosis()`, a mutation whose result is stored at `['diagnosis', 'now']`; progress at `['diagnose-progress']`.
  - Route `/diagnose` with an optional `?incident=<id>`.
  - `LatencyChart` props: `{ first: { label: string; values: (number|null)[] }, second: { label: string; values: (number|null)[] }, fromMs: number, bucketMs: number }`.
    - Two SVG polylines (`--s1`, `--s2`) with `vector-effect: non-scaling-stroke`. Gaps at `null`.
    - A 0–max ms scale (max rounded up to a multiple of 20) and three time labels (start, middle, end).
    - The hover tooltip shows the bucket time, each value, and "timeout" for null.
    - `role="img"` with an `aria-label` summary.

The screen follows `Diagnose.dc.html`:
- **Header:** h1 "Diagnose" and a "Problem time" `Segmented`. It holds the 3 newest incidents (label like "Yesterday 21:40", "Today 08:15", "Mon 19:05") plus "Right now". Next to it, the primary "Run test now" button with `Kbd` "R".
  - While running, the button reads "Testing… <done> of 6" and is disabled.
  - `R` triggers it when focus isn't in an input.
  - Running selects "Right now".
- **Verdict section:** badge (in the culprit's colour: `--bad` for a culprit, `--ok` for none, `--warn` for Not sure), then "·", then the incident's duration and worst layer (e.g. "12 min · internet"), or "Live check". It also shows the time range in mono, the headline, and the detail.
- **Layer table:**
  - Columns: "Layer tested", "Result", "Measured", "Evidence".
  - Result labels: Good → "Passed", Slow → "Slow", Bad → "Failed", NoData → "No data", NotUsed → "Not used". Each is a coloured dot plus text.
  - `hop_normal` shows "Passed" with the normal-hop evidence.
  - Rows are selectable; ↑/↓ move the selection. The default selection is the culprit row, else row 1.
  - The table has a visually hidden caption, "Layers tested, in order from this PC to the internet".
- **"Response time during the problem":** `LatencyChart` with the series labels ("Router" and "Internet", or "DNS lookup").
- **"Route to the internet at that time":** one mono line per hop: `hop N`, address with role label, rtt or "timeout", loss or "–", state. Underneath, a link "See the full outage log" → `/monitor`.
  - When there is no trace: "No route was recorded for this time."
- **Inspector:** "Inspector · step N of 6", the layer name with state, then a `dl` with:
  - measured
  - test: the right-now probe description, e.g. "ping router ×20", "resolve 3 names", "ping your provider's hop ×20", "ping 1.1.1.1 and 8.8.8.8 ×20", "signal + link rate", "adapter + gateway check"
  - healthy: from the thresholds, e.g. "under 30 ms, under 3% loss"
  - evidence

  Below it, a "Re-test" button (runs the test now).
- **Empty states:**
  - No incidents yet: the segmented control shows only "Right now", with the calm line "No problems recorded on this network yet. Run a test any time."
  - Before the first run: the verdict area says "Run a test to check every layer now."
- **Overview inspector:** when the incident has a culprit, show "culprit" (verdict badge text without the dot) and "confidence" ("high" / "not sure") rows, and a link "Open in Diagnose" → `/diagnose?incident=<id>`.

- [ ] **Step 1: Write the failing tests** (`mockInvoke` / `emitEvent` helpers from M1).

```tsx
test('right now runs the test and shows the verdict', async () => { /* click "Run test now" → invoke('run_diagnosis'); headline from fixture visible; 6 layer rows + header */ });
test('progress shows on the button while running', async () => { /* emit diagnose-progress {done:3,total:6} → button "Testing… 3 of 6", disabled */ });
test('picking a past incident loads its diagnosis', async () => { /* incidentsFixture → click its label → invoke('get_incident_diagnosis', { incidentId: 7 }) */ });
test('?incident= opens that incident', async () => { /* render at /diagnose?incident=7 */ });
test('low confidence reads "Not sure yet"', async () => {});
test('hop-only loss shows the normal-hop evidence as Passed', async () => {});
test('arrow keys move the layer selection and the inspector follows', async () => {});
test('no incidents shows only Right now with the calm line', async () => {});
test('chart breaks lines at null and labels timeouts in the tooltip', () => {});
test('overview inspector links a diagnosed incident to Diagnose', async () => {});
```

- [ ] **Step 2: Run to verify they fail.** `pnpm -C ui test diagnose` → fails.
- [ ] **Step 3: Implement.** Match the mockup's spacing, type scale and table style with tokens only.
- [ ] **Step 4: Run to verify they pass.** `pnpm -C ui typecheck && pnpm -C ui test && pnpm -C ui build` → pass, with no act() warnings.
- [ ] **Step 5: Commit.** `feat(ui): Diagnose screen with verdict, layers, chart and route`

---

### Task 8: Smoke, real-incident regressions, M2 acceptance

**Files:**
- Modify: `ui/e2e/mock-ipc.ts` (`run_diagnosis`, `get_incident_diagnosis` and `list_incidents` return fixtures), `ui/e2e/smoke.spec.ts` (the `/diagnose` readiness check waits for the verdict headline, not the h1), `crates/netscope-core/tests/verdict_fixtures.rs`
- Create: `docs/superpowers/spikes/m2-acceptance.md`

**Interfaces:**
- Consumes: everything above; the M1 record-mode fixture format (`monitor::record::load_fixture`), whose dumps also carry throughput and RSSI.

- [ ] **Step 1: Update the smoke test and run it.** `pnpm -C ui e2e` → 48 passed. Fix any real axe violation on Diagnose at its cause.
- [ ] **Step 2: Real-incident hook.** In `verdict_fixtures.rs`, `every_recorded_incident_has_a_stable_verdict` replays each `tests/fixtures/real-*.json` (none yet means 0 cases, and it passes). For each recorded fixture, it builds evidence over the incident window and asserts the culprit stored beside it in `tests/fixtures/real-*.expect.json` (`{ "culprit": "...", "confidence": "..." }`). The owner writes the expect file after checking the verdict by hand (CEO review: log every verdict for manual checking).
- [ ] **Step 3: Write `m2-acceptance.md`**, marking each item DONE with evidence or PENDING - USER with exact steps:
  - Automated gates (counts).
  - Right now on a healthy network → "Every layer passed" within about 10 s.
  - Unplug the router's WAN cable, then Run test now → culprit "your provider" or "beyond your router".
  - Turn Wi-Fi off, then Run test now → culprit "your Wi-Fi".
  - After the outage, the closed incident in Overview shows a culprit and "Open in Diagnose" shows the same verdict.
  - With `NETSCOPE_RECORD=1`, record a real incident and add it with its expect file.
- [ ] **Step 4: Run every gate** listed in Global Constraints, plus `pnpm -C ui build` and `pnpm -C ui e2e`.
- [ ] **Step 5: Commit.** `test: diagnose smoke, recorded-verdict hook, M2 acceptance notes`

---

## After this plan

- The owner runs the M2 acceptance steps (WAN unplug, Wi-Fi off), and checks verdicts by hand on real incidents for a week before M5's report ships (CEO review).
- Next plans: M3 (Devices), M4 (Wi-Fi), M5 (Monitor screen and Reports), M6 (Security), M7 (MCP), M8 (Settings, theme files, polish, installer).
