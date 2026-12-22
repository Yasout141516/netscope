# NetScope M6: Security Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Six read-only security checks on the home network, a Security screen that lists the findings with Known and Ignore marks that stick, an "Open router page" action, and per-window command permissions.

**Architecture:** `netscope-core` gains a `security` module: shared types, pure rules that turn stored facts into findings, the copy for each finding, and a read-only UPnP client. The store gains a `findings` table (migration v6). The app crate runs a check (gate → device scan → UPnP probe → rules → store) and serves the Security view. The UI renders it from the mockup.

**Tech Stack:** Rust (rusqlite, tokio, `ureq`, `quick-xml`), Tauri 2.13 with tauri-specta and `tauri-plugin-opener` (used from Rust only), React 19 with TanStack Query and CSS modules.

**Spec:** `docs/superpowers/specs/2026-12-22-netscope-m6-security-design.md` (approved 2026-12-22). Parent: `docs/superpowers/specs/2026-12-13-netscope-v1-design.md`.

**Branch:** `feat/m6-security`, in the worktree `D:\netscope-m6`, branched from `feat/m5-monitor-reports` at 7103b47. Task 7 runs only after M5's branch is final and M6 is rebased onto it.

## Global Constraints

- Build and test from PowerShell, never Git Bash. Set `$env:CARGO_TARGET_DIR = "D:\cargo-target\netscope-m6"`. M5 uses the other target dir, so the two never fight over the build lock.
- pnpm: `& E:/pnpm/bin/pnpm.cmd ...`. UI gates are `typecheck`, `test` and `build`. There is no lint script.
- Never launch the app, never touch `%APPDATA%\NetScope`, never change Windows settings.
- Live tests (`--features live`) run only when a task says so. None do in M6; the owner runs the live check (Task 8).
- Stage explicit paths only, never `.superpowers/`. Every commit message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No pushes.
- **Read-only.** Nothing in M6 changes the router. The UPnP client can only issue `GetGenericPortMappingEntry` (design §6).
- **Home gate.** The device scan and the UPnP probe run only through the M3 gate (`src-tauri/src/devices.rs` `gate`).
- **Logs** carry counts, durations and error kinds only. Never IPs, MACs, hostnames, device names, SSIDs, UPnP mapping descriptions, setting values or paths. New writer jobs get a redacting `Debug`, like `DeviceJob` and `WifiJob`.
- **Copy** is built in Rust and shown verbatim by the UI. It is calm and generic, with no brand menu paths and no "at risk!" wording.
- Status in the UI is always text plus colour.
- **Severity words** in the UI: `Review`, `Info`, `OK`. **Status words:** `Open`, `Known`, `Ignored`, `Passed` (for OK rows).
- **Ports.** `PORTS` becomes `[21, 22, 23, 80, 443, 445, 554, 1900, 3389, 5000, 7000, 8001, 8008, 8080, 9100]`, with labels `21 => "FTP"` and `23 => "Telnet"`.
- **UPnP limits:**
  - SSDP wait: 3 s.
  - HTTP timeout: 3 s per request.
  - Description body: at most 64 KB. SOAP response: at most 16 KB.
  - At most 128 mappings.
  - No redirects. No DTD processing.
  - The `LOCATION` and `controlURL` hosts must equal the gateway IP.
- **Staleness.** The screen runs a check on open when the last check is over **1 hour** old, or there is none. One check runs at a time.

## Plan-level decisions

- **Shared types** live in `crates/netscope-core/src/security/mod.rs`, created by Task 1. Tasks 2–4 fill separate files under that module, so they can run in parallel.
- **Finding identity** is `(network_id, kind, target)`:
  - device findings use the MAC as the target;
  - router findings use `router`, Wi-Fi findings use `wifi`;
  - mappings use `{proto}:{external_port}` in lowercase, for example `tcp:8080`;
  - the grouped private-address row uses `private`;
  - the "no risky ports" row uses `devices`.
