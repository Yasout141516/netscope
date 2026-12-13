# NetScope M0 + M1 (Foundation and Monitor) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Tauri app that opens the Graphite shell with all 8 routes and 6 themes. It also runs a 5 s background monitor in the tray, stores samples and incidents in SQLite, and shows them live on the Overview screen.

**Architecture:** A Cargo workspace holds `crates/netscope-core`, a library with no Tauri dependency: probes, detector, store, monitor and network identity. `src-tauri` is the app shell: commands, events, tray and logging. `ui/` is React 19 + TypeScript + Vite.
- **Monitor:** a tokio task under a supervisor. Probes run on `spawn_blocking` behind a `Prober` trait. Results feed a pure `Detector`.
- **Writes:** one writer thread commits a batch per tick.
- **UI:** reads through typed commands (tauri-specta) and live events.

**Tech Stack:**
- Rust stable (MSVC): `tokio`, `rusqlite` (bundled) + `rusqlite_migration`, `windows`, `netdev`, `hickory-proto`, `serde`, `tracing` + `tracing-appender`
- App: `tauri` 2 + `tauri-specta` 2 (fallback `ts-rs`), and the Tauri plugins `single-instance`, `notification` and `autostart`
- UI: React 19, TypeScript, Vite, React Router, TanStack Query, Vitest, Playwright, `@axe-core/playwright`, pnpm

**Spec:** `docs/superpowers/specs/2026-12-13-netscope-v1-design.md`. It is approved, and includes the CEO and engineering review reports, which take precedence over earlier sections they amend. The visual spec is `docs/design/mockups/*.dc.html`, with exact theme colours in `docs/design/graphite-tokens.css`.

**Scope of this plan:** milestones M0 and M1 only. M2–M8 (Diagnose, Devices, Wi-Fi, Monitor/Reports screens, Security, MCP, polish) each get their own plan once the M0 spike results and a week of recorded data are in.

## Global Constraints

- Windows 11, normal user. Nothing may require admin rights or a driver.
- Build and test from **PowerShell**, not Git Bash: Git Bash's `link` shadows MSVC's linker. Set `CARGO_TARGET_DIR` on D: or E: (C: is nearly full).
- pnpm only, with `node-linker=hoisted` in `ui/.npmrc`.
- Monitor tick: every **5 s**, with `MissedTickBehavior::Skip`. Every probe times out after **1 s**.
- Internet anchors: **1.1.1.1** and **8.8.8.8**, configurable. Internet is up if either answers.
- Slow thresholds (p95): router **30 ms**, DNS **150 ms**, ISP hop **80 ms**, internet **150 ms**. Window: **12 samples (60 s)**.
- Layer states:
  - `slow`: p95 over threshold, or loss of 3–20%.
  - `down`: loss over 20%, or 3 timeouts in a row.
  - Back to `ok` only after 2 clean windows (24 consecutive clean evaluations).
  - Asleep: a sample gap of more than 30 s.
- Retention: raw `samples` **7 days**, `rollup_1m` **90 days**. Prune in batches of **10 000** rows.
- Database: `%APPDATA%\NetScope\netscope.db`, WAL. Logs: `%LOCALAPPDATA%\NetScope\logs`, **7 files × 5 MB**.
- Supervisor: restart backoff **1 s doubling to 60 s**. Heartbeat older than **15 s** means stalled. Toast after **3 restarts in 10 min**.
- When the store can't write, it buffers samples for up to **10 min** and shows a red banner.
- Budget in the tray: **< 1% CPU, < 50 MB RAM**.
- UI: no component library and no chart library. Use TanStack Query only, with no second store. Status is always shown as text plus colour, never colour alone.
- Theme tokens (19): `bg panel log line line2 hover sel text text2 muted dim link ok warn bad s1 s2 pri onpri`. Values are copied verbatim from `docs/design/graphite-tokens.css` for the themes `graphite paper midnight forest dusk contrast`.
- Copy tone: calm, plain and specific. No alarmist wording, no emoji.
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

