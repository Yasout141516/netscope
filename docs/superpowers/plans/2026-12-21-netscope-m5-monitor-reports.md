# NetScope M5 (Monitor and Reports) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Monitor screen shows the week hour by hour, the week's incidents and latency by time of day. The Reports screen turns recorded incidents into a one-page ISP complaint (PDF and plain text) that argues from measurements, and exports the device inventory as CSV and PDF.

**Architecture:**
- Core gains a pure `history` module (incident class, week grid, hour profile) and a pure `report` module (inclusion rule, measured wording, the ISP report model, its plain text, the inventory CSV).
- New store reads feed them: `ReadPool::monitor_week` and `ReadPool::isp_report`. The verdict of record is factored out of `diag_read` so Diagnose, Monitor and the report share it.
- `src-tauri` adds `reports.rs` (commands, the export flow, the print-job hand-off) and `pdf.rs` (WebView2 `PrintToPdf` through `with_webview`).
- The UI adds the Monitor and Reports screens. One Paper-themed report component draws the preview, and a hidden `print` window draws it for the PDF.

**Tech Stack:** As M4. New crates: `tauri-plugin-dialog` (Rust side only; no JS package) and `webview2-com` pinned to the version already in `Cargo.lock` (0.39.1, on `windows` 0.62), plus `windows` 0.62 under a renamed dependency if the spike needs it.

**Spec:** `docs/superpowers/specs/2026-12-21-netscope-m5-monitor-reports-design.md` (the M5 design; it wins for M5), on top of `docs/superpowers/specs/2026-12-13-netscope-v1-design.md` §5.7, §5.13, §6. Visual spec: `docs/design/mockups/Monitor.dc.html` and `Reports.dc.html`, with the design's changes (latency, not Mbps; no email; no appendix).

**Builds on:** `feat/m5-monitor-reports` at `93717b5` (the design commit on top of `main` `f24ea87`). These earlier rulings bind:
- Incidents are network-scoped; every read takes the current `network_id` through `require_network` (`src-tauri/src/commands.rs`).
- `Diagnose` accepts `/diagnose?incident=<id>` (`ui/src/screens/Diagnose.tsx:56`).
- Every implementer runs clippy with `-D warnings`. Stage explicit paths only, never `.superpowers/`.

**Shared files (merge points).** M5 may edit earlier milestones' files only here:
- `crates/netscope-core/src/lib.rs`: `pub mod history; pub mod report;`.
- `crates/netscope-core/src/store/{mod.rs,diag_read.rs}`: re-exports; `incident_verdict_sync` is extracted from `incident_diagnosis_sync` with no behaviour change (Task 3).
- `src-tauri/src/{lib.rs,state.rs,commands.rs}`: `mod pdf; mod reports;`, both `collect_commands!` lists, the dialog plugin, `pub reports: ReportsState`, `Settings.isp_name`.
- `src-tauri/{Cargo.toml,capabilities/}`: the new crates and `capabilities/print.json`.
- `ui/src/{main.tsx,routes.tsx}`, `ui/src/ipc/events.ts`, `ui/src/test/{fixtures.ts,tauriMock.ts}`, `ui/e2e/{mock-ipc.ts,smoke.spec.ts}`.
- `ui/src/ipc/bindings.ts`: regenerate with `cargo test -p netscope-app export_bindings_file -- --ignored`. Never hand-edit it.

## Global Constraints