- **Status persistence.** A check upserts: severity, detail and `last_seen` are replaced; `status` and `first_seen` are kept. Exception: a `PrivateDevices` row whose new `detail.macs` contains a MAC not in its stored `detail.macs` goes back to `open`, but only when its status is known or ignored.
- **The view** shows only findings whose `last_seen` equals the network's latest `checked_ms`.
- **The gateway** is the `DeviceRow` with `kind == DeviceKind::Router` in the fresh `DeviceList`. With no router row, there are no router checks and no UPnP probe; the view says `Couldn't find your router in the scan.`
- **Wi-Fi facts.** These are the BSSes in `ReadPool::latest_wifi_scan` whose `ssid` equals the current link's SSID (the M4 `CurrentLink` from the app's Wi-Fi state). When there is no current SSID or no scan, `wifi` is `None`.
- **Mark as known** on an `UnknownDevice` finding also calls the existing set-device-known path. On `PrivateDevices` it marks only the finding.

## Review Focus

1. **A normal home setup shows up as Review.** A NAS with 445, this PC with 3389, a TV with 7000/8001, WPA2/WPA3, or an Enterprise network must not be Review. Task 3's rules tests pin each case.
2. **A malicious or broken router.** It might:
   - send a `LOCATION` pointing at another host;
   - send a 10 MB description;
   - send a DTD entity bomb;
   - send a 3xx redirect;
   - return mappings forever;
   - reply from another IP.
   Each must be bounded or ignored. Task 4 tests each one.
3. **Ignore doesn't stick.**
   - A finding disappears, comes back, and must still be Ignored.
   - A device's IP changes and its finding must keep its status, because it is keyed by MAC.
   - A new private-MAC device must reopen the grouped row.
   Task 2 tests these.
4. **Pressing Re-check twice, or leaving the network mid-check.** The second press is refused quietly. A network change mid-check stores nothing for the new network. Task 5 tests both.
5. **The print window calling a scan command.** After hardening, the print window can call only `get_print_job` and `print_ready`. Task 7 tests that the capability files match.

---

## Wave plan (what can run in parallel)

| Wave | Tasks | Notes |
|---|---|---|
| 1 | Task 1 | Foundation: types, module stubs, crates, ports |
| 2 | Tasks 2, 3, 4 **in parallel** | Separate files: store, rules and copy, UPnP client. Each runs in its own worktree off Task 1's commit. |
| 3 | Task 5 | App commands; needs 2, 3 and 4 |
| 4 | Task 6 | Security screen; needs 5 |
| 5 | Task 7 | Capability hardening; needs M5 final and the M6 rebase |
| 6 | Task 8 | Acceptance notes |

---

### Task 1: Foundation: shared types, module stubs, crates, ports

**Files:**
- Create: `crates/netscope-core/src/security/{mod.rs,rules.rs,words.rs,upnp.rs}`. `rules.rs`, `words.rs` and `upnp.rs` contain only a module doc comment.
- Modify:
  - `crates/netscope-core/src/lib.rs` (`pub mod security;`)
  - `crates/netscope-core/Cargo.toml` and the workspace `Cargo.toml`: add `ureq` (default features off, no TLS needed) and `quick-xml`, at their current major versions
  - `crates/netscope-core/src/discover/ports.rs` (`PORTS`, labels, `port_list_is_the_spec_list`)

**Interfaces (produced):** all derive `Debug, Clone, PartialEq, Serialize, Deserialize`, plus `specta::Type` behind the `specta` feature like the rest of the crate. Enums serialize in snake_case.

```rust
pub enum Severity { Review, Info, Ok }            // ordered Review > Info > Ok for "worst"
pub enum FindingStatus { Open, Known, Ignored }
pub enum FindingKind {
    UpnpOn, UpnpOff, UpnpMapping, WpsOn, WpsOff, WifiSecurity,
    AdminHttp, AdminHttps, PortTelnet, PortSmb, PortFtp, PortRdp, PortsOk,
    UnknownDevice, PrivateDevices,
}
pub struct DeviceRef { pub name: String, pub ip: String, pub mac: String, pub kind: DeviceKind }
pub struct PortMapping {
    pub protocol: String, pub external_port: u16, pub internal_client: String,
    pub internal_port: u16, pub description: String, pub enabled: bool,
}
pub enum UpnpResult { NotFound, Found { mappings: Vec<PortMapping>, read_failed: bool } }
pub struct FindingDetail {
    pub device: Option<DeviceRef>, pub port: Option<u16>, pub mapping: Option<PortMapping>,
    pub mappings: Option<u32>, pub upnp_read_failed: bool, pub security: Option<Security>,
    pub macs: Vec<String>, pub count: Option<u32>,
}
pub struct Finding { pub kind: FindingKind, pub target: String, pub severity: Severity, pub detail: FindingDetail }
pub struct FindingCopy { pub title: String, pub place: String, pub what: String, pub why: String, pub todo: String }
pub struct WifiFacts { pub ssid: String, pub bss: Vec<Bss> }
pub struct SecurityFacts {
    pub devices: Vec<DeviceRow>,      // hidden devices already removed by the caller
    pub gateway: Option<DeviceRow>,
    pub wifi: Option<WifiFacts>,
    pub upnp: Option<UpnpResult>,     // None when there is no gateway, so no probe ran
}
impl FindingKind { pub fn as_str(self) -> &'static str }  // the snake_case names, stored in the DB
```