**Plan-level decisions** (made here, consistent with the spec's eng review):

- **Incident trigger.** An incident opens when **router, DNS or internet** leaves `ok`. The ISP-hop state is recorded but never opens an incident on its own, because hop-only loss is usually ICMP deprioritisation (eng review §5.3).
- **Rollup cadence.** Rollups run **every minute** for the last complete minute, so the 24 h and 7 d sparklines are current. Pruning stays hourly. The spec said one hourly job; this is a cheap refinement.
- **Wi-Fi state.** Wi-Fi is `slow` ("weak signal") when the window median RSSI is below **−75 dBm**, and `ok` at or above **−70 dBm**. Between the two it keeps its previous state. Wi-Fi never opens an incident in M1; its evidence feeds M2's verdict.
- **Activity log.** In M1 the Overview activity log is built from incidents (opened and closed). Device and scan events arrive with M3.

## Review Focus

1. **Laptop sleeps during an incident.** Expected: the incident closes at the last sample before the gap, with note "asleep". It must not become a 9-hour outage. Test: Task 7, `sleep_closes_incident_without_extending_it`.
2. **Switching networks while running** (home Wi-Fi to a phone hotspot). Expected: the old network's open incident closes with note "network changed", windows reset, and new samples carry the new `network_id`. Test: Task 9, `network_change_closes_incident_and_resets`.
3. **Router ignores ICMP.** Expected: the monitor switches the router layer to TCP 80/443 and the router does not show as down. Test: Task 9, `router_falls_back_to_tcp_when_icmp_never_answers`.
4. **The ISP hop answers pings slowly while the internet is fine.** Expected: the ISP row shows `slow`, but no incident opens. Test: Task 7, `isp_hop_only_loss_opens_no_incident`.
5. **App starts with no network** (adapter down, or no gateway). Expected: the app opens, the PC row says "Not connected", the monitor waits for a network-change event, and there is no panic or restart loop. Test: Task 9, `no_gateway_waits_without_restarting`.

---

## File map

```
Cargo.toml                         workspace (members: crates/netscope-core, src-tauri, spikes/m0)
.github/workflows/ci.yml
crates/netscope-core/
  Cargo.toml
  src/lib.rs                       module tree + re-exports
  src/model.rs                     Layer, SampleKind, Sample, Obs, LayerState, Profile, MonitorHealth, Range
  src/probe/mod.rs                 Prober trait, ProbeResult, WinApiError
  src/probe/fake.rs                FakeProber (scripted; also used by app tests)
  src/probe/win.rs                 WinProber (IcmpSendEcho2, TcpStream, hickory-proto DNS)  [cfg(windows)]
  src/probe/dns.rs                 build_query / parse_response (pure)
  src/net/iface.rs                 IfaceInfo, current_iface(), network_id()
  src/net/isp.rs                   discover_isp_hop()
  src/net/link.rs                  LinkReader trait, WifiLink, WinLinkReader [cfg(windows)], FakeLinkReader
  src/net/watch.rs                 NetWatcher (NotifyIpInterfaceChange → tokio channel) [cfg(windows)]
  src/monitor/detector.rs          Detector state machine (pure)
  src/monitor/tick.rs              run_tick(): probes → Tick + Samples
  src/monitor/runner.rs            monitor loop (interval, network changes, batching)
  src/monitor/supervisor.rs        restart/backoff, heartbeat, health watch
  src/monitor/record.rs            NETSCOPE_RECORD fixture dump + load_fixture()
  src/store/mod.rs                 Store::open, OpenReport, StoreHealth
  src/store/migrations.rs          schema v1
  src/store/writer.rs              writer thread, WriteBatch, IncidentOp, RetryBuffer
  src/store/read.rs                ReadPool, overview(), incidents(), networks
  src/store/rollup.rs              rollup_minute(), prune()
  tests/fixtures/                  recorded and hand-made fixtures (JSON)
src-tauri/
  Cargo.toml, tauri.conf.json, build.rs, capabilities/default.json
  src/main.rs, src/lib.rs          builder, plugins, setup
  src/commands.rs                  get_overview, get_settings, set_theme, set_density, set_network_profile, debug_panic_monitor
  src/events.rs                    event names + payload structs
  src/tray.rs                      tray menu, close-to-tray
  src/logging.rs                   tracing rolling file + panic hook
  src/state.rs                     AppState (ReadPool, StoreWriter, supervisor handle)
ui/
  package.json, .npmrc, vite.config.ts, tsconfig.json, index.html, playwright.config.ts
  src/main.tsx, src/App.tsx, src/routes.tsx
  src/theme/tokens.css, src/theme/theme.ts, src/theme/base.css
  src/ipc/bindings.ts (generated), src/ipc/client.ts, src/ipc/events.ts
  src/components/{TitleBar,Sidebar,StatusBar,ThemeMenu,Button,Kbd,StatusLabel,Sparkline,Segmented,Inspector,Banner}.tsx (+ .module.css)
  src/screens/{Overview,Placeholder}.tsx
  src/test/*.test.tsx, e2e/smoke.spec.ts, e2e/mock-ipc.ts
spikes/m0/                         throwaway spike binary (Task 2)
docs/superpowers/spikes/2026-12-xx-m0-findings.md
```

---

### Task 1: Workspace, core types and CI

**Files:**
- Create: `Cargo.toml`, `rust-toolchain.toml` (stable, MSVC), `crates/netscope-core/Cargo.toml`, `crates/netscope-core/src/lib.rs`, `crates/netscope-core/src/model.rs`, `.github/workflows/ci.yml`, `.cargo/config.toml` (empty placeholder with a comment telling developers to set `CARGO_TARGET_DIR` themselves)
- Test: `crates/netscope-core/src/model.rs` (unit tests module)

**Interfaces:**
- Produces (in `netscope_core::model`, all `Clone + Debug + PartialEq + Serialize + Deserialize`, plus `specta::Type` behind feature `specta`):
  - `enum Layer { Pc, Wifi, Router, Dns, Isp, Internet }`
  - `enum SampleKind { Router, Isp, Internet, Dns, WifiRssi, Throughput }` with `fn as_str(&self) -> &'static str` returning `"router" "isp" "internet" "dns" "wifi_rssi" "throughput"`, and `fn parse(s: &str) -> Option<SampleKind>`
  - `type NetworkId = String`
  - `struct Sample { network_id: NetworkId, kind: SampleKind, ts_ms: i64, value: Option<f64>, ok: bool }`
  - `enum Obs { Rtt(f64), Timeout, Missing }`
  - `enum LayerState { Ok, Slow, Down, Asleep, NotUsed }`
  - `enum Profile { Unknown, Home, NotMine }` with `fn allows_scanning(&self) -> bool` (true only for `Home`)
  - `enum MonitorHealth { Running, Paused { reason: String }, Stalled }`
  - `enum Range { H1, H24, D7 }` with `fn duration_ms(&self) -> i64`

- [ ] **Step 1: Write the failing tests** in `model.rs`:

```rust
#[test] fn sample_kind_round_trips() {
    for k in [SampleKind::Router, SampleKind::Isp, SampleKind::Internet, SampleKind::Dns, SampleKind::WifiRssi, SampleKind::Throughput] {
        assert_eq!(SampleKind::parse(k.as_str()), Some(k));
    }
    assert_eq!(SampleKind::parse("nope"), None);
}
#[test] fn only_home_allows_scanning() {
    assert!(Profile::Home.allows_scanning());
    assert!(!Profile::NotMine.allows_scanning());
    assert!(!Profile::Unknown.allows_scanning());
}
#[test] fn range_durations() {
    assert_eq!(Range::H1.duration_ms(), 3_600_000);
    assert_eq!(Range::H24.duration_ms(), 86_400_000);
    assert_eq!(Range::D7.duration_ms(), 604_800_000);
}
```

- [ ] **Step 2: Run to verify it fails.** Run (PowerShell): `cargo test -p netscope-core model::`. Expected: compile errors (types not defined).
- [ ] **Step 3: Implement the types** listed in Interfaces in `model.rs`. Add the workspace `Cargo.toml` with `resolver = "2"`. For now the members are only `crates/netscope-core`; Tasks 2 and 10 add theirs.
- [ ] **Step 4: Run to verify it passes.** `cargo test -p netscope-core` → 3 passed.
- [ ] **Step 5: Add CI.** `.github/workflows/ci.yml` runs on `windows-latest` for push and PR to `main`. Job `rust`: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`. Task 11 adds the `ui` job.
- [ ] **Step 6: Commit.** `git add -A && git commit -m "feat(core): workspace, core model types and CI"`

---

### Task 2: M0 spike: TTL trace and Wi-Fi RSSI without admin

Throwaway code. No TDD. The deliverable is a findings document that later tasks rely on.

**Files:**
- Create: `spikes/m0/Cargo.toml`, `spikes/m0/src/main.rs`, `docs/superpowers/spikes/2026-12-xx-m0-findings.md` (use the real date)
- Modify: `Cargo.toml` (add `spikes/m0` to members)

**Interfaces:**
- Produces: the findings doc, answering two yes/no questions with evidence. Tasks 4, 6 and 9 read it.

- [ ] **Step 1: Trace spike.** The binary's `trace` subcommand does the following:
  - Calls `IcmpCreateFile` and `IcmpSendEcho2` (no event, synchronous) to 1.1.1.1, with `IP_OPTION_INFORMATION { Ttl: n }` for n = 1..=10 and a 1000 ms timeout.
  - For each hop, prints `n`, `Status` (expect `IP_TTL_EXPIRED_TRANSIT` = 11013 for intermediate hops and `IP_SUCCESS` = 0 at the end), the reply address and the RTT.
- [ ] **Step 2: Wi-Fi spike.** The `wifi` subcommand does the following:
  - Calls `WlanOpenHandle` and `WlanEnumInterfaces`.
  - Calls `WlanQueryInterface` with `wlan_intf_opcode_current_connection` and prints the SSID, `wlanSignalQuality` and `ulRxRate`.
  - Calls `wlan_intf_opcode_rssi` and prints the RSSI.
  - Prints the raw error code of any call that fails.
- [ ] **Step 3: Run both as a normal user** (non-elevated PowerShell): `cargo run -p m0 -- trace`, then `cargo run -p m0 -- wifi`. **Do not change the Windows Location setting.** It is currently off on the dev PC, which is exactly the case to test.
- [ ] **Step 4: Write the findings doc.** For each spike, record the command, the raw output, and a verdict line:
  - `TTL_TRACE: works | fails (<code>)`
  - `WIFI_LINK_WITHOUT_LOCATION: rssi+ssid | rssi only | denied (<code>)`

  Then record the consequence for each failure:
  - **Trace fails:** the ISP layer is permanently "Beyond your router" (spec §7). Task 6's `discover_isp_hop` returns `IspHop::Unavailable`.
  - **Wi-Fi denied:** the Wi-Fi row shows "Turn on Location to see Wi-Fi", and Task 6's `WinLinkReader::wifi()` returns `None` with reason `LocationOff`.
- [ ] **Step 5: Commit.** `git add spikes/m0 docs/superpowers/spikes Cargo.toml && git commit -m "spike(m0): TTL trace and Wi-Fi RSSI without admin — findings"`

---

### Task 3: Prober trait, fake prober, DNS wire format

**Files:**
- Create: `crates/netscope-core/src/probe/mod.rs`, `probe/fake.rs`, `probe/dns.rs`
- Test: unit tests in `fake.rs` and `dns.rs`

**Interfaces:**
- Consumes: `model::*` (Task 1).
- Produces:
  - `enum ProbeResult { Reply { rtt_ms: f64, from: IpAddr }, TtlExpired { rtt_ms: f64, from: IpAddr }, Timeout, Error(WinApiError) }`
  - `struct WinApiError { call: &'static str, code: u32 }` (implements `Display` as `"<call> failed (<code>)"`)
  - `trait Prober: Send + Sync + 'static` with **blocking** methods (callers use `spawn_blocking`):
    - `fn icmp(&self, target: IpAddr, ttl: u8, timeout: Duration) -> ProbeResult`
    - `fn tcp_connect(&self, addr: SocketAddr, timeout: Duration) -> ProbeResult`
    - `fn dns(&self, server: IpAddr, name: &str, timeout: Duration) -> ProbeResult`
  - `struct FakeProber`:
    - `FakeProber::new()`
    - `.script(key: ProbeKey, results: Vec<ProbeResult>) -> Self`, where results are consumed in order and the last one repeats
    - `.panic_on_call(n: usize) -> Self`, which panics on the n-th call overall
    - `enum ProbeKey { Icmp(IpAddr, u8), Tcp(SocketAddr), Dns(IpAddr) }`; an unscripted key returns `Timeout`
  - `dns::build_query(id: u16, name: &str) -> Vec<u8>` (an A query with RD set, via `hickory-proto`)
  - `dns::parse_response(id: u16, bytes: &[u8]) -> Result<bool, DnsParseError>`: `true` if the response has the matching id, NOERROR and at least one answer
  - `const DNS_NAMES: [&str; 20]`: `google.com, youtube.com, facebook.com, wikipedia.org, amazon.com, microsoft.com, apple.com, cloudflare.com, github.com, netflix.com, whatsapp.com, instagram.com, linkedin.com, bing.com, yahoo.com, x.com, reddit.com, office.com, live.com, zoom.us`

- [ ] **Step 1: Write the failing tests.**

```rust
// fake.rs
#[test] fn scripted_results_play_in_order_then_repeat_last() {
    let ip: IpAddr = "192.168.0.1".parse().unwrap();
    let p = FakeProber::new().script(ProbeKey::Icmp(ip, 64), vec![
        ProbeResult::Timeout, ProbeResult::Reply { rtt_ms: 4.0, from: ip }]);
    let t = Duration::from_secs(1);
    assert_eq!(p.icmp(ip, 64, t), ProbeResult::Timeout);
    assert_eq!(p.icmp(ip, 64, t), ProbeResult::Reply { rtt_ms: 4.0, from: ip });
    assert_eq!(p.icmp(ip, 64, t), ProbeResult::Reply { rtt_ms: 4.0, from: ip });
}
#[test] fn unscripted_key_times_out() {
    let p = FakeProber::new();
    assert_eq!(p.dns("1.1.1.1".parse().unwrap(), "x.com", Duration::from_secs(1)), ProbeResult::Timeout);
}
// dns.rs
#[test] fn query_round_trips_through_parser_as_noerror_with_answer() {
    let q = build_query(0xBEEF, "example.com");
    let resp = test_support::answer_for(&q, [93, 184, 216, 34]); // helper builds a NOERROR reply with one A record
    assert_eq!(parse_response(0xBEEF, &resp).unwrap(), true);
    assert!(parse_response(0x0001, &resp).is_err()); // id mismatch
}
#[test] fn nxdomain_is_false() {
    let q = build_query(7, "nope.invalid");
    let resp = test_support::rcode_for(&q, 3);
    assert_eq!(parse_response(7, &resp).unwrap(), false);
}
```

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core probe::` → compile errors.
- [ ] **Step 3: Implement.** Put the types, `FakeProber` (a `Mutex<HashMap<ProbeKey, VecDeque<ProbeResult>>>` plus an `AtomicUsize` call counter) and the `dns` functions in the files listed. Put the `test_support` helpers inside `#[cfg(test)]` in `dns.rs`.
- [ ] **Step 4: Run to verify it passes.** `cargo test -p netscope-core probe::` → 4 passed.
- [ ] **Step 5: Commit.** `git commit -am "feat(core): Prober trait, FakeProber, DNS wire format"`. Use `git add` first for the new files.

---

### Task 4: Windows prober

**Files:**
- Create: `crates/netscope-core/src/probe/win.rs` (`#[cfg(windows)]`)
- Test: `crates/netscope-core/tests/live_probe.rs` (`#![cfg(all(windows, feature = "live"))]`)
- Modify: `crates/netscope-core/Cargo.toml` (add feature `live = []` and the `windows` crate features `Win32_NetworkManagement_IpHelper`, `Win32_Networking_WinSock`, `Win32_Foundation`)

**Interfaces:**
- Consumes: the `Prober` trait, `ProbeResult`, `dns::*` (Task 3), and the findings doc (Task 2).
- Produces: `struct WinProber` with `WinProber::new() -> Result<Self, WinApiError>` (it owns one ICMP handle, closed on `Drop`), implementing `Prober`.

- [ ] **Step 1: Write the failing live tests.**

```rust
#[test] fn icmp_loopback_replies() {
    let p = WinProber::new().unwrap();
    assert!(matches!(p.icmp("127.0.0.1".parse().unwrap(), 64, Duration::from_secs(1)), ProbeResult::Reply { .. }));
}
#[test] fn icmp_ttl1_to_internet_expires_at_gateway() {   // only if findings say TTL_TRACE: works
    let p = WinProber::new().unwrap();
    assert!(matches!(p.icmp("1.1.1.1".parse().unwrap(), 1, Duration::from_secs(1)), ProbeResult::TtlExpired { .. }));
}
#[test] fn tcp_to_closed_local_port_is_not_reply() {
    let p = WinProber::new().unwrap();
    assert!(!matches!(p.tcp_connect("127.0.0.1:9".parse().unwrap(), Duration::from_millis(300)), ProbeResult::Reply { .. }));
}
#[test] fn dns_to_system_server_resolves() {
    let server = netscope_core::net::iface::current_iface().unwrap().dns_servers[0];
    let p = WinProber::new().unwrap();
    assert!(matches!(p.dns(server, "example.com", Duration::from_secs(1)), ProbeResult::Reply { .. }));
}
```

  (`current_iface` comes from Task 5. If you do Task 4 first, hard-code `1.1.1.1` and switch it later.)
- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core --features live --test live_probe` → compile error (no `WinProber`).
- [ ] **Step 3: Implement `WinProber`.**
  - **ICMP:** `IcmpSendEcho2` (synchronous; the event and APC are `None`), with `IP_OPTION_INFORMATION.Ttl = ttl` and a 32-byte payload. Map `IP_SUCCESS` → `Reply`, `IP_TTL_EXPIRED_TRANSIT` → `TtlExpired`, `IP_REQ_TIMED_OUT` or a return of 0 with `GetLastError()==11010` → `Timeout`, and anything else → `Error(WinApiError{call:"IcmpSendEcho2",code})`.
  - **TCP:** `std::net::TcpStream::connect_timeout`.
  - **DNS:** a `UdpSocket` bound to `0.0.0.0:0` with read and write timeouts, sending `build_query` with a random id and calling `parse_response`. A parsed `false` counts as `Reply` for latency purposes, because the server answered.
- [ ] **Step 4: Run to verify it passes.** Same command → 4 passed. If Task 2 found TTL fails, mark that test `#[ignore = "TTL trace unavailable, see m0 findings"]` and say so in the commit.
- [ ] **Step 5: Commit.** `git add -A && git commit -m "feat(core): WinProber over IcmpSendEcho2, TCP and raw-UDP DNS"`

---

### Task 5: Interface info and network identity

**Files:**
- Create: `crates/netscope-core/src/net/mod.rs`, `net/iface.rs`
- Test: unit tests in `iface.rs`

**Interfaces:**
- Produces:
  - `enum IfaceError { NoDefaultInterface, Os(String) }`
  - `struct IfaceInfo { adapter: String, is_wifi: bool, is_vpn: bool, ipv4: Ipv4Addr, prefix_len: u8, gateway: Option<Ipv4Addr>, gateway_mac: Option<[u8;6]>, dns_servers: Vec<IpAddr>, ssid: Option<String> }`
  - `fn current_iface() -> Result<IfaceInfo, IfaceError>`, using `netdev::get_default_interface`. `ssid` is filled later by the `LinkReader` (Task 6), so `current_iface` leaves it `None`.
  - `fn network_id(gateway_mac: [u8;6], ssid_or_adapter: &str) -> NetworkId`: lowercase hex of the first 8 bytes of SHA-256 over `"<mac colon hex>|<ssid_or_adapter>"`. Stable and not reversible to the SSID. *(Amended after the M0 spike:)* with Location off the SSID is unreadable, so callers pass the SSID when they have it and the adapter name otherwise. The gateway MAC alone already separates home from elsewhere.
  - `fn network_label(ssid: Option<&str>, id: &str) -> String`: the SSID if known, else `"Network " + first 4 chars of id`
  - `fn in_lan(ip: Ipv4Addr, iface: &IfaceInfo) -> bool`
  - `fn looks_like_vpn(if_type: netdev::interface::InterfaceType, name: &str, description: &str) -> bool`: true for tunnel or PPP interface types, or a name or description containing (case-insensitive) `vpn`, `wireguard`, `tap-`, `tun`, `openvpn`, `tailscale`, `zerotier`, `nordlynx`, `proton` or `anyconnect`. Spec §7: a VPN on the default route skews router and ISP readings.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn network_id_is_stable_and_distinguishes_ssids() {
    let mac = [0x28,0x87,0xBA,0x4C,0x10,0xA2];
    assert_eq!(network_id(mac, "HomeNet"), network_id(mac, "HomeNet"));
    assert_ne!(network_id(mac, "HomeNet"), network_id(mac, "Guest"));
    assert_eq!(network_id(mac, "HomeNet").len(), 16);
    assert!(!network_id(mac, "HomeNet").contains("HomeNet"));
}
#[test] fn label_falls_back_without_ssid() {
    assert_eq!(network_label(Some("HomeNet"), "a1b2c3d4e5f60718"), "HomeNet");
    assert_eq!(network_label(None, "a1b2c3d4e5f60718"), "Network a1b2");
}
#[test] fn vpn_adapters_are_detected() {
    assert!(looks_like_vpn(InterfaceType::Tunnel, "wg0", ""));
    assert!(looks_like_vpn(InterfaceType::Ethernet, "Ethernet 3", "TAP-Windows Adapter V9"));
    assert!(!looks_like_vpn(InterfaceType::Wireless80211, "Wi-Fi", "Intel(R) Wi-Fi 6 AX201"));
}
#[test] fn in_lan_uses_prefix() {
    let i = IfaceInfo { ipv4: "192.168.0.245".parse().unwrap(), prefix_len: 24, ..IfaceInfo::test_default() };
    assert!(in_lan("192.168.0.1".parse().unwrap(), &i));
    assert!(!in_lan("192.168.1.1".parse().unwrap(), &i));
}
```

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core net::iface` → compile errors.
- [ ] **Step 3: Implement** the items listed. Add a `#[cfg(test)] fn test_default()`. Get the gateway MAC from `netdev`'s gateway info.
- [ ] **Step 4: Run to verify it passes.** `cargo test -p netscope-core net::iface` → 4 passed.
- [ ] **Step 5: Commit.** `git commit -m "feat(core): interface info and network identity"`

