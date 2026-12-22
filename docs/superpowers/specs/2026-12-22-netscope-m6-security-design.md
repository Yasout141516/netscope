# NetScope M6: Security — design

Date: 2026-12-22 · Status: approved by owner 2026-12-22 · Parent spec: `2026-12-13-netscope-v1-design.md` (§5.6, §6 screen 6, §10 M6)

Where this document is silent, the parent spec holds. Where they disagree, this document wins for M6.

## 1. Intent

M6 answers one question for the owner: **"Is anything on my home network set up in a way I should change?"** It looks at the router and the devices on the LAN and lists what it found, each with what it is, why it matters and what to do. It only looks; it never changes anything and never tries a password.

The owner also wants to act on findings from this PC. M6 meets that with an **Open router page** action next to the fix steps. Changing router settings from NetScope is deliberately not built (§4.2).

Done when: the UPnP, WPS, Wi-Fi encryption, router admin and port checks run on the owner's own router and the Security screen shows the results (owner acceptance, by hand).

## 2. Goals, non-goals, anti-goals

**Goals**

1. Six read-only checks (§5), each producing findings with a severity of **Review**, **Info** or **OK**.
2. A Security screen built from `docs/design/mockups/Security.dc.html`: a findings table with a severity filter, an "Exposure by device" table, and an inspector with Re-check, Mark as known and Ignore.
3. Known and Ignored marks persist across re-checks and restarts.
4. **Open router page**: opens the router's own admin page in the default browser.
5. App hardening: each window can call only the app commands it needs (§8).

**Non-goals for M6**

- Any action that changes the router: UPnP port-mapping deletion, turning features off, reboot. (§4.2)
- Storing the router password, or any vendor admin API (TP-Link or other).
- Control from a phone, or from outside the home.
- Background checks and notifications. They move to M8, behind a Settings switch.
- Per-brand menu paths in fix steps (parent spec §5.6: generic in v1).
- The mockup's Export button (M8).
- Internet-reachability tests, default-password checks, firmware or CVE lookups (they need an outside server or the internet).

**Anti-goals**

- **Wrong blame.** A NAS sharing files, Remote Desktop on the owner's own PC, or a smart TV's remote-control ports must never show as Review. The rules (§5) are written so normal home setups come out OK or Info, and the tests pin those cases first.
- **Alarm copy.** Parent spec §2: calm, plain wording. No "at risk!", no red walls. Review means "worth a look", not "you've been hacked".
- **The router as a trusted source.** Everything the router sends (SSDP replies, XML, SOAP) is untrusted input (§6).
- **Names in logs.** UPnP mapping descriptions often contain device or people's names. Logs carry counts, durations and error kinds only.

## 3. Constraints

- The handoff's working rules: PowerShell builds, `CARGO_TARGET_DIR=D:\cargo-target\netscope`, no launching the app from agents, never touch the real `%APPDATA%\NetScope` database, no Windows settings changes, live tests only when a task says so.
- **Home gate.** Every check that sends packets (the device scan and SSDP/UPnP) runs only where the M3 scan gate allows it (`src-tauri/src/devices.rs` `gate_on`): a network marked Home, not on VPN, with a router identity. Elsewhere the screen explains why and runs nothing.
- **Nothing leaves the PC.** The only traffic is to the LAN: the existing port scan and SSDP/UPnP to the gateway.
- **Schema.** M6 adds migration v6 (§7). The real database migrates on the owner's next run.

## 4. Approaches

### 4.1 When checks run (owner decided: on demand)

| Option | What it means | Trade-off |
|---|---|---|
| **On demand (chosen)** | Checks run when the Security screen opens and the last check is over 1 hour old, and on Re-check | Simple, fits one day, no nagging |
| Background | Re-run after every automatic device scan, notify on a new Review finding | Catches a router setting that changes, but adds scheduling, dedupe and notification copy, and multiplies wrong-blame and nagging risk |

Background checks are deferred to M8 behind a Settings switch.

### 4.2 Router control (owner decided: from this PC, "Open router page" only)

