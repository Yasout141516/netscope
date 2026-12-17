# NetScope M3 (Devices) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On a Home network, the Devices screen lists every device on the LAN with IP, MAC, brand, name, kind, open ports and first seen. Devices show up within 6 s of pressing Scan. The user can rename a device, mark it known and merge two entries. A light sweep every 10 minutes raises a notification when a new device joins.

**Architecture:**
- A new `discover` module in `netscope-core` has five parts:
  - an ARP sweep behind a `LanAccess` trait (`SendARP` + `GetIpNetTable2`)
  - name sources behind a `NameSource` trait (reverse DNS through the router, NetBIOS, mDNS)
  - a port probe behind a `PortProbe` trait
  - pure rules for kind and explanation
  - a pure reconcile step and a blocking `run_scan` that orchestrates them
- `run_scan` hands its results to a `ScanSink` in two phases. Phase 1 (sweep) lets devices appear at once. Phase 2 (identify) fills in names, ports and kind.
- Device rows go through the single store writer (migration V4) and are read through the read pool. Store code lives in new files, so it barely touches M2's files.
- `src-tauri` adds a `DeviceService` that owns the Home-only gate, one scan at a time, the 10-minute background loop and new-device toasts. It also adds the device commands and events. The UI replaces the Devices placeholder with the screen from `Devices.dc.html`.

**Tech Stack:** As M2. New core dependencies are `oui-data = "0.2.4"` and `mdns-sd = "0.22.1"`. The spec names both crates as "proven in the spike", and these versions are the ones in the local cargo cache. NetBIOS, reverse DNS and TCP probes use `std::net` and the existing `hickory-proto`.

**Spec:** `docs/superpowers/specs/2026-12-13-netscope-v1-design.md`:
- §2 goals 4 and 9, §3 (ARP and OUI facts), §5.4 (device discovery), §5.8 (`devices`, `device_ports`), §5.11 (profiles), §5.13 ("Not a Home network" and Win32 error rows), §6 screen 2, §7 (large subnets, changing networks, VPN), §8.
- The eng review's issue 9 (port-probe noise).
- The visual spec is `docs/design/mockups/Devices.dc.html`. Its sample copy sets the tone.

**Builds on:** `main` after the M2 merge. Execute on a new branch `feat/m3-devices`. The M0+M1 rulings (`docs/superpowers/plans/2026-12-13-netscope-m0-m1-rulings.md`) bind here:
- A network with a fallback identity (`identity_fallback`, id `nomac:`) can never be Home. `set_network_profile` refuses it with `HOME_NEEDS_ROUTER_ID`.
- IPv6 ICMP is unsupported, so M3 is IPv4 only.
- Every implementer runs clippy with `-D warnings`.
- Stage explicit paths only.

**Shared files with M2 (merge points).** M3 must not edit M2's files beyond these registration points. When rebasing, keep both sides.
- `crates/netscope-core/src/lib.rs`: add `pub mod discover;` beside M2's `pub mod diagnose;`.
- `crates/netscope-core/src/store/mod.rs`: `mod device_read; mod device_write;` plus re-exports, beside M2's `diag_read`.
- `crates/netscope-core/src/store/migrations.rs`: V4 goes after M2's V3, and `migrations()` gains `M::up(V4)`. M2's `migration_v3_adds_verdict_json_and_keeps_v2_rows` asserts `user_version == 3`; it changes to 4.
- `crates/netscope-core/src/store/writer.rs`: one `WriterJob::Device(DeviceJob)` variant, its `run_job` arm and `StoreWriter::device_job`. M2 added `RecordTrace` and verdict-on-close here.
- `crates/netscope-core/Cargo.toml` and the root `Cargo.toml` (dependencies).
- `src-tauri/src/lib.rs`: `mod devices;`, both `collect_commands!` lists (debug and release), `collect_events!`, and the background loop spawn in `setup`.
- `src-tauri/src/state.rs`: the `devices: DeviceService` field. M2 added the diagnosis single-flight here.
- `src-tauri/src/events.rs`: `toast` becomes `pub(crate)`, and the `NetworkChanged` arm wakes the device service. M2 added `diagnose-progress`.
- `src-tauri/src/commands.rs`: one line in `set_network_profile_impl`. M2 added three commands.
- `ui/src/routes.tsx`, `ui/src/ipc/events.ts`, `ui/src/test/fixtures.ts`, `ui/src/test/tauriMock.ts`, `ui/e2e/mock-ipc.ts`, `ui/e2e/smoke.spec.ts`.
- `ui/src/ipc/bindings.ts`: on a conflict, regenerate it; never hand-merge.

## Global Constraints

- Windows 11, normal user. Nothing may need admin rights, a driver, raw sockets or packet capture.
- Build and test from PowerShell, with `$env:CARGO_TARGET_DIR = "D:\cargo-target\netscope"`. Git Bash's `link` shadows MSVC's. pnpm only, at `E:/pnpm/bin/pnpm`.
- **Home networks only.** Sweeps, enrichment and port checks run only when the current network's profile is `Home` (`Profile::allows_scanning`).
  - `Unknown` counts as Not mine.
  - A fallback-identity network is never scanned.
  - The off state reads exactly "Scanning is off on networks you don't own." and has a button to mark the network Home.
- **Sweep:** `SendARP` on every address in the interface's subnet, on a thread pool capped at **256** (SendARP blocks ~3 s per absent host; 64 gave 12.7 s on a /24). It also reads the neighbour table (`GetIpNetTable2`) for free hits.
- **Large subnets:** cap the sweep at a **/22 (1022 hosts)**. Beyond that, the user must confirm.
- **Enrichment**, each part with its own timeout:
  - OUI vendor via `oui-data`.
  - Private-MAC flag: the locally-administered bit (**0x02**).
  - Reverse DNS through the router.
  - NetBIOS name query (**UDP 137**).
  - mDNS browse (**5 s**).
  - TCP connect to ports **22, 80, 443, 445, 554, 1900, 3389, 5000, 7000, 8001, 8008, 8080, 9100**.
- **Port probes** run only when a device is first seen, once a day after that, and on demand. Never every 10 minutes. Concurrency is capped at **32** connections with a **500 ms** timeout each.
- **Background:** a light ARP-only sweep every **10 minutes** while the app runs. A new MAC raises a "new device" notification.
- **Identity:**
  - A device is keyed by MAC within a network (`network_id`).
  - A private-MAC device that rotates its MAC is matched by hostname and vendor, and the user can merge two entries.
  - Devices unseen for **30 days** are hidden but still searchable. Named and known devices are never hidden.
- **Done when:** the scan finds all devices on the owner's network in **under 6 s**, and a rename persists.
- Nothing leaves the PC except the probes themselves.
- UI rules:
  - No component library and no chart library.
  - TanStack Query is the only store.
  - Status is always text plus colour.
  - Use theme tokens only (`var(--token)`).
- Copy is calm, plain and specific, with no alarm and no emoji. Security-flavoured wording ("unknown device") never says "at risk".
- Before each commit:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `pnpm -C ui typecheck && pnpm -C ui test`
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage explicit paths only.

**Plan-level decisions** (made here, consistent with the spec):

- **The /22 cap.**
  - Subnets of /22 or smaller are swept whole.
  - For a larger subnet, the default scan (`SweepScope::Capped`) sweeps the /22 that contains this PC's address, plus the gateway if it falls outside that block. The scan reports `capped_from` (the full host count).
  - The UI then offers "Scan all <n> addresses" (`SweepScope::Full`). Full is allowed up to a **/20 (4094 hosts)**. Larger subnets are refused, because a confirmed /16 would take tens of minutes.
  - Background sweeps always use `Capped`.
- **VPN.** No scan runs while a VPN adapter is the default route (`IfaceInfo.is_vpn`): its "subnet" belongs to someone else. Copy: "Scanning is paused while a VPN carries your traffic."
- **Neighbour table.** Only entries in state Reachable and inside the full subnet are added. Stale entries may be devices that have left.
- **SendARP results.**
  - `NO_ERROR` with a 6-byte MAC means found.
  - Codes `67` (BAD_NET_NAME), `31` (GEN_FAILURE) and `1168` (NOT_FOUND) mean no device there.
  - Any other code is a `WinApiError { call: "SendARP", code }`. The scan fails only if every address returns one.