---

### Task 6: ISP hop discovery, link reader, network watcher

**Files:**
- Create: `crates/netscope-core/src/net/isp.rs`, `net/link.rs`, `net/watch.rs`
- Test: unit tests in `isp.rs` and `link.rs`

**Interfaces:**
- Consumes: `Prober`, `FakeProber`, `ProbeKey` (Task 3), and `IfaceInfo`, `in_lan` (Task 5).
- Produces:
  - `enum IspHop { Hop(IpAddr), Unavailable }` and `struct IspDiscovery { hop: IspHop, first_public: Option<(u8, IpAddr)> }`
  - `fn discover_isp_hop(prober: &dyn Prober, iface: &IfaceInfo, anchor: IpAddr) -> IspDiscovery`. *(Amended after the M0 spike, which found seven private 10.x/172.x/192.168.x hops inside the ISP before the first public hop at TTL 9.)* It sends ICMP to `anchor` at TTL 1..=15 with a 1 s timeout each. The **first responding hop outside the LAN subnet is the ISP hop**, whether it is private, CGNAT or public. It keeps going until the first public (non-RFC 1918, non-100.64/10) hop or the anchor answers, and records that hop's TTL and address in `first_public` for the trace log. If no hop outside the LAN responds, or every probe returns `Error`, the result is `Unavailable`. Double-NAT detection is **deferred**: a private hop outside the LAN can't be told apart from ISP equipment by address alone.
  - `struct WifiLink { ssid: Option<String>, rssi_dbm: i32, link_mbps: Option<u32> }`. *(Amended after the M0 spike:)* with Location off, `wlan_intf_opcode_current_connection` returns 5 but `wlan_intf_opcode_rssi` works, so `wifi()` returns `Ok` with `ssid`/`link_mbps` `None`. It returns `Err(LocationOff)` only when RSSI is also unreadable.
  - `enum WifiUnavailable { LocationOff, ServiceStopped, NoAdapter }`
  - `trait LinkReader: Send + Sync + 'static { fn wifi(&self) -> Result<WifiLink, WifiUnavailable>; fn bytes_total(&self) -> Option<u64>; }`, where `bytes_total` is the adapter's in-octets plus out-octets from `GetIfEntry2`
  - `struct WinLinkReader` (WLAN API per the Task 2 findings) and `struct FakeLinkReader` (settable fields)
  - `fn throughput_bps(prev: (i64, u64), now: (i64, u64)) -> Option<f64>`: bytes per second from (ts_ms, bytes) pairs. Returns `None` when time goes backwards or the counter wraps.
  - `struct NetWatcher`, where `NetWatcher::start() -> (NetWatcher, tokio::sync::mpsc::Receiver<()>)` sends `()` on each `NotifyIpInterfaceChange` callback and is unregistered on `Drop`

