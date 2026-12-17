# M2 acceptance (Diagnose)

Status as of 2026-12-17, branch `feat/m2-diagnose`. Items marked DONE were run in
the development environment and the evidence is given. Items marked PENDING - USER
need a real desktop, a real network or wall-clock time, so they are left for you
to run. Each has exact steps.

## Automated

- [x] DONE - Smoke test across 8 routes and 6 themes, no console errors and no
  serious or critical axe violations. Command: `pnpm -C ui e2e`. Result: 48 passed
  (Diagnose was already one of the 8 routes; it now opens
  `/diagnose?incident=7` and waits for the verdict headline, so the verdict,
  layer table, chart and route log are all in the axe pass).
  The first run found one real violation on Diagnose in every theme,
  `scrollable-region-focusable`: the route log scrolls sideways but could not be
  reached by keyboard. Fixed by making it a labelled, focusable region.
- [x] DONE - UI unit tests and typecheck. `pnpm -C ui test`: 69 passed (7 files).
  `pnpm -C ui typecheck` and `pnpm -C ui build`: clean.
- [x] DONE - Rust gates. `cargo fmt --all --check` clean, `cargo clippy --workspace
  --all-targets -- -D warnings` clean, `cargo test --workspace`: 226 passed, 0 failed
  (core unit 197, app 23, verdict fixtures 4, other integration 2).
- [x] DONE - Verdict scenarios. 8 recorded-style fixtures in
  `crates/netscope-core/tests/fixtures/verdict` each produce the expected culprit
  and confidence.
- [x] DONE - Real-incident hook. `every_recorded_incident_has_a_stable_verdict`
  replays each `tests/fixtures/real-*.json` against `real-*.expect.json`
  (`{ "culprit": "provider", "confidence": "High" }`, culprit ids are lowercase,
  confidence is optional). No real fixtures exist yet, so it replays 0 cases and
  passes. Two more tests prove the hook works on a temporary copy of the handmade
  outage: one passes with a correct expect file, one fails on a wrong culprit.
- [ ] Release build. Not rebuilt for this document; see the PENDING section.

## Pending, to run on your desktop

First replace the tester's build at `D:\NetScope-test` with an M2 build. Quit
NetScope from its tray icon, then in PowerShell from `D:\netscope`:

```powershell
$env:CARGO_TARGET_DIR = "D:\cargo-target\netscope"
pnpm -C ui tauri build
Copy-Item D:\cargo-target\netscope\release\NetScope.exe D:\NetScope-test\ -Force
Copy-Item D:\cargo-target\netscope\release\bundle\nsis\NetScope_0.1.0_x64-setup.exe D:\NetScope-test\ -Force
```

(M1's build landed in the same two places. A cold build takes about 11 minutes.)
Start `D:\NetScope-test\NetScope.exe`. Logs are in `%LOCALAPPDATA%\NetScope\logs`.

- [ ] PENDING - USER: Right now on a healthy network.
  Steps: open Diagnose, press Run test now (or R). Expect progress "Testing... n of
  N", then within about 10 s the headline "Every layer passed" with all six layers
  Passed.
- [ ] PENDING - USER: WAN unplugged.
  Steps: unplug the router's WAN cable (router to modem or wall socket), wait about
  30 s, then press Run test now. Expect the culprit "your provider" or "beyond
  your router". Plug the cable back in afterwards.
  If that is not practical, block both internet anchors instead, in an elevated
  PowerShell: `New-NetFirewallRule -DisplayName NetScopeTest -Direction Outbound -RemoteAddress 1.1.1.1,8.8.8.8 -Action Block`,
  then `Remove-NetFirewallRule -DisplayName NetScopeTest`. This only checks the
  "beyond your router" wording.
- [ ] PENDING - USER: Wi-Fi off.
  Steps: turn Wi-Fi off in Windows (not the router), then press Run test now.
  Expect the culprit "your Wi-Fi". Turn Wi-Fi back on.
- [ ] PENDING - USER: the closed incident agrees with Diagnose.
  Steps: after the WAN outage above ends, open Overview. The closed incident in
  Activity should show a culprit. Choose "Open in Diagnose": the verdict should be
  the same culprit and the same wording.
- [ ] PENDING - USER: record a real incident as a regression case.
  Steps: quit the app, then `$env:NETSCOPE_RECORD = "1"; D:\NetScope-test\NetScope.exe`.
  Unplug the WAN cable for 1 min and plug it back. When the incident closes, a
  fixture appears in `%APPDATA%\NetScope\records`. Check the verdict in Diagnose by
  hand. Copy the file to `crates/netscope-core/tests/fixtures/real-<date>.json` and
  write `real-<date>.expect.json` beside it, for example
  `{ "culprit": "provider", "confidence": "High" }`. Run
  `cargo test -p netscope-core --test verdict_fixtures`.
  Note the replay uses the recorded latency and Wi-Fi signal only (no route trace
  or throughput), so a culprit that depended on a trace may replay differently.
- [ ] PENDING - USER: check verdicts by hand for a week before M5's report ships
  (CEO review). Each time an incident closes, open it in Diagnose and note whether
  the culprit matches what you know happened.