- **Which MACs count.** One row per MAC: when one MAC answers for several IPs, the lowest IP wins. Zero, broadcast and multicast (bit 0x01) MACs are never devices.
- **Scan kinds:**
  - `Manual`: the Scan button. Names for every device, ports for every device ("on demand"), plus mDNS.
  - `Join`: the first scan of a Home network in a session, run on start, on a network change, or right after the user marks it Home. Names for every device, ports only for new or due devices, plus mDNS.
  - `Light`: every 10 minutes. ARP for all. Names and ports for new devices, ports for due devices, and mDNS only when the sweep found a new MAC.
  - "Due" means `ports_checked_ms` is null or at least **24 h** old.
- **Baseline.** The first sweep that finds devices on a network (no device rows yet) inserts them as not new and sends no notification. A notification for each device would be noise, not news.
- **New.**
  - `is_new` is set on insert after the baseline.
  - It is cleared by naming the device, marking it known, or merging it into a device that was not new.
  - The gateway and this PC are always inserted as `known = 1`, `is_new = 0`.
- **The new-device toast fires after phase 2.** This lets a phone that rotated its private MAC be matched by hostname first, so it doesn't raise a false "new device". Copy:
  - One device: "New device on your network: <who>. Do you recognise it?". `<who>` is "<hostname> (<ip>)", else "<ip>, <vendor>", else "<ip>, private MAC".
  - Several: "<n> new devices joined your network. Open Devices to review them."
  - New-device toasts are always on in M3. Settings › Alerts arrives in M8.
- **Rotation match.**
  - A new private MAC whose resolved hostname equals (case-insensitive) the hostname of exactly one existing private-MAC device with the same vendor (both `None` for private MACs) that was **not** seen in this sweep is merged into it.
  - Zero or several candidates means no match; the user can merge by hand.
- **Merge.**
  - The surviving MAC is the one seen most recently.
  - `user_name` is kept from the newer row, else taken from the older.
  - `known` is the OR of both. `first_seen` is the minimum, `last_seen` the maximum.
  - `is_new` is the AND of both.
  - Ports are the union, keeping the latest `seen_ms`.
  - The other row is deleted.
- **Hostname order:** mDNS, then NetBIOS, then reverse DNS. Store only the first DNS label. Drop PTR answers that merely spell out the IP (they contain all four octets in order).
- **Online:** `last_seen_ms` is at or after the newest scan's start. Every sweep stamps the devices it sees with the scan's start time.
- **Retention.** `device_events` and `device_scans` rows older than **30 days** are pruned by the writer when it applies a sweep. Device rows are never auto-deleted, only hidden.
- **Privacy in logs.** Device code logs counts, durations and error codes. It never logs MACs, IPs or hostnames, so M8's "Export diagnostics" has nothing new to mask. `DeviceJob`'s `Debug` prints only the variant name.
- **Mockup items not built:**
  - "Wake W": not in the spec.
  - "Export CSV E": the inventory export is M5.
  - Sidebar count badges: M8 polish.
  - "Open log": the Monitor log is M5.
  - Added instead: "Identify again" (on-demand names and ports for one device; spec §6: "identify, ports"), "Same device as…" (merge), and a filter box (hidden devices stay searchable).
- **MAC on the wire:** uppercase with colons, `"28:87:BA:4C:10:A2"`. It is stored in the same form.
- **Rename:** trimmed. Empty clears the name. More than **64** characters → "Names can be up to 64 characters."

## Review Focus

1. **A phone rotates its private MAC** (iOS and Android do this). Expected: no "new device" toast, and the user's name and "known" carry over. Test: Task 5, `rotated_private_mac_keeps_the_name_and_does_not_notify`.
2. **The user marks their network Home and the first scan finds 15 devices.** Expected: no burst of 15 notifications and no "NEW" flags. Test: Task 5, `first_scan_of_a_network_is_a_baseline_without_new_devices`.
3. **The laptop moves to café Wi-Fi in the middle of a scan.** Expected: the results are discarded and nothing is written to either network. Test: Task 6, `network_change_during_scan_discards_results`.
4. **A /16 home network whose router is 10.0.0.1 while the PC is 10.0.200.9.** Expected: the capped sweep still finds the router. Test: Task 1, `capped_window_still_includes_the_gateway`.
5. **Scan pressed twice, or while the background sweep is running.** Expected: one sweep burst at a time; a second manual press joins the running scan. Test: Task 6, `second_manual_scan_joins_the_running_one`.

---

## File map

```
crates/netscope-core/src/discover/mod.rs       ScanError, SweepScope, ScanKind, Neighbor, ArpResult, NeighborEntry, LanAccess
crates/netscope-core/src/discover/mac.rs       format_mac, parse_mac, is_private_mac, is_device_mac, vendor
crates/netscope-core/src/discover/subnet.rs    targets(): /22 cap, gateway inclusion
crates/netscope-core/src/discover/sweep.rs     sweep(): 64-thread SendARP pool + neighbour merge
crates/netscope-core/src/discover/win.rs       WinLan (SendARP, GetIpNetTable2, own MAC)
crates/netscope-core/src/discover/names.rs     NameSource, NetNames, PTR wire format
crates/netscope-core/src/discover/netbios.rs   NBSTAT query/parse
crates/netscope-core/src/discover/mdns.rs      MdnsHost, browse via mdns-sd, SERVICE_TYPES
crates/netscope-core/src/discover/ports.rs     PORTS, port_label, PortProbe, TcpPortProbe, probe_ports
crates/netscope-core/src/discover/kind.rs      DeviceKind, NameOrigin, guess_kind, explain
crates/netscope-core/src/discover/enrich.rs    EnrichTarget, DeviceFacts, enrich()
crates/netscope-core/src/discover/reconcile.rs SweepCtx, plan_sweep, match_rotations
crates/netscope-core/src/discover/scan.rs      ScanDeps, ScanConfig, ScanSink, run_scan, run_identify
crates/netscope-core/src/discover/fake.rs      FakeLan, FakeNames, FakePorts (pub, reused by app tests)
crates/netscope-core/src/store/migrations.rs   + V4 device tables
crates/netscope-core/src/store/device_write.rs SweepPlan, DeviceUpsert, DeviceEvent, ScanRecord, Rotation, DeviceJob + apply()
crates/netscope-core/src/store/device_read.rs  DeviceRow, DeviceList, KnownDevice, ReadPool::{devices, device, known_devices}
src-tauri/src/devices.rs                       DeviceService, commands, events, toasts, background loop
ui/src/screens/Devices.tsx (+ .module.css), ui/src/ipc/devices.ts, ui/src/test/devices.test.tsx
docs/superpowers/spikes/m3-acceptance.md
```

---

### Task 1: ARP sweep

**Files:**
- Create: `crates/netscope-core/src/discover/{mod.rs,mac.rs,subnet.rs,sweep.rs,win.rs,fake.rs}`
- Modify: `crates/netscope-core/src/lib.rs` (`pub mod discover;`), `crates/netscope-core/Cargo.toml` and the root `Cargo.toml` (`oui-data = "0.2.4"` as a workspace dependency)