- [ ] **Step 1: Write the failing tests** (`isp.rs`).

```rust
fn iface() -> IfaceInfo { /* 192.168.0.245/24, gw 192.168.0.1 */ }
#[test] fn first_hop_outside_lan_is_isp_even_if_cgnat() {
    let a: IpAddr = "1.1.1.1".parse().unwrap();
    let p = FakeProber::new()
      .script(ProbeKey::Icmp(a,1), vec![ttl("192.168.0.1")])
      .script(ProbeKey::Icmp(a,2), vec![ttl("100.64.3.1")]);
    let d = discover_isp_hop(&p, &iface(), a);
    assert_eq!(d.hop, IspHop::Hop("100.64.3.1".parse().unwrap()));
}
#[test] fn private_isp_hops_count_as_isp_and_first_public_is_recorded() {
    // mirrors the spike: ttl1 192.168.0.1 (lan), ttl2 10.0.208.1, ttl3..8 private, ttl9 203.0.113.9, ttl10 anchor Reply
    let d = /* … */;
    assert_eq!(d.hop, IspHop::Hop("10.0.208.1".parse().unwrap()));
    assert_eq!(d.first_public, Some((9, "203.0.113.9".parse().unwrap())));
}
#[test] fn no_responding_hop_is_unavailable() {
    let d = discover_isp_hop(&FakeProber::new(), &iface(), "1.1.1.1".parse().unwrap());
    assert_eq!(d.hop, IspHop::Unavailable);
}
// link.rs
#[test] fn throughput_from_counter_deltas() {
    assert_eq!(throughput_bps((0, 1_000), (5_000, 6_000)), Some(1_000.0));
    assert_eq!(throughput_bps((5_000, 6_000), (0, 9_000)), None);   // time went backwards
    assert_eq!(throughput_bps((0, 9_000), (5_000, 1_000)), None);   // counter reset
}
```

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core net::` → compile errors.
- [ ] **Step 3: Implement** the items listed. Add a live test in `tests/live_probe.rs` (behind `live`) that `WinLinkReader::wifi()` returns either `Ok` or the `WifiUnavailable` variant that matches the findings doc.
- [ ] **Step 4: Run to verify it passes.** `cargo test -p netscope-core net::` → 4 passed. `cargo test -p netscope-core --features live` → passes.
- [ ] **Step 5: Commit.** `git commit -m "feat(core): ISP hop discovery, link reader, network watcher"`

---

### Task 7: Incident detector

**Files:**
- Create: `crates/netscope-core/src/monitor/mod.rs`, `monitor/detector.rs`
- Test: unit tests in `detector.rs`

**Interfaces:**
- Consumes: `Obs`, `LayerState`, `SampleKind` (Task 1).
- Produces:
  - `struct Thresholds { router_ms: f64, dns_ms: f64, isp_ms: f64, internet_ms: f64 }` with `Default` = 30/150/80/150
  - `struct Tick { ts_ms: i64, router: Obs, isp: Obs, internet: Obs, dns: Obs, wifi_rssi: Option<i32> }`
  - `enum CloseReason { Recovered, Asleep, NetworkChanged, Shutdown }`, with `fn note(&self) -> Option<&'static str>` returning `None`, `"asleep"`, `"network changed"` or `"monitor stopped"`
  - `enum DetectorEvent`:
    - `StateChanged { kind: SampleKind, from: LayerState, to: LayerState, ts_ms: i64 }`
    - `IncidentOpened { start_ms: i64, worst: SampleKind }`
    - `IncidentUpdated { worst: SampleKind, peak_loss_pct: f64, peak_rtt_ms: f64 }`
    - `IncidentClosed { end_ms: i64, reason: CloseReason }`
  - `struct Detector`:
    - `Detector::new(Thresholds) -> Self`
    - `fn observe(&mut self, t: &Tick) -> Vec<DetectorEvent>`
    - `fn close_now(&mut self, ts_ms: i64, reason: CloseReason) -> Vec<DetectorEvent>`
    - `fn states(&self) -> BTreeMap<SampleKind, LayerState>`, covering Router, Isp, Internet, Dns and WifiRssi
    - `fn reset(&mut self)`

**Algorithm** (not fixed by the signature):

```
per latency kind: ring of last 12 Obs (Missing is skipped, not stored)
evaluate(window): loss = timeouts/len*100; p95 over Rtt values
  Down  if loss > 20 or last 3 are Timeout
  Slow  if loss >= 3 or p95 > threshold
  Clean otherwise
transitions (per tick, after pushing the new Obs):
  Ok   -> Down|Slow immediately on that classification
  Slow -> Down immediately; -> Ok after 24 consecutive Clean
  Down -> Slow after 12 consecutive Slow-or-better classifications that include ≥1 Slow; -> Ok after 24 consecutive Clean
gap: if t.ts_ms - last_ts > 30_000 → close_now(last_ts, Asleep), every state = Asleep, rings cleared;
     the next tick sets states back to Ok before evaluating (asleep --> ok: first window after wake)
incident: opens when Router, Dns or Internet is Slow|Down (Isp alone never opens one);
          worst = the most severe kind (Down > Slow, ties → order Router, Dns, Internet, Isp);
          IncidentUpdated is emitted when worst changes or the peaks grow;
          closes when Router, Dns, Internet are all Ok
wifi: median RSSI of the last 12 values; Slow if < -75, Ok if >= -70, otherwise unchanged; never opens incidents
```

- [ ] **Step 1: Write the failing tests.** Use a helper `ticks(start_ms, n, f: impl Fn(usize) -> Tick)` spaced 5 000 ms apart.

