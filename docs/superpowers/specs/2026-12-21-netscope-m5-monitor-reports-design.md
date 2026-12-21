# NetScope M5: Monitor and Reports — design

Date: 2026-12-21 · Status: approved by owner 2026-12-21 · Parent spec: `2026-12-13-netscope-v1-design.md` (§2 goals 2–3, §5.7, §6 screens 5 and 7, §10 M5)

Where this document is silent, the parent spec holds. Where they disagree, this document wins for M5.

## 1. Intent

M5 turns stored history into two things a person uses:

- **Monitor** answers "how has my connection been this week?" at a glance: when it broke, for how long, and at which hours it tends to be slow.
- **Reports** turns that history into a document Yasin (or a customer) can send to their provider: a dated, one-page ISP complaint that is hard to dismiss, a plain-text summary for chat or email, and a device inventory for small offices.

Done when: a real incident from Yasin's own network becomes a PDF that reads well (owner acceptance, by hand).

## 2. Goals, non-goals, anti-goals

**Goals**

1. Monitor screen: week-by-hour grid, events table with "Outages only", latency by time of day, inspector, all from stored data.
2. ISP complaint report: one page, Paper theme, saved as PDF through WebView2 `PrintToPdf`, with the print dialog as fallback.
3. Copy summary: the same report as plain text on the clipboard.
4. Network inventory: the device list as CSV and as PDF.

**Non-goals for M5**

- The mockup extras that were never in the spec: "Send by email", "Add to report", "Export log", the report appendix and the traceroute appendix. (Owner may revisit later.)
- Settings screen (M8). M5 adds only the one report field it needs (§6.4).
- Choosing which incidents go into a report by hand. The inclusion rule (§6.2) decides.
- Any change to the verdict engine or the incident detector.

**Anti-goals**

- **The report blames the wrong party.** Verdicts have never been checked against real recorded data (the week of `NETSCOPE_RECORD=1` was skipped; real-recording replay has 0 cases). So the report argues from measurements, and names a cause only when the stored verdict is high-confidence (§6.3). Decided by the owner (option 1, "measurements first").
- It looks like a template dashboard or a generated PDF. The Graphite mockups set the bar for the screens; the report must read like a careful letter with evidence, not a data dump.
- Mbps anywhere (parent spec §2: no speed tests).

## 3. Constraints

- Everything from the handoff's working rules: PowerShell builds, `CARGO_TARGET_DIR=D:\cargo-target\netscope`, no launching the app from agents, never touch the real `%APPDATA%\NetScope` database, no Windows settings changes.
- No admin, no cloud. The PDF is rendered on this PC.
- No component or chart library (parent spec §5.9). Charts are hand-rolled SVG.
- Schema is at version 5. M5 should need **no migration**: every input already exists (§5). If one turns out to be needed, it is v6 and the plan says why.
- Data available: `rollup_1m` (per network, per kind, per minute: n, lost, p50, p95, max; 90 days), `incidents` (start, end, worst kind, peak loss, peak RTT, culprit, confidence, notes, vpn, and `verdict_json` with the six per-layer `LayerResult { judgement, measured, evidence, hop_normal }`; these are text, with no numeric fields, and `measured` is a p95 string, not a peak). Note that `peak_loss_pct` / `peak_rtt_ms` are maxima across all four probe kinds **including the ISP hop**, so they are not used as layer figures in M5, `traces` (7 days), `devices`.
- `PrintToPdf` is not exposed by Tauri. It is reached through `webview2-com` (already in the dependency tree through wry, on `windows` 0.62, while `netscope-core` uses a newer `windows`). The app crate uses Tauri's `with_webview` to get the `ICoreWebView2` and calls `ICoreWebView2_7::PrintToPdf`.

## 4. Approaches considered (owner picked A)