**Interfaces:**
- Consumes: `net::iface::{IfaceInfo, in_lan}`, `probe::WinApiError`.
- Produces (DTO types derive `Serialize` + `cfg_attr(feature = "specta", derive(specta::Type))`):
  - `mac.rs`:
    - `pub fn format_mac(m: [u8; 6]) -> String` (uppercase with colons).
    - `pub fn parse_mac(s: &str) -> Option<[u8; 6]>` (accepts `:` or `-`, any case).
    - `pub fn is_private_mac(m: [u8; 6]) -> bool` (`m[0] & 0x02 != 0`).
    - `pub fn is_device_mac(m: [u8; 6]) -> bool` (false for zero, broadcast, and `m[0] & 0x01 != 0`).
    - `pub fn vendor(m: [u8; 6]) -> Option<&'static str>` (`oui_data::lookup`; `None` for private MACs).
  - `mod.rs`:
    - `pub enum SweepScope { Capped, Full }` and `pub enum ScanKind { Manual, Join, Light }` (both Serialize/Deserialize + specta).
    - `pub struct Neighbor { pub ip: Ipv4Addr, pub mac: [u8; 6] }`.
    - `pub enum ArpResult { Found([u8; 6]), Absent, Error(WinApiError) }`.
    - `pub struct NeighborEntry { pub ip: Ipv4Addr, pub mac: [u8; 6], pub reachable: bool }`.
    - `pub trait LanAccess: Send + Sync + 'static` with:
      - `fn resolve(&self, target: Ipv4Addr, src: Ipv4Addr) -> ArpResult`
      - `fn neighbors(&self) -> Result<Vec<NeighborEntry>, WinApiError>`
      - `fn own_mac(&self) -> Option<[u8; 6]>`
    - `pub enum ScanError { NoInterface, NoGateway, Vpn, TooLarge { addresses: u32 }, Arp(WinApiError), NetworkChanged }`, with `Display` giving the UI copy:
      - NoInterface: "This PC isn't connected to a network."
      - NoGateway: "This network has no router address, so there is nothing to scan."
      - Vpn: "Scanning is paused while a VPN carries your traffic."
      - TooLarge: "This network is too big to scan in full (more than 4,094 addresses)."
      - Arp: "Couldn't scan: {call} failed ({code})."
      - NetworkChanged: "The network changed during the scan, so its results were not saved."
  - `subnet.rs`: `pub struct Targets { pub addrs: Vec<Ipv4Addr>, pub capped_from: Option<u32> }` and `pub fn targets(iface: &IfaceInfo, scope: SweepScope) -> Result<Targets, ScanError>`:
    - Excludes the network address, the broadcast address and this PC.
    - /32 → empty. /31 → the other address.
    - Prefix below 22 with `Capped` → the /22 block containing `iface.ipv4`, plus the gateway, with `capped_from = Some(2^(32−p) − 2)`.
    - `Full` below /20 → `TooLarge`.
    - Errors with `NoGateway` when `iface.gateway` is `None`.
  - `sweep.rs`: `pub fn sweep(lan: &dyn LanAccess, iface: &IfaceInfo, targets: &[Ipv4Addr], threads: usize, on_progress: &(dyn Fn(u32, u32) + Sync)) -> Result<Vec<Neighbor>, ScanError>`:
    - Runs `std::thread::scope` with `threads.min(64)` workers pulling from an atomic index.
    - Then merges `neighbors()` entries that are `reachable`, `in_lan` and `is_device_mac`.
    - Dedupes by MAC (lowest IP wins) and sorts by IP.
    - Progress fires every 32 addresses and at the end.
  - `win.rs` (`cfg(windows)`): `pub struct WinLan;` implementing `LanAccess`:
    - `SendARP(dest, src, ..)` with each IPv4 as `u32::from_ne_bytes(octets)`, mapped through the code table in the plan-level decisions.
    - `GetIpNetTable2(AF_INET)`, where state `NlnsReachable` → `reachable`, then `FreeMibTable`.
    - `own_mac` from `netdev::get_default_interface().mac_addr`.
  - `fake.rs`: `pub struct FakeLan` with builder methods `answer(ip, mac)`, `error(ip, code)`, `neighbor(ip, mac, reachable)`, `own(mac)` and `delay(Duration)`, plus `max_in_flight() -> usize` and `resolve_calls() -> usize`.

