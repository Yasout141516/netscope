# NetScope M4 (Wi-Fi) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Wi-Fi screen shows this PC's signal, channel and link speed, the nearby networks per channel on 2.4 and 5 GHz, a nearby-networks table and a text-only channel suggestion. When Windows Location is off, a gate explains why scanning is blocked, opens the right Windows settings page, and recovers by itself when the user returns with Location on.

**Architecture:**
- A new `wifi` module in `netscope-core` has four parts:
  - types, frequency maths and IE parsing (pure)
  - a `WifiApi` trait with a WLAN implementation (`WlanQueryInterface`, `WlanScan`, `WlanGetNetworkBssList`). The WLAN handle code that M1 wrote in `net/link.rs` moves here and is shared.
  - pure analysis: networks grouped by name, channel bars per band, and the channel advice with its copy
  - a fake for tests
- Scans are stored through the single writer (migration V5) and read through the read pool, with 7-day retention.
- `src-tauri` adds a `WifiService` with three commands: `get_wifi` (cheap, no radio scan), `scan_wifi` (single-flight) and `open_location_settings`. The UI replaces the Wi-Fi placeholder with the screen from `Wifi.dc.html`.

**Tech Stack:** As M3. No new crates. The core `windows` dependency gains the `Win32_UI_Shell` and `Win32_UI_WindowsAndMessaging` features, for `ShellExecuteW`.

**Spec:** `docs/superpowers/specs/2026-12-13-netscope-v1-design.md`:
- §2 goal 5 and §3 (the Location fact).
- §5.5 (Wi-Fi), §5.8 (`wifi_scans`), §5.13 (the "Wi-Fi unavailable" row), §6 screen 3, §7 (Ethernet, no Wi-Fi).
- M0 spike findings `docs/superpowers/spikes/2026-12-13-m0-findings.md`, spike 2: with Location off, RSSI works but the SSID and link rate are denied (error 5).
- The visual spec is `docs/design/mockups/Wifi.dc.html`. Its sample copy sets the tone.

**Builds on:** `main` at `8c6cc55` (M3 merged). Execute on a new branch, `feat/m4-wifi`. These earlier rulings bind here:
- M0+M1 T6: `WifiLink` returns `Ok` with `ssid`/`link_mbps` as `None` when only RSSI is readable.
- M2 preflight: `WifiUnavailable::NotConnected` exists. A disconnected adapter is not `NoAdapter`.
- M3 Task 6: `ScanError::NetworkChanged`'s copy is reused for a Wi-Fi scan that outlives its network.
- Every implementer runs clippy with `-D warnings`.
- Stage explicit paths only, never `.superpowers/`.

**Shared files (merge points).** M4 may edit earlier milestones' files only here:
- `crates/netscope-core/src/lib.rs`: `pub mod wifi;`.
- `crates/netscope-core/src/net/link.rs`: the WLAN plumbing moves out to `wifi/win.rs` (Task 2). The public API and behaviour of `WinLinkReader` stay the same, and its tests move with the code. `WifiUnavailable` gains `Serialize` and a `cfg_attr` specta derive.
- `crates/netscope-core/src/diagnose/evidence.rs`: `WIFI_SLOW_BELOW` becomes `crate::wifi::WEAK_BELOW_DBM as f64`, so the screen and the verdict share one threshold.
- `crates/netscope-core/src/store/{mod.rs,migrations.rs,writer.rs,rollup.rs}`:
  - V5 after V4. M3's `user_version == 4` assertion becomes 5.
  - `WriterJob::Wifi(WifiJob)` and `StoreWriter::wifi_job`.
  - Two `DELETE`s in `prune`.
- `crates/netscope-core/Cargo.toml` (the `windows` features).
- `src-tauri/src/{lib.rs,state.rs}`: `mod wifi;`, both `collect_commands!` lists, and `pub wifi: WifiService`.
- `ui/src/routes.tsx`, `ui/src/ipc/events.ts`, `ui/src/test/{fixtures.ts,tauriMock.ts}`, `ui/e2e/{mock-ipc.ts,smoke.spec.ts}`.
- `ui/src/ipc/bindings.ts`: regenerate it with `cargo test -p netscope-app export_bindings_file -- --ignored`. Never hand-edit it.

## Global Constraints

- Windows 11, normal user. Nothing may need admin rights, a driver or packet capture.
- Build and test from PowerShell, with `$env:CARGO_TARGET_DIR = "D:\cargo-target\netscope"`. pnpm only, at `E:/pnpm/bin/pnpm`. Never launch the app or open `%APPDATA%\NetScope` from a test or an agent.
- **The WLAN calls** follow the spec: `WlanOpenHandle` → enumerate interfaces → `WlanQueryInterface` (current connection, RSSI, link rate) → `WlanScan` + `WlanGetNetworkBssList` (neighbours).
- **Location gate:**
  - When the BSS list (or `WlanScan`) returns **error 5**, the result is `WifiUnavailable::LocationOff`.
  - The UI shows the Location notice with a button that opens **`ms-settings:privacy-location`**.
  - It re-checks when the window regains focus.
  - The current-connection info (at least the RSSI) still shows without Location.
- **Channel map:** BSS entries are grouped by channel and band. Channel width comes from the HT/VHT/HE IEs.
- **Channel advice:**
  - On 2.4 GHz, pick the least crowded of **1/6/11**, weighted by neighbour RSSI.
  - On 5 GHz, any channel with no strong neighbour within its width is fine.
  - The advice is text only. NetScope never changes router settings.
- **WPS** on/off comes from the WPS vendor IE in each beacon. It is stored for M6's Security screen; M4 shows nothing about it.
- **Storage:** `wifi_scans` keeps **7 days**.
- **Unavailable copy** (§5.13): "Wi-Fi service is off" and "No Wi-Fi adapter". On Ethernet the screen explains that Wi-Fi isn't in use.
- Nothing leaves the PC. Logs never contain SSIDs or BSSIDs: counts, durations and error codes only. `WifiJob`'s `Debug` prints only the variant name.
- UI rules:
  - No component library and no chart library. The channel chart is plain elements.
  - TanStack Query is the only store.
  - Status is always text plus colour.
  - Theme tokens only (`var(--token)`).
- Copy is calm, plain and specific, with no alarm and no emoji. Signal values use U+2212 for minus ("−48 dBm"), as the Diagnose screen does.
- Before each commit:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `pnpm -C ui typecheck && pnpm -C ui test`
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage explicit paths only.

**Plan-level decisions** (made here, consistent with the spec):

- **Wi-Fi works on every network profile.** The spec gates sweeps, enrichment, port checks and security checks to Home. Reading this PC's own radio is none of those, so the Wi-Fi screen works on Not mine and Unknown networks too.
- **No background scans.** Scans run only:
  - when the Wi-Fi screen opens and the stored scan is missing or older than **60 s**
  - on Rescan (`R`)
  - when Location turns back on
  
  This keeps the radio quiet and spares Location-off users repeated errors. (M6 triggers its own scan for WPS.)