- Windows 11, normal user, no admin, no cloud. The PDF is rendered on this PC.
- Build and test from PowerShell, with `$env:CARGO_TARGET_DIR = "D:\cargo-target\netscope"`. pnpm at `E:/pnpm/bin/pnpm.cmd`, called with `&`. **Never launch the app** or open `%APPDATA%\NetScope` from a test or an agent. The Task 1 example opens no database and is run only after the owner says yes.
- **No Mbps anywhere.** Latency and loss only.
- **Measurements first** (owner's decision): the report states measured figures; a cause is named only when the verdict of record's confidence is `High`. Otherwise the cause reads exactly `Not determined`.
- **DNS-only incidents are left out of the ISP report** (owner's decision), counted in the preview as "DNS only (resolver not known)".
- **Thresholds** are `monitor::detector::Thresholds::default()`: router 30 ms, DNS 150 ms, ISP 80 ms, internet 150 ms. The down level is **loss over 20%** of a one-minute roll-up. "Bad" for a layer's figures is loss ≥ 3% or peak p95 over the layer's threshold.
- The ISP hop is never quoted as a figure and never makes an incident an outage.
- Report periods: **7 days** (default) and **30 days**. Evening = local **19:00–23:00**, daytime = local **09:00–17:00** (start hour inclusive, end exclusive).
- The report renders in the **Paper** theme whatever the app theme, on **A4 portrait**.
- Copy is calm, plain and specific, no alarm words, no emoji. Strings quoted in the design are used exactly.
- UI rules: no component or chart library; TanStack Query is the only store; status is text plus colour; theme tokens only.
- Nothing leaves the PC. Logs carry counts, durations and error codes only, never the provider name, device names or file paths.
- Before each commit: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace`; `pnpm -C ui typecheck`; `pnpm -C ui test`. UI tasks also run `pnpm -C ui build` and `pnpm -C ui e2e`.
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage explicit paths only.

**Plan-level decisions** (made here, within the design):

- **Time zone.** The UI sends `tz_offset_min = -new Date().getTimezoneOffset()` with every Monitor and report call. Local hour of a timestamp = `((ms + tz_offset_min·60 000) / 3 600 000).rem_euclid(24)`. The week window starts at the `from_ms` the UI sends (local midnight six days ago) and is 168 one-hour cells; across a DST change one day's cells may shift by an hour (design §5.2).
- **"Recorded" hour:** at least one `rollup_1m` row of kind router, internet or DNS with `n > 0` in the hour. `WeekCell.minutes` = the distinct such minutes.
- **Hour profile aggregation:** for each local hour, the nearest-rank p95 of the per-minute `p95` values of kind `internet` in that hour over the window; `None` with no values. Evening and daytime p95 use the same function over the union of their hours.
- **Evening takeaway** (Monitor only) shows when evening ≥ 1.5 × daytime **and** evening ≥ daytime + 20 ms. Text: `Evenings (19:00–23:00) run about {r}× slower than daytime.` with `r` to one decimal.
- **Layer figures for an incident:** over the `rollup_1m` minutes in `[start_ms, end_ms]` of one kind, `loss_pct = Σlost / Σn × 100`, `peak_p95_ms = max(p95)`, `minutes = count`.
- **Inclusion rule, in order** (first match wins): open → `Ongoing`; no verdict of record → `NoVerdict`; verdict PC, Wi-Fi or router layer judged `Slow`/`Bad`, or culprit `Pc`/`Wifi`/`Router` → `YourSide`; culprit `Dns`, or internet figures not bad while DNS figures are bad → `DnsOnly`; internet figures not bad → `NothingMeasured`; otherwise included. "No verdict of record" = `incident_verdict_sync` fails, or every verdict layer is `NoData`/`NotUsed`.
- **Measured line:** `Internet: {loss}, {p95} ms peak. Your router: {p95} ms, {loss}.` then ` DNS: {loss}, {p95} ms peak.` only when DNS was bad, then ` (VPN was on)` when `vpn`. Loss words: `no loss` at 0; `under 1% loss` below 1; else `{round}% loss`. A missing p95 prints `no replies`.
- **Cut-short notes** (incident `notes`): `asleep` → `Ended when the PC went to sleep.`; `network changed` → `Ended when the PC changed networks.`; `monitor stopped` → `Ended when NetScope stopped.`
- **Cause words** (High confidence only): `Provider` → `Inside your provider's network`; `BeyondProvider` → `Beyond your provider`; `BeyondRouter` → `Past your router`; anything else → `Not determined`.
- **Provider name** setting key `isp_name`: trimmed, control and bidi characters removed (`discover::clean_name`), at most **60** characters; empty clears it.
- **Export flow** runs in Rust: the native Save dialog (`tauri-plugin-dialog`, `blocking_save_file` on a blocking thread) picks the path, so no path ever comes from the UI. Default names: `NetScope ISP report {YYYY-MM-DD}.pdf`, `NetScope inventory {YYYY-MM-DD}.pdf` / `.csv`, in the Documents folder. One export at a time; a second gets `An export is already running.`
- **Print window:** label `print`, `WebviewUrl::App("index.html?print=1")`, hidden, unfocused, no taskbar entry, 794 × 1123. It reads its job with `get_print_job` and calls `print_ready` after `document.fonts.ready` and two animation frames. Wait **15 s** for ready and **30 s** for `PrintToPdf`. On any print failure: show the window, run `window.print()` in it, and return the fallback outcome. On success or cancel the window closes.
- **Copy summary** confirmation is inline text by the button (`Copied`, in an `aria-live="polite"` span, cleared after 3 s). The UI has no toast system, and M5 doesn't add one.

## Review Focus

1. **A device's name begins with `=`, `+`, `-` or `@`** (hostnames and mDNS names come from other devices). Expected: the CSV cell is prefixed with `'` so Excel never runs it as a formula. Test: Task 6, `csv_neutralises_formula_cells`.
2. **The print window never says it's ready** (a render error, or WebView2 stalls). Expected: after 15 s the print dialog fallback shows, the user sees the fallback sentence, and the next export isn't blocked. Test: Task 8, `print_ready_timeout_falls_back_and_releases_the_lock`.
3. **An incident runs across midnight, or starts before the week window.** Expected: every hour it touches is marked, and it is listed once. Test: Task 2, `incident_across_midnight_marks_every_hour_it_touches`; Task 3, `incident_starting_before_the_window_is_listed_once`.
4. **A new network, or a laptop that slept all week.** Expected: hours read "Not recorded", never "Normal", and the report warns how little was recorded. Tests: Task 2, `hours_without_rollups_are_not_recorded`; Task 6, `report_with_under_a_day_of_data_warns`.
5. **The provider name is pasted with odd characters or is very long.** Expected: cleaned, at most 60 characters, and shown as text. Test: Task 7, `isp_name_is_trimmed_cleaned_and_capped`.

---

## File map

```
crates/netscope-core/src/history.rs          is_outage, CellState, grid_states, HourPoint, hour_profile, band_p95, DOWN_LOSS, EVENING, DAYTIME
crates/netscope-core/src/report/mod.rs       ReportPeriod, ReportRequest, Tally, LayerFigures, IncidentEvidence, Exclusion, ReportIncident, LeftOut, IspReport, build_isp_report
crates/netscope-core/src/report/words.rs     measured_line, cause_words, cut_short_note, summary_sentence, HOW_TO_READ, plain_text
crates/netscope-core/src/report/csv.rs       inventory_csv
crates/netscope-core/src/store/history_read.rs  WeekCell, WeekEvent, MonitorWeek, ReadPool::monitor_week
crates/netscope-core/src/store/report_read.rs   ReadPool::isp_report
crates/netscope-core/src/store/diag_read.rs  + incident_verdict_sync (extracted)
src-tauri/src/pdf.rs                          PageSetup, PdfError, print_to_pdf
src-tauri/src/reports.rs                      ReportsState, PrintJob, ExportOutcome, commands
src-tauri/examples/print_spike.rs             throwaway spike (Task 1)
src-tauri/capabilities/print.json
ui/src/ipc/history.ts, ui/src/ipc/reports.ts
ui/src/components/WeekGrid.tsx (+ .module.css), ui/src/components/HourChart.tsx (+ .module.css)
ui/src/screens/Monitor.tsx (+ .module.css), ui/src/screens/monitorFormat.ts
ui/src/screens/Reports.tsx (+ .module.css)
ui/src/report/IspReport.tsx, ui/src/report/InventoryReport.tsx, ui/src/report/Report.module.css, ui/src/report/PrintApp.tsx
ui/src/test/{monitor.test.tsx,monitorFormat.test.ts,reports.test.tsx,report.test.tsx}
docs/superpowers/spikes/m5-acceptance.md
```

---

### Task 1: PrintToPdf spike and the `pdf` module

Risk first. Prove that a hidden Tauri window can be printed to a PDF before anything is built on it.

**Files:**
- Create: `src-tauri/src/pdf.rs`, `src-tauri/examples/print_spike.rs`, `docs/superpowers/spikes/m5-acceptance.md` (spike section only)
- Modify: `src-tauri/Cargo.toml` (`webview2-com = "=0.39.1"`; `windows` 0.62 as `windows62 = { package = "windows", version = "0.62", features = [...] }` only if `webview2-com` doesn't re-export what's needed), `src-tauri/src/lib.rs` (`pub mod pdf;`)

**Interfaces:**
- Produces:
  - `pub struct PageSetup { pub width_in: f64, pub height_in: f64, pub margin_in: f64 }` with `pub const A4: PageSetup = PageSetup { width_in: 8.27, height_in: 11.69, margin_in: 0.0 }` (margins come from the page's `@page` CSS).
  - `#[derive(Debug)] pub enum PdfError { NotWebView2, Failed(String), TimedOut }` with a hand-written `Display` (the app crate has no `thiserror`).
  - `pub async fn print_to_pdf(window: &tauri::WebviewWindow, path: &Path, page: PageSetup) -> Result<(), PdfError>`. Uses `window.with_webview`, `controller().CoreWebView2()`, `cast::<ICoreWebView2_7>()`, print settings from `ICoreWebView2Environment6::CreatePrintSettings` (page size from `page`, background graphics on, headers and footers off), and `PrintToPdfCompletedHandler`. The completion result goes back over a `tokio::sync::oneshot`; a `false` result is `Failed("PrintToPdf returned false")`; no answer within 30 s is `TimedOut`.
- The example: a `tauri::Builder` with no plugins, no store and no state. It opens a hidden window (label `print`, `index.html?print=1`, 794 × 1123), waits 3 s, calls `print_to_pdf` to `%TEMP%\netscope-print-spike.pdf`, prints the byte count and the elapsed time, and exits.

- [ ] **Step 1: Write the failing test.** In `pdf.rs`: `#[test] fn a4_is_210_by_297_mm()` (8.27 in × 25.4 ≈ 210 mm, 11.69 × 25.4 ≈ 297 mm, within 0.5 mm) and `#[test] fn pdf_error_messages_name_the_step()` (`TimedOut` displays `PDF printing timed out`).
- [ ] **Step 2: Run to verify it fails.** `cargo test -p netscope-app pdf::` gives compile errors.
- [ ] **Step 3: Implement** `pdf.rs` and the example. `pnpm -C ui build` first, so `index.html` exists for the example.
- [ ] **Step 4: Verify.** `cargo test -p netscope-app pdf::` passes; `cargo build -p netscope-app --example print_spike` builds; clippy is clean. **Stop and report to the coordinator**, who asks the owner to run `cargo run -p netscope-app --example print_spike` (it shows nothing on screen and opens no database). Record the result in `m5-acceptance.md` under "Spike": the PDF exists, opens, is A4, and shows the placeholder page.
- [ ] **Step 5: Ruling.** If the spike fails and can't be fixed within this task, the coordinator records `Ruling: PDF through the print dialog only — why — cost` and tells the owner before Task 8. Tasks 2–7 don't depend on it.
- [ ] **Step 6: Commit.** `feat(app): WebView2 PrintToPdf for a hidden window, with a spike example`

---

### Task 2: History maths (pure)

**Files:**
- Create: `crates/netscope-core/src/history.rs`
- Modify: `crates/netscope-core/src/lib.rs` (`pub mod history;`)

**Interfaces:**
- Produces (DTOs derive `Debug, Clone, PartialEq, Serialize` + specta `cfg_attr`; enums also `Copy, Eq`):
  - `pub const DOWN_LOSS: f64 = 0.20;` (fraction of a minute's samples lost)
  - `pub const EVENING: (u8, u8) = (19, 23);` and `pub const DAYTIME: (u8, u8) = (9, 17);`
  - `pub fn is_outage(worst_minute_loss: Option<f64>) -> bool`: `true` only when `Some(x)` with `x > DOWN_LOSS`.
  - `pub enum CellState { Outage, Slow, Normal, NotRecorded, Future }`
  - `pub struct Span { pub start_ms: i64, pub end_ms: i64, pub outage: bool }` (an open incident passes `now_ms` as `end_ms`)
  - `pub fn grid_states(from_ms: i64, hours: usize, now_ms: i64, spans: &[Span], minutes: &[u32]) -> Vec<CellState>`: a cell is `[from + i·H, from + (i+1)·H)`. Starting after `now_ms` → `Future`; else any overlapping outage span → `Outage`; else any overlapping span → `Slow`; else `minutes[i] > 0` → `Normal`; else `NotRecorded`. Overlap means `start < cell_end && end > cell_start`.
  - `pub fn local_hour(ms: i64, tz_offset_min: i32) -> u8`
  - `pub struct HourPoint { pub hour: u8, pub p95_ms: Option<f64>, pub minutes: u32 }`
  - `pub fn hour_profile(minute_p95s: &[(i64, f64)], tz_offset_min: i32) -> Vec<HourPoint>`: always 24 points, hours 0–23.
  - `pub fn band_p95(minute_p95s: &[(i64, f64)], tz_offset_min: i32, band: (u8, u8)) -> Option<f64>`
  - Nearest-rank p95: move the store's private `nearest_rank`/`sorted` helpers to `history` as `pub(crate)` and have `store/read.rs` use them (no duplicate).

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn outage_needs_more_than_twenty_percent_lost()   // None→false, Some(0.20)→false, Some(0.21)→true
#[test] fn incident_across_midnight_marks_every_hour_it_touches() // span 23:30→01:10 marks cells 23, 24, 25; Slow
#[test] fn outage_beats_slow_in_a_shared_hour()           // two spans in one cell, one outage → Outage
#[test] fn hours_without_rollups_are_not_recorded()        // minutes 0 and no span → NotRecorded; minutes 1 → Normal
#[test] fn hours_after_now_are_future()
#[test] fn local_hour_handles_half_hour_offsets_and_negative_zones() // 00:10 UTC at +330 → 5; at -300 → 19
#[test] fn hour_profile_has_24_points_and_gaps_are_none()
#[test] fn hour_profile_takes_nearest_rank_p95_per_local_hour() // 20 values 1..=20 in one hour → 19
#[test] fn band_p95_uses_start_inclusive_end_exclusive_hours() // a 23:00 value is outside EVENING
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core history::` gives compile errors.
- [ ] **Step 3: Implement** as specified.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` is green, including `store::read` tests after the helper move.
- [ ] **Step 5: Commit.** `feat(core): history maths for the week grid and latency by hour`

---

### Task 3: Monitor read and the shared verdict of record

**Files:**
- Create: `crates/netscope-core/src/store/history_read.rs`
- Modify: `crates/netscope-core/src/store/{mod.rs,diag_read.rs}`

**Interfaces:**
- Consumes: Task 2; `IncidentRow`, `INCIDENT_COLS`, `incident_row`; `Verdict`, `Culprit`, `Confidence`.
- Produces:
  - In `diag_read.rs`: `pub(super) fn incident_verdict_sync(c: &Connection, network_id: &str, incident_id: i64, now_ms: i64) -> Result<(IncidentRow, bool /* vpn */, Verdict), StoreError>`, the first half of today's `incident_diagnosis_sync` (stored verdict once raw samples are gone, otherwise recomputed). `incident_diagnosis_sync` now calls it; its tests stay green unchanged.
  - `pub(super) fn worst_minute_loss(c: &Connection, network_id: &str, start_ms: i64, end_ms: i64) -> rusqlite::Result<Option<f64>>`: max of `lost / n` over `rollup_1m` rows of kind router, internet, DNS with `n > 0` in `[start, end]`.
  - `pub struct WeekCell { pub state: CellState, pub minutes: u32, pub incident_id: Option<i64> }`: the incident is the newest overlapping outage, else the newest overlapping incident.
  - `pub struct WeekEvent { pub incident: IncidentRow, pub outage: bool, pub culprit: Option<Culprit>, pub confidence: Option<Confidence>, pub headline: Option<String> }`: culprit, confidence and headline come from the verdict of record (`None` when `incident_verdict_sync` fails).
  - `pub struct MonitorWeek { pub network_id: String, pub from_ms: i64, pub recording_since_ms: Option<i64>, pub cells: Vec<WeekCell> /* 168 */, pub events: Vec<WeekEvent> /* newest first, max 100 */, pub hours: Vec<HourPoint> /* 24 */, pub evening_p95_ms: Option<f64>, pub daytime_p95_ms: Option<f64> }`
  - `impl ReadPool { pub async fn monitor_week(&self, network_id: &str, from_ms: i64, tz_offset_min: i32, now_ms: i64) -> Result<MonitorWeek, StoreError> }`. `NotFound` for an unknown network. `recording_since_ms` = the network's `first_seen_ms`.

- [ ] **Step 1: Write the failing tests** (temp-database fixture, as in `diag_read` tests; write roll-ups and incidents directly).

```rust
#[tokio::test] async fn week_has_168_cells_24_hours_and_events_newest_first()
#[tokio::test] async fn incident_starting_before_the_window_is_listed_once()
#[tokio::test] async fn hop_loss_alone_never_makes_an_outage()      // isp rollup 100% lost, internet 0% → outage false
#[tokio::test] async fn internet_minute_over_twenty_percent_is_an_outage()
#[tokio::test] async fn open_incident_marks_cells_up_to_now()
#[tokio::test] async fn week_event_headline_matches_incident_diagnosis() // same verdict as ReadPool::incident_diagnosis
#[tokio::test] async fn another_networks_incidents_are_not_shown()
#[tokio::test] async fn unknown_network_is_not_found()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core history_read` gives compile errors.
- [ ] **Step 3: Implement.** One read transaction; incidents by `start_ms < to AND (end_ms IS NULL OR end_ms > from)`; recorded minutes by one `GROUP BY` over the window.
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` is green; every existing `diag_read` test passes untouched.
- [ ] **Step 5: Commit.** `feat(core): monitor week read and a shared verdict of record`

---

### Task 4: Week grid and hour chart components

**Files:**
- Create: `ui/src/components/WeekGrid.tsx` (+ `.module.css`), `ui/src/components/HourChart.tsx` (+ `.module.css`), `ui/src/screens/monitorFormat.ts`, `ui/src/test/monitorFormat.test.ts`
- Modify: `ui/src/components/LatencyChart.tsx` (export `runs`)

The bindings don't have `MonitorWeek` until Task 5 registers the command, so these components type their props with small local types (`{ state: string; minutes: number; incident_id: number | null }`, `{ hour: number; p95_ms: number | null; minutes: number }`), which the generated types satisfy.

**Interfaces:**
- Consumes: Task 3's `WeekCell`, `HourPoint` shapes.
- Produces:
  - `WeekGrid({ fromMs, cells, outagesOnly, selected, onSelect })`: `cells` are 168 `WeekCell`s; `selected: number | null` (cell index); `onSelect(index)`. Rows are days, oldest first, the last one labelled "today". Each cell is a `<button>` with an `aria-label` of `"{Weekday} {HH}:00, {state word}"`. With `outagesOnly`, `Slow` draws as `Normal`. `NotRecorded` is hatched (repeating-linear-gradient on `var(--line)`), visibly not Normal. `Future` is empty and not a button. Hour labels at 00, 06, 12, 18, 23.
  - `HourChart({ hours, thresholdMs })`: one `var(--s1)` line over 24 points, gaps break the line (reuse `LatencyChart`'s `runs` by exporting it), a dashed reference line at `thresholdMs` labelled `slow above {thresholdMs} ms`, hover tooltip `{HH}:00 · p95 {n} ms · {minutes} min`.
  - `monitorFormat.ts`: `cellWord(state)`, `statusLine(week, now)`, `eveningTakeaway(evening, daytime): string | null` (the rule and text in Plan-level decisions), `eventStatus(e)` (`Ongoing` / `Outage` / `Slow`), `cutShortText(notes)`.

- [ ] **Step 1: Write the failing tests.**

```ts
test('statusLine counts outages and slow periods and names the first recorded day') // "2 outages this week · 1 slow period. Recording since 6 Dec."
test('statusLine says so when nothing happened')                                    // "No outages or slow periods this week. Recording since …"
test('eveningTakeaway needs 1.5× and 20 ms more')   // (300,100) → "Evenings (19:00–23:00) run about 3.0× slower than daytime."; (40,25) → null; (null,10) → null
test('cellWord maps every state')                   // Outage, Slow, Normal, Not recorded
test('WeekGrid labels each cell and hides slow under outages only')
test('WeekGrid draws not-recorded hours differently from normal')  // distinct class
test('HourChart breaks the line at empty hours')                   // two polylines for a gap
```

- [ ] **Step 2: Run to verify they fail.** `& E:/pnpm/bin/pnpm.cmd -C ui test monitorFormat` fails.
- [ ] **Step 3: Implement** the two components and the format helpers.
- [ ] **Step 4: Run to verify they pass.** `pnpm -C ui typecheck && pnpm -C ui test` are green.
- [ ] **Step 5: Commit.** `feat(ui): week grid and latency-by-hour chart`

---

### Task 5: Monitor command and screen

**Files:**
- Create: `ui/src/ipc/history.ts`, `ui/src/screens/Monitor.tsx` (+ `.module.css`), `ui/src/test/monitor.test.tsx`
- Modify: `src-tauri/src/{commands.rs,lib.rs}`, `ui/src/ipc/events.ts`, `ui/src/routes.tsx`, `ui/src/test/{fixtures.ts,tauriMock.ts}`, `ui/e2e/{mock-ipc.ts,smoke.spec.ts}`, `ui/src/ipc/bindings.ts` (regenerated)

**Interfaces:**
- Consumes: Task 3 `ReadPool::monitor_week`; Task 4 components.
- Produces:
  - `pub async fn get_monitor_week_impl(state: &AppState, from_ms: i64, tz_offset_min: i32) -> Result<MonitorWeek, String>` and the `get_monitor_week` command. `tz_offset_min` is clamped to ±840. `from_ms` must be within the last 8 days, else the window is the last 168 hours. A `NotFound` maps to `NO_NETWORK_YET`.
  - `HISTORY_KEYS = { week: ['monitor-week'] }`; `useMonitorWeek()` computes `from_ms` (local midnight six days ago) and `tz_offset_min` and refetches every 60 s while visible. `events.ts` invalidates `['monitor-week']` on `incident` and `networkChanged`.
  - The screen, from the mockup: heading `Monitor`, the status line, `WeekGrid`, the events table (When, Length, Layer, Status, What happened), `HourChart` titled `Latency by time of day` with `· p95, 7-day average`, the takeaway, the log panel (one line per incident start and end, newest first), and an `Inspector`.
  - Inspector: for an event, the status, the headline, rows (layer, peak loss, peak RTT, cut-short note) and an `Open diagnosis` link to `/diagnose?incident={id}`; for an hour, `{Weekday} {HH}:00`, its state and `{minutes} of 60 minutes recorded`; nothing selected, `Click an hour in the grid or a row in the table to inspect it.`
  - `Outages only` button with `O` (`useHotkeys`); it filters the table to outages and greys slow cells.

- [ ] **Step 1: Write the failing tests.**

```rust
#[tokio::test] async fn monitor_week_without_a_network_says_no_network_yet()
#[tokio::test] async fn monitor_week_clamps_a_stale_window_to_the_last_168_hours()
```
```ts
test('Monitor shows the status line, grid, events and chart from the fixture')
test('clicking an event selects it and offers Open diagnosis for that incident')
test('O toggles outages only')
test('an incident event refetches the week')
```

- [ ] **Step 2: Run to verify they fail.**
- [ ] **Step 3: Implement.** Register the command in both `collect_commands!` lists, regenerate the bindings, and add `monitorWeekFixture()` to the fixtures and mocks. In `smoke.spec.ts`, `/monitor` waits for the `Monitor` heading and the grid.
- [ ] **Step 4: Verify.** All gates, plus `pnpm -C ui build` and `pnpm -C ui e2e` (the six `/monitor` cases pass axe).
- [ ] **Step 5: Commit.** `feat(ui): Monitor screen with week grid, events and latency by hour`

---

### Task 6: Report model, wording and inventory CSV (pure)

**Files:**
- Create: `crates/netscope-core/src/report/{mod.rs,words.rs,csv.rs}`
- Modify: `crates/netscope-core/src/lib.rs` (`pub mod report;`)

**Interfaces:**
- Consumes: Task 2 (`is_outage`); `Verdict`, `Judgement`, `Culprit`, `Confidence`, `IncidentRow`, `Thresholds`, `DeviceRow`.
- Produces (DTOs derive `Debug, Clone, PartialEq, Serialize, Deserialize` + specta):
  - `pub enum ReportPeriod { Days7, Days30 }` with `days()`.
  - `pub struct ReportRequest { pub period: ReportPeriod, pub tz_offset_min: i32 }`
  - `pub struct Tally { pub count: u32, pub minutes: u32 }`
  - `pub struct LayerFigures { pub loss_pct: f64, pub peak_p95_ms: Option<f64>, pub minutes: u32 }` with `fn bad(&self, threshold_ms: f64) -> bool` (loss ≥ 3 or p95 over threshold).
  - `pub struct IncidentEvidence { pub incident: IncidentRow, pub vpn: bool, pub verdict: Option<Verdict>, pub router: LayerFigures, pub internet: LayerFigures, pub dns: LayerFigures, pub worst_minute_loss: Option<f64> }`
  - `pub enum Exclusion { YourSide, DnsOnly, NothingMeasured, Ongoing, NoVerdict }` and `pub fn exclusion(e: &IncidentEvidence, t: &Thresholds) -> Option<Exclusion>` (the inclusion rule, in its order).
  - `pub struct ReportIncident { pub id: i64, pub start_ms: i64, pub end_ms: i64, pub outage: bool, pub measured: String, pub cause: String, pub note: Option<String> }`
  - `pub struct LeftOut { pub reason: Exclusion, pub count: u32 }`
  - `pub struct ReportMeta { pub network_label: String, pub provider: Option<String>, pub generated_ms: i64, pub from_ms: i64, pub to_ms: i64, pub period: ReportPeriod, pub tz_offset_min: i32, pub recorded_hours: u32, pub evening_p95_ms: Option<f64>, pub daytime_p95_ms: Option<f64> }`
  - `pub struct IspReport { pub meta: ReportMeta, pub outages: Tally, pub slow: Tally, pub incidents: Vec<ReportIncident> /* oldest first */, pub left_out: Vec<LeftOut>, pub summary: String, pub how_to_read: String, pub little_data: Option<String>, pub plain_text: String }`
  - `pub fn build_isp_report(meta: ReportMeta, evidence: Vec<IncidentEvidence>, t: &Thresholds) -> IspReport`. Tallies count included incidents only; minutes round up per incident.
  - `words.rs`: `measured_line`, `cause_words`, `cut_short_note`, `summary_sentence`, `pub const HOW_TO_READ: &str`, `plain_text(&IspReport) -> String`. Dates in text as `12 Dec 21:31` in the request's offset (chrono `FixedOffset`).
  - `summary_sentence` copy: with none included, `No outages or slow periods past your router were recorded in this period.` Otherwise `Between {from} and {to}, the connection had {outages} and {slow}. During each one, your router answered normally while the internet past it did not.`, where the parts read like `2 outages (14 minutes in all)` and `1 slow period (9 minutes)`, and a zero part is dropped. Only when every included incident is High-confidence `Provider`, it adds `The measurements point to a fault inside {provider}'s network.`, with `{provider}` defaulting to `your provider`.
  - `HOW_TO_READ`: `The router figure shows the home network was working: this PC reached its router quickly and without loss throughout. Replies from the provider's own routers are not counted as proof on their own, because they often answer pings slowly while passing traffic normally.`
  - `little_data`: `Only {n} hours were recorded in this period.` when `recorded_hours < 24`.
  - `plain_text`: a title line `Internet service complaint: {from} to {to}`, then the provider, `Customer: [YOUR NAME]`, `Account: [ACCOUNT NO.]`, the summary, one line per incident (`{when} · {length} · {Outage|Slow} · {measured} · Cause: {cause}`), `HOW_TO_READ` and `Measured by NetScope on this PC.` No Markdown. Left-out counts are never in it.
  - `csv.rs`: `pub fn inventory_csv(devices: &[DeviceRow], tz_offset_min: i32) -> String`: UTF-8 BOM, CRLF, header `Name,IP,MAC,Brand,Kind,Private MAC,First seen,Last seen,Open ports`, hidden devices skipped, dates `YYYY-MM-DD HH:MM` local, ports joined with `;`, RFC 4180 quoting, and any cell starting with `=`, `+`, `-`, `@`, tab or CR prefixed with `'`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn home_side_problems_are_left_out()               // router Slow → YourSide; culprit Wifi → YourSide
#[test] fn dns_only_incidents_are_left_out()               // culprit Dns → DnsOnly; internet fine + dns bad → DnsOnly
#[test] fn nothing_measured_past_the_router_is_left_out()  // culprit None, internet fine → NothingMeasured
#[test] fn open_and_verdictless_incidents_are_left_out()
#[test] fn low_confidence_names_no_cause()                 // Provider + Low → "Not determined"
#[test] fn high_confidence_provider_names_the_cause()      // → "Inside your provider's network"
#[test] fn measured_line_quotes_internet_and_router_never_the_hop()
                                                           // "Internet: 12% loss, 142 ms peak. Your router: 4 ms, no loss."
#[test] fn measured_line_adds_dns_vpn_and_under_one_percent()
#[test] fn cut_short_incidents_carry_their_note()
#[test] fn tallies_count_included_incidents_only()
#[test] fn fault_sentence_only_when_every_incident_is_high_provider()
#[test] fn report_with_no_incidents_says_so()
#[test] fn report_with_under_a_day_of_data_warns()
#[test] fn plain_text_has_placeholders_and_no_left_out_counts()
#[test] fn csv_quotes_commas_quotes_and_newlines()
#[test] fn csv_neutralises_formula_cells()                 // "=cmd|' /C calc'!A0" → "'=cmd|' /C calc'!A0"
#[test] fn csv_skips_hidden_devices_and_uses_local_time()
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p netscope-core report::` gives compile errors.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** `cargo test -p netscope-core` is green.
- [ ] **Step 5: Commit.** `feat(core): ISP report model, measurements-first wording and inventory CSV`

---

### Task 7: Report read, provider name and report commands

**Files:**
- Create: `crates/netscope-core/src/store/report_read.rs`, `src-tauri/src/reports.rs` (read commands only in this task)
- Modify: `crates/netscope-core/src/store/mod.rs`, `src-tauri/src/{commands.rs,lib.rs,state.rs}`, `ui/src/ipc/bindings.ts` (regenerated)

**Interfaces:**
- Consumes: Task 3 (`incident_verdict_sync`, `worst_minute_loss`), Task 2, Task 6.
- Produces:
  - `impl ReadPool { pub async fn isp_report(&self, network_id: &str, req: ReportRequest, provider: Option<String>, now_ms: i64) -> Result<IspReport, StoreError> }`: incidents overlapping `[now − days, now]`; per incident, `incident_verdict_sync`, `worst_minute_loss` and three `LayerFigures`; `recorded_hours` = the distinct recorded hours (Task 2's rule); evening and daytime p95 by `band_p95`. Uses `Thresholds::default()`.
  - `Settings` gains `pub isp_name: String` (empty when unset).
  - `pub async fn set_isp_name_impl(state: &AppState, name: String) -> Result<String, String>` returns the cleaned value it stored (the plan-level rule), using `StoreWriter::set_setting("isp_name", …)`.
  - `pub async fn get_isp_report_impl(state: &AppState, req: ReportRequest) -> Result<IspReport, String>` (reads `isp_name`; `NO_NETWORK_YET` when there's no network).
  - `pub async fn get_inventory_impl(state: &AppState) -> Result<DeviceList, String>`: refuses on a network that isn't Home with `Inventory is available on networks you've marked as home.`
  - Commands `get_isp_report`, `set_isp_name`, `get_inventory`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[tokio::test] async fn isp_report_uses_the_same_verdict_as_diagnose()
#[tokio::test] async fn isp_report_counts_recorded_hours()
#[tokio::test] async fn isp_report_period_30_days_reaches_older_incidents()
#[tokio::test] async fn isp_name_is_trimmed_cleaned_and_capped()    // "  Acme\u{202E} Fibre  " → "Acme Fibre"; 200 chars → 60
#[tokio::test] async fn isp_name_reaches_the_report_and_empty_clears_it()
#[tokio::test] async fn inventory_is_refused_on_a_network_that_is_not_home()
```

- [ ] **Step 2: Run to verify they fail.**
- [ ] **Step 3: Implement.** Register the commands, regenerate the bindings, and extend `settingsFixture` with `isp_name: ''`.
- [ ] **Step 4: Verify.** All Rust and UI gates.
- [ ] **Step 5: Commit.** `feat(app): ISP report and inventory reads, and the provider name setting`

---

### Task 8: Export flow: Save dialog, print window, PDF and CSV

**Files:**
- Create: `src-tauri/capabilities/print.json` (`"windows": ["print"]`, `"permissions": ["core:default"]`)
- Modify: `src-tauri/src/{reports.rs,state.rs,lib.rs}`, `src-tauri/Cargo.toml` (`tauri-plugin-dialog = "2"`), `ui/src/ipc/bindings.ts` (regenerated)

**Interfaces:**
- Consumes: Task 1 `print_to_pdf`, `PageSetup::A4`; Task 6 `inventory_csv`; Task 7 reads.
- Produces:
  - `#[derive(Serialize, Deserialize, Type, Clone)] pub enum PrintJob { Isp(IspReport), Inventory { list: DeviceList, generated_ms: i64 } }`
  - `#[derive(Serialize, Type)] pub enum ExportOutcome { Saved, Cancelled, PrintDialog }`. `PrintDialog` means the fallback ran, and the UI then shows `Couldn't save the PDF directly — use Print → Save as PDF`.
  - `pub struct ReportsState { busy: tokio::sync::Mutex<()>, job: std::sync::Mutex<Option<PrintJob>>, ready: std::sync::Mutex<Option<oneshot::Sender<()>>> }`; `AppState` gains `pub reports: ReportsState`.
  - Seams for tests: `pub trait SaveDialog: Send + Sync { fn pick(&self, default_name: &str, ext: &str) -> Option<PathBuf>; }` and `pub trait PdfPrinter: Send + Sync { fn print(&self, job: PrintJob, path: PathBuf) -> Pin<Box<dyn Future<Output = Result<(), PdfError>> + Send + '_>>; fn fallback(&self, job: PrintJob) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>; }` (no `futures` crate). The real ones wrap `app.dialog()` and the print window plus `print_to_pdf`; the fakes record calls.
  - `pub async fn export_pdf_impl(state: &AppState, dialog: &dyn SaveDialog, printer: &dyn PdfPrinter, job: PrintJob, default_name: &str) -> Result<ExportOutcome, String>`: try-lock `busy` (else `An export is already running.`); pick a path (none → `Cancelled`); print. `PdfError` → `fallback` → `PrintDialog`. A write error (path not writable) → `Err("Couldn't save the PDF: {reason}")`, with no fallback.
  - `pub async fn export_csv_impl(state: &AppState, dialog: &dyn SaveDialog, tz_offset_min: i32) -> Result<ExportOutcome, String>`
  - Commands: `export_isp_pdf(req: ReportRequest)`, `export_inventory_pdf()`, `export_inventory_csv(tz_offset_min: i32)`, `get_print_job() -> Option<PrintJob>`, `print_ready()`.
  - The real printer stores the job, builds the `print` window (Plan-level decisions), waits for `print_ready` (15 s → `TimedOut`), calls `print_to_pdf`, and closes the window. The fallback shows the window and runs `window.print()` through `eval`.

- [ ] **Step 1: Write the failing tests** (fakes; no window is created in tests).

```rust
#[tokio::test] async fn cancelled_save_does_nothing()
#[tokio::test] async fn saved_pdf_goes_to_the_picked_path()
#[tokio::test] async fn print_failure_falls_back_to_the_print_dialog()
#[tokio::test] async fn print_ready_timeout_falls_back_and_releases_the_lock() // the printer returns TimedOut; a second export then runs
#[tokio::test] async fn a_second_export_while_one_runs_is_refused()
#[tokio::test] async fn csv_export_writes_the_inventory_file()
#[tokio::test] async fn print_job_is_handed_over_once()   // get_print_job returns it, then None
```

- [ ] **Step 2: Run to verify they fail.**
- [ ] **Step 3: Implement.** Register `tauri_plugin_dialog::init()` and the commands, then regenerate the bindings. `print.json` grants nothing beyond `core:default`; the window only loads the app's own `index.html?print=1` (design §6.5).
- [ ] **Step 4: Verify.** All gates.
- [ ] **Step 5: Commit.** `feat(app): export the ISP report and inventory as PDF or CSV`

---

### Task 9: Report components and the print entry

**Files:**
- Create: `ui/src/report/{IspReport.tsx,InventoryReport.tsx,Report.module.css,PrintApp.tsx}`, `ui/src/test/report.test.tsx`
- Modify: `ui/src/main.tsx`

**Interfaces:**
- Consumes: the `IspReport`, `DeviceList` and `PrintJob` bindings.
- Produces:
  - `IspReport({ report })`: the mockup's preview. Title `Internet service complaint: {from}–{to}`; the provider (or `your provider`), network label, `Generated {date}`, `Customer: [YOUR NAME]`, `Account: [ACCOUNT NO.]`; stat boxes **Outages** (`{count} · {minutes} min`), **Slow periods**, **Evening latency (p95)**, **Daytime latency (p95)**; `little_data` if set; the summary; a table (When, Length, Status, What was measured, Cause) with `note` under the measured text; `How to read this` and `how_to_read`; the footer `Measured by NetScope on this PC. Nothing was uploaded.` Never shows `left_out`.
  - `InventoryReport({ list, generatedMs })`: title `Network inventory: {label}`; a table (Name, IP, MAC, Brand, Kind, First seen, Open ports) without hidden devices; the note `Includes open ports per device.`
  - Both sit in a wrapper with `data-theme="paper"` and A4 sizing; `Report.module.css` has `@page { size: A4; margin: 16mm }` and `tr { break-inside: avoid }`.
  - `PrintApp`: when the URL has `print`, `main.tsx` renders it instead of `App`. It sets `document.documentElement.dataset.theme = 'paper'`, calls `getPrintJob`, renders the matching component, then calls `printReady` after `document.fonts.ready` and two `requestAnimationFrame`s. With no job it shows `Nothing to print.` and still calls `printReady`, so the Rust side never waits for nothing.

- [ ] **Step 1: Write the failing tests.**

```ts
test('IspReport shows placeholders, stats, rows and the how-to-read line')
test('IspReport never prints the left-out counts')
test('IspReport shows Not determined as written')
test('IspReport shows the little-data warning when set')
test('InventoryReport skips hidden devices')
test('PrintApp renders the job in Paper and then calls print_ready')
test('PrintApp with no job still calls print_ready')
```

- [ ] **Step 2: Run to verify they fail.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Verify.** `pnpm -C ui typecheck && pnpm -C ui test && pnpm -C ui build`.
- [ ] **Step 5: Commit.** `feat(ui): Paper report components and the print window entry`

---

### Task 10: Reports screen

**Files:**
- Create: `ui/src/ipc/reports.ts`, `ui/src/screens/Reports.tsx` (+ `.module.css`), `ui/src/test/reports.test.tsx`
- Modify: `ui/src/routes.tsx`, `ui/src/ipc/events.ts`, `ui/src/test/{fixtures.ts,tauriMock.ts}`, `ui/e2e/{mock-ipc.ts,smoke.spec.ts}`

**Interfaces:**
- Consumes: Tasks 7–9.
- Produces:
  - `REPORT_KEYS = { isp: (period) => ['report', 'isp', period], inventory: ['report', 'inventory'] }`; `useIspReport(period)`, `useInventory()`, `useSetIspName()`, `useExportIspPdf()`, `useExportInventoryPdf()`, `useExportInventoryCsv()`. `events.ts` invalidates `['report']` on `incident` and `networkChanged`.
  - The screen, from the mockup: heading `Reports` and the intro `Turn what NetScope recorded into a document you can send. Reports are built on this PC from the monitor's log.`; the report list (ISP complaint, `{n} incidents`; Network inventory, `{n} devices`, or `Home networks only` when refused); a `Segmented` control for `Last 7 days` / `Last 30 days`; the scaled preview (`IspReport` or `InventoryReport`); and an `Inspector` with period, source, generated date, the `Your provider` text field (saved on blur and Enter), **Export PDF** (`E`), **Copy summary** (`C`, ISP only), **Export CSV** (inventory only), the left-out lines (`{n} incidents caused on your side are left out`, and so on for each reason, with correct singular forms), and `Rendered on this PC. Nothing is uploaded.`
  - The outcomes: `PrintDialog` shows the fallback sentence; `Cancelled` shows nothing; an error shows its text.

- [ ] **Step 1: Write the failing tests.**

```ts
test('Reports shows the ISP preview with the fixture and switches to 30 days')
test('Copy summary writes the plain text and says Copied')       // stub navigator.clipboard.writeText
test('E exports the PDF; a PrintDialog outcome shows the fallback sentence')
test('the provider field saves on blur and the preview updates')
test('left-out reasons are listed in the inspector, never in the preview')
test('inventory on a network that is not home explains why')
```

- [ ] **Step 2: Run to verify they fail.**
- [ ] **Step 3: Implement.** Add the fixtures (`ispReportFixture`, `inventoryFixture`) and the mocks. `/reports` in `smoke.spec.ts` waits for the `Reports` heading and the preview title. Add one e2e case that loads `/?print=1` with a mocked `get_print_job` and runs axe on the Paper report.
- [ ] **Step 4: Verify.** All gates, plus `pnpm -C ui build` and `pnpm -C ui e2e`.
- [ ] **Step 5: Commit.** `feat(ui): Reports screen with preview, copy summary and exports`

---

### Task 11: Acceptance notes

**Files:**
- Modify: `docs/superpowers/spikes/m5-acceptance.md`

- [ ] **Step 1: Write the owner's steps** (the owner does these by hand; agents don't run the app):
  1. With a real incident in the database, open Monitor: the grid, events and chart match what happened.
  2. On Reports, export the ISP PDF. Open it in Edge and one other reader: it is one A4 page and reads well.
  3. For each incident in the PDF, open its diagnosis and **check by hand that the verdict and the measured figures are right** before sending any report (design §2).
  4. Copy summary into an email draft: it reads as plain text.
  5. Export the inventory CSV and open it in Excel: the columns line up and names with accents show correctly. Export the inventory PDF.
  6. Force the fallback once if possible (for example, save to a read-only folder for the write error) and note what happened.
  7. Record `NETSCOPE_RECORD=1` over the coming days. That closes the verdict-trust gap the handoff flagged.
- [ ] **Step 2: Verify.** Run every gate one final time.
- [ ] **Step 3: Commit.** `docs: M5 acceptance steps`

---

## After this plan

- `/simplify`, then `/code-review` at the default level, then the finish menu (merge only after the owner says so).
- Deferred: capability gating of the app's own commands (M6 Security); the Settings tab for the provider name (M8); recording which DNS resolver each incident used, which would let DNS-only incidents into the report.