**A. Report data in Rust, report layout in React (chosen).** `netscope-core` gets a `report` module that builds a typed report model from the store and writes the plain-text summary; both are pure and unit-tested. One React component renders the model in the Paper theme. The Reports screen shows it as the preview; a hidden second window loads a print-only route that renders the same component, and the app calls `PrintToPdf` on it. Preview and PDF cannot drift; the report reuses the app's fonts, CSS and SVG charts; M7's MCP tools can reuse the model and the text. Cost: a hidden window and a print route.

**B. Rust writes the whole HTML.** One source with Rust snapshot tests, but a second copy of the styling outside the app's CSS, charts redrawn in Rust, and it contradicts the parent spec's "reuse the UI's HTML" decision.

**C. Print dialog only (`window.print()` + print CSS).** No WebView2 work, but the user clicks through a dialog every time; the parent spec keeps this only as the fallback.

## 5. Monitor screen

Layout follows `docs/design/mockups/Monitor.dc.html`, with the parent spec's changes (latency instead of Mbps).

### 5.1 Status line

One sentence over the grid, e.g. "2 outages this week · 1 slow period. Recording since 6 Dec." Counts come from the incidents in the window (§5.3). "Recording since" is the network's `first_seen_ms`.

### 5.2 Week-by-hour grid

- 7 rows (days, oldest first, today last and marked "today") × 24 columns (local hours).
- Each cell is one of: **Outage**, **Slow**, **Normal**, **Not recorded** (no samples that hour: PC asleep, app closed, before recording began). Not recorded is a fourth state the mockup lacks; it must look visibly different from Normal (hatched or empty outline), because "no data" is not "fine".
- A cell's state is the worst of the incidents overlapping that hour: Outage if an overlapping incident was an outage (§5.3), else Slow if any incident overlaps, else Normal if the hour has rollup samples, else Not recorded. Builder call how "has samples" is measured (e.g. at least one probe-layer rollup minute in the hour).
- Hour boundaries are **local time**. The UI passes the local start of the window (local midnight six days ago) and the backend returns 168 hourly buckets from there. Across a DST change one day is 23 or 25 hours; it is acceptable for that day's cells to be shifted by an hour. (My call: simplest correct-enough rule.)
- Hover shows a tooltip (day, hour, state, and the incident title if any). Click pins the cell in the inspector.
- "Outages only" (button and `O` hotkey) dims Slow cells to Normal-looking and filters the events table to outages.

### 5.3 Events table