`FindingDetail` implements `Default`. `wifi::Security` (`wifi/mod.rs:62`) and `DeviceKind` (`discover/kind.rs`) don't derive `Deserialize` today. Task 1 adds it, matching each type's existing `Serialize` representation, because `FindingDetail` is stored as JSON and read back.

- [ ] **Step 1:** Update `port_list_is_the_spec_list` to the new 15-port list, add label tests (`port_label(21) == "FTP"`, `port_label(23) == "Telnet"`), and add `finding_kind_names_round_trip`, which checks that every `FindingKind` serializes to its `as_str()`.
- [ ] **Step 2:** Run `cargo test -p netscope-core ports finding_kind`. Expected: FAIL.
- [ ] **Step 3:** Implement the types, stubs, dependencies and ports.
- [ ] **Step 4:** Run the gates: fmt, both clippy runs (plain, and `--features netscope-core/live,netscope-core/specta`) and `cargo test --workspace`. The M3 tests that count ports may need their expected numbers updated; say which in the report.
- [ ] **Step 5:** Commit: `feat(core): security types and the FTP and Telnet ports`.

---

### Task 2: Findings store (migration v6) [wave 2, parallel]

**Files:**
- Create: `crates/netscope-core/src/store/{findings_read.rs,findings_write.rs}`
- Modify: `store/migrations.rs` (V6), `store/mod.rs`, `store/writer.rs` (a `Security(SecurityJob)` variant with a redacting `Debug`)

**Interfaces:**
- Consumes: Task 1 types.
- Produces:
  - **V6:** the `findings` table exactly as in design §7.1 (`detail` is the `FindingDetail` JSON; `severity` and `status` are the snake_case names), plus `security_checks(network_id TEXT PRIMARY KEY, checked_ms INTEGER NOT NULL)`.
  - `impl StoreWriter { pub fn record_findings(&self, network_id: &str, checked_ms: i64, findings: Vec<Finding>); pub fn set_finding_status(&self, network_id: &str, kind: FindingKind, target: &str, status: FindingStatus); }`. Both are one transaction each. The status rules are the plan-level decision.
  - `pub struct StoredFinding { pub finding: Finding, pub status: FindingStatus, pub first_seen_ms: i64 }` and `pub struct SecurityRecord { pub checked_ms: i64, pub findings: Vec<StoredFinding> }`.
  - `impl ReadPool { pub async fn security_record(&self, network_id: &str) -> Result<Option<SecurityRecord>, StoreError> }` returns only findings with `last_seen == checked_ms`, ordered by severity (Review first), then kind, then target.

- [ ] **Step 1:** Write the failing tests:

```rust
#[test] fn migration_v6_adds_findings_and_security_checks()      // from a v5 database, like the existing migration tests
#[test] fn record_keeps_status_and_first_seen()
#[test] fn an_ignored_finding_stays_ignored_after_it_disappears_and_returns()
#[test] fn device_findings_keep_status_when_the_ip_changes()      // target is the MAC
#[test] fn a_new_private_mac_reopens_the_grouped_row()
#[test] fn a_known_grouped_row_stays_known_when_no_new_mac_appears()
#[test] fn the_record_lists_only_the_latest_check()
#[test] fn another_networks_findings_are_not_listed()
#[test] fn security_job_debug_redacts_details()                  // no MAC, IP, name or description in {:?}
```

- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the gates.
- [ ] **Step 5:** Commit: `feat(core): findings table and store`.

---

### Task 3: Security rules and copy [wave 2, parallel]

**Files:** `crates/netscope-core/src/security/{rules.rs,words.rs}`

**Interfaces:**
- Consumes: Task 1 types.
- Produces: `pub fn evaluate(facts: &SecurityFacts) -> Vec<Finding>` and `pub fn copy(f: &Finding) -> FindingCopy`.

**Rules:** design §5.1–§5.6 exactly. Severities, port and kind tables and grouping are as written there, including the plan-level target scheme. Notes:
- `UpnpMapping` is Review when the mapping's `internal_client` equals the gateway IP, or its `internal_port` is 23, 445 or 3389.
- `UpnpOn` carries `mappings: Some(n)` and `upnp_read_failed`.
- `upnp: None` produces no UPnP findings. `wifi: None` produces no WPS or encryption findings.
- `AdminHttp` / `AdminHttps` come from the gateway row's `ports`.
- `PortsOk` (target `devices`) appears when no device has 23, and no device has a Review-level 445.
- `WifiSecurity`: the weakest BSS decides. The order from weakest is Open < Wep < Wpa < Owe < Wpa2 < Wpa2Wpa3 < Wpa3, with Enterprise counted as OK. Open, Wep and Wpa give Review; Owe gives Info; the rest give OK.

**Copy:**
- Titles are the design's, with `{device}` = `DeviceRef.name` and `{what}` = `{proto} {external_port} → {internal_client}:{internal_port}`.
- Security names are `Open (no password)`, `WEP`, `WPA`, `Enhanced Open`, `WPA2`, `WPA2/WPA3`, `WPA3` and `WPA2/WPA3 Enterprise`.
- `place` is `Router {ip}`, `{device} {ip}`, `Wi-Fi {ssid}`, `All devices`, or a comma list of IPs for the group.
- The what, why and todo strings:

| Kind | what | why | todo |
|---|---|---|---|
| UpnpOn | `A router feature that lets apps on your network open ports to the internet on their own. Your router lists {n} open rules.` (or `NetScope couldn't read its rules.` in place of the second sentence) | `Any app or device on your network can open a way in through your router without asking. Malware can use this too.` | `In your router's admin page, look for UPnP (often under Advanced or NAT Forwarding) and turn it off. A game or app may then need one manual port rule.` |
| UpnpMapping | `A UPnP rule forwards {proto} port {external_port} from the internet to {internal_client}:{internal_port}. Description: "{description}".` | `Telnet, file sharing, Remote Desktop and the router's own admin page should not be reachable from the internet.` | `Close the app or device that asked for it, then turn UPnP off in your router's admin page so it can't come back.` |
| UpnpOff | `Your router didn't answer UPnP discovery.` | `Apps on your network can't open ports on their own.` | `Nothing to do.` |
| WpsOn | `A shortcut for joining Wi-Fi with a button or an 8-digit PIN.` | `If the PIN method is enabled, the PIN can be guessed, which gets around your Wi-Fi password.` | `In your router's admin page, look for WPS (often under Wireless) and turn it off. You can still join with the Wi-Fi password.` |
| WpsOff | `None of your Wi-Fi access points advertise WPS.` | `There is no PIN shortcut around your Wi-Fi password.` | `Nothing to do.` |
| WifiSecurity Review | `Your Wi-Fi uses {name}.` | `{name} is old or open, so people nearby could read or join your Wi-Fi traffic.` | `In your router's admin page, set Wi-Fi security to WPA2 or WPA3 (often under Wireless › Security).` |
| WifiSecurity Info | `Your Wi-Fi uses Enhanced Open: encrypted, but anyone can join.` | `Traffic is private from other people on the network, but there is no password.` | `If this is your home Wi-Fi, set a WPA2 or WPA3 password.` |
| WifiSecurity OK | `The encryption type protecting your Wi-Fi.` | `Your traffic over the air is encrypted.` | `Nothing to do.` |
| AdminHttp | `The router's admin page is served over plain HTTP on port 80, and HTTPS isn't offered.` | `Your router password travels unencrypted when you log in, so someone on your Wi-Fi could read it.` | `In your router's admin page, look for HTTPS or Local Management and enable HTTPS. Log in only from your own devices.` |
| AdminHttps | `The router's admin page is available over HTTPS.` | `Your router password can be sent encrypted.` | `Nothing to do.` |
| PortTelnet | `{device} accepts Telnet on port 23.` | `Telnet sends passwords in plain text and is a common way into devices.` | `Turn Telnet off in the device's settings, or ask its maker how. If you don't recognise the device, check it on the Devices screen.` |
| PortSmb | `{device} shares files over SMB on port 445.` | `File sharing on a phone, TV, camera or printer is unusual and worth checking.` (Unknown kind: `This may be a PC or NAS NetScope couldn't recognise. If so, this is normal.`) | `If you didn't set this up, turn file sharing off on the device.` |
| PortFtp | `{device} runs an FTP server on port 21.` | `FTP sends passwords in plain text. It's fine inside your home if you use it on purpose.` | `If you don't use it, turn it off in the device's settings.` |
| PortRdp | `{device} accepts Remote Desktop on port 3389.` | `This is normal if you use Remote Desktop to reach this device. Keep its password strong.` | `If you don't use Remote Desktop, turn it off in Windows Settings › System › Remote Desktop.` |
| PortsOk | `Ports 23 and 445 were closed on every device that shouldn't have them.` | `These services are common ways into a network.` | `Nothing to do.` |
| UnknownDevice | `A device you haven't marked as known: {name}, {vendor or "maker unknown"}.` | `Probably something of yours or a visitor's, but worth a look.` | `Name it on the Devices screen or mark it as known. If you don't recognise it, change your Wi-Fi password.` |
| PrivateDevices | `{n} devices hide their real hardware address on purpose (a private address).` | `Phones and laptops often do this. It's normal, but it means NetScope can't tell their maker.` | `Name them on the Devices screen so they stay recognised.` |

