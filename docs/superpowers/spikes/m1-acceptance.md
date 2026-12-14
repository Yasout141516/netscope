# M1 acceptance

Status as of 2026-12-15, branch `feat/m0-m1`. Items marked DONE were run in the
development environment and the evidence is given. Items marked PENDING - USER
need a real desktop, a real network or wall-clock time, so they are left for you
to run. Each has exact steps.

## Automated

- [x] DONE - Smoke test across 8 routes and 6 themes, no console errors and no
  serious or critical axe violations.
  Command: `pnpm -C ui e2e`. Result: 48 passed.
  The first run found one real violation on every page, `label-content-name-mismatch`
  on the title bar search button (its `aria-label` hid the visible "Ctrl K" text).
  Fixed by removing the `aria-label` so the visible text is the accessible name.
  No contrast violations appeared in any theme.
- [x] DONE - UI unit tests and typecheck. `pnpm -C ui test`: 39 passed (5 files).
  `pnpm -C ui typecheck`: clean.
- [x] DONE - Rust gates. `cargo fmt --all --check` clean, `cargo clippy --workspace
  --all-targets -- -D warnings` clean, `cargo test --workspace`: 134 passed, 0 failed
  (core unit 121, app 11, other integration 2).
- [x] DONE - `debug_panic_monitor` path at the core level: a probe panic shows
  `paused: restarting` and the monitor is back to `monitoring` within 2 s.
  Test: `cargo test -p netscope-app panic_flag_pauses_then_resumes_within_two_seconds`
  (debug builds only). It runs the real supervisor with a fake prober wrapped in
  the panic decorator, sets the flag, and asserts health goes to `Paused` and then
  to `Running`, each within 2 s. The status bar wiring itself is covered by the UI
  tests; see the PENDING item below for the end-to-end check in the running app.
- [x] DONE - Release build. Command: `pnpm -C ui tauri build` (full bundle, the NSIS
  download worked, nothing was installed).
  - Binary: `D:\cargo-target\netscope\release\NetScope.exe`, 16,287,232 bytes (15.5 MiB).
  - Installer: `D:\cargo-target\netscope\release\bundle\nsis\NetScope_0.1.0_x64-setup.exe`, 4.47 MiB.
  - Build time about 11 minutes from a cold release cache.
  - The build reported one warning, an unused import in `src-tauri/src/logging.rs`
    in release builds. Fixed by gating the import on `debug_assertions`.

## Pending, to run on your desktop

Use the release binary above (or the installer) unless a step says debug build.
Application logs are in `%LOCALAPPDATA%\NetScope\logs`.

- [ ] PENDING - USER: tray icon is visible.
  Steps: start `NetScope.exe`. Look in the notification area (expand the overflow
  chevron if needed). Expect the NetScope icon with a tooltip.
- [ ] PENDING - USER: closing the window hides it to the tray.
  Steps: click the window's close button. Expect the window to disappear and the
  process to stay in Task Manager. Left-click the tray icon to bring it back.
- [ ] PENDING - USER: Tray > Quit exits.
  Steps: right-click the tray icon, choose Quit. Expect the tray icon to go and
  `NetScope.exe` to leave Task Manager within a couple of seconds.
- [ ] PENDING - USER: single instance focuses the existing window.
  Steps: with the app running (window hidden or behind others), start
  `NetScope.exe` a second time. Expect no second process, and the existing window
  to come to the front.
- [ ] PENDING - USER: Overview shows real router, DNS and internet values within 10 s of launch.
  Steps: launch on a working connection. Within 10 s the Router, DNS and Internet
  rows should show millisecond values and the status bar should show `rtr`, `net`
  and `dns` values.
- [ ] PENDING - USER: incident toast.
  Steps: with the app running, unplug the router's WAN cable (the cable from the
  router to the modem or wall socket) for about 1 minute, then plug it back in.
  If that is not practical, block both internet anchors for a minute instead, in
  an elevated PowerShell (this step only, not the app, needs admin):
  `New-NetFirewallRule -DisplayName NetScopeTest -Direction Outbound -RemoteAddress 1.1.1.1,8.8.8.8 -Action Block`,
  then remove it with `Remove-NetFirewallRule -DisplayName NetScopeTest`.
  Expect a Windows toast when the incident opens, and the incident in the
  Activity list on Overview afterwards. Do not disable the network adapter for
  this step: with no adapter there is no network, so NetScope waits quietly and
  opens no incident and shows no toast, by design.
- [ ] PENDING - USER: sleep during an incident, wake on another network.
  Steps: induce an incident as in the step above and keep it going. While the
  incident is open, note the time and sleep the laptop. Move to (or switch the
  Wi-Fi to) another network, for example a phone hotspot, and wake the laptop
  there. Expect the incident in Activity on the first network to end at the last
  reading before the sleep (about the time you noted), with the note "network
  changed" or "asleep", and not at the wake time.
- [ ] PENDING - USER: 24 h run with sparklines.
  Steps: install and run the release build in the tray for 24 h. Open Overview,
  choose the 24 h range. Expect sparklines across the whole window and any
  incidents in Activity.
- [ ] PENDING - USER: resource use while hidden in the tray.
  Steps: hide the window to the tray, open Task Manager > Details, add the
  CPU and Memory (private working set) columns. Expect NetScope under 1% CPU and
  under 50 MB. Note the `msedgewebview2.exe` processes separately; they belong to
  the app but are not counted against the budget.
- [ ] PENDING - USER: `debug_panic_monitor` in the running app.
  Steps: run a debug build (`pnpm -C ui tauri dev`). In the webview devtools
  console run `await window.__TAURI_INTERNALS__.invoke('debug_panic_monitor')`.
  Expect the status bar to show `paused: restarting` and return to `monitoring`
  within 2 s. The core behaviour is already covered by the automated test above.
- [ ] PENDING - USER: phone hotspot shows "Is this your network?".
  Steps: join a phone hotspot. Expect the "Is this your network?" banner on
  Overview. Leave it unanswered and check the profile still reads `Unknown`. (No
  scanning exists in M1; the gate is `Profile::allows_scanning`.)
- [ ] PENDING - USER: no incident spans a sleep.
  Steps: with the app running on a healthy network, sleep the laptop for 10 min,
  then wake it. Expect no incident covering the sleep period in Activity.
- [ ] PENDING - USER: real-incident fixture and detector regression test.
  Steps: launch with `NETSCOPE_RECORD=1` in the environment
  (`$env:NETSCOPE_RECORD = "1"; .\NetScope.exe`). Induce or wait for a real
  incident (unplug the router's WAN cable for 1 min). When it closes, a fixture JSON
  appears in `%APPDATA%\NetScope\records`. Copy it to
  `crates/netscope-core/tests/fixtures/real-<date>.json`, then add a detector
  regression test that replays it and asserts a single `IncidentOpened`. This
  cannot be automated because it needs a real outage.