- The incidents of the current network whose span overlaps the 7-day window, newest first. Columns: When, Length, Layer, Status (Outage / Slow / Ongoing), What happened.
- **Outage vs Slow** for an incident: Outage when, during the incident, any one-minute roll-up of the **router, internet or DNS** kind lost more than 20% (parent spec §5.2's down level); otherwise Slow. The ISP hop is left out, because hop pings are not proof on their own (parent spec §5.3), and `peak_loss_pct` is not used because it includes the hop. Asleep/no-data minutes count as neither. (My call. One pure function in core decides this, and the grid, events table, status line and report all use it.)
- "What happened" is one plain sentence from the stored verdict's headline, kept short. An open incident shows as Ongoing.
- Clicking a row selects it in the inspector and highlights its cells in the grid.

### 5.4 Latency by time of day

- Replaces the mockup's "Download speed by time of day". For each local hour 0–23: the p95 internet RTT over the last 7 days, from `rollup_1m` (internet kind). One series (`--s1`), with the internet threshold (150 ms) drawn as a reference line and labelled directly.
- Hours with no data are gaps, not zeros.
- A one-line takeaway under the chart when there is a pattern, e.g. "Evenings (19:00–23:00) run about 2× slower than daytime." Shown only when evening p95 exceeds daytime p95 by a clear margin; builder sets the margin and states it.
- Hover gives the hour, p95, and sample count.
- Aggregation across minutes: the builder picks a defensible method (e.g. the p95 of per-minute p95s, or a sample-weighted figure) and documents it in code; the report's evening and daytime figures (§6.1) use the same function.

### 5.5 Inspector

- Selected event: status, title, rows (layer, peak loss, peak RTT, router during, Wi-Fi during when known) and a sentence; a button **Open diagnosis** that navigates to `/diagnose?incident=<id>` (that route already supports it).
- Selected hour with no incident: the day and hour, its state and its sample count.
- Nothing selected: the mockup's hint text.

### 5.6 Log panel

The mockup's right-hand log becomes the week's incident open/close lines (time, layer, short text), reusing the Overview activity-log style. No per-ping log (that would be 120k lines a week). No export.

### 5.7 Data and refresh

New core reads (names are the builder's): a week grid, the week's incidents with their outage/slow class, and the hour-of-day latency profile. Exposed as Tauri commands with tauri-specta types. TanStack Query, refetched on the monitor's incident events and on a slow interval (builder call, e.g. 60 s). Network scope: the current network, like Overview.

## 6. Reports screen

Layout follows `docs/design/mockups/Reports.dc.html`: report list on the left (ISP complaint, Network inventory), a live preview in the middle, an inspector with actions on the right. Actions: **Export PDF** (`E`), **Copy summary** (`C`). The mockup's "Send by email" and the appendix options are dropped (§2).

### 6.1 Report model (core, pure)

Built from the store for a network and a period:

- Period: start, end, label. Choices: **last 7 days** (default) and **last 30 days**, as a Segmented control. (My call; rollups hold 90 days.)
- Header: report title, ISP name (§6.4), network label, generated date, and the placeholders `[YOUR NAME]` and `[ACCOUNT NO.]` exactly as the mockup shows.
- Summary counts, over the **included** incidents only (§6.2), so the totals match the table and the summary sentence stays true: outages (count and total minutes), slow periods (count and total minutes), evening p95 internet latency and daytime p95 (§5.4's function; evening 19:00–23:00, daytime 09:00–17:00 local, my call).
- Incident rows (§6.2), each with: when (local, absolute dates), length, status (Outage/Slow), **what was measured** (§6.3), and **cause** (§6.3).
- A measured-evidence summary sentence (§6.3).
- Excluded count: how many incidents in the period were left out and why (for the preview only, never printed).

The model is a serializable struct with specta types. The plain-text summary is a pure function of the model.

### 6.2 Which incidents go in

Spec intent (§2 goal 3): "proof that the home network was fine". An incident is included when, by its verdict of record (§6.3) and its roll-ups, **the home side was fine and something past the router was measurably bad**: the verdict's PC, Wi-Fi and router layers are not `Slow` or `Bad`, the culprit is not PC, Wi-Fi or Router, and the internet roll-ups show loss or p95 over threshold during it. This drops high-confidence "every layer looked fine" (`Culprit::None`) results and keeps low-confidence ones only when the measurements show a fault. **DNS-only incidents are left out** (owner's decision): the DNS probe asks the PC's configured resolver, which at home is usually the router relaying to the ISP, and nothing records which resolver it was, so the report can't show whose DNS failed. They appear in the preview's left-out count as "DNS only (resolver not known)". Incidents caused on the user's side are excluded from the ISP report (listing them would undermine the complaint and isn't the provider's fault); the preview says "3 incidents caused on your side are left out" so nothing is hidden from the user. Incidents still open, or with no verdict of record (no raw samples and no stored verdict), are excluded and counted the same way. (My call, from the parent spec's wording; the owner should confirm.)

### 6.3 Measurements first (owner's option 1)

- **Verdict of record:** the report uses the same verdict Diagnose shows for that incident (recomputed from raw samples while they exist, the stored `verdict_json` once they've aged out: `store/diag_read.rs`, the shared logic is reused, not copied). So **Open diagnosis**, the preview and the PDF never disagree, and the owner's hand check (§8) checks the verdict that gets sent.
- **What was measured** is numbers recomputed from `rollup_1m` over the incident's window per layer (loss % and peak one-minute p95 for router, internet and DNS), e.g. "Internet: 12% loss, 142 ms peak. Your router: 4 ms, no loss." Router and internet figures always appear; DNS appears when it was also bad. The stored strings are not parsed, and the verdict engine is not changed. The ISP hop is not quoted as a figure. (My call: these are measurements, so roll-ups are the right source even where the verdict was judged from raw samples.)
- **Cause** is stated only when the verdict's confidence is high: "Inside your provider's network" (Provider), "Beyond your provider" (BeyondProvider), "Past your router" (BeyondRouter). (Dns never reaches the report: §6.2.) Otherwise the cell reads "Not determined" — the measurements stand alone.
- The summary sentence states measurements, not blame: "Over the last 7 days the connection had 2 outages (14 minutes in all). During each one, the home router answered normally while the internet beyond it did not." Wording that claims the ISP is at fault appears only when every included incident is high-confidence Provider.
- A short "How to read this" line under the table: what the router figure proves, and that ping replies from the ISP's own routers are not counted as proof on their own (parent spec §5.3).
- Copy follows the parent spec's tone rules: calm, specific, no alarm words.

### 6.4 ISP name

One text field on the Reports inspector, "Your provider", saved to `settings` (key builder's call) and used in the report title and summary. Empty means the report says "your provider". M8's Settings › Monitoring will later show the same setting; M5 doesn't build that tab.

### 6.5 Rendering, PDF and fallback

- One React component, `IspReport` (name builder's), renders the model. It is fixed to the Paper theme regardless of the app theme and is sized for A4 portrait (my call; Letter fits within A4 margins acceptably), with print CSS (`@page` margins, no page breaks inside a row).
- The preview on the Reports screen renders the same component, scaled to fit.
- **PDF:** Export PDF asks where to save (a native "Save as" dialog, defaulting to `NetScope report <date>.pdf` in Documents), then the app opens a hidden, non-focusable second window on a print-only route, hands it the model, waits until it signals it has rendered, calls `PrintToPdf` to the chosen path, and closes the window. One export at a time.
- **Save dialog:** `tauri-plugin-dialog` (official Tauri plugin; a new dependency, my call — the alternative of always writing to Documents gives the user no choice of where the file goes).
- **Fallback:** if any step of `PrintToPdf` fails, the message reads "Couldn't save the PDF directly — use Print → Save as PDF" (parent spec §5.13) and the print dialog opens on the hidden window's content.
- The new window gets its own capability file with only the core window and event permissions it needs. The app's own commands are not gated by capabilities today (`src-tauri/build.rs` has no app manifest), and adding one would touch every command; that is out of M5 (noted for M6 Security). The print window only ever loads the app's own print route.
- **Risk first:** the plan's first task is a throwaway spike proving `with_webview` → `ICoreWebView2_7::PrintToPdf` works in this Tauri version, including the `windows` 0.62 vs core-version split. If it can't be made to work, the fallback (print dialog) becomes the only route and the owner is told before Reports is built.

### 6.6 Copy summary

Plain text from §6.1's model: title, period, provider, the counts, one line per included incident (when, length, what was measured, cause), the "how to read this" line. Written with `navigator.clipboard.writeText`. A toast confirms. No Markdown.

### 6.7 Network inventory

- The current network's devices (the same list the Devices screen shows, hidden ones excluded), columns: Name, IP, MAC, Brand, Kind, Private MAC, First seen, Last seen, Open ports.
- **CSV:** built in core (pure, unit-tested; RFC 4180 quoting), saved through the same Save dialog. Full MACs, since the user exports their own data.
- **PDF:** a second report component in the same Paper style, through the same PDF path. Note under the table: "Includes open ports per device." (The mockup's "security findings" wording waits for M6.)
- Not available on networks marked Not mine (no device data is collected there); the report list says why.

## 7. Errors and edge cases

- **No incidents in the period:** the ISP report preview says so plainly and Export is still allowed (a clean record is evidence too); the summary reads "No outages were recorded in this period."
- **Little data:** if the period has under a day of samples, the preview warns "Only N hours were recorded in this period" and the PDF prints that line.
- **Network changed / Not mine:** Monitor and the ISP report work on any network (monitor data exists everywhere). Inventory is Home only.
- **Ongoing incident:** shown as Ongoing on Monitor; excluded from the report until it closes.
- **VPN incidents** (`vpn = 1`): included only if the §6.2 rule passes, with "(VPN was on)" after the measured line.
- **Incidents cut short** (close notes "monitor stopped", "asleep", "network changed"): shown in the inspector; included in the report only if §6.2 passes, with the reason after the measured line ("ended when the PC went to sleep", and so on), since their length is shorter than the real event.
- **Save cancelled:** nothing happens, no error.
- **PDF write fails** (path not writable, disk full): an error toast with the reason; no fallback dialog for this case (the PDF itself was fine).

## 8. Testing

- Core unit tests: week grid states (outage, slow, normal, not recorded, incident spanning midnight and days, DST-free and window edges), outage/slow classification, hour-of-day profile with gaps, report inclusion rule, measurements-first wording (high vs low confidence, single vs mixed culprits), summary text, CSV quoting.
- App crate: command tests on a temp database, as in M1–M4. The PrintToPdf path has a live test behind `--features live` or a manual acceptance step, never run by agents unasked.
- UI: vitest for formatting and grid/tooltip shaping; Playwright smoke for Monitor and Reports in all six themes with axe, plus the print route rendered in Paper.
- Owner acceptance (`docs/superpowers/spikes/m5-acceptance.md`): export a real incident from the real database to PDF and read it; open the PDF in Edge and another reader; copy summary into an email; export the inventory CSV and open it in Excel; **check by hand that each included incident's verdict is right** before sending any report (see §2 anti-goals).

## 9. Decided

- Owner: report wording is measurements first; a cause is named only for high-confidence verdicts (§6.3).
- Owner: approach A, report model in Rust, layout in React, PDF via a hidden window and `PrintToPdf` (§4).
- Owner (by not objecting to the proposal): the mockup extras are out of M5 (§2).
- Owner: DNS-only incidents are left out of the ISP report, shown in the left-out count (§6.2).
- Parent spec: no Mbps; latency by time of day; Paper theme; print dialog fallback.

## 10. My calls (owner may overrule)

- Not recorded as a fourth grid state (§5.2).
- Local-hour bucketing with DST days allowed to shift (§5.2).
- Outage vs Slow from router/internet/DNS minute roll-ups, hop excluded (§5.3).
- Report counts cover included incidents only; Monitor counts everything (§6.1).
- Verdict of record shared with Diagnose; measured figures from roll-ups (§6.3).
- No app-command capability gating in M5 (§6.5).
- Log panel shows incident lines, not pings (§5.6).
- Periods of 7 and 30 days (§6.1); evening 19–23, daytime 9–17 (§6.1).
- Inclusion rule: home side fine and a measured fault past the router; the rest excluded with a count (§6.2).
- ISP name field on the Reports screen (§6.4).
- A4 portrait (§6.5); `tauri-plugin-dialog` for Save as (§6.5).
- Full MACs in the inventory (§6.7).
- One plan, one branch `feat/m5-monitor-reports`, the PrintToPdf spike as task 1, then Monitor (core reads → screen), then Reports.

## 11. Left to the builder

- Function, command, component and settings-key names; file layout.
- The "has samples" rule for a grid hour, the latency aggregation method, the evening-vs-daytime margin (each stated in code comments and in the plan).
- Refresh interval and query keys.
- Exact copy within the tone rules, except the strings quoted in this document.