- [ ] **Step 1:** Write the failing tests, wrong-blame cases first:

```rust
#[test] fn a_nas_sharing_files_is_not_flagged()
#[test] fn rdp_on_this_pc_is_info()
#[test] fn a_tv_with_remote_ports_is_not_flagged()
#[test] fn smb_on_an_unrecognised_device_is_info_with_the_may_be_a_pc_note()
#[test] fn smb_on_a_camera_is_review()
#[test] fn telnet_anywhere_is_review_including_the_router()
#[test] fn wpa2_wpa3_and_enterprise_are_ok()
#[test] fn the_weakest_bss_decides_wifi_security()
#[test] fn wps_on_any_home_bss_is_review()
#[test] fn upnp_on_lists_the_rule_count_and_a_read_failure()
#[test] fn a_mapping_to_the_router_or_a_risky_port_is_review()
#[test] fn no_gateway_means_no_router_or_upnp_findings()
#[test] fn no_wifi_facts_means_no_wifi_findings()
#[test] fn admin_http_only_is_review_and_https_is_ok()
#[test] fn private_mac_devices_are_grouped_and_vendor_macs_listed_singly()
#[test] fn ports_ok_appears_only_when_nothing_risky_is_open()
#[test] fn copy_matches_the_table_for_every_kind()   // exact strings
#[test] fn copy_never_says_at_risk()
```

- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the gates.
- [ ] **Step 5:** Commit: `feat(core): security rules and finding copy`.

---

### Task 4: Read-only UPnP client [wave 2, parallel]

**Files:** `crates/netscope-core/src/security/upnp.rs`

**Interfaces:**
- Consumes: Task 1 (`UpnpResult`, `PortMapping`), `ureq` and `quick-xml`.
- Produces:
  - `pub struct ProbeLimits { pub ssdp_wait: Duration, pub http_timeout: Duration, pub max_description: usize, pub max_soap: usize, pub max_mappings: u32 }`, with `Default` set to the Global Constraints values.
  - `pub fn probe(gateway: Ipv4Addr, limits: &ProbeLimits) -> UpnpResult`. It is blocking; callers use `spawn_blocking`.
  - Pure helpers, each unit-tested:
    - `pub(crate) fn parse_ssdp_reply(from: Ipv4Addr, bytes: &[u8], gateway: Ipv4Addr) -> Option<String>` returns the `LOCATION`, accepted only when the sender and the URL host both equal the gateway.
    - `pub(crate) fn control_url(description: &[u8], base: &str, gateway: Ipv4Addr) -> Option<String>` handles WANIPConnection v1/v2 and WANPPPConnection. A relative URL is joined to the base; the host must be the gateway.
    - `pub(crate) fn parse_mapping(soap: &[u8]) -> Result<PortMapping, MappingEnd>`. `MappingEnd` covers fault 713 or any fault or parse error.
  - The only SOAP action string in the module is `GetGenericPortMappingEntry`. A `const ACTIONS: [&str; 1]` and a test pin it.