- **Which scan is shown.** The latest stored scan for the current `network_id`. With no current network (an adapter that isn't joined to anything), the scan is held in memory only and never stored.
- **Your network.**
  - A scan run stores `your_ssid` and `your_bssid` as read right after the scan. When Location is off later, the stored scan still knows which rows were yours.
  - A BSS is yours when its SSID equals `your_ssid`. When `your_ssid` is unknown, only the BSS whose BSSID equals `your_bssid` is yours.
- **Frequencies.**
  - `ulChCenterFrequency` is in kHz; divide by 1000 for MHz.
  - Band: 2400–2500 MHz → 2.4 GHz; 5150–5895 → 5 GHz; 5925–7125 → 6 GHz. Anything else is dropped.
  - Channel: 2484 → 14. On 2.4 GHz, (MHz − 2407) / 5. On 5 GHz, (MHz − 5000) / 5. On 6 GHz, (MHz − 5950) / 5.
- **6 GHz** networks appear in the table, but the chart, the band switch and the advice cover 2.4 and 5 GHz only. That is what the spec names.
- **Occupied range.** Each BSS has `center_mhz` and `width_mhz`. Its range is `center ± width/2` MHz. Two BSSs overlap when their ranges intersect over more than 0 MHz.
  - 2.4 GHz channels 1 and 6 do not overlap.
  - Channels 1 and 4 overlap by 5 MHz.
- **IE parsing** (`ies` are the raw bytes, `cap` is `usCapabilityInformation`):
  - **Walking the IEs.** Repeat: read `id`, `len`; stop if `pos + 2 + len > ies.len()`. Element 255 is an extension; its first data byte is the extension ID.
  - **Defaults.** Width 20 MHz, `center_mhz` = the primary frequency.
  - **HT Operation (61).**
    - `data[1] & 0x03` is the secondary-channel offset: 1 = above, 3 = below.
    - `data[1] & 0x04` set means "any width".
    - When both hold: width 40, center = primary ± 10 MHz.
  - **VHT Operation (192), 5 GHz only.** `data[0]` is the width, `data[1]` is CCFS0, `data[2]` is CCFS1.
    - Width 1 with CCFS1 = 0 → 80 MHz at CCFS0.
    - Width 1 with |CCFS1 − CCFS0| = 8 → 160 MHz at CCFS1.
    - Width 1 otherwise (80+80) → 80 at CCFS0.
    - Width 2 → 160 at CCFS0.
    - Width 3 → 80 at CCFS0.
    - Width 0 keeps the HT result.
    - Center MHz = 5000 + 5 × CCFS.
  - **HE Operation (255, ext 36), 6 GHz only.**
    - After the ext byte come 3 bytes of parameters (little-endian), then 1 byte BSS colour and 2 bytes basic MCS.
    - Then 3 VHT bytes if bit 14 is set, then 1 byte if bit 15 is set.
    - Then, if bit 17 is set, the 5-byte 6 GHz info: primary channel, control, CCFS0, CCFS1, minimum rate.
    - `control & 0x03` gives the width: 0 = 20, 1 = 40, 2 = 80, 3 = 160 (at CCFS1 when it is non-zero, else CCFS0).
    - Center MHz = 5950 + 5 × CCFS.
  - **RSN (48)** AKM suites with OUI 00-0F-AC:
    - Any of types 1, 3, 5, 11, 12, 13 → `Enterprise`.
    - SAE (8 or 9) together with PSK (2, 4 or 6) → `Wpa2Wpa3`.
    - SAE only → `Wpa3`.
    - PSK only → `Wpa2`.
    - OWE (18) → `Owe`.
    - An RSN element that is present but truncated → `Wpa2`.
  - **Vendor element (221).**
    - OUI 00:50:F2 type 1 → WPA (used only when there is no RSN).
    - OUI 00:50:F2 type 4 → `wps = true`.
  - **Neither RSN nor WPA:** `cap & 0x0010` set → `Wep`, else `Open`.
- **SSID.**
  - An empty SSID, or one that is all zero bytes, is hidden (`None`).
  - Otherwise decode it with UTF-8 lossy and pass it through `discover::clean_name`. If nothing is left, the SSID is hidden.
- **Signal quality** (`signal_quality`):
  - ≥ −50 Excellent
  - ≥ −67 Good
  - ≥ −75 Fair
  - below −75 (`WEAK_BELOW_DBM = -75`) Weak
- **Advice weighting:**
  - Neighbour weight is 1.0 at ≥ −60 dBm, 0.5 at ≥ −75, and 0.2 below that.
  - Overlap fraction = the MHz of overlap with the candidate's range ÷ the candidate's width.
  - A candidate's score is the sum of weight × fraction over neighbour BSSs (not yours) on that band.
  - "Strong" means ≥ −70 dBm.
  - A change is suggested only when `score(current) − score(best) ≥ 1.0`.
  - Ties prefer the current channel, then the lower channel.
- **2.4 GHz advice:**
  - Candidates 1, 6, 11, each a 20 MHz range.
  - The current channel is the primary of your strongest 2.4 GHz BSS, scored as a 20 MHz range.
- **5 GHz advice:**
  - The current range is your strongest 5 GHz BSS's.
  - Quiet = no strong neighbour overlaps it.
  - When it is not quiet, the candidates are the non-DFS blocks of your width:
    - 20 MHz: 36, 40, 44, 48, 149, 153, 157, 161, 165
    - 40 MHz: 36–40, 44–48, 149–153, 157–161
    - 80 MHz or more: 36–48, 149–161
    
    A candidate is named by its lowest channel.
- **Chart channels:**
  - 2.4 GHz: 1–13, plus 14 when any BSS uses it.
  - 5 GHz: every 20 MHz channel of each block that holds a BSS or your channel. The blocks are 36–48, 52–64, 100–144 and 149–165.
  - A bar counts BSSs by primary channel and splits yours from the others.
  - `best_channel` is the best candidate whenever it differs from your channel, even when no change is suggested, as in the mockup's "Best" tag.
- **Network rows** group BSSs by SSID. Hidden BSSs are never grouped.
  - A group's signal, BSSID, width and security come from its strongest BSS. Its channels and bands are the distinct values, ascending.
  - Yours sorts first, the rest by signal, strongest first.
  - The table shows the **5** strongest, with "Show all <n>".
- **Weak-signal spells** come from the monitor's samples (`kind = 'wifi_rssi'`, `ok = 1`, value not null) in the last **24 h**.
  - A spell is a run of values below −75 where consecutive samples are at most **15 s** apart.
  - It counts when it lasts at least **3 min**.
  - The event carries the start, the length in minutes, and the worst (lowest) dBm.
- **Mockup items not built:**
  - "Open log" and "Add to report": the Monitor log and Reports are M5.
  - "Investigate": there is no Wi-Fi drill-down in v1.
  - The sidebar's "ch 149" badge: M8 polish.
  - The router's brand in copy: OUI names are too raw. Copy says "your router".
- **Deferred:** Overview's "Not used (wired)" Wi-Fi row (spec §7) needs the monitor to report wired. It is listed in "After this plan" for M8. The Wi-Fi screen's wired explanation is built here.

## Review Focus

1. **The user turns Location on in Windows Settings and alt-tabs back.** Expected: the gate disappears and a fresh scan runs, without a restart. Test: Task 6, `gate_recovers_when_the_window_regains_focus`.
2. **A mesh or dual-band router:** one SSID on several BSSIDs across both bands. Expected: one "(you)" row; each band's chart counts you; each band's advice uses your strongest BSS on that band. Test: Task 3, `dual_band_and_mesh_bssids_group_into_one_row_marked_yours`.
3. **A buggy access point sends a truncated or oversized IE.** Expected: parsing stops safely at 20 MHz and the scan still lists the network. Test: Task 1, `truncated_ies_fall_back_to_20_mhz_without_panicking`.
4. **SSIDs with odd bytes** (empty, all zeros, control or bidi characters, invalid UTF-8). Expected: "(hidden network)" or clean text, never broken layout. Test: Task 1, `ssid_bytes_are_cleaned_and_empty_means_hidden`.
5. **The laptop changes networks while a scan runs.** Expected: the scan is not stored under either network, and the user sees the network-changed sentence. Test: Task 5, `scan_results_are_dropped_if_the_network_changed`.

---

## File map

```
crates/netscope-core/src/wifi/mod.rs        Band, Security, Bss, CurrentLink, LocationState, SignalQuality, WifiApi, signal_quality, band_of_mhz, channel_of_mhz, WEAK_BELOW_DBM
crates/netscope-core/src/wifi/ie.rs         IeFacts, parse_ies, ssid_from_bytes
crates/netscope-core/src/wifi/win.rs        WlanSession (moved from net/link.rs), WinWifi, open_location_settings
crates/netscope-core/src/wifi/analyze.rs    Yours, NetworkGroup, NeighbourWord, ChannelBar, BandView, Advice, AdviceStatus, analyze
crates/netscope-core/src/wifi/fake.rs       FakeWifi, test_bss (pub, reused by app tests)
crates/netscope-core/src/store/migrations.rs + V5 wifi_scan_runs, wifi_scans
crates/netscope-core/src/store/wifi_write.rs ScanRun, WifiJob + apply()
crates/netscope-core/src/store/wifi_read.rs  StoredScan, WifiEvent, ReadPool::{latest_wifi_scan, wifi_events}
src-tauri/src/wifi.rs                        WifiService, WifiDeps, WifiView, commands
ui/src/screens/Wifi.tsx (+ .module.css), ui/src/screens/wifiFormat.ts
ui/src/components/ChannelChart.tsx (+ .module.css)
ui/src/ipc/wifi.ts, ui/src/test/wifi.test.tsx, ui/src/test/wifiFormat.test.ts
docs/superpowers/spikes/m4-acceptance.md
```

---

### Task 1: Wi-Fi types, frequency maths and IE parsing

**Files:**
- Create: `crates/netscope-core/src/wifi/{mod.rs,ie.rs,fake.rs}`
- Modify:
  - `crates/netscope-core/src/lib.rs` (`pub mod wifi;`)
  - `crates/netscope-core/src/net/link.rs` (`WifiUnavailable` derives `Serialize` + specta)
  - `crates/netscope-core/src/diagnose/evidence.rs` (`WIFI_SLOW_BELOW` from `WEAK_BELOW_DBM`)
  - `crates/netscope-core/src/discover/mod.rs` (only if `clean_name` needs widening to `pub(crate)`)

**Interfaces:**
- Consumes: `discover::clean_name`, `discover::mac::format_mac`, `net::link::WifiUnavailable`.
- Produces (every DTO derives `Debug, Clone, PartialEq, Serialize` + `cfg_attr(feature = "specta", derive(specta::Type))`; the enums are also `Copy, Eq`):
  - `pub enum Band { Ghz24, Ghz5, Ghz6 }`
  - `pub enum Security { Open, Owe, Wep, Wpa, Wpa2, Wpa3, Wpa2Wpa3, Enterprise }`, with `as_str()` for storage: `"open" "owe" "wep" "wpa" "wpa2" "wpa3" "wpa2wpa3" "enterprise"`, plus `parse`.
  - `Band::as_str()`: `"2.4" "5" "6"`, plus `parse`.
  - `pub struct Bss`, with fields:
    - `ssid: Option<String>`
    - `bssid: String` (uppercase with colons)
    - `channel: u16`, `band: Band`
    - `center_mhz: u32`, `width_mhz: u16`
    - `rssi_dbm: i32`
    - `security: Security`, `wps: bool`
  - `pub struct CurrentLink { pub ssid: Option<String>, pub bssid: Option<String>, pub rssi_dbm: i32, pub link_mbps: Option<u32>, pub channel: Option<u16>, pub band: Option<Band> }`
  - `pub enum LocationState { On, Off, Unknown }`
  - `pub enum SignalQuality { Excellent, Good, Fair, Weak }` and `pub fn signal_quality(rssi_dbm: i32) -> SignalQuality`
  - `pub const WEAK_BELOW_DBM: i32 = -75;`
  - `pub fn band_of_mhz(mhz: u32) -> Option<Band>` and `pub fn channel_of_mhz(mhz: u32) -> Option<u16>`
  - `pub fn range_mhz(b: &Bss) -> (u32, u32)` and `pub fn overlap_mhz(a: (u32, u32), b: (u32, u32)) -> u32`
  - `pub trait WifiApi: Send + Sync + 'static`, with:
    - `fn current(&self) -> Result<CurrentLink, WifiUnavailable>`
    - `fn bss_list(&self, scan_first: bool, wait: Duration) -> Result<Vec<Bss>, WifiUnavailable>`. With `scan_first` false it returns Windows' cached list. That is cheap and is how the app checks Location without using the radio.
  - `ie.rs`:
    - `pub struct IeFacts { pub center_mhz: u32, pub width_mhz: u16, pub security: Security, pub wps: bool }`
    - `pub fn parse_ies(ies: &[u8], cap: u16, primary_mhz: u32, band: Band) -> IeFacts`
    - `pub fn ssid_from_bytes(b: &[u8]) -> Option<String>`
  - `fake.rs`:
    - `pub struct FakeWifi`, with builder methods:
      - `current(Result<CurrentLink, WifiUnavailable>)`
      - `networks(Vec<Bss>)`
      - `location_off()` (every `bss_list` call returns `Err(LocationOff)`)
      - `location_on()`
      - `scan_delay(Duration)`
    - Plus `scan_calls() -> usize`.
  - `pub const SCAN_WAIT: Duration = Duration::from_secs(4);` in `mod.rs`, so the app and non-Windows test builds can name it.
    - `pub fn test_bss(ssid: Option<&str>, bssid: &str, channel: u16, rssi_dbm: i32) -> Bss`: the band and 20 MHz center follow from the channel (≤ 14 → 2.4 GHz), and security is `Wpa2`. Add `.with_width(width_mhz, center_mhz)` on `Bss` for tests.

- [ ] **Step 1: Write the failing tests** (each file's `mod tests`; IE bytes are built inline).

```rust
#[test] fn frequencies_map_to_band_and_channel()   // 2412→(Ghz24,1) 2437→6 2484→14 5180→(Ghz5,36) 5745→149 5955→(Ghz6,1) 3000→None
#[test] fn signal_quality_thresholds()             // -50 Excellent, -51 Good, -67 Good, -68 Fair, -75 Fair, -76 Weak
#[test] fn ranges_overlap_only_when_they_share_spectrum() // ch1 vs ch6 → 0; ch1 vs ch4 → 5; 36/80 (center 5210) vs 44/20 → 20
#[test] fn ht_operation_sets_40_mhz_above_or_below() // [61,22, 6,0x05,…] at 2437 → width 40, center 2447; offset 3 → 2427; offset 1 without 0x04 → 20
#[test] fn vht_operation_sets_80_and_160()          // width 1, ccfs0 42, ccfs1 0 → 80 @ 5210; width 1, 42/50 → 160 @ 5250; on 2.4 GHz ignored
#[test] fn he_operation_sets_6_ghz_width()          // params bit 17, control 2, ccfs0 7 → 80 @ 5985
#[test] fn rsn_akm_suites_map_to_security()         // PSK→Wpa2, SAE→Wpa3, PSK+SAE→Wpa2Wpa3, 802.1X→Enterprise, OWE→Owe
#[test] fn wpa_vendor_ie_wep_bit_and_open()         // vendor 00:50:F2/1 → Wpa; cap 0x0010 only → Wep; nothing → Open
#[test] fn wps_vendor_ie_is_detected()              // 00:50:F2/4 → wps true
#[test] fn truncated_ies_fall_back_to_20_mhz_without_panicking() // HT len 200 with 5 bytes left; RSN cut mid-suite → Wpa2; empty slice → defaults
#[test] fn ssid_bytes_are_cleaned_and_empty_means_hidden() // b"" and [0;8] → None; b"Home\u{202E}Net" → "HomeNet"; [0xFF,b'A'] → "\u{FFFD}A"
#[test] fn fake_wifi_location_off_refuses_every_list()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core wifi::` gives compile errors (the module is missing).
- [ ] **Step 3: Implement** `mod.rs`, `ie.rs` and `fake.rs` following the plan-level decisions. `WifiUnavailable` gets `#[derive(Serialize)]` and the specta `cfg_attr`. `evidence.rs` sets `const WIFI_SLOW_BELOW: f64 = crate::wifi::WEAK_BELOW_DBM as f64;`.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` passes: the 12 new tests, with all M1–M3 tests still green. Clippy is clean.
- [ ] **Step 5: Commit.** `feat(core): Wi-Fi types, channel maths and beacon IE parsing`

---

### Task 2: WLAN implementation and the Location settings link

**Files:**
- Create: `crates/netscope-core/src/wifi/win.rs`
- Modify:
  - `crates/netscope-core/src/net/link.rs`: remove `WlanHandle`, `WlanMem`, `fits`, `query` and `pick_wlan`; `WinLinkReader::wifi()` now opens a `WlanSession`. Keep `default_route_row` and `bytes_total` here.
  - `crates/netscope-core/src/wifi/mod.rs` (`#[cfg(windows)] mod win; pub use win::{WinWifi, open_location_settings};`)
  - `crates/netscope-core/Cargo.toml` (`windows` features `+ "Win32_UI_Shell", "Win32_UI_WindowsAndMessaging"`)

**Interfaces:**
- Consumes: Task 1 types and `parse_ies` / `ssid_from_bytes`; `net::link::default_route_row` (make it `pub(crate)`).
- Produces:
  - `pub(crate) struct WlanSession`, which owns the handle and the chosen interface GUID.
    - `open_connected() -> Result<WlanSession, WifiUnavailable>` keeps M1's rules exactly: service not active (1062) → `ServiceStopped`; open or enumerate failing → `NoAdapter`; no connected interface → `NotConnected` when an adapter exists, else `NoAdapter`; prefer the default-route interface.
    - `open_any()` uses a connected interface first, else the first interface. Scans use it.
    - `query::<T>(opcode)`, as before.
  - `pub struct WinWifi;` implementing `WifiApi`:
    - **`current()`** uses `open_connected()`:
      - RSSI from `wlan_intf_opcode_rssi`. On failure → `LocationOff`, as M1 did.
      - SSID, BSSID and link rate from `wlan_intf_opcode_current_connection`. When it is denied, these are `None`.
      - The channel from `wlan_intf_opcode_channel_number`, `None` on failure.
      - The band from the cached BSS list entry whose BSSID matches. With no match: channel ≤ 14 → `Ghz24`, else `Ghz5`.
    - **`bss_list(scan_first, wait)`** uses `open_any()`:
      1. When `scan_first` is set: register for ACM notifications (`WlanRegisterNotification`, source `WLAN_NOTIFICATION_SOURCE_ACM`), call `WlanScan`, then wait up to `wait` for `scan_complete` or `scan_fail` on that interface. If registration fails, sleep for `wait` instead.
      2. `WlanGetNetworkBssList(.., None, dot11_BSS_type_any, false, ..)`.
      3. Error 5 from either call → `LocationOff`.
      4. Every entry with a known band becomes a `Bss` through `parse_ies`.
    - The callback context is a boxed `SyncSender`. Order on the way out: unregister (source NONE), then close the handle, then drop the box.
    - The IE slice is `entry_ptr as *const u8 + ulIeOffset`, length `ulIeSize`. Use it only when it lies inside the list's `dwTotalSize`; otherwise use an empty slice.
  - `pub fn open_location_settings() -> Result<(), WinApiError>`: `ShellExecuteW(None, "open", "ms-settings:privacy-location", None, None, SW_SHOWNORMAL)`. A result ≤ 32 is `WinApiError { call: "ShellExecuteW", code }`. The URI is a constant; nothing from the UI reaches this call.
  - `WinWifi` logs counts, durations and codes only.

- [ ] **Step 1: Move the existing tests with the code.** `wlan_buffers_must_hold_the_whole_type` and `wlan_on_the_default_route_wins` now live in `wifi/win.rs`. Add:

```rust
#[test] fn win_wifi_is_send_sync()
#[test] fn ie_slice_outside_the_list_is_ignored()   // pub(crate) fn ie_slice(total: u32, entry_off: usize, ie_off: u32, ie_size: u32) -> Option<Range<usize>>; past the end → None
#[cfg(feature = "live")] #[test] fn live_wifi_reads_the_current_link()             // Ok with rssi in -100..=-20, or Err(NoAdapter|NotConnected) printed
#[cfg(feature = "live")] #[test] fn live_wifi_scan_returns_networks_or_location_off() // bss_list(true, SCAN_WAIT) under 6 s → Ok(non-empty) or Err(LocationOff)
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core wifi::win` gives compile errors.
- [ ] **Step 3: Implement** `win.rs`. Then cut `link.rs` over to `WlanSession` with no change in behaviour.
- [ ] **Step 4: Run to verify they pass.**
  - `cargo test -p netscope-core` is all green, including M1's link tests and M2's live-diagnosis tests.
  - Run the live tests once on the dev PC: `cargo test -p netscope-core --features live -- live_wifi`. Record whether Location was on and what each test returned.
- [ ] **Step 5: Commit.** `feat(core): WLAN scan and current link with a shared WLAN session`

---

### Task 3: Analysis: network rows, channel bars and advice

**Files:**
- Create: `crates/netscope-core/src/wifi/analyze.rs`

**Interfaces:**
- Consumes: Task 1 types, `range_mhz`, `overlap_mhz`.
- Produces (DTOs as in Task 1):
  - `pub struct Yours { pub ssid: Option<String>, pub bssid: Option<String> }` and `fn is_yours(&self, b: &Bss) -> bool`.
  - `pub enum NeighbourWord { Connected, StrongNeighbour, Neighbour, WeakNeighbour }`.
  - `pub struct NetworkGroup`, with fields:
    - `name: Option<String>` (`None` = hidden)
    - `yours: bool`
    - `strongest: Bss`
    - `channels: Vec<u16>`, `bands: Vec<Band>`, `widths: Vec<u16>`
    - `bss_count: u32`
    - `word: NeighbourWord`
    - `note: String`
  - `pub struct ChannelBar { pub channel: u16, pub yours: u32, pub others: u32 }`.
  - `pub enum AdviceStatus { NoChange, ChangeSuggested, NoData }` and `pub struct Advice { pub status: AdviceStatus, pub text: String, pub how: Option<String>, pub note: Option<String> }`.
  - `pub struct BandView { pub band: Band, pub bars: Vec<ChannelBar>, pub your_channel: Option<u16>, pub overlaps: u32, pub best_channel: Option<u16>, pub advice: Advice }`. `overlaps` counts the neighbour BSSs whose range overlaps your strongest BSS on this band.
  - `pub struct Analysis { pub networks: Vec<NetworkGroup>, pub bands: Vec<BandView> }`. `bands` is always `[Ghz24, Ghz5]`.
  - `pub fn analyze(bss: &[Bss], yours: &Yours, connected_band: Option<Band>) -> Analysis`.

**Words:**
- Yours → `Connected`.
- Overlaps one of your BSSs and ≥ −70 → `StrongNeighbour`.
- Below −75 → `WeakNeighbour`.
- Otherwise → `Neighbour`.

**Notes (exact copy):**
- Yours: "Your network." When `connected_band` and your channel on it are known: "Your network. This PC is connected on channel {ch}, {band}."
- A neighbour that overlaps your BSS on channel {ch}:
  - "Overlaps your channel {ch} and adds interference."
  - When it is Weak: "Overlaps your channel {ch}, but its signal is weak here."
- Same band, no overlap: "Doesn't overlap your channel {ch}."
- You have no BSS on its band: "Your network doesn't use {band}, so it doesn't affect you."
- Nothing is yours: "Signal {rssi} dBm on channel {ch}."
- Hidden rows prefix "The name is not broadcast. ".
- `{band}` is "2.4 GHz", "5 GHz" or "6 GHz". `{rssi}` uses U+2212.

**Advice (exact copy):**
- **NoData** (no BSS on the band): "Scan for nearby networks to get a channel suggestion."
- **Not on this band** (NoChange): "Your network doesn't use {band} here, so there's nothing to change."
- **2.4 GHz change:** "Move your 2.4 GHz network from channel {cur} ({n}) to channel {best} ({m})."
  - `{n}`/`{m}` count the neighbour BSSs overlapping that channel's 20 MHz range: "none nearby", "1 nearby network" or "{k} nearby networks".
  - how: "In your router's settings, open the wireless settings, set the 2.4 GHz channel to {best} and save. Devices reconnect in a few seconds."
- **2.4 GHz no change:**
  - When `cur == best`: "Your 2.4 GHz network is on the least crowded channel."
  - Otherwise: "Your 2.4 GHz channel is fine. No other channel is clearly quieter."
- **5 GHz quiet:** "Your 5 GHz network is on a quiet channel."
- **5 GHz change:** "Your 5 GHz network overlaps {k} strong nearby network(s) on channel {cur}. Channel {best} is quieter."
  - Use "network" when k = 1, else "networks".
  - how: "In your router's settings, set the 5 GHz channel to {best} and save. Devices reconnect in a few seconds."
- **5 GHz busy but nothing better:** "Your 5 GHz network shares its channel, but no quieter channel is nearby."
- **The `note` on the 5 GHz view:**
  - When `connected_band` is 5 GHz: "This PC is already on 5 GHz, the faster band."
  - When it is 2.4 GHz and you have a 5 GHz BSS: "This PC is on 2.4 GHz. Your router also offers 5 GHz, which is faster when you're close to it."
  - Otherwise `None`.

- [ ] **Step 1: Write the failing tests** (`test_bss` inputs; assert exact strings).

```rust
#[test] fn bars_for_2_4_ghz_cover_1_to_13_and_split_yours()     // you on 6, two others on 6, one on 1 → bar 6 {yours 1, others 2}, 13 bars
#[test] fn channel_14_appears_only_when_used()
#[test] fn five_ghz_bars_show_only_blocks_in_use()              // BSS on 36 and 149 → 36,40,44,48,149,153,157,161,165
#[test] fn advice_moves_2_4_ghz_to_the_quietest_of_1_6_11()     // you 6 @-50; four on 6 @-55; one on 1 @-80 → "Move your 2.4 GHz network from channel 6 (4 nearby networks) to channel 11 (none nearby)."
#[test] fn small_differences_do_not_suggest_a_change()          // you 1; one on 1 @-80 → NoChange "Your 2.4 GHz channel is fine. No other channel is clearly quieter.", best_channel Some(6)
#[test] fn weighting_prefers_weak_neighbours_over_strong_ones()  // you 6 + two on 6 @-55; three on 1 @-85; one on 11 @-50 → best 1
#[test] fn partial_overlap_counts_by_fraction()                  // neighbour on 4 @-50 scores 0.5 against candidate 6 (10 of 20 MHz)
#[test] fn five_ghz_quiet_channel_needs_no_change()             // you 149/80 (center 5775); one on 36 @-60; connected 5 → NoChange + note "This PC is already on 5 GHz, the faster band."
#[test] fn five_ghz_strong_overlap_suggests_the_other_block()   // you 36/80 (5210); 40/80 @-55; 44/40 @-60 → "…overlaps 2 strong nearby networks on channel 36. Channel 149 is quieter."
#[test] fn connected_on_2_4_with_a_5_ghz_bss_gets_a_band_note()
#[test] fn no_scan_means_no_data_advice()
#[test] fn dual_band_and_mesh_bssids_group_into_one_row_marked_yours() // "Home" on 6, 149 and a mesh node on 149 → one group, channels [6,149], bands [Ghz24,Ghz5], bss_count 3; bars count you in both bands
#[test] fn hidden_networks_are_never_grouped_together()
#[test] fn groups_sort_yours_first_then_by_signal()
#[test] fn neighbour_words_and_notes()                          // exact notes for overlap, weak overlap, clear, other band, hidden prefix
#[test] fn unknown_yours_marks_nothing_and_notes_signal()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core wifi::analyze` fails to compile.
- [ ] **Step 3: Implement** `analyze` as specified. Keep the scoring in one private `score(range, neighbours) -> f64` used by both bands.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core wifi::` passes. Clippy is clean.
- [ ] **Step 5: Commit.** `feat(core): channel map, network grouping and channel advice`

---

### Task 4: Scan storage (schema V5, writes, reads, retention)

**Files:**
- Create: `crates/netscope-core/src/store/{wifi_write.rs,wifi_read.rs}`
- Modify:
  - `crates/netscope-core/src/store/mod.rs` (modules and re-exports)
  - `crates/netscope-core/src/store/migrations.rs` (V5, plus M3's version assertion 4 → 5)
  - `crates/netscope-core/src/store/writer.rs` (`WriterJob::Wifi`, its `run_job` arm, `StoreWriter::wifi_job`)
  - `crates/netscope-core/src/store/rollup.rs` (`prune` deletes Wi-Fi rows older than `SAMPLE_RETENTION_MS`)

**Interfaces:**
- Consumes: Task 1 `Bss`, `Band::parse`, `Security::parse`; `SampleKind::WifiRssi.as_str()`; `WEAK_BELOW_DBM`.
- Produces:
  - V5:

    ```sql
    CREATE TABLE wifi_scan_runs(network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL, duration_ms INTEGER NOT NULL,
      your_ssid TEXT, your_bssid TEXT, PRIMARY KEY(network_id, ts_ms)) WITHOUT ROWID;
    CREATE TABLE wifi_scans(network_id TEXT NOT NULL, ts_ms INTEGER NOT NULL, bssid TEXT NOT NULL, ssid TEXT,
      channel INTEGER NOT NULL, band TEXT NOT NULL, center_mhz INTEGER NOT NULL, width_mhz INTEGER NOT NULL,
      rssi INTEGER NOT NULL, security TEXT NOT NULL, wps INTEGER NOT NULL,
      PRIMARY KEY(network_id, ts_ms, bssid)) WITHOUT ROWID;
    ```

  - `pub struct ScanRun { pub ts_ms: i64, pub duration_ms: u32, pub your_ssid: Option<String>, pub your_bssid: Option<String> }`.
  - `pub enum WifiJob { RecordScan { network_id: String, run: ScanRun, bss: Vec<Bss> } }`. `Debug` prints only the variant name. One transaction per job. A duplicate BSSID within one scan keeps the strongest.
  - `pub struct StoredScan { pub run: ScanRun, pub bss: Vec<Bss> }`.
  - `pub enum WifiEvent { ScanComplete { ts_ms: i64, networks: u32, duration_ms: u32 }, WeakSignal { start_ms: i64, minutes: u32, worst_dbm: i32 } }`, serialized with `#[serde(tag = "kind")]`.
    - `networks` counts distinct SSIDs, with each hidden BSS counted separately. It matches the screen's "18 networks nearby".
  - `pub async fn ReadPool::latest_wifi_scan(&self, network_id: &str) -> Result<Option<StoredScan>, StoreError>`.
  - `pub async fn ReadPool::wifi_events(&self, network_id: &str, now_ms: i64) -> Result<Vec<WifiEvent>, StoreError>`: the last 24 h of scan runs and weak spells, newest first, at most **20**.

- [ ] **Step 1: Write the failing tests** (in-memory or tempfile store, as M3's device store tests do).

```rust
#[test] fn migration_v5_adds_wifi_tables_and_keeps_v4_rows()
#[test] fn recorded_scan_reads_back_as_the_latest()          // two runs → latest returns the newer, bss round-trip equal (ssid None kept)
#[test] fn latest_scan_is_per_network()
#[test] fn duplicate_bssid_in_one_scan_keeps_the_strongest()
#[test] fn scan_events_count_networks_not_bssids()           // 3 BSS "Home" + 2 hidden + 1 "Flat" → networks 4
#[test] fn weak_spell_needs_three_minutes_below_minus_75()   // 5 s samples: 4 min at -79..-77 → one WeakSignal { minutes 4, worst -79 }; 2 min → none
#[test] fn a_gap_over_15_s_splits_a_spell()
#[test] fn events_cover_24_hours_newest_first_capped_at_20()
#[test] fn wifi_rows_older_than_7_days_are_pruned()
#[test] fn wifi_job_debug_hides_ssids()                      // format!("{job:?}") == "RecordScan"
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core store::` fails to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` passes. Clippy is clean.
- [ ] **Step 5: Commit.** `feat(core): Wi-Fi scan storage (schema v5) with weak-signal events`

---

### Task 5: Wi-Fi service and commands

**Files:**
- Create: `src-tauri/src/wifi.rs`
- Modify:
  - `src-tauri/src/lib.rs` (`mod wifi;` and the three commands in both `collect_commands!` lists)
  - `src-tauri/src/state.rs` (`pub wifi: WifiService`, built with the real deps)
  - `ui/src/ipc/bindings.ts` (regenerated)

**Interfaces:**
- Consumes:
  - Tasks 1–4.
  - `AppState::{current_network, reads, writer}`.
  - `SingleFlight` (as `diagnosis_run` uses it).
  - `net::iface::current_iface`.
  - `discover::ScanError::NetworkChanged` (its `Display` is the copy).
  - `NO_NETWORK_YET` is not used: the Wi-Fi screen works without a network.
- Produces:
  - `pub struct WifiDeps { pub api: Arc<dyn WifiApi>, pub iface: Arc<dyn Fn() -> Option<IfaceInfo> + Send + Sync> }` and `pub fn real_wifi_deps() -> WifiDeps`.
  - `pub struct WifiService`, with:
    - `new(deps)` and `set_deps(deps)` (tests)
    - a `SingleFlight<String>` for scans, keyed by network id (or `""`)
    - `unstored: Mutex<Option<StoredScan>>` for scans taken with no network
  - `pub struct ScanSummary { pub ts_ms: i64, pub duration_ms: u32, pub networks: u32 }`.
  - `pub struct WifiView`, with fields:
    - `link: Option<CurrentLink>`, `unavailable: Option<WifiUnavailable>`
    - `quality: Option<SignalQuality>`
    - `location: LocationState`
    - `wired: bool` (the current interface exists and isn't Wi-Fi)
    - `address: Option<String>` ("192.168.0.245/24 via 192.168.0.1", or without " via …" when there is no gateway)
    - `scan: Option<ScanSummary>`
    - `networks: Vec<NetworkGroup>`, `bands: Vec<BandView>`
    - `events: Vec<WifiEvent>`
  - `async fn build_view(state) -> Result<WifiView, String>`, all blocking calls on `spawn_blocking`:
    1. `api.current()`.
    2. Location from `api.bss_list(false, 0)`: `Ok` → On, `Err(LocationOff)` → Off, anything else → Unknown.
    3. The stored scan (or `unstored` when there is no network).
    4. `analyze(&scan.bss, &Yours { ssid: run.your_ssid, bssid: run.your_bssid }, link.band)`.
    5. `wifi_events`.
  - Commands (`*_impl` plus `#[tauri::command]` wrappers):
    - `get_wifi() -> Result<WifiView, String>`: never scans.
    - `scan_wifi() -> Result<WifiView, String>`: single-flight.
      1. Takes `network_id` at the start.
      2. Calls `bss_list(true, SCAN_WAIT)` and measures `duration_ms`.
      3. `Err(LocationOff)` or another `WifiUnavailable` → returns `build_view` (the view shows the state; that is not an error).
      4. `Ok` → reads `api.current()` for `your_ssid`/`your_bssid`.
      5. If `state.current_network()` still equals the start id → `wifi_job(RecordScan)` + `flush`. With no network → `unstored`. Changed → `Err(ScanError::NetworkChanged.to_string())`.
      6. Then returns `build_view`.
      Logs `wifi scan finished` with the count and duration only.
    - `open_location_settings() -> Result<(), String>`: calls core `open_location_settings`; on an error returns "Couldn't open Windows settings. Open Settings › Privacy & security › Location yourself."

- [ ] **Step 1: Write the failing tests** (the existing command-test `fixture()`, `set_deps` with `FakeWifi`, and a fixed iface closure).

```rust
#[tokio::test] async fn get_wifi_reads_the_link_without_scanning()        // scan_calls() == 0; quality Good for -60
#[tokio::test] async fn scan_stores_results_and_the_view_shows_them()     // networks grouped, scan summary, ScanComplete event
#[tokio::test] async fn location_off_is_a_view_state_not_an_error()       // location_off() → Ok(view.location == Off), nothing stored
#[tokio::test] async fn location_off_view_still_shows_the_last_scan()     // scan with location on, then location_off → view.scan Some, networks kept, yours from the stored run
#[tokio::test] async fn two_scans_at_once_share_one_radio_scan()          // scan_delay 200 ms, two concurrent scan_wifi → scan_calls()==1, equal views
#[tokio::test] async fn scan_results_are_dropped_if_the_network_changed() // switch current network during scan_delay → Err("The network changed during the scan, so its results were not saved."), no rows for either id
#[tokio::test] async fn scan_without_a_network_is_shown_but_not_stored()
#[tokio::test] async fn wired_pc_with_wifi_adapter_off_is_wired_and_not_connected() // iface is_wifi false; current Err(NotConnected) → wired true, unavailable NotConnected
#[tokio::test] async fn no_adapter_and_service_stopped_are_reported()
#[test] fn address_text_with_and_without_gateway()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-app` gives compile errors.
- [ ] **Step 3: Implement**, then regenerate the bindings (`cargo test -p netscope-app export_bindings_file -- --ignored`) and keep `pnpm -C ui typecheck` green.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-app` is all green. Clippy is clean.
- [ ] **Step 5: Commit.** `feat(app): Wi-Fi view, single-flight scans and the Location settings link`

---

### Task 6: Wi-Fi screen

**Files:**
- Create:
  - `ui/src/screens/Wifi.tsx` (+ `Wifi.module.css`) and `ui/src/screens/wifiFormat.ts`
  - `ui/src/components/ChannelChart.tsx` (+ `.module.css`)
  - `ui/src/ipc/wifi.ts`
  - `ui/src/test/wifi.test.tsx` and `ui/src/test/wifiFormat.test.ts`
- Modify:
  - `ui/src/routes.tsx`: `/wifi` renders `Wifi`; the placeholder filter excludes it.
  - `ui/src/ipc/events.ts`: `network-changed` also invalidates `['wifi']`.
  - `ui/src/test/fixtures.ts`: `wifiFixture(overrides?)` with the mockup's five networks, connected on 149 (5 GHz) and 6 (2.4 GHz).
  - `ui/src/test/tauriMock.ts`: default handlers for the three commands.

**Interfaces:**
- Consumes: Task 5 commands; the existing `Segmented`, `Button`, `Kbd`, `Inspector`, `StatusLabel`, `Banner`, `useHotkeys`, `useNetwork`.
- Produces (`ui/src/ipc/wifi.ts`):
  - `WIFI_KEYS = { view: ['wifi'] }`.
  - `useWifi()`: `get_wifi`, `refetchInterval: 5000` while the document is visible.
  - `useScanWifi()`: a mutation; on success `setQueryData(['wifi'], view)`.
  - `useOpenLocationSettings()`.
  - `useLocationRecheck(active: boolean)`: while `active`, window `focus` and `visibilitychange` (to visible) invalidate `['wifi']`.
- `wifiFormat.ts`:
  - `BAND_LABEL`: "2.4 GHz", "5 GHz", "6 GHz".
  - `SECURITY_LABEL`: Open "Open", Owe "Enhanced Open", Wep "WEP", Wpa "WPA", Wpa2 "WPA2", Wpa3 "WPA3", Wpa2Wpa3 "WPA2/WPA3", Enterprise "Enterprise".
  - `QUALITY`: Excellent and Good → `--ok`, Fair → `--warn`, Weak → `--bad`. The words are the variant names.
  - `WORD`: "Connected" `--ok`, "Strong neighbour" `--warn`, "Neighbour" `--muted`, "Weak neighbour" `--muted`.
  - `ADVICE_WORD`: "No change needed" `--ok`, "Change suggested" `--warn`, "No data" `--dim`.
  - `dbm(n)` gives "−48 dBm".
  - `overlapNote(n)`: 0 → "No nearby network overlaps it", 1 → "Overlaps with 1 nearby network", n → "Overlaps with {n} nearby networks".
  - `eventLine(e)`: "HH:MM:SS scan.complete 18 networks 2.1 s" or "HH:MM:SS wifi.weak −79 dBm 15 min".

The screen follows `Wifi.dc.html`:
- **Header:**
  - h1 "Wi-Fi".
  - `Segmented` "2.4 GHz" / "5 GHz", defaulting to `link.band` when it is 2.4 or 5, else 2.4 GHz.
  - "Location: On" or "Location: Off" (hidden when Unknown).
  - The primary "Rescan" button with `Kbd` "R". It reads "Scanning…" and is disabled while running, and is disabled while Location is Off.
- **Status line:**
  - "● Connected to {ssid} on this PC"; without an SSID, "● Connected to Wi-Fi on this PC"; otherwise "● Not connected to Wi-Fi".
  - Then " · {address}".
  - Then " · {n} networks nearby, last scan HH:MM", or " · Not scanned yet".
- **Location gate** (`location === 'Off'`), a `Banner` in `--warn`:
  - Title "Location is off".
  - Body "Windows 11 needs Location on to scan for networks." plus " Showing results from the last scan at HH:MM." when a scan exists.
  - Buttons "Open Windows settings" (`open_location_settings`) and "I turned it on" (refetch `get_wifi`). If the refetch still says Off, add the line: Location still looks off. Turn on "Let desktop apps access your location" in Windows settings, then come back.
  - `useLocationRecheck(true)` while the gate shows.
  - When `location` changes from Off to On, call `scan_wifi` once.
- **Unavailable states** replace the strip, chart and table:
  - `NoAdapter`: "No Wi-Fi adapter" + "This PC has no Wi-Fi adapter, so there is nothing to show here."
  - `ServiceStopped`: "Wi-Fi service is off" + "Windows' WLAN AutoConfig service isn't running. Turn Wi-Fi on in Windows settings, or start that service."
  - `wired` adds the line: "This PC is on a wired connection, so Wi-Fi isn't in use. Nearby networks still show when the Wi-Fi adapter is on."
- **Strip, three cells:**
  - "Your signal": `dbm` + "● {quality}".
  - "Your channel": "{ch} {band}" + `overlapNote(bandView.overlaps)`.
  - "Link speed": "{n} Mbps" + "This PC to the router".
  - An unknown value shows "–" with "Needs Location" (when Off) or "Not available".
- **Chart** (`ChannelChart`, for the selected band's `BandView`):
  - Heading "Networks per channel · {band}" and the legend "Your network" / "Neighbours".
  - Stacked bars: yours in `--s1`, others in `--muted`.
  - The y-axis max is `max(10, ceil(max/5)·5)`, with three labels (max, max/2, 0).
  - Tags "You" (`--s1`) under `your_channel` and "Best" (`--ok`) under `best_channel`.
  - Hover or focus shows a tooltip: "ch {c} · {t} networks", "you {y}", "neighbours {o}".
  - Each bar is focusable, with `aria-label` "Channel {c}: {t} networks, {y} yours".
- **Channel advisor:**
  - "● {ADVICE_WORD}", then `advice.text`, `advice.how`, `advice.note`.
  - "Copy router steps" `Kbd` "C" copies `advice.how`. It is disabled when `how` is null.
  - With Location Off and no scan, the text reads "Turn on Location to get a channel suggestion."
- **Nearby networks table:**
  - Sub "{k} strongest of {n} · ↑ ↓ to select", with a "Show all {n}" / "Show fewer" toggle.
  - Columns "Network", "Signal", "Channel", "Band", "Security".
  - The name is "{ssid} (you)", or "(hidden network)".
  - Channels and bands join with " / " and " + " ("6 / 149", "2.4 + 5 GHz").
  - Selectable rows, ↑/↓ move the selection, and a visually hidden caption "Nearby Wi-Fi networks".
- **Inspector** (the selected row):
  - The name, then "● {word}".
  - A `dl` of bssid, signal, channel, band, width ("20 / 80 MHz"), security.
  - The `note`.
  - For your row, the newest WeakSignal event: "● Weak signal at HH:MM: −79 dBm for 15 min."
  - A "Copy BSSID" button.
- **"Wi-Fi events":** mono lines from `eventLine`, or "No Wi-Fi events in the last 24 hours."
- **Footer:** "Scanning uses the Windows Wi-Fi API and needs Location turned on."
- **Auto-scan:** on mount, when `scan` is null or older than 60 s and Location isn't Off, call `scan_wifi` once.
- **Keyboard:** `R` and `C` act only when focus isn't in an input (`useHotkeys`).

- [ ] **Step 1: Write the failing tests** (`mockInvoke` / `emitEvent`; fake timers only where a test needs them).

```tsx
test('shows signal, channel and speed for the connected band', async () => { /* "−48 dBm", "● Excellent", "149 5 GHz", "866 Mbps" */ });
test('band switch changes the chart and the advice', async () => { /* click "2.4 GHz" → "Networks per channel · 2.4 GHz", advice text for 2.4 */ });
test('chart bars are labelled for screen readers', async () => { /* getByLabelText("Channel 6: 9 networks, 1 yours") */ });
test('rescan calls scan_wifi and R does the same outside inputs', async () => {});
test('opening with a stale scan scans once', async () => { /* scan.ts_ms 5 min ago → one scan_wifi call */ });
test('location off shows the gate with last-scan time and opens settings', async () => { /* "Location is off", "Showing results from the last scan at 14:32.", click → invoke('open_location_settings') */ });
test('gate_recovers_when_the_window_regains_focus', async () => { /* Off → mock returns On → window focus event → gate gone, scan_wifi called once */ });
test('I turned it on while still off explains what to switch', async () => {});
test('no adapter and service stopped show their own copy', async () => {});
test('wired PC explains that Wi-Fi is not in use', async () => {});
test('table shows 5 strongest and can show all', async () => { /* "5 strongest of 18", click "Show all 18" */ });
test('hidden network and your network are named', async () => { /* "(hidden network)", "HomeNet (you)" */ });
test('inspector shows details and copies the BSSID', async () => {});
test('copy router steps is disabled without steps and copies them with C', async () => {});
test('network-changed refetches the Wi-Fi view', async () => {});
```

`wifiFormat.test.ts`: `dbm(-48) === '−48 dBm'`, the `overlapNote` cases, both `eventLine` shapes, and one entry from each label map.

- [ ] **Step 2: Run to verify they fail.** `pnpm -C ui test wifi` fails.
- [ ] **Step 3: Implement.** Match the mockup's spacing, type scale, chart and table style with tokens only.
- [ ] **Step 4: Run to verify they pass.** `pnpm -C ui typecheck && pnpm -C ui test && pnpm -C ui build` passes, with no act() warnings.
- [ ] **Step 5: Commit.** `feat(ui): Wi-Fi screen with channel chart, advisor and Location gate`

---

### Task 7: Smoke, live checks, M4 acceptance

**Files:**
- Modify:
  - `ui/e2e/mock-ipc.ts`: `get_wifi` and `scan_wifi` return `wifiFixture()`; `open_location_settings` resolves.
  - `ui/e2e/smoke.spec.ts`: the `/wifi` readiness check waits for the cell "Flat-3B", not the h1.
- Create: `docs/superpowers/spikes/m4-acceptance.md`

- [ ] **Step 1: Update the smoke test and run it.** `pnpm -C ui e2e` passes (M3 left 60; report the new count). Fix any real axe violation on Wi-Fi at its cause.
- [ ] **Step 2: Run the live tests on the dev PC.** `cargo test -p netscope-core --features live -- live_wifi`. Record each result and the scan time.
- [ ] **Step 3: Write `m4-acceptance.md`.** Mark each item DONE with evidence, or PENDING - USER with exact steps:
  - Automated gates (counts) and the live results.
  - **Location on:** open Wi-Fi. Signal, channel and speed show. The chart has bars on both bands. The table lists networks.
    - Compare with `netsh wlan show networks mode=bssid` (SSIDs, channels and signal roughly match; netsh gives percent, not dBm).
    - The advice reads sensibly for the home router's channel.
  - **Location off:** Settings › Privacy & security › Location › "Let desktop apps access your location" off.
    - The gate shows, with the last scan's time.
    - "Open Windows settings" opens that page.
    - Turn it on and switch back to NetScope. The gate disappears and a new scan runs, without a restart.
  - **Ethernet** (if a cable is available): the wired explanation shows.
  - A build from this branch migrates the real database to `user_version` 5.
- [ ] **Step 4: Run every gate** in Global Constraints, plus `pnpm -C ui build` and `pnpm -C ui e2e`.
- [ ] **Step 5: Commit.** `test: Wi-Fi smoke, live WLAN checks, M4 acceptance notes`

---

## After this plan

- After the final review: /simplify, then /code-review (default level), then the finish menu.
- The owner runs the M4 acceptance steps: Location on, Location off and the gate recovering, and Ethernet if possible.
- **M6** reads `wifi_scans.wps` for your own BSSIDs (`wifi_scan_runs.your_ssid`) and can call `scan_wifi`'s core path for a fresh scan.
- **M7**'s `wifi_summary()` reads the latest `StoredScan` and `analyze`.
- **M8:** Overview's "Not used (wired)" Wi-Fi row (spec §7), the sidebar channel badge, and masking SSIDs and BSSIDs in Export diagnostics.
- **Next plans:** M5 (Monitor screen and Reports), M6 (Security), M7 (MCP), M8 (Settings, theme files, polish, installer).