```rust
#[test] fn clean_ticks_never_open_an_incident() { /* 100 ticks rtt 4/12/19/12 → no IncidentOpened, all Ok */ }
#[test] fn three_router_timeouts_in_a_row_go_down_and_open_incident() {
    // 12 clean, then router Timeout×3 → StateChanged{Router, Ok→Down} and IncidentOpened{worst: Router}
}
#[test] fn slow_internet_p95_opens_incident_and_recovers_after_two_clean_windows() {
    // internet Rtt 200 for 12 ticks → Slow + IncidentOpened{Internet}; then clean:
    // still open after 23 clean ticks; IncidentClosed{Recovered} on the 24th
}
#[test] fn isp_hop_only_loss_opens_no_incident() {                       // Review Focus 4
    // isp: alternate Timeout/Rtt(90) for 40 ticks; router/dns/internet clean
    // → states()[Isp] is Slow or Down, and no IncidentOpened event at all
}
#[test] fn sleep_closes_incident_without_extending_it() {              // Review Focus 1
    // open an incident at t0 (router Down), last tick at t1; next tick at t1 + 9h
    // → IncidentClosed{end_ms: t1, reason: Asleep}; after that tick every state is Ok; no new incident
}
#[test] fn missing_isp_obs_is_ignored() { /* isp: Missing for 30 ticks → Isp stays Ok, no events */ }
#[test] fn weak_wifi_has_hysteresis() {
    // rssi -80 ×12 → WifiRssi Slow; rssi -72 ×12 → still Slow; rssi -65 ×12 → Ok; no incident events
}
```

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core monitor::detector` → compile errors.
- [ ] **Step 3: Implement `Detector`** per the algorithm above.
- [ ] **Step 4: Run to verify it passes.** `cargo test -p netscope-core monitor::detector` → 7 passed.
- [ ] **Step 5: Commit.** `git commit -m "feat(core): incident detector state machine"`

---

### Task 8: Store: schema, writer thread, retry buffer, corruption recovery

**Files:**
- Create: `crates/netscope-core/src/store/mod.rs`, `store/migrations.rs`, `store/writer.rs`
- Test: unit tests in `writer.rs`, plus `crates/netscope-core/tests/store_open.rs`

**Interfaces:**
- Consumes: `Sample`, `SampleKind`, `LayerState`, `Profile`, `NetworkId` (Task 1), and `CloseReason` (Task 7).
- Produces:
  - **Schema v1** (`rusqlite_migration`). The `samples` table:

    ```sql
    samples(network_id TEXT, kind TEXT, ts_ms INTEGER, value REAL, ok INTEGER,
            PRIMARY KEY(network_id, kind, ts_ms)) WITHOUT ROWID
    ```

    The other tables:
    - `rollup_1m(network_id, kind, minute_ms, n, lost, p50, p95, max)`, keyed on `(network_id, kind, minute_ms)` `WITHOUT ROWID`
    - `monitor_state(network_id PRIMARY KEY, updated_at_ms, states_json)`
    - `incidents(id INTEGER PRIMARY KEY, network_id, start_ms, end_ms NULL, worst_kind, culprit NULL, confidence NULL, peak_loss_pct, peak_rtt_ms, notes NULL)`, with an index on `(network_id, start_ms)`
    - `networks(network_id PRIMARY KEY, label, profile, first_seen_ms, last_seen_ms)`
    - `settings(key PRIMARY KEY, value)`
  - The pragmas are `journal_mode=WAL`, `synchronous=NORMAL` and `foreign_keys=ON`.
  - `struct OpenReport { recovered_from: Option<PathBuf>, closed_open_incidents: u32 }`
  - `fn open_store(path: &Path, now_ms: i64) -> Result<(StoreWriter, OpenReport), StoreError>`. It does the following:
    - Runs `PRAGMA quick_check`. On failure, it renames the file to `netscope.db.corrupt-<YYYYMMDD-HHMMSS>` and creates a fresh one.
    - Migrates the schema.
    - Closes every incident with `end_ms IS NULL` at `MAX(samples.ts_ms)` for its network (or `start_ms` if there are none), with note `monitor stopped`.
    - Spawns the writer thread.
  - `struct WriteBatch { samples: Vec<Sample>, state: Option<(NetworkId, i64, BTreeMap<SampleKind, LayerState>)>, incidents: Vec<IncidentOp>, network_seen: Option<(NetworkId, String, i64)> }`
  - `enum IncidentOp`:
    - `Open { network_id, start_ms, worst: SampleKind }`
    - `Update { network_id, worst, peak_loss_pct, peak_rtt_ms }`, which applies to the open incident for that network
    - `Close { network_id, end_ms, reason: CloseReason }`
  - `StoreWriter`:
    - `fn send(&self, b: WriteBatch)`, non-blocking on a bounded `std::sync::mpsc::sync_channel(256)`. If the channel is full it drops the batch and logs a warning.
    - `fn health(&self) -> tokio::sync::watch::Receiver<StoreHealth>`
    - `fn shutdown(self)`
  - `enum StoreHealth { Ok, Failing { reason: String, buffered: usize } }`
  - `struct RetryBuffer`:
    - `RetryBuffer::new(max_age_ms: i64)` (production value **600 000**)
    - `push(WriteBatch, now_ms)`, which drops batches older than `max_age_ms` (oldest first)
    - `drain() -> Vec<WriteBatch>`, which returns batches in insertion order
    - `len()`
  - The writer commits each batch in **one transaction**. When `send` hits a write error, it buffers the batch, sets `Failing`, and retries the buffer before each new batch. Once the buffer has been written, health returns to `Ok`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn batch_is_written_in_one_transaction() { /* send 3 samples + state + Open; read back via rusqlite: 3 rows, 1 open incident, monitor_state row */ }
#[test] fn open_incidents_are_closed_on_startup() {
    // write Open{start 1000} + samples up to 9000, drop the writer, reopen with open_store
    // → OpenReport.closed_open_incidents == 1 and end_ms == 9000, notes == "monitor stopped"
}
#[test] fn corrupt_file_is_renamed_and_replaced() {
    // write b"not a database" to the path; open_store → recovered_from is Some(path with ".corrupt-"), new db works
}
#[test] fn retry_buffer_keeps_order_and_drops_older_than_max_age() {
    let mut b = RetryBuffer::new(600_000);
    b.push(batch("a"), 0); b.push(batch("b"), 300_000); b.push(batch("c"), 700_000);
    assert_eq!(ids(b.drain()), vec!["b", "c"]);
}
#[test] fn failing_writes_report_failing_then_recover() {
    // writer with an injected fault (cfg(test) hook: fail_next_n(3)) → health Failing{buffered: 3};
    // after the fault clears and one more batch: health Ok, all 4 batches present
}
```

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core store::` and `--test store_open` → compile errors.
- [ ] **Step 3: Implement** the items listed. The fault hook is `#[cfg(test)]` only. Use `chrono` or `time` for the corrupt-file timestamp.
- [ ] **Step 4: Run to verify it passes.** `cargo test -p netscope-core store:: --test store_open` → 5 passed.
- [ ] **Step 5: Commit.** `git commit -m "feat(core): SQLite store with single writer, retry buffer, crash recovery"`

---

### Task 9: Monitor runner and supervisor

**Files:**
- Create: `crates/netscope-core/src/monitor/tick.rs`, `monitor/runner.rs`, `monitor/supervisor.rs`
- Test: unit tests in each file (`#[tokio::test(start_paused = true)]`)

**Interfaces:**
- Consumes:
  - `Prober`, `FakeProber` (Task 3)
  - `IfaceInfo`, `network_id`, `current_iface` (Task 5)
  - `discover_isp_hop`, `LinkReader`, `throughput_bps` (Task 6)
  - `Detector`, `Tick`, `DetectorEvent`, `CloseReason` (Task 7)
  - `StoreWriter`, `WriteBatch`, `IncidentOp` (Task 8)
- Produces:
  - `trait IfaceSource: Send + Sync + 'static { fn current(&self) -> Result<IfaceInfo, IfaceError>; }`, implemented by `SystemIface` (wraps `current_iface`) and by a test fake
  - `struct MonitorConfig { anchors: [IpAddr; 2], thresholds: Thresholds, tick: Duration /* 5 s */, probe_timeout: Duration /* 1 s */ }`, with `Default` set from the Global Constraints
  - `struct MonitorDeps { prober: Arc<dyn Prober>, link: Arc<dyn LinkReader>, iface: Arc<dyn IfaceSource>, store: StoreWriter, net_changes: mpsc::Receiver<()> }`
  - `enum MonitorEvent { Tick(TickSummary), Detector(DetectorEvent), NetworkChanged { network_id: Option<NetworkId>, label: String, vpn: bool }, NoNetwork, RestartStorm { count: u32 } }`
  - `struct TickSummary { network_id: NetworkId, ts_ms: i64, states: BTreeMap<SampleKind, LayerState>, values: BTreeMap<SampleKind, Option<f64>> }`
  - `async fn run_tick(cfg: &MonitorConfig, ctx: &mut NetCtx, deps: &MonitorDeps, now_ms: i64) -> (Tick, Vec<Sample>)`. All probes run concurrently on `spawn_blocking` under `tokio::time::timeout(probe_timeout)`. `NetCtx` holds the `network_id`, gateway, ISP hop, DNS servers, router mode, the previous byte counter and the DNS-name rotation index.
  - **Router mode:** `enum RouterMode { Icmp, Tcp(u16) }`. Start with `Icmp`. After **3 consecutive ICMP timeouts** while either internet anchor answers, try TCP 80 then 443. If one connects, switch to `Tcp(port)` and log it at info level. Re-test ICMP every hour.
  - **DNS:** query each configured server with `DNS_NAMES[i % 20]` and record the best RTT. The kind is `Timeout` only if every server times out.
  - `fn spawn_supervised(cfg: MonitorConfig, deps_factory: impl Fn() -> MonitorDeps + Send + 'static, events: mpsc::Sender<MonitorEvent>) -> SupervisorHandle`
  - `SupervisorHandle`:
    - `fn health(&self) -> watch::Receiver<MonitorHealth>`
    - `fn last_heartbeat_ms(&self) -> i64`
    - `async fn shutdown(self)`, which sends `close_now(Shutdown)` and flushes
  - The supervisor restarts on task panic with backoff 1, 2, 4 … 60 s. Health goes `Paused{reason:"restarting"}` during the backoff and `Running` on the next good tick. It emits `MonitorEvent::RestartStorm { count }` after 3 restarts within 10 min. A watchdog sets `Stalled` when the heartbeat is more than 15 s old.