**Approach:**
- SSDP: a UDP socket bound to `0.0.0.0:0` sends two M-SEARCH datagrams (IGD :1 and :2, `MX: 2`), then reads until `ssdp_wait`.
- HTTP: `ureq` with `max_redirects(0)` and a timeout; read through `take(cap)`.
- XML: `quick-xml`'s `Reader` with no entity expansion. Reject any document that contains `<!DOCTYPE`.

- [ ] **Step 1:** Write the failing tests. HTTP tests use a tiny local server on `127.0.0.1` with gateway = `127.0.0.1`.

```rust
#[test] fn ssdp_reply_from_another_ip_is_ignored()
#[test] fn ssdp_location_pointing_elsewhere_is_ignored()
#[test] fn control_url_is_found_for_ip_and_ppp_services()
#[test] fn control_url_on_another_host_is_rejected()
#[test] fn a_doctype_is_rejected()
#[test] fn parse_mapping_reads_all_fields()
#[test] fn fault_713_ends_the_list()
#[test] fn an_oversized_description_is_cut_off_and_fails_cleanly()
#[test] fn a_redirect_is_not_followed()
#[test] fn mappings_stop_at_the_cap()                 // a server that never faults
#[test] fn only_get_generic_port_mapping_entry_is_ever_sent()
#[test] fn a_read_failure_after_discovery_is_found_with_read_failed()
```

- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the gates.
- [ ] **Step 5:** Commit: `feat(core): read-only UPnP client`.

---

### Task 5: Security commands

**Files:**
- Create: `src-tauri/src/security.rs`
- Modify:
  - `src-tauri/src/{lib.rs,state.rs}`
  - `src-tauri/Cargo.toml` (`tauri-plugin-opener = "2"`, registered, with no capability grant)
  - `ui/src/ipc/bindings.ts` (regenerated)
  - `ui/src/test/fixtures.ts` (`securityViewFixture`)

**Interfaces:**
- Consumes: Tasks 1–4; M3 `scan_devices_impl` and `set_device_known_impl` (`src-tauri/src/devices.rs`); M4's current link; `ReadPool::devices` and `latest_wifi_scan`.
- Produces (all `Serialize` plus `Type`):

```rust
pub struct FindingView { pub kind: FindingKind, pub target: String, pub severity: Severity, pub status: FindingStatus,
    pub title: String, pub place: String, pub what: String, pub why: String, pub todo: String, pub first_seen_ms: i64 }
pub struct ExposureRow { pub name: String, pub ip: String, pub mac: String, pub private_mac: bool,
    pub ports: Vec<PortInfo>, pub worst: Option<Severity> }
pub struct SecurityView { pub checked_ms: Option<i64>, pub stale: bool, pub devices_checked: u32,
    pub has_router: bool, pub wifi_checked: bool, pub open_review: u32,
    pub findings: Vec<FindingView>, pub exposure: Vec<ExposureRow> }
pub trait UpnpProbe: Send + Sync { fn probe(&self, gateway: Ipv4Addr) -> Pin<Box<dyn Future<Output = UpnpResult> + Send + '_>>; }
pub trait UrlOpener: Send + Sync { fn open(&self, url: &str) -> Result<(), String>; }
pub async fn get_security_impl(state: &AppState) -> Result<SecurityView, String>
pub async fn run_security_check_impl(state: &AppState, upnp: &dyn UpnpProbe) -> Result<SecurityView, String>
pub async fn set_finding_status_impl(state: &AppState, kind: FindingKind, target: String, status: FindingStatus) -> Result<SecurityView, String>
pub async fn open_router_page_impl(state: &AppState, opener: &dyn UrlOpener) -> Result<(), String>
```