- [ ] **Step 1: Write the failing tests** (in each file's `mod tests`; `sweep` tests use `FakeLan` and an `IfaceInfo` of 192.168.0.245/24, gateway 192.168.0.1).

```rust
#[test] fn mac_formats_upper_with_colons_and_parses_both_separators() // [0x28,0x87,0xBA,0x4C,0x10,0xA2] ↔ "28:87:BA:4C:10:A2"; "28-87-ba-4c-10-a2" parses; "28:87" → None
#[test] fn locally_administered_bit_marks_a_private_mac()   // 6A:0C:B1:93:5E:F4 private; 28:87:BA:4C:10:A2 not
#[test] fn multicast_broadcast_and_zero_macs_are_not_devices() // 01:00:5E:00:00:FB, FF:FF:FF:FF:FF:FF, 00:00:00:00:00:00
#[test] fn vendor_comes_from_oui_and_is_hidden_for_private_macs() // 28:87:BA… lowercase contains "tp-link"; 6A:0C:… → None
#[test] fn slash_24_targets_skip_network_broadcast_and_self()  // 253 addrs, no .0 .255 .245, capped_from None
#[test] fn slash_16_is_capped_to_the_22_around_this_pc()        // 10.0.200.9/16 gw 10.0.200.1 → 1021 addrs, all in 10.0.200.0/22, capped_from Some(65534)
#[test] fn capped_window_still_includes_the_gateway()           // 10.0.200.9/16 gw 10.0.0.1 → contains 10.0.0.1, len 1022
#[test] fn full_scope_allows_up_to_slash_20_and_refuses_larger() // /20 Full → 4093; /19 Full → Err(TooLarge { addresses: 8190 })
#[test] fn slash_32_has_no_targets_and_no_gateway_is_an_error()
#[test] fn sweep_finds_answering_hosts_and_reachable_neighbour_extras() // .1, .156 answer; table .118 reachable, .77 stale → [.1, .118, .156]
#[test] fn neighbour_entries_outside_the_subnet_or_multicast_are_ignored()
#[test] fn one_row_per_mac_keeps_the_lowest_ip()
#[test] fn sweep_never_runs_more_than_64_resolves_at_once()   // 253 targets, delay 20 ms → max_in_flight ≤ 64, elapsed < 400 ms
#[test] fn absent_hosts_are_not_errors_but_all_errors_fail()   // all Absent → Ok(empty); all error(87) → Err(Arp { call: "SendARP", code: 87 })
#[test] fn progress_reaches_the_total()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core discover::` gives compile errors (module missing).
- [ ] **Step 3: Implement** `mac.rs`, `subnet.rs`, `sweep.rs`, `fake.rs`, then `win.rs`. Add the feature-gated live test `live_sweep_finds_the_gateway_under_6s` (`#[cfg(feature = "live")]`, in `sweep.rs`): `WinLan` + `current_iface()`, then assert that the gateway is found and the elapsed time is under 6 s. It runs manually.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core discover::` → 15 passed. Clippy clean.
- [ ] **Step 5: Commit.** `feat(core): ARP sweep with /22 cap, neighbour table and OUI vendor`

---

### Task 2: Name sources (reverse DNS, NetBIOS, mDNS)

**Files:**
- Create: `crates/netscope-core/src/discover/{names.rs,netbios.rs,mdns.rs}`
- Modify: `crates/netscope-core/src/discover/{mod.rs,fake.rs}`, `crates/netscope-core/Cargo.toml` and the root `Cargo.toml` (`mdns-sd = "0.22.1"`)

**Interfaces:**
- Consumes: `hickory-proto` (as `probe::dns` uses it).
- Produces:
  - `pub struct MdnsHost { pub ip: Ipv4Addr, pub hostname: Option<String>, pub services: Vec<String> }`. `services` are short forms like `"_airplay._tcp"`, sorted and deduped.
  - `pub trait NameSource: Send + Sync + 'static` with:
    - `fn reverse_dns(&self, router: Ipv4Addr, ip: Ipv4Addr, timeout: Duration) -> Option<String>`
    - `fn netbios(&self, ip: Ipv4Addr, timeout: Duration) -> Option<String>`
    - `fn mdns_browse(&self, window: Duration) -> Vec<MdnsHost>`
  - `names.rs`:
    - `pub fn build_ptr_query(id: u16, ip: Ipv4Addr) -> Vec<u8>` (qname `d.c.b.a.in-addr.arpa.`, type PTR, RD set).
    - `pub fn parse_ptr_response(id: u16, bytes: &[u8]) -> Option<String>` (first label of the first PTR answer; `None` on id mismatch, an error RCODE, no answer, or a name that spells out the IP).
    - `pub struct NetNames;` implementing `NameSource` over a `UdpSocket` bound to `0.0.0.0:0` with a read timeout. Router port 53, device port 137.
  - `netbios.rs`:
    - `pub fn build_nbstat_query(id: u16) -> [u8; 50]` (RFC 1002 NBSTAT: qdcount 1; name `*` padded with 0x00 and encoded as `0x20` + `"CK"` + 30 × `'A'` + `0x00`; type `0x0021`; class `0x0001`).
    - `pub fn parse_nbstat_response(bytes: &[u8]) -> Option<String>` (the first name with suffix `0x00` and the group bit `0x8000` clear, trailing spaces trimmed).
  - `mdns.rs`:
    - `pub const SERVICE_TYPES: [&str; 13]` = `_airplay._tcp.local.`, `_raop._tcp.local.`, `_googlecast._tcp.local.`, `_spotify-connect._tcp.local.`, `_ipp._tcp.local.`, `_printer._tcp.local.`, `_pdl-datastream._tcp.local.`, `_smb._tcp.local.`, `_workstation._tcp.local.`, `_device-info._tcp.local.`, `_companion-link._tcp.local.`, `_hap._tcp.local.`, `_http._tcp.local.`
    - `pub fn mdns_hostname(h: &str) -> Option<String>` (drops `.local.` and anything after the first dot).
    - `pub(crate) struct Resolved { ip: Ipv4Addr, hostname: String, service_type: String }`.
    - `pub(crate) fn fold_hosts(found: Vec<Resolved>) -> Vec<MdnsHost>`.
    - `pub fn browse(window: Duration) -> Vec<MdnsHost>`:
      - Uses `mdns_sd::ServiceDaemon` to browse every type for `window`, collects `ServiceResolved` IPv4 addresses, then shuts the daemon down.
      - If the daemon fails to start or to browse, it logs a warning and returns an empty list. mDNS is a best-effort source (spec §3).
    - `NetNames::mdns_browse` calls it.
  - `fake.rs` + `pub struct FakeNames` with builders `rdns(ip, name)`, `netbios(ip, name)`, `mdns(host)` and `delay(Duration)`, plus call counters.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn ptr_query_asks_for_the_reversed_address()   // 192.168.0.156 → one query "156.0.168.192.in-addr.arpa.", PTR, RD
#[test] fn ptr_answer_gives_the_first_label()          // "Living-Room-TV.lan." → Some("Living-Room-TV")
#[test] fn ptr_answer_that_only_spells_the_ip_is_ignored() // "192-168-0-156.lan." for 192.168.0.156 → None
#[test] fn ptr_nxdomain_or_wrong_id_is_none()
#[test] fn nbstat_query_matches_the_rfc_1002_layout()  // len 50; bytes 12..46 == [0x20, b'C', b'K', b'A' ×30, 0x00]; type 0x0021; class 1
#[test] fn nbstat_reply_gives_the_unique_workstation_name() // names WORKGROUP<00> group, DESKTOP-7Q2<00> unique, DESKTOP-7Q2<20> → Some("DESKTOP-7Q2")
#[test] fn truncated_nbstat_reply_is_none()
#[test] fn mdns_hostname_drops_the_local_suffix()      // "Living-Room-TV.local." → Some("Living-Room-TV"); "" → None
#[test] fn mdns_results_group_services_by_ipv4()       // two services, same IP → one MdnsHost, services ["_airplay._tcp", "_raop._tcp"]
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core discover::` → compile errors.
- [ ] **Step 3: Implement.** Add `live_name_sources_return_within_their_timeouts` behind `--features live` (the router's own PTR, NetBIOS to this PC, a 5 s mDNS browse; it asserts only that each returns within its timeout plus 1 s).
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core discover::` → all pass.
- [ ] **Step 5: Commit.** `feat(core): device names from reverse DNS, NetBIOS and mDNS`

---

### Task 3: Ports, kind and enrichment

**Files:**
- Create: `crates/netscope-core/src/discover/{ports.rs,kind.rs,enrich.rs}`
- Modify: `crates/netscope-core/src/discover/{mod.rs,fake.rs}`

**Interfaces:**
- Consumes: Task 1 `vendor`/`is_private_mac`; Task 2 `NameSource`, `MdnsHost`.
- Produces:
  - `ports.rs`:
    - `pub const PORTS: [u16; 13] = [22, 80, 443, 445, 554, 1900, 3389, 5000, 7000, 8001, 8008, 8080, 9100]`.
    - `pub fn port_label(p: u16) -> &'static str`:

      | Port | Label |
      |---|---|
      | 22 | SSH |
      | 80 | web page |
      | 443 | secure web page |
      | 445 | Windows file sharing |
      | 554 | camera stream (RTSP) |
      | 1900 | UPnP |
      | 3389 | Remote Desktop |
      | 5000 | UPnP or NAS |
      | 7000 | AirPlay |
      | 8001 | TV remote |
      | 8008 | Chromecast |
      | 8080 | web page (alt) |
      | 9100 | printer |
      | other | port |

    - `pub trait PortProbe: Send + Sync + 'static { fn is_open(&self, addr: SocketAddrV4, timeout: Duration) -> bool }`.
    - `pub struct TcpPortProbe;` (`TcpStream::connect_timeout`: `Ok` → true, any error → false).
    - `pub fn probe_ports(p: &dyn PortProbe, ips: &[Ipv4Addr], concurrency: usize, timeout: Duration) -> HashMap<Ipv4Addr, Vec<u16>>`. It uses `concurrency.min(32)` scoped workers over all (ip, port) pairs, and each IP's ports come out ascending.
  - `kind.rs` (both enums derive `Serialize`, `Deserialize` and `cfg_attr(feature = "specta", derive(specta::Type))`):
    - `pub enum DeviceKind { Router, ThisPc, Computer, Phone, Tv, Printer, Camera, Nas, Unknown }`:
      - `as_str()`/`parse()` with `router this_pc computer phone tv printer camera nas unknown`.
      - `label()`: "Router", "This PC", "Computer", "Phone", "TV or streamer", "Printer", "Camera", "NAS", "Unknown".
    - `pub enum NameOrigin { Mdns, Netbios, ReverseDns }` with `as_str()`/`parse()` (`mdns netbios rdns`).
    - `pub struct KindFacts<'a> { pub is_gateway: bool, pub is_this_pc: bool, pub vendor: Option<&'a str>, pub private_mac: bool, pub hostname: Option<&'a str>, pub origin: Option<NameOrigin>, pub services: &'a [String], pub ports: &'a [u16] }`
    - `pub fn guess_kind(f: &KindFacts) -> DeviceKind`. The first rule that matches wins:
      1. gateway → Router
      2. this PC → ThisPc
      3. port 9100, or `_ipp`/`_printer`/`_pdl-datastream` → Printer
      4. port 554 → Camera
      5. port 8001 or 8008, or `_googlecast`/`_airplay` without 445/3389 → Tv
      6. vendor contains "Synology" or "QNAP" (case-insensitive) → Nas
      7. port 3389 or 445, or `_workstation`/`_smb` → Computer
      8. hostname contains `iphone`, `ipad`, `android`, `galaxy` or `pixel` (case-insensitive) → Phone
      9. otherwise → Unknown
    - `pub fn explain(f: &KindFacts, kind: DeviceKind) -> String`, the "How it was identified" text. Builder copy (spec §14), with these fixed parts:
      - Gateway: "It is your gateway, where all traffic leaves the network."
      - Vendor: "Its MAC belongs to <vendor>." Private MAC: "It uses a private (random) MAC, so the brand is hidden."
      - Name: "It announced the name <h> over mDNS." / "…over NetBIOS." / "Your router knows it as <h>."
      - Ports: "Port <p> (<label>) is open." for each open port.
      - A private MAC with no name, no services and no ports gives exactly: "Private MAC, no name announced, no open ports. Most likely a visitor's phone. Name it if you know it, or check your router if you do not."
  - `enrich.rs`:
    - `pub struct EnrichTarget { pub mac: [u8; 6], pub ip: Ipv4Addr, pub vendor: Option<String>, pub private_mac: bool, pub is_gateway: bool, pub is_this_pc: bool, pub names: bool, pub ports: bool, pub prior_hostname: Option<String>, pub prior_origin: Option<NameOrigin>, pub prior_services: Vec<String>, pub prior_ports: Vec<u16> }`
    - `pub struct DeviceFacts { pub mac: [u8; 6], pub ip: Ipv4Addr, pub hostname: Option<String>, pub origin: Option<NameOrigin>, pub services: Vec<String>, pub open_ports: Option<Vec<u16>>, pub kind: DeviceKind }`. `open_ports: None` means not checked this time.
    - `pub struct EnrichConfig { pub name_timeout: Duration, pub port_timeout: Duration, pub port_concurrency: usize, pub name_concurrency: usize }`. `Default` is 1 s, 500 ms, 32 and 32.
    - `pub fn enrich(names: &dyn NameSource, ports: &dyn PortProbe, router: Ipv4Addr, targets: &[EnrichTarget], mdns: &[MdnsHost], cfg: &EnrichConfig, on_done: &(dyn Fn(u32, u32) + Sync)) -> Vec<DeviceFacts>`:
      - For `names` targets, reverse DNS and NetBIOS run in parallel (bounded by `name_concurrency`).
      - mDNS hosts are matched by IP.
      - The hostname follows the mDNS > NetBIOS > reverse DNS order; prior values are kept when nothing new is found.
      - Ports are probed only for `ports` targets.
      - `kind` is computed from the merged facts, using prior ports when none were checked this time.
  - `fake.rs` + `pub struct FakePorts` with `open(ip, port)`, `delay(Duration)`, `max_in_flight()` and `calls()`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn port_list_is_the_spec_list()
#[test] fn every_port_has_a_label()                      // no PORTS entry maps to "port"
#[test] fn port_probe_caps_concurrency_at_32()           // 10 ips × 13 ports, delay 20 ms → max_in_flight ≤ 32
#[test] fn only_open_ports_are_listed_in_order()
#[test] fn gateway_is_router_and_self_is_this_pc()
#[test] fn kind_rules_in_order()                         // table: 9100 → Printer; 554 → Camera; 8001 → Tv; _googlecast → Tv; Synology → Nas; 445 → Computer; 445 + _airplay → Computer
#[test] fn phone_hostnames_are_phones()                  // "Galaxy-S23", "iPhone", "android-3f2a", "Pixel-7"
#[test] fn private_mac_with_nothing_gives_the_visitor_sentence() // explain == the exact sentence above; kind Unknown
#[test] fn explanation_names_vendor_name_source_and_ports() // Samsung + _airplay + 8001 → contains "Samsung", "mDNS", "8001 (TV remote)"
#[test] fn hostname_prefers_mdns_then_netbios_then_reverse_dns()
#[test] fn prior_facts_survive_when_nothing_new_is_found()
#[test] fn enrich_skips_ports_when_not_asked()           // ports false → open_ports None, FakePorts.calls() == 0
#[test] fn names_resolve_in_parallel()                   // 20 targets, FakeNames delay 100 ms → elapsed < 400 ms
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core discover::` → compile errors.
- [ ] **Step 3: Implement** `ports.rs`, `kind.rs`, then `enrich.rs`.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core discover::` → all pass. Clippy clean.
- [ ] **Step 5: Commit.** `feat(core): port probe, device kind and identification text`

---

### Task 4: Device storage (schema V4, writes, reads)

**Files:**
- Create: `crates/netscope-core/src/store/{device_write.rs,device_read.rs}`
- Modify: `crates/netscope-core/src/store/migrations.rs` (V4), `crates/netscope-core/src/store/writer.rs` (one job variant, delegating), `crates/netscope-core/src/store/mod.rs` (mods, re-exports)

**Interfaces:**
- Consumes: Task 1 `format_mac`; Task 3 `DeviceKind`, `NameOrigin`, `KindFacts`, `explain`, `port_label`, `DeviceFacts`. The `SweepPlan` and `Rotation` types are defined here in `device_write.rs` (Task 5 builds them).
- Produces:
  - Migration `V4`:
    ```sql
    CREATE TABLE devices(
        network_id TEXT NOT NULL, mac TEXT NOT NULL,
        first_seen_ms INTEGER NOT NULL, last_seen_ms INTEGER NOT NULL,
        ip TEXT NOT NULL, vendor TEXT, hostname TEXT, name_origin TEXT,
        services_json TEXT NOT NULL DEFAULT '[]', user_name TEXT,
        kind TEXT NOT NULL DEFAULT 'unknown', private_mac INTEGER NOT NULL,
        known INTEGER NOT NULL DEFAULT 0, is_new INTEGER NOT NULL DEFAULT 0,
        ports_checked_ms INTEGER,
        PRIMARY KEY(network_id, mac)) WITHOUT ROWID;
    CREATE TABLE device_ports(network_id TEXT NOT NULL, mac TEXT NOT NULL, port INTEGER NOT NULL,
        seen_ms INTEGER NOT NULL, PRIMARY KEY(network_id, mac, port)) WITHOUT ROWID;
    CREATE TABLE device_scans(network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL, kind TEXT NOT NULL,
        sweep_ms INTEGER NOT NULL, found INTEGER NOT NULL, addresses INTEGER NOT NULL,
        capped_from INTEGER, PRIMARY KEY(network_id, ts_ms)) WITHOUT ROWID;
    CREATE TABLE device_events(id INTEGER PRIMARY KEY, network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL,
        kind TEXT NOT NULL, ip TEXT, mac TEXT, detail TEXT NOT NULL);
    CREATE INDEX device_events_network_ts ON device_events(network_id, ts_ms);
    ```
  - `device_write.rs`:
    - `pub struct DeviceUpsert { pub mac: [u8; 6], pub ip: Ipv4Addr, pub vendor: Option<String>, pub private_mac: bool, pub kind: Option<DeviceKind>, pub insert_known: bool, pub insert_new: bool }`
    - `pub struct DeviceEvent { pub ts_ms: i64, pub kind: String, pub ip: Option<String>, pub mac: Option<String>, pub detail: String }`. Kinds are `scan.complete`, `device.joined`, `device.seen` and `name.unknown`.
    - `pub struct ScanRecord { pub ts_ms: i64, pub kind: ScanKind, pub sweep_ms: u32, pub found: u32, pub addresses: u32, pub capped_from: Option<u32> }` (Serialize + specta)
    - `pub struct SweepPlan { pub upserts: Vec<DeviceUpsert>, pub new_macs: Vec<[u8; 6]>, pub baseline: bool, pub events: Vec<DeviceEvent>, pub scan: ScanRecord }`
    - `pub struct Rotation { pub old_mac: [u8; 6], pub new_mac: [u8; 6] }`
    - `pub enum DeviceJob`:
      - `ApplySweep { network_id, plan: SweepPlan }`
      - `ApplyFacts { network_id, now_ms, facts: Vec<DeviceFacts>, rotations: Vec<Rotation>, events: Vec<DeviceEvent> }`
      - `Rename { network_id, mac, name: Option<String> }`
      - `SetKnown { network_id, mac, known: bool }`
      - `Merge { network_id, a: String, b: String }`
    - `Debug` prints the variant name only.
    - `pub(crate) fn apply(conn: &mut Connection, job: &DeviceJob) -> rusqlite::Result<()>`. Each job is one transaction:
      - ApplySweep:
        - Insert new rows with `first_seen = last_seen = scan.ts_ms`, `known = insert_known`, `is_new = insert_new`.
        - Existing rows update only `ip`, `last_seen_ms`, `vendor`, `private_mac`, and `kind` when `Some`. `user_name`, `known` and `is_new` are never touched.
        - Insert the scan row and the events.
        - Delete `device_events`/`device_scans` older than `scan.ts_ms − 30 days`.
      - ApplyFacts:
        - Set `hostname`/`name_origin` only when `Some`, set `services_json` and `kind`.
        - When `open_ports` is `Some`, replace that device's `device_ports` rows (`seen_ms = now_ms`) and set `ports_checked_ms`.
        - Then apply each rotation as a Merge, then insert the events.
      - Rename: sets `user_name`; `Some` also clears `is_new`.
      - SetKnown: sets `known`; `true` also clears `is_new`.
      - Merge: the rules in the plan-level decisions, ports included.
  - `writer.rs`:
    - `WriterJob::Device(DeviceJob)`; `run_job` calls `device_write::apply`.
    - `pub fn device_job(&self, job: DeviceJob)` (non-blocking, like `set_profile`).
    - A failure logs `job = <variant>` and never the payload.
  - `device_read.rs` (all Serialize + specta):
    - `pub struct PortInfo { pub port: u16, pub label: String }`
    - `pub struct DeviceRow { pub mac: String, pub ip: String, pub vendor: Option<String>, pub hostname: Option<String>, pub name_origin: Option<NameOrigin>, pub user_name: Option<String>, pub display_name: String, pub kind: DeviceKind, pub private_mac: bool, pub known: bool, pub is_new: bool, pub first_seen_ms: i64, pub last_seen_ms: i64, pub online: bool, pub hidden: bool, pub services: Vec<String>, pub ports: Vec<PortInfo>, pub ports_checked_ms: Option<i64>, pub identified_by: String }`
      - `display_name` = `user_name`, else `hostname`, else "Router" / "This PC" for those kinds, else "Unknown device".
      - `online` = `last_seen_ms >= newest scan ts_ms`.
      - `hidden` = `user_name` is none, `!known`, and `now − last_seen ≥ 30 days`.
      - `identified_by` = `explain(..)`.
    - `pub struct DeviceEventRow { pub ts_ms: i64, pub kind: String, pub ip: Option<String>, pub mac: Option<String>, pub detail: String }`
    - `pub struct DeviceList { pub network_id: String, pub devices: Vec<DeviceRow>, pub last_scan: Option<ScanRecord>, pub events: Vec<DeviceEventRow>, pub online: u32, pub new_count: u32 }`. Devices are sorted by numeric IP; events are the newest 20, newest first.
    - `pub struct KnownDevice { pub mac: [u8; 6], pub ip: Ipv4Addr, pub vendor: Option<String>, pub hostname: Option<String>, pub origin: Option<NameOrigin>, pub services: Vec<String>, pub ports: Vec<u16>, pub private_mac: bool, pub last_seen_ms: i64, pub ports_checked_ms: Option<i64> }`
    - `ReadPool::devices(&self, network_id: &str, now_ms: i64) -> Result<DeviceList, StoreError>`. An empty list is not an error.
    - `ReadPool::device(&self, network_id: &str, mac: &str, now_ms: i64) -> Result<DeviceRow, StoreError>` (`NotFound` when absent).
    - `ReadPool::known_devices(&self, network_id: &str) -> Result<Vec<KnownDevice>, StoreError>`.

- [ ] **Step 1: Write the failing tests** (temp store, writes through `StoreWriter::device_job` + `flush()`, as the existing store tests do).

```rust
#[test] fn migration_v4_adds_device_tables()                 // a V3-only db (V1+V2+V3) opened by open_store → four tables, existing incident kept
#[test] fn apply_sweep_inserts_new_and_updates_seen_devices()
#[test] fn user_fields_survive_a_later_sweep()               // rename + known, then sweep with a new ip → name/known kept, ip updated
#[test] fn rename_survives_reopen()                          // rename, drop writer, open_store again → user_name still set (done-when)
#[test] fn naming_or_marking_known_clears_new()
#[test] fn facts_never_erase_a_known_hostname()
#[test] fn port_check_replaces_the_port_set()                // [80, 443] then [80] → [80]; ports_checked_ms set
#[test] fn merge_keeps_name_known_earliest_first_seen_and_union_ports()
#[tokio::test] async fn device_list_marks_online_from_the_latest_scan()
#[tokio::test] async fn unseen_for_30_days_is_hidden_unless_named_or_known()
#[tokio::test] async fn device_list_is_scoped_to_the_network()
#[tokio::test] async fn events_and_scans_older_than_30_days_are_pruned()
#[tokio::test] async fn unknown_device_is_not_found()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core store::` → compile errors.
- [ ] **Step 3: Implement** V4, `device_write.rs`, the writer hook, then `device_read.rs`.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` → all pass, including M2's migration test.
- [ ] **Step 5: Commit.** `feat(core): device tables, writes and reads (schema v4)`

---

### Task 5: Reconcile and the scan pipeline

**Files:**
- Create: `crates/netscope-core/src/discover/{reconcile.rs,scan.rs}`
- Modify: `crates/netscope-core/src/discover/mod.rs`

**Interfaces:**
- Consumes: Tasks 1–3; Task 4 `KnownDevice`, `SweepPlan`, `DeviceUpsert`, `DeviceEvent`, `ScanRecord`, `Rotation`; `monitor::IfaceSource`.
- Produces:
  - `reconcile.rs`:
    - `pub struct SweepCtx { pub now_ms: i64, pub kind: ScanKind, pub gateway: Ipv4Addr, pub this_pc: Option<(Ipv4Addr, [u8; 6])>, pub sweep_ms: u32, pub addresses: u32, pub capped_from: Option<u32> }`
    - `pub fn plan_sweep(existing: &[KnownDevice], seen: &[Neighbor], ctx: &SweepCtx) -> SweepPlan`:
      - This PC is added to `seen` when known.
      - `baseline = existing.is_empty()`.
      - A new MAC → `insert_new = !baseline`, plus a `device.joined` event (detail "private MAC", or the vendor) unless baseline.
      - The gateway and this PC → `insert_known`, never new, `kind` Some(Router/ThisPc).
      - One `scan.complete` event with detail `"<n> devices <s.s> s"`.
    - `pub fn match_rotations(existing: &[KnownDevice], seen_macs: &[[u8; 6]], new_facts: &[DeviceFacts]) -> Vec<Rotation>`, the rotation rule from the plan-level decisions.
  - `scan.rs`:
    - `pub struct ScanDeps { pub lan: Arc<dyn LanAccess>, pub names: Arc<dyn NameSource>, pub ports: Arc<dyn PortProbe>, pub iface: Arc<dyn IfaceSource> }`
    - `pub struct ScanConfig { pub arp_threads: usize, pub mdns_window: Duration, pub enrich: EnrichConfig }`. `Default` is 64, 5 s and `EnrichConfig::default()`.
    - `pub struct ScanRequest { pub network_id: String, pub kind: ScanKind, pub scope: SweepScope, pub now_ms: i64 }`
    - `pub enum ScanPhase { Sweep, Identify }` and `pub struct ScanProgress { pub phase: ScanPhase, pub done: u32, pub total: u32 }` (Serialize + specta).
    - `pub struct NewDevice { pub mac: String, pub ip: String, pub vendor: Option<String>, pub hostname: Option<String>, pub private_mac: bool }` and `pub struct ScanReport { pub found: u32, pub new_devices: Vec<NewDevice>, pub baseline: bool, pub sweep_ms: u32, pub total_ms: u32, pub addresses: u32, pub capped_from: Option<u32> }` (Serialize + specta).
    - `pub trait ScanSink: Sync` with:
      - `fn still_current(&self) -> bool`
      - `fn progress(&self, p: ScanProgress)`
      - `fn apply_sweep(&self, plan: SweepPlan)`
      - `fn apply_facts(&self, facts: Vec<DeviceFacts>, rotations: Vec<Rotation>, events: Vec<DeviceEvent>)`
    - `pub fn run_scan(deps: &ScanDeps, cfg: &ScanConfig, req: &ScanRequest, existing: &[KnownDevice], sink: &dyn ScanSink) -> Result<ScanReport, ScanError>`, a blocking call:
      1. `iface.current()`: `Err` → `NoInterface`, `is_vpn` → `Vpn`, no gateway → `NoGateway`. Then `targets(..)`. All of this happens before any ARP.
      2. For `Manual`/`Join`, `mdns_browse(cfg.mdns_window)` starts on a scoped thread alongside the sweep.
      3. `sweep(..)` → `plan_sweep(..)`. If `!still_current()` → `Err(NetworkChanged)`. Otherwise `apply_sweep`, and `sweep_ms` is measured to here.
      4. Build the `EnrichTarget`s per scan kind (plan-level decisions). For `Light` with new MACs, run the mDNS browse now.
      5. `enrich(..)` with Identify progress → `match_rotations(..)`. New devices with no hostname and no open ports get a `name.unknown` event ("no hostname, no open ports"); matched ones get `device.seen` ("matched by hostname").
      6. If `!still_current()` → `Err(NetworkChanged)`. Otherwise `apply_facts`.
      7. `new_devices` = new MACs minus rotated ones, empty when baseline.
    - `pub fn run_identify(deps: &ScanDeps, cfg: &ScanConfig, network_id: &str, target: &KnownDevice, sink: &dyn ScanSink) -> Result<DeviceFacts, ScanError>`: names, a 5 s mDNS browse and ports for one device, applied through `apply_facts`. It uses the same interface checks.

- [ ] **Step 1: Write the failing tests** (`FakeLan`/`FakeNames`/`FakePorts`, a fake `IfaceSource`, and a `RecordingSink` that logs call order; `ScanConfig { mdns_window: 50 ms, .. }`).

```rust
#[test] fn first_scan_of_a_network_is_a_baseline_without_new_devices() // existing empty, 5 seen → baseline, no insert_new, no device.joined, report.new_devices empty
#[test] fn a_new_mac_after_the_baseline_is_new_and_logged_as_joined()
#[test] fn gateway_and_this_pc_are_known_and_never_new()
#[test] fn rotated_private_mac_keeps_the_name_and_does_not_notify() // existing private "pixel-7" unseen; new private MAC resolves "Pixel-7" → Rotation, new_devices empty, device.seen event
#[test] fn two_candidates_for_a_rotation_match_neither()
#[test] fn a_candidate_seen_in_this_sweep_is_not_a_rotation()
#[test] fn manual_probes_every_device_join_only_new_and_due()     // FakePorts call counts per ip
#[test] fn light_names_only_new_devices_and_browses_mdns_only_if_any()
#[test] fn vpn_or_missing_gateway_refuses_before_any_arp()        // FakeLan.resolve_calls() == 0
#[test] fn network_change_before_apply_writes_nothing()           // still_current false → Err(NetworkChanged), no apply_* recorded
#[test] fn devices_are_applied_before_identification()            // order: Sweep progress…, apply_sweep, Identify progress…, apply_facts
#[test] fn mdns_runs_alongside_the_sweep()                        // mdns delay 300 ms, sweep ~300 ms → total < 500 ms
#[test] fn identify_one_device_checks_names_and_ports()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core discover::` → compile errors.
- [ ] **Step 3: Implement** `reconcile.rs`, then `scan.rs`.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` → all pass. Clippy clean.
- [ ] **Step 5: Commit.** `feat(core): reconcile sweeps and run two-phase device scans`

---

### Task 6: Device service, commands, events and notifications

**Files:**
- Create: `src-tauri/src/devices.rs`
- Modify: `src-tauri/src/lib.rs` (module, command and event registration, spawn `devices::run_background`), `src-tauri/src/state.rs` (`pub devices: DeviceService`, built in `AppState::new` with the real deps), `src-tauri/src/events.rs` (`toast` → `pub(crate)`; the `NetworkChanged` arm calls `state.devices.wake()`), `src-tauri/src/commands.rs` (`set_network_profile_impl` calls `state.devices.wake()` after a successful `Home`), `ui/src/ipc/bindings.ts` (regenerated)

**Interfaces:**
- Consumes: Task 4 reads and `device_job`; Task 5 `run_scan`/`run_identify`/`ScanSink`; `AppState::{current_network, network_status}`; `NO_NETWORK_YET`, `HOME_NEEDS_ROUTER_ID`.
- Produces:
  - `pub const SCANNING_OFF: &str = "Scanning is off on networks you don't own."`
  - `pub trait DeviceEvents: Send + Sync { fn progress(&self, p: ScanProgress); fn changed(&self, c: DevicesChanged); fn toast(&self, body: &str); }`. The real one wraps `AppHandle`; tests record calls.
  - `pub struct DeviceService`, with:
    - `new(deps: Arc<dyn Fn() -> ScanDeps + Send + Sync>)` and `set_deps(..)` (tests).
    - `wake()` (a `Notify`).
    - The scan gate:
      - A `Manual` request while a `Manual` scan runs **joins** it and gets the same `ScanReport` (a shared future or watch, as in M2's diagnosis).
      - A `Manual` request while `Join`/`Light` runs waits, then runs.
      - A `Light` or `Join` request while anything runs is skipped.
    - `full_done: Mutex<HashSet<String>>`, the networks that had a `Join` or `Manual` scan this session.
  - `fn gate(state: &AppState) -> Result<String /*network_id*/, String>` returns these errors, in order:
    1. no network → `NO_NETWORK_YET`
    2. `identity_fallback` → `HOME_NEEDS_ROUTER_ID`
    3. profile is not `Home` → `SCANNING_OFF`
    4. VPN → `ScanError::Vpn` copy
  - Each scan:
    1. Reads `known_devices` and runs `run_scan` on `spawn_blocking`.
    2. The sink's `still_current` compares `state.current_network()` with the request's id.
    3. `apply_*` → `writer.device_job(..)` + `writer.flush()`, then `events.changed(DevicesChanged { network_id, new_macs })`.
    4. When `report.new_devices` is non-empty, it ends with `events.toast(&new_device_toast(&report.new_devices))`.
  - `pub fn new_device_toast(new: &[NewDevice]) -> String`, with the copy from the plan-level decisions.
  - Commands (`*_impl` + `#[tauri::command]` wrappers, all for the current network):
    - `list_devices() -> Result<DeviceList, String>` (`NO_NETWORK_YET` when there is no network; not gated, so stored devices stay readable)
    - `scan_devices(scope: SweepScope) -> Result<ScanReport, String>` (`Manual`, gated)
    - `identify_device(mac: String) -> Result<DeviceRow, String>` (gated, through the scan gate)
    - `rename_device(mac: String, name: Option<String>) -> Result<(), String>` (trim; empty → None; > 64 chars → "Names can be up to 64 characters.")
    - `set_device_known(mac: String, known: bool) -> Result<(), String>`
    - `merge_devices(mac_a: String, mac_b: String) -> Result<(), String>` (the same MAC twice, or either one missing → "Pick two different devices on this network.")
    - Writes use the existing `write_through` pattern (send, then flush).
  - Events:
    - `#[derive(Event)] pub struct DevicesChanged { pub network_id: String, pub new_macs: Vec<String> }`, wire name `devices-changed`.
    - `#[derive(Event)] #[tauri_specta(event_name = "device-scan")] pub struct DeviceScan(pub ScanProgress)`.
  - `pub async fn run_background(app: AppHandle)`, which loops on `select!`:
    - A 10-minute `interval` (`MissedTickBehavior::Skip`, first tick skipped) → `Light` if the gate passes.
    - `wake.notified()` → `Join` if the gate passes and the network is not in `full_done`.
    - Gate refusals are silent (debug log).

- [ ] **Step 1: Write the failing tests** (the existing command-test `fixture()` pattern; `set_deps` with core fakes; a `RecordingEvents`; network status set through `set_network_status`).

```rust
#[tokio::test] async fn scanning_is_refused_off_home_networks()            // Unknown and NotMine → Err(SCANNING_OFF), FakeLan untouched
#[tokio::test] async fn scanning_is_refused_on_a_fallback_identity_network() // → Err(HOME_NEEDS_ROUTER_ID)
#[tokio::test] async fn scanning_is_paused_under_a_vpn()
#[tokio::test] async fn scan_writes_devices_and_emits_changed_twice()      // list_devices afterwards shows them; changed() called after each phase
#[tokio::test] async fn second_manual_scan_joins_the_running_one()         // FakeLan delay; two concurrent scan_devices → one sweep (resolve_calls == targets), equal reports
#[tokio::test] async fn background_sweep_is_skipped_while_a_scan_runs()
#[tokio::test] async fn network_change_during_scan_discards_results()      // current network switched mid-sweep → Err(NetworkChanged copy), no device rows for either id
#[tokio::test] async fn baseline_scan_does_not_toast_and_a_later_new_device_does()
#[test] fn new_device_toast_copy_one_and_many()                            // "<ip>, private MAC", "<host> (<ip>)", "<ip>, <vendor>", "3 new devices joined your network. Open Devices to review them."
#[tokio::test] async fn rename_trims_clears_and_limits_to_64()
#[tokio::test] async fn merge_of_the_same_device_is_refused()
#[tokio::test] async fn list_devices_without_a_network_says_no_network_yet()
#[tokio::test(start_paused = true)] async fn background_runs_light_every_10_minutes_and_join_once_on_wake()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-app` → compile errors.
- [ ] **Step 3: Implement**, then regenerate `ui/src/ipc/bindings.ts` (debug build) and keep `pnpm -C ui typecheck` green.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-app` → all pass. Clippy clean.
- [ ] **Step 5: Commit.** `feat(app): device scans gated to Home, background sweep, new-device toast`

---

### Task 7: Devices screen

**Files:**
- Create: `ui/src/screens/Devices.tsx` (+ `Devices.module.css`), `ui/src/ipc/devices.ts`, `ui/src/test/devices.test.tsx`
- Modify: `ui/src/routes.tsx` (`/devices` renders `Devices` instead of `Placeholder`), `ui/src/ipc/events.ts` (`devices-changed` → invalidate `['devices']`; `device-scan` → `setQueryData(['device-scan-progress'])`; `network-changed` also invalidates `['devices']`), `ui/src/test/fixtures.ts` (`devicesFixture(overrides?)` with the mockup's five devices), `ui/src/test/tauriMock.ts` (default handlers for the six device commands)

**Interfaces:**
- Consumes: Task 6 commands and events; `useNetwork`, `useSetProfile` from `client.ts`; the existing `Segmented`, `Button`, `Kbd`, `Inspector`, `StatusLabel`, `Banner`.
- Produces (`ui/src/ipc/devices.ts`):
  - `useDevices()`, keyed `['devices']`. `null` on "No network yet".
  - `useScanDevices()`, a mutation taking a `SweepScope`. Its result goes to `['device-scan-result']` and it invalidates `['devices']`.
  - `useIdentifyDevice()`, `useRenameDevice()`, `useSetDeviceKnown()`, `useMergeDevices()`. Each invalidates `['devices']`.
  - `useScanProgress()`, fed from `['device-scan-progress']` (`useFed` pattern) and cleared when a scan settles.

The screen follows `Devices.dc.html`:
- **Header:**
  - h1 "Devices".
  - Subline "<online> online · <new> new · last scan <s.s> s at HH:MM", or "Not scanned yet".
  - `Segmented` All / New / Named.
  - A filter input labelled "Filter by name, IP, MAC or brand".
  - The primary "Scan" button with `Kbd` "S". While running it reads "Scanning… <done> of <total>" (Sweep) or "Identifying… <done> of <total>", and is disabled.
- **Off states** replace the table:
  - Profile not Home: `SCANNING_OFF` text plus a "Mark this network as Home" button (`useSetProfile`).
  - `identity_fallback`: the off text plus the existing router-id sentence, and no button.
  - VPN on a Home network: the table stays, a calm note reads "Scanning is paused while a VPN carries your traffic.", and Scan is disabled.
- **Large-subnet note** (when `last_scan.capped_from`): "This network has <n> addresses. NetScope scanned the 1,022 around this PC." plus a "Scan all <n>" button → `scan_devices('Full')`. A refusal shows the error text.
- **New-device banner:**
  - Newest `is_new` device: "New device joined at HH:MM: <ip>, <vendor or "private MAC">. Do you recognise it?"
  - Several: "<n> new devices joined. Do you recognise them?"
  - A "Review" button switches to New and selects that device.
- **Table:**
  - Columns "Device", "IP address", "MAC address", "Brand", "Status".
  - The Device cell is `display_name` with a sub-line:
    - `is_new`: "NEW · joined HH:MM", in `--warn`.
    - Otherwise "<kind label> · <origin>", where origin is "you" for ThisPc, "named by you" when `user_name` is set, "guessed" when kind ≠ Unknown, and omitted otherwise.
  - Brand is `vendor`, else "Private MAC" for private MACs, else "–".
  - Status is "● Online" (`--ok`) or "● Offline" (`--dim`).
  - Hidden devices are left out unless the filter matches them.
  - Rows are selectable; ↑/↓ move the selection. There is a visually hidden caption, "Devices on this network".
- **"Recent device events":** mono lines `HH:MM:SS kind ip mac detail`.
- **Inspector:**
  - The name, then a `dl` with status (Offline adds "· last seen <time>"), type, ip, mac, brand, first seen ("known" for the router, "this device" for ThisPc, else the time).
  - "How it was identified" (`identified_by`).
  - "Open ports": `<port> <label>` lines, or "None open". Add " (normal for a phone)" when the kind is Phone, and show "Not checked yet" when `ports_checked_ms` is null.
  - "Your name for it": a text input that saves on Enter or blur; Escape reverts; empty clears.
  - Buttons:
    - "Mark as known" `K` (reads "Known" and is disabled when known).
    - "Copy IP" `C` (`navigator.clipboard.writeText`).
    - "Identify again" `I`.
  - For private-MAC devices only: "Same device as…" (a `select` of the other devices) with a "Merge" button.
  - Help line: "Select a row with the mouse or ↑ ↓. Names you give a phone persist when it changes its private MAC."
- **Keyboard:** `S`, `K`, `C` and `I` act only when focus isn't in an input.
- **Empty:** a Home network with no devices yet reads "No scan yet. Press Scan to find devices on this network."

- [ ] **Step 1: Write the failing tests** (`mockInvoke` / `emitEvent`).

```tsx
test('lists devices with brand, private MAC and online status', async () => { /* 5 rows + header; "Private MAC" brand; "● Online" */ });
test('scan shows progress then the result', async () => { /* click Scan → invoke('scan_devices', { scope: 'Capped' }); emit device-scan {phase:'Sweep',done:64,total:253} → "Scanning… 64 of 253", disabled */ });
test('S starts a scan unless typing in an input', async () => {});
test('not-home network shows the off state with a Home button', async () => { /* profile NotMine → "Scanning is off on networks you don't own." → click → set_network_profile Home */ });
test('fallback identity shows the off state without a Home button', async () => {});
test('new device banner reviews the device', async () => { /* click Review → New filter active, inspector shows that device */ });
test('rename saves on Enter and clears on empty', async () => { /* invoke('rename_device', { mac, name: 'Phone' }) then { mac, name: null } */ });
test('mark as known calls set_device_known', async () => {});
test('hidden devices appear only when the filter matches', async () => {});
test('capped scan offers to scan all addresses', async () => { /* last_scan.capped_from 65534 → button "Scan all 65534" → scan_devices { scope: 'Full' } */ });
test('merge is offered only for private MACs', async () => {});
test('devices-changed refetches the list', async () => {});
```

- [ ] **Step 2: Run to verify they fail.** `pnpm -C ui test devices` → fails.
- [ ] **Step 3: Implement.** Match the mockup's spacing, type scale and table style with tokens only.
- [ ] **Step 4: Run to verify they pass.** `pnpm -C ui typecheck && pnpm -C ui test && pnpm -C ui build` → pass, with no act() warnings.
- [ ] **Step 5: Commit.** `feat(ui): Devices screen with scan, naming, known, merge and new-device notice`

---

### Task 8: Smoke, live timing, M3 acceptance

**Files:**
- Modify: `ui/e2e/mock-ipc.ts` (`list_devices` returns `devicesFixture()`, plus the other device commands), `ui/e2e/smoke.spec.ts` (the `/devices` readiness check waits for the cell "192.168.0.1", not the h1)
- Create: `docs/superpowers/spikes/m3-acceptance.md`

**Interfaces:**
- Consumes: everything above.

- [ ] **Step 1: Update the smoke test and run it.** `pnpm -C ui e2e` → all pass (M2 left 60; report the new count). Fix any real axe violation on Devices at its cause.
- [ ] **Step 2: Run the live tests on the dev PC.** `cargo test -p netscope-core --features live -- live_` → `live_sweep_finds_the_gateway_under_6s` and `live_name_sources_return_within_their_timeouts` pass. Record the measured sweep time.
- [ ] **Step 3: Write `m3-acceptance.md`**, marking each item DONE with evidence or PENDING - USER with exact steps:
  - Automated gates (counts) and the live sweep time.
  - On the Home network, press Scan. Devices appear within 6 s (`ScanReport.sweep_ms` is in the log line `device scan finished`). Compare the list with `Get-NetNeighbor -AddressFamily IPv4 -State Reachable,Stale` and the router's DHCP client list: every device on the network is present.
  - Rename a device, Quit from the tray and relaunch. The name is still there.
  - Join a new device (a phone on Wi-Fi). Within 10 minutes a toast appears and the row shows "NEW".
  - Mark the network Not mine. The Devices screen shows the off state, and no sweep runs for 15 minutes (log).
  - The first scan on this PC: note whether Windows shows a firewall prompt for mDNS (UDP 5353). Record the result. If one appears, treat it as an open issue for M8 packaging.
- [ ] **Step 4: Run every gate** listed in Global Constraints, plus `pnpm -C ui build` and `pnpm -C ui e2e`.
- [ ] **Step 5: Commit.** `test: devices smoke, live sweep timing, M3 acceptance notes`

---

## After this plan

- The owner runs the M3 acceptance steps: devices visible within 6 s, rename after a relaunch, a new-device toast, and the off state.
- M6 (Security) reads `devices.known` for "unknown devices" and `device_ports` for risky ports. M5's inventory report and M7's `list_devices(new_only)` read the same tables.
- Next plans: M4 (Wi-Fi), M5 (Monitor screen and Reports), M6 (Security), M7 (MCP), M8 (Settings, theme files, polish, installer).
