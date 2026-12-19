# M4 acceptance (Wi-Fi)

Status as of 2026-12-19, branch `feat/m4-wifi`. Items marked DONE were run in the
development environment and the evidence is given. Items marked PENDING - USER
need the real app, the Windows Location setting or a cable, so they are left for
you to run. Each has exact steps.

## Automated

- [x] DONE - Smoke test across 8 routes and 6 themes, no console errors and no
  serious or critical axe violations. Command: `pnpm -C ui e2e`. Result: 60 passed
  (same count as M3; Wi-Fi was already one of the 8 routes). The mock now answers
  `get_wifi` and `scan_wifi` with `wifiFixture()` (18 networks) and
  `open_location_settings` with null, and the `/wifi` check waits for the row
  button "Flat-3B", the "Networks per channel" heading and the "Channel advisor"
  heading, so the chart, advice card and table are in the axe pass. No
  axe violation was found on the Wi-Fi screen in any theme, so no fix was needed.
  (The SSID is a row header holding a button, not a cell, so the wait uses
  `getByRole('button')`.)
- [x] DONE - UI unit tests and typecheck. `pnpm -C ui test`: 132 passed (after the
  final-review fixes; 129 before).
  `pnpm -C ui typecheck` and `pnpm -C ui build`: clean.
- [x] DONE - Rust gates. `cargo fmt --all --check` clean, `cargo clippy --workspace
  --all-targets -- -D warnings` clean, `cargo clippy -p netscope-core --all-targets
  --features live,specta -- -D warnings` clean, `cargo test --workspace`: 472
  passed, 0 failed, 1 ignored (core unit 395, app 63, other integration 14), after
  the final-review fixes (468 before).
- [x] DONE - Live WLAN reads, Location OFF on the dev PC. Command:
  `cargo test -p netscope-core --features live -- live_wifi --nocapture`: 3 passed.
  - `live_wifi_reads_the_current_link`: Ok, RSSI -65 dBm, channel 161, 5 GHz; SSID,
    BSSID and link rate unknown (Windows hides them while Location is off). An
    earlier run (Task 2) read -67 dBm on the same channel.
  - `live_wifi_scan_returns_networks_or_location_off`: `LocationOff` in 216 ms
    (322 ms in Task 2; 335 ms in the final-review run). This is the Location gate
    path working as designed.
  - `live_wifi_cached_list_reports_location_off`: the no-scan BSS list the view
    uses to detect Location (`bss_list(false, 0)`, WlanGetNetworkBssList without a
    scan) returned `LocationOff` in 284 ms. So the Location chip and gate detect
    Location off from the cached read too, not only from a scan.
  - So the populated-scan path (BSS list, IE parsing, channel map) has NOT yet run
    against real hardware. See the first pending item.
- [ ] PENDING - USER: release build. Not rebuilt for this document.

## Pending, to run on your desktop

Build and install as for M3 (quit NetScope from its tray icon, then in PowerShell
from `D:\netscope`):

```powershell
$env:CARGO_TARGET_DIR = "D:\cargo-target\netscope"
pnpm -C ui tauri build
Copy-Item D:\cargo-target\netscope\release\NetScope.exe D:\NetScope-test\ -Force
Copy-Item D:\cargo-target\netscope\release\bundle\nsis\NetScope_0.1.0_x64-setup.exe D:\NetScope-test\ -Force
```

- [ ] PENDING - USER: database migration. The first launch of a build from this
  branch migrates `%APPDATA%\NetScope\netscope.db` to user_version 5. After that an
  M3 build cannot start (`open_store` fails with `StoreError::Migration`, from rusqlite_migration's `MigrationDefinitionError::DatabaseTooFarAhead`, and the app's setup returns that error); no data is lost. Copy the file
  first if you want to go back. Nothing in this branch's checks opened the real
  database.
- [ ] PENDING - USER: Location ON.
  Steps: Settings > Privacy & security > Location > turn "Let desktop apps access
  your location" on. First re-run the live test:
  `cargo test -p netscope-core --features live -- live_wifi --nocapture`. The scan
  test should now print a network count and a scan time instead of `LocationOff`;
  record both here. Then start NetScope and open Wi-Fi:
  - Signal, channel and speed show.
  - The chart has bars on both bands (use the band switch).
  - The table lists networks, "(you)" first, with "Show all <n>".
  - Compare with `netsh wlan show networks mode=bssid`: SSIDs, channels and signal
    should roughly match (netsh gives percent, not dBm).
  - The advice reads sensibly for your router's channel. It is text only; nothing
    on the router changes.
- [ ] PENDING - USER: Location OFF and recovery.
  Steps: turn "Let desktop apps access your location" off, then open Wi-Fi.
  - The Location gate shows, with the time of the last scan.
  - Signal and channel still show (current connection works without Location).
  - "Open Windows settings" opens Settings > Privacy & security > Location.
  - Turn Location on and switch back to NetScope. The gate disappears and a new
    scan runs, without a restart.
- [ ] PENDING - USER: Ethernet (if a cable is available).
  Steps: plug in Ethernet and disable Wi-Fi (or just disconnect from Wi-Fi), open
  Wi-Fi. The wired explanation shows ("Wi-Fi isn't in use"), not an error.