- Commands: `get_security`, `run_security_check`, `set_finding_status` and `open_router_page`.
- `AppState` gains `security_busy: tokio::sync::Mutex<()>`.

**Behaviour:**
- `run_security_check_impl`:
  1. Gate. A refusal returns the gate's message.
  2. Try-lock `security_busy`. If it's busy, return the current view unchanged.
  3. `scan_devices_impl` with the scope Devices' "Scan now" uses.
  4. Re-check that the current network still equals the gated id. If not, store nothing and return the gate's message.
  5. Build `SecurityFacts`: devices minus hidden, the gateway, the Wi-Fi facts and the UPnP probe (only with a gateway).
  6. `evaluate`, then `record_findings`, flush, and return the view.
- `stale` = no check yet, or `now − checked_ms > 3 600 000`.
- `open_review` counts Review findings with status `Open`.
- Exposure lists every non-hidden device with open ports or any finding. `worst` is the worst severity of that device's findings.
- `set_finding_status_impl` refuses `Ok`-severity findings with `This finding can't be marked.`. Known on `UnknownDevice` also calls `set_device_known_impl(target, true)`.
- `open_router_page_impl` takes no URL from the UI. It uses `https://{ip}` when the gateway row has 443 open, else `http://{ip}`. With no router it returns `Couldn't find your router in the scan.` The real `UrlOpener` uses `tauri_plugin_opener::OpenerExt::opener().open_url`.
- `get_security_impl` on a network that isn't Home returns `Security checks run on networks you've marked as home.`.

- [ ] **Step 1:** Write the failing tests (fakes for `UpnpProbe` and `UrlOpener`; the M3 device fakes for the scan):

```rust
#[tokio::test] async fn a_check_stores_findings_and_returns_the_view()
#[tokio::test] async fn a_second_check_while_one_runs_returns_the_current_view()
#[tokio::test] async fn a_network_change_mid_check_stores_nothing()
#[tokio::test] async fn a_network_that_is_not_home_is_refused()
#[tokio::test] async fn no_router_means_no_probe_and_has_router_false()
#[tokio::test] async fn stale_after_an_hour()
#[tokio::test] async fn marking_an_unknown_device_known_marks_the_device()
#[tokio::test] async fn ok_findings_cannot_be_marked()
#[tokio::test] async fn open_router_page_prefers_https_and_takes_no_url()
#[tokio::test] async fn open_review_counts_only_open_review_findings()
```

- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. Register the commands and the opener plugin, then regenerate the bindings (`cargo test -p netscope-app export_bindings_file -- --ignored`).
- [ ] **Step 4:** Run all gates, Rust and UI.
- [ ] **Step 5:** Commit: `feat(app): security check, findings and open router page`.

---

### Task 6: Security screen

**Files:**
- Create: `ui/src/ipc/security.ts`, `ui/src/screens/Security.tsx` (+ `.module.css`), `ui/src/screens/securityFormat.ts`, `ui/src/test/security.test.tsx`
- Modify: `ui/src/routes.tsx` (Security route live, sidebar badge), `ui/src/test/tauriMock.ts`, `ui/e2e/{mock-ipc.ts,smoke.spec.ts}`

**Interfaces:**
- Consumes: Task 5's commands and types.
- Produces:
  - `SECURITY_KEY = ['security']`.
  - `useSecurity()`. It runs `runSecurityCheck` once on mount when `stale` is true. It invalidates on `networkChanged` and after a scan completes (`devices` events).
  - `useRunSecurityCheck()`, `useSetFindingStatus()`, `useOpenRouterPage()`.
- **The screen:** mockup layout per design §9, with exact strings:
  - heading `Security`;
  - counts line `● {n} Review`, `● {n} Info`, `● {n} OK`;
  - `Checked {devices_checked} devices and your router, {ago}.` (with no router: `Checked {n} devices, {ago}.`);
  - filter `All {n}`, `Review {n}`, `Info {n}`, `OK {n}`;
  - columns Severity, Finding, Where, Status;
  - `Exposure by device` with columns Device, IP, Open ports, MAC (`Private` when `private_mac`), Result;
  - inspector with `What it is`, `Why it matters`, `What to do`;
  - buttons `Re-check` (`R`), `Mark as known` / `Known` (`M`), `Ignore` / `Ignored` (`I`), `Open router page` (`O`);
  - footer `NetScope only scans your own network and never tries passwords.`
- **States:**
  - `Checking…` replaces the time in the header while the check runs;
  - the refusal text is shown in place of the tables;
  - `Wi-Fi checks need a Wi-Fi scan.` when `wifi_checked` is false;
  - `Couldn't find your router in the scan.` when `has_router` is false.