| Option | Verdict |
|---|---|
| **Open router page (chosen)** | Opens `https://<gateway>` when port 443 is open, else `http://<gateway>`, in the default browser. No deep links: TP-Link admin pages are single-page apps whose routes change with firmware. A Rust command `open_router_page()` takes no arguments: it builds the URL from the current network's gateway IP in app state and opens it with `tauri-plugin-opener`'s Rust API. The plugin's JavaScript permissions are not granted, so the UI can never open an arbitrary URL. |
| UPnP "fix" actions (`DeletePortMapping`) | Not built. The app that opened a mapping usually re-adds it; there is no standard action to turn UPnP off; the same service offers `ForceTermination`, which drops the internet link. The UPnP client may send only `GetGenericPortMappingEntry`, enforced by a typed allowlist. |
| Vendor admin API with the router password | Not in v1. Model- and firmware-specific encryption, firmware that reports success without saving, one admin session at a time. Holding the router password would make NetScope the most valuable target on the PC, and once M7 exposes NetScope's data to AI assistants, attacker-chosen device names become a prompt-injection path to the router. Possible post-v1 "Router actions" milestone, after the exact model is confirmed. |
| Control from a phone | Never through NetScope: it needs NetScope reachable from outside, which is exactly what this screen warns about. TP-Link's own Tether app already does this. |

The footer promise stays true: "NetScope only scans your own network and never tries passwords."

## 5. The checks

A check reads stored facts plus one fresh UPnP probe and produces findings. The rules are a pure function in `netscope-core` (§7), tested without a network.

**Facts each check reads:**

- **Devices and ports:** the latest M3 scan (`devices`, `device_ports`), refreshed by the check itself (§5.7).
- **Wi-Fi:** the latest M4 scan (`wifi_scans`): `security` and `wps` for every BSSID broadcasting the SSID the PC is connected to. No Wi-Fi facts (Ethernet, Location off, no scan yet) → the Wi-Fi checks are skipped and the screen says why (§9).
- **UPnP:** the fresh probe (§6).

### 5.1 UPnP

| Condition | Severity | Title |
|---|---|---|
| The gateway answers SSDP as an InternetGatewayDevice | Review | `UPnP is on` |
| A port mapping points at the router's own address, or forwards to 23, 445 or 3389 on any device | Review | `A UPnP rule exposes {what} to the internet` (one finding per mapping; target = protocol + external port) |
| No answer from the gateway within 3 s | OK | `UPnP looks off` |

"UPnP is on" lists the number of mappings in "What it is". Mapping descriptions are shown in the inspector only, never logged.

### 5.2 WPS

| Condition | Severity | Title |
|---|---|---|
| Any of the home SSID's BSSIDs advertises WPS | Review | `WPS is on` |
| None do | OK | `WPS is off` |

Wording note: the beacon shows WPS is on, not whether its PIN method is. "Why it matters" says: "If the PIN method is enabled, the PIN can be guessed, which gets around your Wi-Fi password." It must not claim the network is guessable outright.

### 5.3 Wi-Fi encryption (new; the data already exists in `wifi::Security`)

| `Security` | Severity | Title |
|---|---|---|
| Open, WEP, WPA | Review | `Wi-Fi uses {name}` |
| OWE | Info | `Wi-Fi uses Enhanced Open` |
| WPA2, WPA2/WPA3, WPA3, Enterprise | OK | `Wi-Fi uses {name}` |

With several BSSIDs on the same SSID, the weakest one decides.

### 5.4 Router admin page

From the gateway's ports in the latest scan:

| Condition | Severity | Title |
|---|---|---|
| 80 open, 443 closed | Review | `Router admin page has no HTTPS` |
| 443 open | OK | `Router admin page offers HTTPS` |
| Neither open | nothing | — |

### 5.5 Risky ports on devices

Ports 21 (FTP) and 23 (Telnet) are added to the M3 port list (`discover/ports.rs` `PORTS`, labels `FTP` and `Telnet`), so every device scan now probes 15 ports.