- [ ] **Step 1: Write the failing tests.**

```rust
#[tokio::test(start_paused = true)] async fn writes_one_batch_per_tick_with_all_kinds() {
    // fake prober answers everything; advance 5 s × 3 → 3 batches; each has router/isp/internet/dns/wifi_rssi samples (+ throughput from tick 2)
}
#[tokio::test(start_paused = true)] async fn router_falls_back_to_tcp_when_icmp_never_answers() {  // Review Focus 3
    // router ICMP always Timeout, TCP 80 Reply, anchors Reply → after 3 ticks router samples are ok=true with TCP RTT; router state never Down
}
#[tokio::test(start_paused = true)] async fn network_change_closes_incident_and_resets() {         // Review Focus 2
    // router Down → incident open on net A; switch fake iface to a different gateway MAC + send () on net_changes
    // → IncidentOp::Close{reason: NetworkChanged} for A; next samples carry net B's id; ISP hop rediscovered
}
#[tokio::test(start_paused = true)] async fn no_gateway_waits_without_restarting() {              // Review Focus 5
    // iface source returns gateway None → MonitorEvent::NoNetwork, no samples, health Running (not Paused), zero restarts;
    // gateway appears + net change → ticks resume
}
#[tokio::test(start_paused = true)] async fn panics_restart_with_backoff_and_storm_toast() {
    // FakeProber.panic_on_call(1..) for the first 3 runs → health Paused{"restarting"} between runs; delays 1 s, 2 s, 4 s;
    // RestartStorm{count:3} emitted; 4th run succeeds → Running
}
#[tokio::test(start_paused = true)] async fn stale_heartbeat_reports_stalled() { /* block the tick in the fake for 20 s → Stalled */ }
#[test] fn dns_names_rotate() { /* 25 ticks use DNS_NAMES[0..20] then wrap to [0..5] */ }
```

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core monitor::` → compile errors.
- [ ] **Step 3: Implement** `tick.rs` (`NetCtx`, `run_tick`, router mode), `runner.rs` (the interval with `MissedTickBehavior::Skip`, the net-change `select!`, detector to `WriteBatch` mapping, upserting `monitor_state` every tick, `network_seen` every tick) and `supervisor.rs`.
- [ ] **Step 4: Run to verify it passes.** `cargo test -p netscope-core monitor::` → all pass, including Task 7's.
- [ ] **Step 5: Commit.** `git commit -m "feat(core): monitor runner with router fallback, network changes, supervisor"`

---

### Task 10: Rollups, pruning, read queries, record mode

**Files:**
- Create: `crates/netscope-core/src/store/rollup.rs`, `store/read.rs`, `monitor/record.rs`
- Test: unit tests in each, plus `crates/netscope-core/tests/fixtures/handmade_router_outage.json`
- Modify: `monitor/runner.rs`. Run `rollup_minute` every minute and `prune` every hour from the writer side, as `WriteBatch` variants or a separate `WriterJob`. Implementer's choice, but it must go through the single writer.

**Interfaces:**
- Consumes: the store (Task 8) and the detector types (Task 7).
- Produces:
  - `fn rollup_minute(conn: &Connection, minute_ms: i64) -> rusqlite::Result<usize>`: for each `(network_id, kind)` with samples in `[minute_ms, minute_ms+60_000)`, it upserts n, lost (`ok=0`), p50, p95 and max. Percentiles are computed in Rust (nearest-rank) over non-null values.
  - `fn prune(conn: &Connection, now_ms: i64) -> rusqlite::Result<(usize, usize)>`: deletes `samples` older than 7 d and `rollup_1m` older than 90 d, in batches of 10 000.
  - `struct ReadPool` with `ReadPool::open(path) -> Result<Self>` (two `SQLITE_OPEN_READ_ONLY` connections; every call runs on `spawn_blocking`)
  - `ReadPool::overview(&self, network_id: &str, range: Range, now_ms: i64) -> Result<Overview>`
  - `struct Overview { network_id, label: String, profile: Profile, layers: Vec<LayerRow>, open_incident: Option<IncidentRow>, recent: Vec<IncidentRow> /* last 10 */ }`
  - `struct LayerRow { layer: Layer, state: LayerState, now: Option<f64>, unit: Unit, spark: Vec<Option<f64>> /* 24 buckets */, p95: Option<f64>, loss_pct: f64 }`, with `enum Unit { Ms, Dbm }`
    - Pc is derived from `monitor_state` freshness: `NotUsed`/"Not connected" when no gateway.
    - Wifi is `NotUsed` when there are no wifi_rssi samples in range.
    - The spark buckets are the per-bucket mean.
  - Sources: `H1` reads raw `samples`; `H24` and `D7` read `rollup_1m`.
  - `struct IncidentRow { id, start_ms, end_ms: Option<i64>, worst: SampleKind, peak_loss_pct, peak_rtt_ms, notes: Option<String> }`
  - `ReadPool::network(&self, id) -> Option<(String, Profile)>` and `ReadPool::settings(&self) -> HashMap<String,String>`
  - Writer-side `fn set_profile(network_id, Profile)` and `fn set_setting(key, value)`. Add both as `WriteBatch` fields or `WriterJob` variants.
  - **Record mode:** when `NETSCOPE_RECORD=1`, an `IncidentClosed` triggers `record::dump(read, network_id, start_ms - 600_000, end_ms + 600_000, dir)`. It writes `%APPDATA%\NetScope\fixtures\<start_ms>.json` in the format `{ "network_id": "...", "ticks": [ { "ts_ms": n, "router": f64|null, "isp": f64|null, "internet": f64|null, "dns": f64|null, "wifi_rssi": i32|null } ] }`, where `null` means a timeout.
  - `record::load_fixture(path) -> Vec<Tick>`, the reverse, mapping `null` to `Obs::Timeout` and an absent key to `Obs::Missing`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn rollup_computes_count_loss_and_percentiles() {
    // minute with router values [4,5,6,7,100] + 1 timeout → n 6, lost 1, p50 6, p95 100, max 100
}
#[test] fn prune_respects_retention() { /* samples at now-8d and now-6d; rollups at now-91d and now-89d → 1 + 1 removed */ }
#[test] fn overview_h1_has_six_layers_and_24_buckets() {
    // seed 1 h of 5 s samples → layers in order Pc, Wifi, Router, Dns, Isp, Internet; each spark.len()==24; router.now == last value
}
#[test] fn overview_marks_wifi_not_used_on_ethernet() { /* no wifi_rssi samples → Wifi state NotUsed */ }
#[test] fn overview_lists_open_and_recent_incidents() { /* 1 open + 12 closed → open_incident Some, recent.len()==10 newest first */ }
#[test] fn fixture_round_trips() {
    let ticks = load_fixture(Path::new("tests/fixtures/handmade_router_outage.json"));
    // replay into Detector → exactly one IncidentOpened{worst: Router} and one IncidentClosed{Recovered}
}
```

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-core store:: monitor::record` → compile errors.
- [ ] **Step 3: Implement** the items listed. Hand-write the `handmade_router_outage.json` fixture: 5 min clean, then 2 min of router timeouts, then 3 min clean.
- [ ] **Step 4: Run to verify it passes.** Same command → 6 passed. Then run the full suite: `cargo test -p netscope-core` → all pass.
- [ ] **Step 5: Commit.** `git commit -m "feat(core): rollups, pruning, overview queries, record mode"`

---

### Task 11: UI scaffold, Graphite theme system, shell

**Files:**
- Create: everything under `ui/` from the file map except `screens/Overview.tsx` and `e2e/`. `ui/src/theme/tokens.css` is `docs/design/graphite-tokens.css` verbatim, with each selector rewritten from `[data-theme=x]` to `html[data-theme=x]`.
- Modify: `.github/workflows/ci.yml` (add a `ui` job: pnpm 9+, `pnpm -C ui install --frozen-lockfile`, `pnpm -C ui typecheck`, `pnpm -C ui test`, `pnpm -C ui build`)

**Interfaces:**
- Consumes: the mockups in `docs/design/mockups/` (Overview.dc.html for the chrome; Appearance.dc.html for the theme menu content).
- Produces:
  - `theme.ts`:
    - `type ThemeId = 'graphite'|'paper'|'midnight'|'forest'|'dusk'|'contrast'`
    - `type ThemeChoice = ThemeId | 'follow-windows'`
    - `resolveTheme(choice: ThemeChoice, prefersDark: boolean): ThemeId` (follow-windows → `graphite` when dark, `paper` when light)
    - `applyTheme(id: ThemeId): void`, which sets `document.documentElement.dataset.theme` and mirrors to `localStorage['netscope.theme']`
    - `THEMES: {id, name, kind}[]` (names: Graphite, Paper, Midnight, Forest, Dusk, High Contrast)
  - `index.html` has an inline pre-paint script that reads `localStorage['netscope.theme']` and sets `data-theme` before React loads, so there is no flash. It defaults to `graphite`.
  - Components (CSS modules use only `var(--token)`): `TitleBar` (breadcrumb, Ctrl K search placeholder, theme button with 3 swatches, window controls via `@tauri-apps/api/window`, `data-tauri-drag-region`), `Sidebar`, `StatusBar`, `ThemeMenu`, `Button` (variants `default`/`primary`), `Kbd`, `StatusLabel`, `Segmented`, `Inspector`, `Banner`.
    - `Sidebar` routes, in order: Overview `/`, Devices `/devices`, Wi-Fi `/wifi`, Diagnose `/diagnose`, Monitor `/monitor`, Reports `/reports`, Security `/security`, and Settings `/settings` pinned to the bottom.
    - `StatusBar` props are `{ health: MonitorHealth, store: StoreHealth, values }`. Labels: `● monitoring` (ok colour), `● paused: <reason>` (warn) and `● stalled` (bad).
    - `StatusLabel` props are `{ state: LayerState }` and it renders text plus a dot. Labels: Ok → "Healthy", Slow → "Slow", Down → "Down", Asleep → "Asleep", NotUsed → "Not used".
  - `Placeholder` screen: the title plus "Arrives in M<n>" (Devices M3, Wi-Fi M4, Diagnose M2, Monitor M5, Reports M5, Security M6, Settings M8). Settings shows the Appearance theme gallery (6 cards plus Follow Windows), which already works in M1 through the theme functions.

- [ ] **Step 1: Write the failing tests** (`ui/src/test/theme.test.ts`, `shell.test.tsx`).

```ts
test('follow-windows resolves by OS preference', () => {
  expect(resolveTheme('follow-windows', true)).toBe('graphite');
  expect(resolveTheme('follow-windows', false)).toBe('paper');
  expect(resolveTheme('dusk', false)).toBe('dusk');
});
test('applyTheme sets data-theme and mirrors to localStorage', () => {
  applyTheme('contrast');
  expect(document.documentElement.dataset.theme).toBe('contrast');
  expect(localStorage.getItem('netscope.theme')).toBe('contrast');
});
test('sidebar lists the eight screens in order', () => {
  render(<MemoryRouter><Sidebar /></MemoryRouter>);
  expect(screen.getAllByRole('link').map(a => a.textContent?.split(/\d/)[0].trim()))
    .toEqual(['Overview','Devices','Wi-Fi','Diagnose','Monitor','Reports','Security','Settings']);
});
test('status bar never relies on colour alone', () => {
  render(<StatusBar health={{ Paused: { reason: 'restarting' } }} store="Ok" values={{}} />);
  expect(screen.getByText(/paused: restarting/)).toBeInTheDocument();
});
test('tokens.css defines all 19 tokens for all 6 themes', () => {
  const css = readFileSync('src/theme/tokens.css', 'utf8');
  for (const t of ['graphite','paper','midnight','forest','dusk','contrast'])
    for (const k of ['bg','panel','log','line','line2','hover','sel','text','text2','muted','dim','link','ok','warn','bad','s1','s2','pri','onpri'])
      expect(css).toMatch(new RegExp(`data-theme=${t}\\][^}]*--${k}:`));
});
```

- [ ] **Step 2: Run to verify it fails.** `pnpm -C ui test` → fails (modules missing).
- [ ] **Step 3: Implement** the scaffold with `pnpm create vite ui --template react-ts`, then add React Router, TanStack Query, Vitest, Testing Library and jsdom, and write the theme module and the components. Fonts: self-host Inter and JetBrains Mono (`@fontsource/inter`, `@fontsource/jetbrains-mono`), with no runtime Google Fonts request.
- [ ] **Step 4: Run to verify it passes.** `pnpm -C ui typecheck && pnpm -C ui test` → 5 passed. (In this task the Settings gallery only calls `applyTheme`; Task 13 wires it to `set_theme`.) `pnpm -C ui build` → succeeds.
- [ ] **Step 5: Commit.** `git add ui .github && git commit -m "feat(ui): Graphite shell, six themes, follow-windows, placeholder screens"`

---

### Task 12: Tauri app: state, commands, events, tray, logging

**Files:**
- Create: everything under `src-tauri/` from the file map
- Modify: `Cargo.toml` (add `src-tauri` to members), `crates/netscope-core/Cargo.toml` (feature `specta` derives `specta::Type` on the model and the overview types)
- Test: unit tests in `src-tauri/src/commands.rs`, which call the command bodies as plain async functions against a temp store

**Interfaces:**
- Consumes: everything from `netscope-core` (Tasks 1–10).
- Produces (the IPC contract for the UI; bindings exported to `ui/src/ipc/bindings.ts` by `tauri-specta` in debug builds):
  - Commands:
    - `get_overview(range: Range) -> Result<Overview, String>`, for the current network
    - `get_settings() -> Settings`, where `Settings { theme: ThemeChoice, density: Density }`, `enum ThemeChoice { Graphite, Paper, Midnight, Forest, Dusk, Contrast, FollowWindows }` and `enum Density { Compact, Comfortable }`
    - `set_theme(theme: ThemeChoice) -> ()`
    - `set_density(density: Density) -> ()`
    - `set_network_profile(network_id: String, profile: Profile) -> ()`
    - `debug_panic_monitor() -> ()`: `#[cfg(debug_assertions)]` only; it makes the next probe call panic
  - Events (exact names): `monitor-tick` (`TickSummary`), `monitor-health` (`MonitorHealth`), `store-health` (`StoreHealth`), `network-changed` (`{ network_id: Option<String>, label: String, profile: Profile, vpn: bool }`), `incident` (`DetectorEvent`)
  - Window:
    - Default size 1440×960, minimum 1100×700, `decorations: false`.
    - Close hides to the tray; tray menu items are "Open NetScope" and "Quit".
    - Single instance: a second launch focuses the existing window.
    - Autostart plugin registered but **off** by default.
  - Notifications:
    - A `RestartStorm` event becomes a toast: "NetScope's monitor keeps restarting. Help › Export diagnostics will collect logs." (Export arrives in M8. Until then the toast says "Logs are in %LOCALAPPDATA%\NetScope\logs.")
    - An `IncidentOpened` event becomes a toast like "Your internet is having trouble (router). NetScope is recording it."
  - `logging::init()`: `tracing-appender` rolling log in `%LOCALAPPDATA%\NetScope\logs`, capped at 7 files × 5 MB, plus `std::panic::set_hook` that logs the panic with a backtrace.
  - Startup order:
    1. Logging
    2. `open_store(%APPDATA%\NetScope\netscope.db)`. Log the `OpenReport`; if `recovered_from` is set, emit a one-time notice event `store-recovered`.
    3. `ReadPool`
    4. `spawn_supervised` with `WinProber`, `WinLinkReader`, `SystemIface` and `NetWatcher`
    5. Forward `MonitorEvent`s to the Tauri events above