- Ignored rows sort after Open and Known, with `Ignored` as text.
- **Sidebar badge:** the Security nav item shows `open_review` when it is more than 0.

- [ ] **Step 1:** Write the failing tests:

```ts
test('Security lists findings with severity and status words')
test('the filter shows only the chosen severity')
test('the inspector shows what, why and what to do verbatim')
test('Mark as known and Ignore call set_finding_status and OK rows cannot be marked')
test('Open router page calls open_router_page with no arguments')
test('a stale view runs a check on open, a fresh one does not')
test('not home shows the refusal and no tables')
test('no Wi-Fi facts shows the Wi-Fi line')
test('the sidebar badge shows open Review findings')
```

- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `typecheck`, `test`, `build` and the e2e smoke test (`& E:/pnpm/bin/pnpm.cmd -C ui e2e`, if that script exists; otherwise say so).
- [ ] **Step 5:** Commit: `feat(ui): Security screen`.

---

### Task 7: Per-window command permissions [after M5 is final and M6 is rebased]

**Files:**
- Modify: `src-tauri/build.rs`, `src-tauri/capabilities/{default.json,print.json}`
- Test: `src-tauri/src/lib.rs` (or a `capabilities` test module)

**Interfaces:**
- `build.rs` declares every app command with `tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[...]))`.
- `default.json` (window `main`) adds `allow-<command>` for every app command.
- `print.json` (window `print`) adds only `allow-get-print-job` and `allow-print-ready`.
- The command list must match the `collect_commands!` lists in `lib.rs`.

- [ ] **Step 1:** Write the failing tests:

```rust
#[test] fn every_registered_command_is_declared_in_the_manifest()   // parse build.rs's list, or share one const list
#[test] fn the_print_window_gets_only_the_two_print_commands()       // read capabilities/print.json
#[test] fn the_main_window_gets_every_command()
```

- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. Keep a single source of truth for the command list (a `const APP_COMMANDS: &[&str]` used by `build.rs` through a shared file, or a test that compares the lists).
- [ ] **Step 4:** Run all gates. Run `pnpm -C ui build`, then `cargo build -p netscope-app --features tauri/custom-protocol` to confirm the manifest compiles. Don't launch the app.
- [ ] **Step 5:** Commit: `feat(app): each window can call only its own commands`.

---

### Task 8: Acceptance notes

**Files:** Create `docs/superpowers/spikes/m6-acceptance.md`.

- [ ] **Step 1:** Write the owner's checklist, with a PENDING line for each item:
  - mark the home network Home, open Security, and wait for the first check (about 10 s);
  - record for each check what it found on the real router: UPnP on or off and the rule count, WPS, Wi-Fi encryption, admin HTTP/HTTPS, risky ports, unknown devices;
  - Ignore a finding, Re-check, and confirm it stays Ignored;
  - Open router page opens the router's login;
  - on a network that isn't Home, the refusal shows and nothing runs;
  - Task Manager memory of NetScope before and after a check.
- [ ] **Step 2:** Commit: `docs(m6): acceptance checklist`.

---

## Finish (after all tasks; the owner asked for these explicitly)

1. A final whole-branch review on the most capable model.
2. `/simplify`.
3. `/security-review` (owner request for M6).
4. `/code-review` at the default level.
5. **Memory-efficiency pass (owner request):** a focused review of M6's code, and of anything it touches, for avoidable memory use:
   - large clones of `DeviceList`, findings or scans;
   - unbounded `Vec`s and buffers (UPnP bodies are already capped);
   - data held longer than a request;
   - TanStack Query cache sizes and `gcTime` for big views.
   Fix what it finds. The owner records Task Manager memory before and after in `m6-acceptance.md`.
6. The finishing menu: merge or push only with the owner's approval.
