# M3 acceptance (Devices)

Status as of 2026-12-18, branch `feat/m3-devices`. Items marked DONE were run in
the development environment and the evidence is given. Items marked PENDING - USER
need the real app, real devices or wall-clock time, so they are left for you to
run. Each has exact steps.

## Automated

- [x] DONE - Smoke test across 8 routes and 6 themes, no console errors and no
  serious or critical axe violations. Command: `pnpm -C ui e2e`. Result: 60 passed
  (same count as M2; Devices was already one of the 8 routes). The mock now
  answers `list_devices` with `devicesFixture()` (plus the other device
  commands) and the `/devices` check waits for the cell `192.168.0.1`, so the
  table, banner and event log are in the axe pass. The first run found one real
  violation, `color-contrast` in the Paper theme: the Online text (`--ok` on the
  selected row's `--sel`) was 4.38:1. Fixed in `Devices.module.css` by mixing 25%
  of `--text` into the status colour on the selected row.
- [x] DONE - UI unit tests and typecheck. `pnpm -C ui test`: 100 passed (8 files).
  `pnpm -C ui typecheck` and `pnpm -C ui build`: clean.
- [x] DONE - Rust gates. `cargo fmt --all --check` clean, `cargo clippy --workspace
  --all-targets -- -D warnings` clean, `cargo clippy -p netscope-core --all-targets
  --features live,specta -- -D warnings` clean, `cargo test --workspace`: 390
  passed, 0 failed (core unit 333, app 43, other integration 14).
- [x] DONE - Live name sources. `live_name_sources_return_within_their_timeouts`
  passes on the dev PC (Wi-Fi, 192.168.0.245/24, no VPN).
- [x] DONE - Live sweep. `cargo test -p netscope-core --features live -- live_`:
  `live_sweep_finds_the_gateway_under_6s` passes on the dev PC: 253 targets, 3
  found, **3 490 ms**. With the original 64-thread cap it took 12 707 ms:
  `SendARP` blocks about 3 s on an address with no device, so 64 workers needed 4
  waves. The ceiling is now 256 small-stack (64 KiB) workers, one wave for a /24;
  the plan's Global Constraint was changed to match.
- [ ] PENDING - USER: release build. Not rebuilt for this document.

## Pending, to run on your desktop

First replace the tester's build at `D:\NetScope-test` with an M3 build. Quit
NetScope from its tray icon, then in PowerShell from `D:\netscope`:

```powershell
$env:CARGO_TARGET_DIR = "D:\cargo-target\netscope"
pnpm -C ui tauri build
Copy-Item D:\cargo-target\netscope\release\NetScope.exe D:\NetScope-test\ -Force
Copy-Item D:\cargo-target\netscope\release\bundle\nsis\NetScope_0.1.0_x64-setup.exe D:\NetScope-test\ -Force
```

The first launch of an M3 build migrates `%APPDATA%\NetScope\netscope.db` to
user_version 4. After that an M2 build cannot start (`open_store` fails with `StoreError::Migration`, from rusqlite_migration's `MigrationDefinitionError::DatabaseTooFarAhead`, and the app's setup returns that error); no
data is lost. Keep a copy of the file first if you want to go back.
Start `D:\NetScope-test\NetScope.exe`. Logs are in `%LOCALAPPDATA%\NetScope\logs`.

- [ ] PENDING - USER: scan on the Home network.
  Steps: set the network to Home, open Devices and press Scan. Devices should
  appear within 6 s; `ScanReport.sweep_ms` is in the log line `device scan
  finished`. Expect about 3.5 s for a /24 (the live test measured 3.5 s); record
  the real number. Compare the list with
  `Get-NetNeighbor -AddressFamily IPv4 -State Reachable,Stale` and the router's
  DHCP client list: every device on the network should be present.
- [ ] PENDING - USER: a rename survives a relaunch.
  Steps: rename a device, Quit from the tray, relaunch. The name is still there.
- [ ] PENDING - USER: new-device notice.
  Steps: join a new device (a phone on Wi-Fi). Within 10 minutes a toast appears
  and the row shows "NEW".
- [ ] PENDING - USER: Not mine turns scanning off.
  Steps: mark the network Not mine. The Devices screen shows the off state
  ("Scanning is off on networks you don't own."), and the log shows no sweep for 15
  minutes.
- [ ] PENDING - USER: firewall prompt for mDNS.
  Steps: on the first scan on this PC, note whether Windows shows a firewall prompt
  for mDNS (UDP 5353) and record the result here. If one appears, treat it as an
  open issue for M8 packaging.