- [ ] **Step 1: Write the failing tests.**

```rust
#[tokio::test] async fn get_overview_returns_six_layers_for_current_network() { /* temp store seeded with 2 min of samples for net "a", state.current_network = "a" → 6 layers */ }
#[tokio::test] async fn settings_default_to_graphite_comfortable_and_persist() {
    // get_settings → Graphite/Comfortable; set_theme(Dusk); reopen read pool → Dusk
}
#[tokio::test] async fn set_network_profile_updates_profile() { /* Unknown → Home; overview.profile == Home */ }
```

- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-app` → compile errors. (The crate name is `netscope-app`; the binary is `NetScope`.)
- [ ] **Step 3: Implement** the items listed. Configure `tauri.conf.json` with `build.devUrl` `http://localhost:5173`, `build.frontendDist` `../ui/dist`, `beforeDevCommand` `pnpm -C ../ui dev` and `beforeBuildCommand` `pnpm -C ../ui build`, plus product name `NetScope` and identifier `dev.netscope.app`.
- [ ] **Step 4: Run to verify it passes.**
  - `cargo test -p netscope-app` → 3 passed.
  - `pnpm -C ui tauri dev` (or `cargo tauri dev`) → the window opens with the Graphite shell, and the tray icon is present.
  - Closing the window keeps the process in the tray. Tray › Quit exits.