| Port | Device kind | Severity | Title |
|---|---|---|---|
| 23 Telnet | any, router included | Review | `{device} accepts Telnet` |
| 445 SMB | Phone, Tv, Printer, Camera, Router | Review | `{device} shares files over SMB` |
| 445 SMB | Unknown (kind not recognised) | Info | `{device} shares files over SMB` (it may be a PC or NAS the scan couldn't recognise) |
| 445 SMB | ThisPc, Computer, Nas | — | nothing (normal) |
| 21 FTP | any | Info | `{device} runs an FTP server` |
| 3389 RDP | any | Info | `{device} accepts Remote Desktop` |

One OK summary row when no device has 23 or 445-on-a-non-PC: `No device exposes Telnet or file sharing`.

### 5.6 Unknown devices

From `devices.known` (hidden devices skipped):

- Each unknown device with a real (vendor) MAC → Info, `New device: {name or vendor}`. Target = MAC.
- Unknown devices with private (random) MACs → one grouped Info row, `{n} devices use private addresses`. Target = `private`; `detail` holds the set of MACs.
- **Mark as known** on a single-device finding sets that device's `known` flag too, the same as on the Devices screen.
- **Mark as known** on the grouped row marks the finding only; it never marks the devices known. If a later check finds a private-MAC device that wasn't in the set when it was marked, the row returns to Open, so a new device is never approved silently.

### 5.7 Running a check

`security_check` does, in order:

1. Gate (§3). Refused → no findings change; the screen shows the gate's message.
2. Run the M3 device scan for the network, the same path as Devices' "Scan now". This refreshes devices and ports, with the 15-port list.
3. Run the UPnP probe (§6).
4. Evaluate the rules over the fresh facts.
5. Upsert the findings (§7) and record `checked_ms`.

One check runs at a time; a second Re-check while one runs is ignored. The whole check should finish in about 10 s (scan ≤ 6 s, SSDP wait 3 s, mapping reads bounded).

## 6. The UPnP probe (untrusted input)

- **Discover.** Send an SSDP `M-SEARCH` to `239.255.255.250:1900` for `urn:schemas-upnp-org:device:InternetGatewayDevice:1` and `:2`. Wait 3 s. Accept replies only from the gateway's IP, and only when the `LOCATION` URL's host is that same IP.
- **Describe.** GET the `LOCATION` URL: 3 s timeout, response capped at 64 KB, no redirects. Parse with an XML parser that does not process DTDs. Find the `WANIPConnection` or `WANPPPConnection` service and its `controlURL`. The controlURL must also resolve to the gateway's IP.
- **Read mappings.** SOAP `GetGenericPortMappingEntry` with index 0, 1, … until the router returns an error (713 `SpecifiedArrayIndexInvalid` or any fault), capped at **128** entries. Each response is capped at 16 KB with a 3 s timeout.
- **Allowlist.** The client type can only issue `GetGenericPortMappingEntry`. No `GetExternalIPAddress`, no write actions.
- **Errors.** Any failure after discovery still yields `UPnP is on`, with "NetScope couldn't read its rules" in the detail. Discovery failure yields `UPnP looks off`.
- **Crates (my call):** `ureq` for the two HTTP calls (blocking, on `spawn_blocking`, redirects off) and `quick-xml` (DTDs aren't expanded). The SSDP socket uses the standard library.

## 7. Data

### 7.1 Migration v6: `findings`

```
findings(
  network_id  TEXT NOT NULL,
  kind        TEXT NOT NULL,   -- e.g. upnp_on, upnp_mapping, wps, wifi_security, admin_http, port_telnet, port_smb, port_ftp, port_rdp, unknown_device, private_devices, …_ok
  target      TEXT NOT NULL,   -- MAC for device findings, "router", "wifi", or "tcp:8080" for a mapping
  severity    TEXT NOT NULL,   -- review | info | ok
  status      TEXT NOT NULL,   -- open | known | ignored
  detail      TEXT NOT NULL,   -- JSON: the facts the copy is built from
  first_seen  INTEGER NOT NULL,
  last_seen   INTEGER NOT NULL,
  PRIMARY KEY (network_id, kind, target)
) WITHOUT ROWID
```

- A check upserts every finding it produced: it sets `severity`, `detail` and `last_seen`; it keeps `status` and `first_seen`.
- The screen lists only findings whose `last_seen` equals the latest check's time. A finding that disappears keeps its row and status, so Ignore sticks if it comes back.
- A `security_checks(network_id PK, checked_ms)` row records the latest check per network.
- Device targets use the MAC, never the IP, so marks survive DHCP changes.

### 7.2 Copy lives in Rust

As with M5's report, each finding's title, "What it is", "Why it matters" and "What to do" are built in Rust from `kind` and `detail`, so the UI shows them verbatim. The fix steps are generic (for example "In your router's admin page, look for UPnP, usually under Advanced or NAT Forwarding, and turn it off."), with no brand menu paths.

## 8. App hardening (in M6)

Today every registered command is callable from every window. M6 declares the app's commands in `src-tauri/build.rs` with `tauri_build::AppManifest::commands` and grants them per window:

- `capabilities/default.json` (window `main`): every app command.
- `capabilities/print.json` (window `print`): only `get_print_job` and `print_ready`. It gets no core permissions, because the print page calls no core API. Rust opens, shows and closes the print window. (This narrows the earlier `core:default` grant, per M5 Ruling AD.)

This closes the door before M7 adds a new way in. A test checks that the print capability lists exactly those two app commands.

## 9. Screen

Built from the mockup, in the existing Graphite style and components.

- **Header.** `Security`, the counts (`● {n} Review`, `● {n} Info`, `● {n} OK`), and the line `Checked {devices} devices and your router, {ago}.`
- **Actions.** Re-check (`R`) and **Open router page** (`O`).
- **Findings table.** Severity, Finding, Where, Status, with a filter: All, Review, Info, OK. Status is `Open`, `Known`, `Ignored` or `Passed` (for OK). Ignored rows sort last and are dimmed by text, not only by colour.
- **Exposure by device.** Device, IP, Open ports, Result (the worst severity among that device's findings).
- **Inspector.** Severity, where, status, checked; What it is; Why it matters; What to do; buttons Re-check, Mark as known (`M`) and Ignore (`I`). Marks don't apply to OK rows.
- **Footer.** `NetScope only scans your own network and never tries passwords.`
- **Sidebar badge.** The count of open Review findings on the Security nav item.
- **States.**
  - Not a home network: `Security checks run on networks you've marked as home.` No check runs.
  - VPN on, or no router identity: the gate's existing message.
  - No Wi-Fi facts: the Wi-Fi rows are replaced by one line, `Wi-Fi checks need a Wi-Fi scan.` (with Location off, M4's Location message).
  - Checking: the table stays, with `Checking…` in the header.
- Status is always text plus colour (earlier milestones' rule).

## 10. Testing and acceptance

- **Rules:** table tests over the facts → findings function, wrong-blame cases first: a NAS with 445 → nothing; this PC with 3389 → Info; a TV with 7000/8001 → nothing; WPA2/WPA3 → OK; an Enterprise network → OK.
- **UPnP:** a fake SSDP/HTTP router in tests:
  - a reply from another IP is ignored;
  - a `LOCATION` pointing elsewhere is ignored;
  - an oversized body is cut off;
  - a redirect is not followed;
  - a DTD is not expanded;
  - the 128-entry cap holds;
  - error 713 ends the loop.
- **Store:** migration v6; an upsert keeps the status; an ignored finding stays ignored after it disappears and returns.
- **App:** the gate refuses off-Home; one check at a time; `set_finding_status` with "known" on a device finding sets the device's `known`; the capability files are as in §8.
- **UI:** the screen states in §9, filters, marks, badge, Open router page.
- **Live (owner, by hand, M6 acceptance):** run the checks on the owner's router and record each check's result in `docs/superpowers/spikes/m6-acceptance.md`.

## 11. My calls (for the owner to check)

1. The device scan runs as part of every check, so port findings are always fresh (§5.7).
2. RDP and FTP are Info, never Review; SMB is normal on PCs and NAS (§5.5).
3. The weakest BSSID decides the Wi-Fi encryption finding (§5.3).
4. "Mark as known" on an unknown-device finding also marks the device known on the Devices screen (§5.6).
5. `ureq` and `quick-xml` are the new core crates (§6); `tauri-plugin-opener` is the new app plugin, used from Rust only (§4.2).
8. SMB on a device whose kind wasn't recognised is Info, not Review (§5.5).
9. Marking the grouped private-address row known never marks devices known, and a new private device reopens it (§5.6).
6. The capability split lands in M6, not M8 (§8).
7. Wording for all findings is generic and calm; no brand paths (§7.2).