- [ ] **Step 5: Commit.** `git commit -m "feat(app): Tauri shell with commands, events, tray, logging"`

---

### Task 13: Overview screen, live

**Files:**
- Create: `ui/src/screens/Overview.tsx` (+ `.module.css`), `ui/src/ipc/client.ts`, `ui/src/ipc/events.ts`, `ui/src/components/Sparkline.tsx`, `ui/src/test/overview.test.tsx`
- Modify: `ui/src/App.tsx`. Add the QueryClientProvider and event subscriptions that call `queryClient.setQueryData` and invalidate `['overview', range]` on `monitor-tick`. On start, call `get_settings` and `applyTheme(resolveTheme(settings.theme, matchMedia('(prefers-color-scheme: dark)').matches))`. Re-resolve on the media query's `change` event when the choice is Follow Windows; settings is the source of truth and localStorage only prevents a flash.
- Modify: the Settings placeholder from Task 11, so the theme gallery also calls `set_theme`.

**Interfaces:**
- Consumes: the commands and events from Task 12 through `bindings.ts`, and the components from Task 11. The layout follows `docs/design/mockups/Overview.dc.html`.
- Produces:
  - `useOverview(range: Range)`, a TanStack Query hook keyed `['overview', range]`
  - `Sparkline` props `{ values: (number|null)[]; color: 'var(--s1)'|'var(--s2)'; label: string }`. It draws an SVG polyline with gaps at `null` and `vector-effect: non-scaling-stroke`. On hover it shows a tooltip with the bucket's value and time. `aria-label` is the text summary.
  - The Overview screen has:
    - An h1 and the 1 h / 24 h / 7 d `Segmented` control.
    - A status line: "All layers healthy now.", or for an open incident "<Layer> is <slow|down> since HH:MM."
    - The six-row layer table: Layer, Status (`StatusLabel`), Now, Last <range> sparkline (`--s2` for the ISP row and `--s1` for the others), p95 and Loss.
    - An activity log of the last 10 incidents, in mono, e.g. `yest 21:31  isp.loss  12% loss  12 min`.
    - An Inspector showing the selected incident, or the open one.
    - A "Is this your network?" `Banner` with **Home** and **Not mine** buttons when the profile is `Unknown`. The buttons call `set_network_profile`, and the banner hides once a profile is set.
    - A "History isn't being saved — <reason>" red `Banner` while `store-health` is `Failing`.
    - A neutral `Banner` while `network-changed.vpn` is true: "A VPN is on. Router and provider readings go through it, so they may look worse than they are."

- [ ] **Step 1: Write the failing tests** (mock `@tauri-apps/api/core` `invoke` and `@tauri-apps/api/event` `listen`).

```tsx
test('renders six layers with text status', async () => {
  mockInvoke('get_overview', overviewFixture());               // ui/src/test/fixtures.ts
  render(<App initialPath="/" />);
  expect(await screen.findAllByRole('row')).toHaveLength(7);  // header + 6
  expect(screen.getAllByText('Healthy').length).toBeGreaterThan(0);
});
test('unknown network shows the profile banner and Home calls set_network_profile', async () => {
  mockInvoke('get_overview', overviewFixture({ profile: 'Unknown' }));
  render(<App initialPath="/" />);
  await userEvent.click(await screen.findByRole('button', { name: 'Home' }));
  expect(invoke).toHaveBeenCalledWith('set_network_profile', { networkId: 'a1b2', profile: 'Home' });
});
test('store failure shows the red banner', async () => {
  emitEvent('store-health', { Failing: { reason: 'disk full', buffered: 3 } });
  expect(await screen.findByText(/History isn’t being saved — disk full/)).toBeInTheDocument();
});
test('vpn banner shows while a VPN is on', async () => {
  emitEvent('network-changed', { network_id: 'a1b2', label: 'HomeNet', profile: 'Home', vpn: true });
  expect(await screen.findByText(/A VPN is on/)).toBeInTheDocument();
});
test('range toggle refetches with the new range', async () => { /* click "7 d" → invoke('get_overview', { range: 'D7' }) */ });
test('sparkline breaks the line at nulls', () => {
  const { container } = render(<Sparkline values={[1, 2, null, 3]} color="var(--s1)" label="router" />);
  expect(container.querySelectorAll('polyline')).toHaveLength(2);
});
```

- [ ] **Step 2: Run to verify it fails.** `pnpm -C ui test overview` → fails.
- [ ] **Step 3: Implement** the items listed. Match the mockup's spacing, type scale and table styling, using the tokens only.
- [ ] **Step 4: Run to verify it passes.** `pnpm -C ui test` → all pass. Then `cargo tauri dev`: the Overview shows real router, DNS and internet values within 10 s, and the Wi-Fi row matches the Task 2 findings.
- [ ] **Step 5: Commit.** `git commit -m "feat(ui): live Overview with sparklines, profile banner, store banner"`

---

### Task 14: Smoke test across screens and themes, and M1 acceptance

**Files:**
- Create: `ui/playwright.config.ts`, `ui/e2e/mock-ipc.ts`, `ui/e2e/smoke.spec.ts`, `docs/superpowers/spikes/m1-acceptance.md`
- Modify: `.github/workflows/ci.yml` (in the `ui` job: `pnpm -C ui exec playwright install --with-deps chromium`, then `pnpm -C ui e2e`)

**Interfaces:**
- Consumes: the whole UI. `mock-ipc.ts` installs `window.__TAURI_INTERNALS__` with `invoke` returning the fixtures from `ui/src/test/fixtures.ts`.

- [ ] **Step 1: Write the failing smoke test.**

```ts
const routes = ['/', '/devices', '/wifi', '/diagnose', '/monitor', '/reports', '/security', '/settings'];
const themes = ['graphite','paper','midnight','forest','dusk','contrast'];
for (const theme of themes) for (const route of routes) {
  test(`${route} in ${theme}: no console errors, no serious axe violations`, async ({ page }) => {
    const errors: string[] = []; page.on('console', m => m.type() === 'error' && errors.push(m.text()));
    await page.addInitScript(t => localStorage.setItem('netscope.theme', t), theme);
    await installMockIpc(page); await page.goto(route);
    expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe(theme);
    const r = await new AxeBuilder({ page }).analyze();
    expect(r.violations.filter(v => ['serious','critical'].includes(v.impact!))).toEqual([]);
    expect(errors).toEqual([]);
  });
}
```

- [ ] **Step 2: Run to verify it fails.** `pnpm -C ui e2e` → fails until the config and mock exist. Then fix any real violations it finds; contrast failures mean a token was mis-copied.
- [ ] **Step 3: Run to verify it passes.** `pnpm -C ui e2e` → 48 passed.
- [ ] **Step 4: M1 acceptance** on the dev PC (manual; record the results in `m1-acceptance.md`):
  - [ ] Run `cargo tauri build`, then install and run the release build in the tray for **24 h**. Overview shows 24 h sparklines and any incidents.
  - [ ] Task Manager shows NetScope under **1% CPU and 50 MB** while hidden in the tray. Note the WebView2 process separately.
  - [ ] In a debug build, `debug_panic_monitor` shows `● paused: restarting` in the status bar, which returns to `● monitoring` within 2 s.
  - [ ] Join a phone hotspot. The "Is this your network?" banner appears. Leave it unanswered: the profile stays `Unknown` (no scanning exists yet in M1; the gate is `Profile::allows_scanning`).
  - [ ] Sleep the laptop for 10 min. No incident spans the sleep.
  - [ ] With `NETSCOPE_RECORD=1`, a real or induced incident (unplug the router's WAN cable for 1 min) writes a fixture JSON. Copy it to `crates/netscope-core/tests/fixtures/real-<date>.json` and add a detector regression test that asserts its single `IncidentOpened`.
- [ ] **Step 5: Commit.** `git add -A && git commit -m "test: smoke across screens and themes; M1 acceptance notes"`

---

## After this plan

- Update the Notion pages ([NetScope](https://app.notion.com/p/435b88f6e10c814997c7c1d2f38b5b74)): Status, Problems & lessons log (every problem hit) and Decisions log (the plan-level decisions above, plus whatever the M0 spike settled).
- Leave `NETSCOPE_RECORD=1` running for a week. Then write the M2 (Diagnose / verdict engine) plan against the recorded fixtures.
