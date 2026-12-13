# NetScope v1 — design

Date: 2026-12-13 · Status: draft for review · Owner: Yasin

UI target: the Graphite screens in the "NetScope UI demo" canvas (private artifact `e7dcc8f4-cede-4094-8dbd-b81eb9e3e7a0`). Screens 1–8 there are the visual spec. Where this document and the mockups disagree, this document wins.

## 1. What it is and why

NetScope is a Windows desktop app, written in Rust with Tauri, that answers one question home and small-office users keep asking: **"my internet is bad — whose fault is it?"**

It watches the path from this PC to the internet layer by layer (this PC → Wi-Fi → router → DNS → ISP → internet). When something goes wrong it names the layer that failed, keeps the evidence, and turns that evidence into a report you can send to your provider.

Why build it:

- **Portfolio.** Yasin wants a Rust project that stands out to recruiters. A native desktop app that talks to Windows networking APIs, runs a background monitor, stores time series, and has a polished themed UI shows systems work, not a tutorial clone.
- **Real use.** Yasin sells networking products. Customers blame the router when the ISP is at fault and vice versa. A tool that settles that with evidence is useful to him and to them.
- **The gap.** Existing tools each do one slice. Fing finds devices. Sniffnet (44k stars) monitors traffic. Wi-Fi analysers show channels. A script can ping. None of them keeps a history, decides which layer failed, and writes the complaint for you. That combination is the product.

What sets it apart from "a script that pings": always-on history, a blame verdict with evidence, the ISP report, and a UI a non-technical person can read.

## 2. Goals, non-goals, anti-goals

**Goals for v1**

1. **Blame finder (Diagnose).** Tests each layer and names the first one that fails, with measured evidence and a plain-English verdict. It works for "right now" and for a past incident from the history.
2. **Monitor (outage log).** Runs in the background (tray) and probes the router, DNS and internet every 5 s. It detects outages and slow periods and stores them. It shows a week-by-hour grid, an events table and speed by time of day.
3. **ISP complaint report.** Builds a one-page report from logged incidents: when, how long, which layer, and proof that the home network was fine. Exports to PDF and copies as text.
4. **Devices.** Finds everything on the local network without admin rights: IP, MAC, vendor, name, open ports, first seen. It flags private (random) MACs and alerts on new devices. You can name devices.
5. **Wi-Fi.** Shows your signal, channel and link speed, nearby networks per channel on 2.4 and 5 GHz, and a channel suggestion. It handles the Windows Location permission properly.
6. **Security checks.** Read-only checks on your own network: UPnP on, WPS on, router admin page over HTTP, unknown devices, risky open ports. Each finding says what it is, why it matters and what to do.
7. **Themes.** The six Graphite themes (Graphite, Paper, Midnight, Forest, Dusk, High Contrast), Follow Windows, density, and installable `.netscope-theme.json` files that are checked for contrast before they apply.
8. **No admin, no cloud.** Everything runs as a normal user. Nothing leaves the PC except the probes themselves.
9. **Network profiles.** Only networks you mark as **Home** get device sweeps, port checks and security checks. Any other network (café, office, hotel) gets only the latency monitor and diagnose. History is kept per network. *(Added in CEO review.)*
10. **MCP server for AI agents.** A small `netscope-mcp` binary lets Claude or any MCP client ask "why is my internet slow?" through read-only tools. It is off until you allow it in Settings. *(Added in CEO review.)*

**Non-goals for v1**

- Traffic capture or per-app bandwidth (Sniffnet's territory; it also needs a packet driver).
- Wi-Fi site survey or heat maps (dropped by Yasin).
- macOS and Linux builds. The core is written so they can come later; v1 ships Windows only.
- Accounts, sync, cloud dashboards, telemetry.
- Controlling the router (changing settings for the user). v1 tells you what to change; it doesn't log in.
- Speed tests of any kind, scheduled or manual. v1 records only the latency and loss it measures itself. The ISP report quotes those, not Mbps. *(Decided in CEO review.)*
- A command-line tool and a shareable diagnosis bundle (offered in the CEO review and not taken; see "Not in scope").

**Anti-goals: these would make v1 a failure even if it works**

- It looks AI-generated or like a template dashboard. The Graphite mockups set the bar.
- It needs "Run as administrator", or installs a driver.
- It scares people. Security findings are calm and specific, never "your network is at risk!".
- It drains battery or floods the network. The monitor must be cheap: well under 1% CPU and under 50 MB of RAM in the tray.
- It blames the wrong layer. A wrong verdict is worse than no verdict, so the engine says "not sure" when the evidence is mixed.

## 3. Constraints and known facts

From the spike on Yasin's PC (Windows 11, normal user), 2026-12-13:

- **ARP sweep works without admin.** `SendARP` across a /24 on threads found all devices in 3.3–4.3 s and matched `Get-NetNeighbor`.
- **MAC vendor lookup works.** `oui-data` identified the TP-Link router and Samsung TV. Random MACs are detected from the locally-administered bit (0x02).
- **mDNS found nothing** on his network. It stays as a naming source but can't be relied on.
- **Wi-Fi scanning is blocked when Location is off.** On Windows 11 24H2, `WlanGetNetworkBssList` returns ACCESS DENIED (5) unless "Let desktop apps access your location" is on. Editing the registry did not take effect. The app must detect this and send the user to `ms-settings:privacy-location`.
- **ICMP without admin.** `IcmpSendEcho2` works for normal users (winping and ping-async use it). Setting a TTL in `IP_OPTION_INFORMATION` gives traceroute without raw sockets. This still needs a quick confirmation spike (M0).

Machine and tooling:

- Rust toolchains: MSVC (VS Build Tools 2026 at `E:\VS\BuildTools`) and `stable-x86_64-pc-windows-gnu`. Build from PowerShell, because Git Bash's `link` shadows MSVC's linker.
- C: has about 10 GB free. Keep `CARGO_TARGET_DIR` and the pnpm store on D: or E:.
- JS tooling uses pnpm.

## 4. Approaches considered

**A. Tauri 2 + Rust core crate + React/TypeScript UI (chosen).**
The network code lives in a plain Rust library crate (`netscope-core`) with no Tauri dependency. A thin Tauri app crate exposes it through commands and events. The UI is React + TypeScript + Vite, styled with the Graphite CSS variables.
- Pros: the core is testable on its own and reusable for a CLI. Tauri gives tray, notifications, auto-start and a small installer. Yasin already knows React from Jot.
- Cons: two languages, and an IPC boundary to keep typed.

**B. Pure Rust UI (egui, Slint or Iced).**
- Pros: one language, smaller binary.
- Cons: matching the Graphite look (type, tables, themes, charts) is far more work. It reads less like a polished product.

**C. Tauri with a Svelte or Solid UI.**
- Pros: smaller and faster than React.
- Cons: a new framework for Yasin while he is also learning Rust. React is enough at this size.

A was chosen: the UI quality bar is high, React gets there fastest, and keeping the core separate preserves the "serious Rust" story.

## 5. Architecture

```
┌──────────────────────── NetScope.exe (Tauri 2) ────────────────────────┐
│  WebView2 UI (React + TS)                                              │
│   screens: Overview · Devices · Wi-Fi · Diagnose · Monitor ·           │
│            Security · Reports · Settings                               │
│        ▲ typed commands (tauri-specta)      ▲ events (monitor ticks,   │
│        │                                    │  incidents, scan progress)│
│  ──────┴────────────── app crate (src-tauri) ┴──────────────────────── │
│   tray · notifications · autostart · single instance · settings        │
│  ───────────────────────── netscope-core ───────────────────────────── │
│   net::iface    default interface, gateway, DNS servers (netdev)       │
│   probe         ICMP echo / TTL trace (IcmpSendEcho2), TCP connect,    │
│                 DNS lookup (hickory) behind a Prober trait             │
│   discover      ARP sweep (SendARP), OUI, mDNS, NetBIOS, port probe    │
│   wifi          WLAN API: current link, BSS list, IEs (WPS), location  │
│   monitor       5 s scheduler → samples → incident detector            │
│   diagnose      layer tests + verdict engine (pure function)           │
│   security      UPnP/SSDP, router HTTP/HTTPS, WPS, risky ports         │
│   report        incident → report model → HTML → PDF                   │
│   store         SQLite (rusqlite, bundled, WAL), migrations, rollups   │
│   theme         token schema, file validation, WCAG contrast           │
└────────────────────────────────────────────────────────────────────────┘
```

Process model: one process. The window can close while the app stays in the tray, and the monitor keeps running. Async runtime: tokio (Tauri already uses it). Blocking Win32 calls (`SendARP`, `IcmpSendEcho2`) run on `spawn_blocking` or a small dedicated pool.

### 5.1 Probing

- `Prober` trait with `icmp(target, ttl, timeout)`, `tcp_connect(addr, timeout)` and `dns(server, name, timeout)`. The real implementation uses Win32. Tests use a scripted fake.
- **Targets.** Router = default gateway. DNS = the system's configured resolver, asked for a rotating set of well-known names. Internet = two anchors (1.1.1.1 and 8.8.8.8 by default, configurable), counted as up if either answers. ISP = the **first responding hop outside the LAN subnet**, learned by a TTL trace on start, on a network change, and hourly. It is not "the first public IP": with carrier-grade NAT, the ISP's first hops use 100.64.0.0/10 addresses. A double-NAT setup (a second private hop that is also a home router) is detected and labelled "second router" rather than ISP.
- **Monitor cadence.** Every 5 s: one ICMP to the router, the ISP hop and the internet anchors, plus one DNS query. That is 4–5 tiny packets per 5 s, well inside the budget. The tick uses `MissedTickBehavior::Skip`. Every probe has a 1 s timeout, so a slow tick never stacks up behind the next.
- **DNS must bypass caches.** The Windows DNS client cache would answer in about 0 ms and hide a dead resolver. So DNS probes send a single UDP query straight to each configured server IP using `hickory-proto` (no resolver, no cache). Names rotate through a list of 20 popular domains.
- **Wi-Fi and the PC are sampled too.** Each tick also reads the current connection's RSSI and link rate (`WlanQueryInterface`; no Location needed, confirmed in M0), plus the adapter's send and receive byte counters (`GetIfEntry2`). The PC layer listens for adapter-down and network-change events (`NotifyIpInterfaceChange`, `WlanRegisterNotification`) rather than polling. *(Eng review.)*

### 5.2 Incident detection

- A sample is `{ts, layer, rtt_ms | timeout}`.
- Per layer, a sliding window of 12 samples (60 s) gives a loss % and a p95.
- States: `ok` → `slow` (p95 over the layer's threshold, or loss of 3–20%) → `down` (loss over 20%, or 3 timeouts in a row). Hysteresis: it needs 2 clean windows to return to `ok`.
- An **incident** opens when any layer leaves `ok` and closes when everything is back. It stores the start and end, the worst layer, the peak loss and RTT, and the culprit from the verdict engine.
- Default thresholds: router 30 ms, DNS 150 ms, ISP hop 80 ms, internet 150 ms. They are configurable and documented.

### 5.3 Verdict engine (the blame finder)

This is a pure function: `fn verdict(evidence: &LayerEvidence) -> Verdict`. It is fully unit-tested with fixture timelines.

- Layers are ordered: PC (adapter up, has IP and gateway) → Wi-Fi (connected, RSSI, link rate; skipped on Ethernet) → Router → DNS → ISP → Internet.
- **Hop pings are not proof on their own.** ISP routers often deprioritise ICMP addressed to themselves while forwarding traffic normally. So the ISP layer counts as **bad** only when the internet anchors are also bad over the same window and the router is fine. Loss or latency at the ISP hop that doesn't carry through to the anchors is shown in the trace as "hop is slow to answer pings (normal)" and ignored. When the anchors are bad but the ISP hop is clean, the culprit is "Beyond your provider". *(Eng review: without this rule the blame finder would routinely blame innocent ISPs.)*
- **Your own traffic.** If the adapter was more than 80% of its 7-day peak throughput during the incident (from the byte counters), confidence drops to low. The verdict adds "Your own uploads or downloads were heavy at the time", since the cause may be a saturated link (bufferbloat), not the ISP. *(Eng review.)*
- **Rule: the first layer that is bad while every layer before it is good is the culprit.** If a layer before it is also bad, blame moves to the earlier one.
- **DNS special case:** internet IPs answer but names don't resolve, so DNS is the culprit even though "internet" is fine.
- **Confidence:** `high` when the culprit is clearly bad (loss ≥ 20% or timeouts) and every layer before it is clearly fine across the same window. `low` when the signals overlap or there are too few samples. Then the UI says "Not sure yet — here's what we saw".
- **Output:** culprit, confidence, a one-line headline, a detail sentence, and the per-layer evidence rows shown in the Diagnose table.
- "Right now" mode runs the layer tests on demand (about 10 s). "Past incident" mode builds the evidence from stored samples.

### 5.4 Device discovery

- **Sweep:** `SendARP` on every address in the interface's subnet. The thread pool is capped at 64, with subnets larger than /22 rejected or capped. It also reads the OS neighbour table (`GetIpNetTable2`) for free hits.
- **Enrichment, in parallel and each with a timeout:**
  - OUI vendor via `oui-data`
  - private-MAC flag
  - reverse DNS through the router
  - NetBIOS name query (UDP 137)
  - mDNS browse (5 s)
  - TCP connect to a short list of ports (22, 80, 443, 445, 554, 1900, 3389, 5000, 7000, 8001, 8008, 8080, 9100)
- **Identity:** keyed by MAC within a network profile. A private-MAC device that rotates its MAC is matched heuristically by hostname and vendor, and the user can merge two entries. Devices not seen for 30 days are hidden (still searchable), so rotating MACs don't bloat the list after months of use. Named and known devices are never hidden.
- **Home networks only.** Sweeps, enrichment and port checks run only on networks marked Home (§5.11).
- **Background:** a light ARP-only sweep every 10 minutes while the monitor runs. A new MAC raises a "new device" notification. Port probes run only when a device is first seen, once a day after that, and on demand. Probing every device's ports every 10 minutes would be noisy and could trip home security products. Concurrency is capped at 32 connections, with a 500 ms timeout each. *(Eng review.)*

### 5.5 Wi-Fi

- `WlanOpenHandle` → enumerate interfaces → `WlanQueryInterface` (current connection, RSSI, link rate) → `WlanScan` + `WlanGetNetworkBssList` (neighbours).
- **Location gate:** if the BSS list returns error 5, the UI shows the Location notice with a button that opens `ms-settings:privacy-location`, and re-checks when the window regains focus. The current-connection info still shows without Location, if Windows allows it (confirm in the M0 spike).
- **Channel map:** BSS entries are grouped by channel and band. Channel width comes from the HT/VHT/HE IEs.
- **Channel advice:** pick the least-crowded of 1/6/11 on 2.4 GHz, weighted by neighbour RSSI. On 5 GHz, any channel with no strong neighbour within its width is fine. The advice is text only; NetScope doesn't change router settings.
- WPS on/off comes from the WPS vendor IE in the router's own beacon, which feeds the Security screen.

### 5.6 Security checks (read-only)

- **UPnP on:** SSDP M-SEARCH for an InternetGatewayDevice; if found, list its port mappings (`GetGenericPortMappingEntry`).
- **WPS on:** from the beacon IE (§5.5).
- **Router admin over HTTP only:** TCP 80 open and 443 closed on the gateway.
- **Unknown and new devices:** from Devices.
- **Risky open ports on LAN devices:** Telnet (23), SMB (445) on non-PCs, RDP (3389) and similar.
- Each finding has a severity of Review, Info or OK, plus what it is, why it matters, and what to do. Fix steps for routers are generic in v1, with per-brand menu paths as a later add-on.
- **Out of scope:** password guessing, exploit checks, and "reachable from the internet" tests, which need an outside server. The mockup's "router admin not reachable from the internet" row is replaced with "No UPnP port mapping exposes the admin page".

### 5.7 Reports

- **Report model:** period, incidents (start, end, length, layer, peak loss, peak RTT, router RTT during), summary counts (outage minutes, slow minutes, evening p95 latency compared with daytime), and the user's ISP name from Settings. There is no Mbps anywhere. The Reports mockup's "Evening speed / Plan speed" boxes become "Evening latency (p95) / Daytime latency (p95)".
- **Rendering:** an HTML template using the Paper theme for print, then PDF through WebView2's `PrintToPdf`, falling back to the user's print dialog. The decision is in §11.
- "Copy summary" puts a plain-text version on the clipboard for chat or email.
- The second report is a Network inventory (the device list as CSV or PDF).

### 5.8 Storage

SQLite at `%APPDATA%\NetScope\netscope.db`, in WAL mode, with migrations via `rusqlite_migration`.

- `samples(network_id, layer, ts, value REAL NULL, ok) PRIMARY KEY (network_id, layer, ts) WITHOUT ROWID`: raw, kept 7 days. `value` is RTT in ms for router, ISP, internet and DNS; RSSI for Wi-Fi; bytes per second for the adapter's throughput. *(Eng review: the schema was RTT-only and couldn't hold Wi-Fi evidence for past incidents.)*
- `monitor_state(network_id PK, updated_at, layer_states JSON, heartbeat)`: upserted every tick. It is the source of truth for "current state" for any reader outside the monitor task, including `netscope-mcp`, which can't see the app's memory.
- `rollup_1m(minute, layer, n, lost, p50, p95, max)`: kept 90 days.
- `incidents(id, network_id, start, end NULL, worst_layer, culprit, confidence, peak_loss, peak_rtt, notes)`. On start-up, any incident with `end IS NULL` is closed at its last sample's timestamp and noted "monitor stopped". An app crash mid-incident therefore never leaves an incident open forever.
- `devices(mac PK, first_seen, last_seen, ip, vendor, hostname, user_name, kind, private_mac, known)` and `device_ports(mac, port, seen)`.
- `wifi_scans(ts, ssid, bssid, channel, band, width, rssi, security)`: last 7 days.
- `findings(id, kind, target, severity, status, first_seen, last_checked)`.
- `settings(key, value)` and an installed-themes folder at `%APPDATA%\NetScope\themes\`.

**Connections:** a single writer thread owns the write connection and takes batched messages over a channel: one transaction per tick, holding all of that tick's samples plus the `monitor_state` upsert. Reads use a pool of two read-only connections on `spawn_blocking`. This keeps the sync `rusqlite` calls off the tokio workers, and there are never two writers. *(Eng review.)*

Size: about 6 sample rows per tick (4 probe layers + Wi-Fi + throughput), or about 104k rows a day. That's fine for 7 days raw (about 730k rows, under 50 MB with `WITHOUT ROWID`). An hourly job rolls up and prunes in batches of 10k rows, so the writer is never blocked for long.

### 5.9 UI

- React 19 + TypeScript + Vite, with pnpm (`node-linker=hoisted` as in Jot) and React Router for the eight screens.
- **Styling:** the Graphite tokens as CSS variables on `<html data-theme>`, copied from the mockup's six theme blocks, with plain CSS modules. Don't add a component library; the look comes from the tokens and a handful of primitives (Button, Kbd, Table, StatusLabel, Inspector, Sparkline, Tooltip, Segmented, Switch).
- **Charts:** hand-rolled SVG (sparklines, line chart, bars, week grid), following the dataviz rules: two series max (`--s1`, `--s2`), a hover tooltip, and direct labels. Don't add a chart library.
- **Theme:** stored in settings and applied before first paint, so there's no flash. Follow Windows uses `prefers-color-scheme`.
- **Keyboard:** the shortcuts shown in the mockups are real. Ctrl K opens a command palette; single letters are scoped per screen. Every action can also be done by clicking.
- **State:** TanStack Query only. Monitor events update the cache with `queryClient.setQueryData`, so there is no second store (Zustand dropped in the eng review).
- **IPC types:** generated by `tauri-specta`, so the Rust structs are the single source of truth.

### 5.10 Theme files

- `.netscope-theme.json` has `name`, `kind` (`light` | `dark`) and `colors` covering some or all of the 19 tokens. Missing tokens are filled from Graphite (dark) or Paper (light).
- **Validation in Rust** (`theme` module), run before install:
  - every text token against bg, panel and log must reach ≥ 4.5:1 (WCAG)
  - `s1` and `s2` must stay apart for colour-blind users (OKLab ΔE ≥ 8 after CVD simulation, the same rule as the dataviz validator)
  - ok, warn and bad must be distinct
- **"Fix and install"** nudges failing text tokens' lightness until they pass. Themes can be exported too.

### 5.11 Network profiles

- **Network identity:** gateway MAC + SSID for Wi-Fi, or gateway MAC + adapter for Ethernet. Every sample, incident, device and finding carries a `network_id`.
- **First join:** a non-blocking banner asks "Is this your network?" with **Home** and **Not mine** buttons. Until it's answered, the network is treated as Not mine.
- **Home:** everything runs.
- **Not mine:** only the 5 s monitor (router, ISP, internet, DNS) and Diagnose run. There are no ARP sweeps, port probes, SSDP or security checks. The Devices and Security screens show "Scanning is off on networks you don't own", with a button to mark the network Home.
- Settings › Networks lists known networks. You can rename, change the profile, or forget one (deleting its history).

```mermaid
flowchart LR
  J[Network change event] --> K{Known network?}
  K -- no --> A[Ask: Home / Not mine<br/>default Not mine] --> P
  K -- yes --> P{Profile}
  P -- Home --> F[monitor + diagnose + sweeps + security]
  P -- Not mine --> L[monitor + diagnose only]
```

### 5.12 MCP server (`netscope-mcp`)

- A separate small binary in the workspace, built on the official Rust MCP SDK (`rmcp`) over stdio. An MCP client such as Claude Desktop or Claude Code launches it.
- **Off by default.** Settings › Privacy › "Allow AI assistants to read NetScope" writes a flag to the database. With the flag off, every tool returns a clear "disabled in NetScope settings" error. Settings shows the exact config snippet to paste into the client.
- **Read-only tools:**
  - `status()`: current layer states, read from `monitor_state` (§5.8); it reports "monitor not running" if the heartbeat is older than 15 s
  - `diagnose_now()`: runs the layer tests itself through `netscope-core`, about 10 s
  - `list_incidents(since)`
  - `get_incident(id)`: evidence rows plus the verdict
  - `list_devices(new_only)`: from the database only; never triggers a sweep
  - `wifi_summary()`
- **No write or scan tools.** MACs are partly masked unless "Share full device details" is on.
- **Access:** it opens the SQLite database with `SQLITE_OPEN_READ_ONLY`, which WAL allows alongside the running app. The `-wal` and `-shm` files sit in the same user-owned folder, so this works without the app's help. It is shipped as a separate console binary next to `NetScope.exe` (Tauri `externalBin`), not as a flag on the GUI exe, because a GUI-subsystem exe's stdio is unreliable for MCP's stdio transport. If the app isn't running, it still answers from history and says the monitor isn't running.

### 5.13 Health, logging and failure reporting

The monitor must never die silently. A supervisor task restarts it with backoff (1 s → 60 s) and writes a heartbeat every tick. The UI status bar shows `● monitoring`, `● paused: <reason>`, or `● stalled` when the heartbeat is more than 15 s old.

| Failure | Trigger | Handler | What the user sees |
|---|---|---|---|
| Probe timeout | Target doesn't answer | Recorded as data (`ok=false`) | Loss in charts; not an error |
| Win32 error | `SendARP`, `IcmpSendEcho2` or WLAN returns an error code | `WinApiError{call, code}` logged; probe retried next tick | After 3 in a row, an amber status-bar note with the call name |
| Monitor task panic | A bug | Supervisor catches it, logs the backtrace, restarts | `● paused: restarting`; a toast after 3 restarts in 10 min |
| Store write fails | Disk full, locked or corrupt | Samples buffered in memory (up to 10 min), retried | A red banner, "History isn't being saved — <reason>" |
| Database corrupt on start | Integrity check fails | Renamed to `.corrupt-<date>`, fresh database created | A one-time notice explaining what was kept |
| Wi-Fi unavailable | Location off, WlanSvc stopped, or no adapter | `WlanUnavailable(kind)` | The Location gate, or "Wi-Fi service is off" / "No Wi-Fi adapter" |
| Not a Home network | Profile is Not mine | Sweeps skipped | The "Scanning is off…" state |
| Theme file invalid | Bad JSON, unknown tokens, or failed contrast | `ThemeError` with the list of failures | The install row shows Blocked with reasons and "Fix and install" |
| PDF export fails | WebView2 print error | Falls back to the print dialog | "Couldn't save the PDF directly — use Print → Save as PDF" |
| MCP disabled | The setting is off | Tool returns an error | The agent tells the user to enable it |

- **Logs:** `tracing` with a rolling file appender at `%LOCALAPPDATA%\NetScope\logs` (7 files × 5 MB), plus a panic hook that writes to the log.
- **Help › Export diagnostics** writes a zip with the logs, app and OS version, settings, and the last 24 h of incidents, with MACs and SSIDs masked, for bug reports.
- **No telemetry.**

### 5.14 Incident state machine

```mermaid
stateDiagram-v2
  [*] --> ok
  ok --> slow: p95 > threshold OR loss 3–20%
  ok --> down: loss > 20% OR 3 timeouts in a row
  slow --> down: loss > 20% OR 3 timeouts
  down --> slow: loss 3–20% for one window
  slow --> ok: 2 clean windows
  down --> ok: 2 clean windows
  ok --> asleep: sample gap > 30 s (sleep or resume)
  slow --> asleep
  down --> asleep
  asleep --> ok: first window after wake
```

An incident opens on the first layer that leaves `ok` and closes when every layer is `ok` again. `asleep` never opens or extends an incident.

### 5.15 Data flow

```mermaid
flowchart LR
  T[tokio 5 s tick] --> PR[Prober<br/>ICMP · DNS · TCP]
  PR --> S[samples]
  S --> DB[(SQLite WAL)]
  S --> D[incident detector]
  D -->|open/close| I[incidents] --> DB
  I --> V[verdict engine] --> DB
  D -->|events| UI[WebView UI]
  DB --> UI
  DB -->|read-only| MCP[netscope-mcp]
  H[hourly job] -->|rollup + prune| DB
```

## 6. Screens (from the mockups)

| # | Screen | v1 content | Data source |
|---|---|---|---|
| 1 | Overview | Layer table with sparklines (1 h / 24 h / 7 d), status line, activity log, inspector | rollups, incidents, events |
| 2 | Devices | Device table, All/New/Named filter, new-device notice, inspector (identify, ports, rename, mark known) | devices, device_ports |
| 3 | Wi-Fi | Signal, channel and speed strip, channel chart, advisor, nearby table, Location gate | wlan, wifi_scans |
| 4 | Diagnose | Time picker (right now / past incidents), verdict, layer table, latency chart, trace log | verdict engine, samples |
| 5 | Monitor | Week-by-hour grid, events table, speed by hour, log, Outages only | rollups, incidents |
| 6 | Security | Findings table with severity filter, exposure by device, inspector | findings, devices |
| 7 | Reports | ISP complaint (latency and loss, no Mbps) and inventory, preview, export | report module |
| 8 | Settings | Appearance (themes, density, install), Monitoring (targets, thresholds, ISP name), Networks (profiles), Alerts, Privacy (MCP access, detail sharing), General (start at login), Help (export diagnostics) | settings |

**Changes from the mockups:**
- v1 has no speed tests (§2), so Monitor's "Download speed by time of day" becomes "Latency by time of day" (p95 internet RTT per hour, 7-day average).
- The Reports stat boxes change as described in §5.7.
- Devices and Security get a "Scanning is off on networks you don't own" state.
- The status bar gets the monitor health states from §5.13.

## 7. Error handling and edge cases

- **No network / adapter down:** the PC layer is bad, and the verdict is "This PC isn't connected". Not a crash.
- **Ethernet, no Wi-Fi:** the Wi-Fi layer shows "Not used (wired)" and the Wi-Fi screen explains.
- **VPN active:** the default route goes through the VPN, which skews the router and ISP readings. Detect a VPN adapter as the default route and show a banner; diagnosis results are marked lower confidence.
- **Router drops ICMP:** fall back to TCP connect on 80 or 443 for the router layer.
- **ISP hop drops ICMP:** use the next responding hop. If none responds, the ISP and internet layers merge into "Beyond your router".
- **Large subnets:** cap the sweep at a /22 (1022 hosts). Beyond that, the user must confirm.
- **Laptop sleep:** gaps in samples are marked "asleep" and never counted as an outage. A wake event resets the windows.
- **Changing networks:** incidents and devices are scoped by network (gateway MAC plus SSID). Changing networks starts a new context rather than mixing histories.
- **Clock changes:** use monotonic time for intervals and wall time only for display.

## 8. Testing

- **Core unit tests:**
  - verdict engine over fixture timelines (clean, router down, ISP loss, DNS only, mixed/low confidence, sleep gap, VPN)
  - incident detector state machine
  - rollups
  - theme contrast and CVD checks
  - OUI/private-MAC logic
- **Fake `Prober`** for the monitor and diagnose pipelines, with scripted sequences so the tests are deterministic.
- **Record mode:** `NETSCOPE_RECORD=1` dumps the samples around every incident to `fixtures/*.json`. Real incidents from Yasin's network become verdict regression tests. This is the main defence against the highest-risk path: the verdict engine on noisy real-world data (ICMP-deprioritising hops, bufferbloat, flaky Wi-Fi). *(Eng review.)*
- **Windows integration tests** behind a `--features live` flag: ARP sweep, ICMP, the WLAN calls. Run manually on the dev PC, not in CI.
- **UI:** Vitest for primitives and data shaping, and a Playwright smoke run against the Vite dev server with mocked IPC that loads each screen in each theme and checks for console errors and axe accessibility violations.
- **CI:** GitHub Actions on windows-latest runs `cargo test` (without live), clippy and fmt, plus pnpm lint, test and build. The release workflow builds the installer.

## 9. Packaging and distribution

- Tauri bundler → NSIS installer (per-user, no admin) and an MSI. Target installer size under 15 MB.
- Single instance. Close goes to the tray; Quit is in the tray menu. Start at login is optional and off by default.
- Auto-update is out for v1; GitHub Releases are downloaded manually.
- Code signing is not in v1 (no certificate). The README explains the SmartScreen prompt.

## 10. Milestones

Each milestone ends with something Yasin can run and a Notion problems-log update.

| M | Delivers | Done when |
|---|---|---|
| M0 | Repo, workspace (`netscope-core`, `src-tauri`, `ui`), CI, the Graphite shell with all 8 routes empty and theme switching; spike confirming the TTL trace and current-Wi-Fi without Location | The app opens, all themes work, CI is green, spike notes are logged |
| M1 | Store and monitor: Prober, 5 s loop, samples, rollups, incident detector, supervisor and heartbeat, logging, network identity and profiles, tray, Overview screen live | It runs a day in the tray, Overview shows real sparklines and incidents, a forced panic shows "paused: restarting" and recovers, and a café network gets no sweeps |
| M2 | Diagnose: verdict engine, right-now tests, past-incident view, trace log | Fixture tests pass, and unplugging the WAN cable gives an "ISP/beyond router" verdict while turning Wi-Fi off gives "Wi-Fi" |
| M3 | Devices: sweep, enrichment, naming, new-device notification | Finds all devices on Yasin's network in under 6 s; rename persists |
| M4 | Wi-Fi: current link, scan, Location gate, channel chart, advice | Works with Location on; with it off, the gate shows and recovers |
| M5 | Monitor screen and Reports: week grid, events, latency by hour, ISP report PDF, copy summary, inventory export | A real incident turns into a PDF that reads well |
| M6 | Security checks and screen | UPnP, WPS, HTTP-admin and ports checks run on his router |
| M7 | `netscope-mcp`: rmcp stdio server, the six read-only tools, privacy flag, Settings snippet | Claude Desktop answers "why was my internet slow last night?" from real incidents; with the flag off, it gets a clear refusal |
| M8 | Settings (all tabs), theme files, keyboard and command palette, Export diagnostics, installer, README with GIFs, 2-minute demo video | The installer works on a clean Windows 11 VM as a normal user |

## 11. Open decisions (for the reviews)

1. ~~PDF~~: decided in the eng review. Use WebView2 `ICoreWebView2_7::PrintToPdf` on a hidden window that renders the report HTML in the Paper theme. It reuses the UI's HTML and fonts and adds no dependency; a Rust PDF crate would mean building a second layout engine.
2. ~~Manual speed test~~ — decided in the CEO review: no speed test in v1.
3. ~~Probe anchors~~: decided in the eng review. Use 1.1.1.1 and 8.8.8.8 as the internet anchors, configurable. The user's own DNS servers are already probed as the DNS layer, so an ISP-DNS anchor would add nothing.
4. **Name:** "NetScope" collides with old Netscape-adjacent names and some existing tools. Check before publishing the repo.

## 12. Deferred (written down, not dropped)

- macOS and Linux builds (the core is kept portable; Win32 code sits behind traits).
- Per-brand router fix steps, starting with TP-Link menu paths.
- An "is it just me?" check against public outage data (needs an outside service).
- Auto-update and code signing.
- Weekly summary notification.

## 13. Not in scope (offered in the CEO review, declined by Yasin)

- **Manual speed test.** It would let the report quote Mbps, but it depends on a third-party endpoint and uses about 100 MB a test.
- **Command-line tool** (`netscope diagnose`, `netscope devices --json`).
- **Shareable diagnosis bundle** that an installer could open to diagnose a customer's network.

## 14. Left to the builder

- Exact component structure inside `ui/`, CSS module naming, and file layout under each core module.
- Choice of thread-pool size and timeouts within the stated limits.
- Exact copy for findings and verdicts, which must follow the tone rules in §2 (anti-goals).

## CEO REVIEW REPORT

**Mode:** Selective expansion. The draft v1 was kept as the floor, and each addition was offered with its effort and risk.

**Scope decisions**

| Item | Decision | Why |
|---|---|---|
| Network profiles (Home / Not mine) | **Added** (goal 9, §5.11, M1) | Without them, NetScope would sweep and port-check café and office networks. That's impolite or against policy, and it mixes histories. |
| MCP server for AI agents | **Added** (goal 10, §5.12, M7) | Cheap because the core is already a library. It connects Yasin's AI-agent interest to the Rust project and is a strong 2026 portfolio signal. Read-only, off by default. |
| Manual speed test | Declined | Avoids a third-party dependency and data use. The report now argues from latency and loss instead (§5.7, §6). |
| Command-line tool | Declined | Recorded in §13. |
| Shareable diagnosis bundle | Declined | Recorded in §13. |

**Fixes made during the review (no scope change)**

- **Zero silent failures.** Added the monitor supervisor and heartbeat, status-bar health states, a failure table (each failure's class, trigger, handler and what the user sees), rolling logs, a panic hook, and Export diagnostics (§5.13).
- **ISP hop definition** now survives carrier-grade NAT (100.64/10) and double NAT (§5.1).
- **Device list growth.** Rotating private MACs no longer bloat the list over months: devices unseen for 30 days are auto-hidden (§5.4).
- **Mockup drift** is written down: Monitor and Reports use latency instead of Mbps (§6).
- **Diagrams** added for network profiles, the incident state machine and the data flow (§5.11, §5.14, §5.15).
- **Deferrals** are listed in §12.

**Biggest remaining risk:** the verdict engine's credibility. If it blames the ISP while the real cause is something else (router bufferbloat under load, a flaky Wi-Fi driver), the product's core promise fails. Mitigations already in the plan: a "not sure" low-confidence state, fixture tests per scenario, and M2's physical unplug tests. Still worth adding: run it for a week on Yasin's network and log every verdict for manual checking before M5's report ships.

**Verdict:** ambitious enough to be worth building. The blame finder, outage history and ISP report form a real product idea, and the MCP server gives it a distinctive 2026 angle. Scope is large (M0–M8), so the order matters: M1 and M2 alone already make a demo that stands out.

## ENG REVIEW REPORT

**Architecture as understood:** one Tauri 2 process.
- A portable `netscope-core` library sits behind a `Prober` trait, with Win32 implementations of each probe.
- A 5 s tokio monitor feeds a single-writer SQLite store (WAL), an incident state machine and a pure verdict function.
- The React/TS UI talks to it over typed commands and events.
- A separate read-only `netscope-mcp` console binary reads the same database.
- The source of truth is SQLite. The only in-memory state is the detector's sliding windows, which are mirrored to `monitor_state` every tick.

**Issues found and how they were resolved**

1. **ISP hop ICMP deprioritisation** (§5.3 verdict rules).
   - Issue: as drafted, a hop that answers pings slowly but forwards traffic fine would be blamed as the ISP. This is the most common false positive in traceroute-style tools.
   - Recommendation: blame the ISP only when the loss carries through to the internet anchors and the router is clean. Hop-only loss is shown as normal. **Resolved in the design.**
   - Effort: small.
2. **Bufferbloat and the user's own traffic** (§5.3).
   - Issue: latency caused by the user's own uploads looked like an ISP fault.
   - Recommendation: sample adapter byte counters (`GetIfEntry2`, no admin needed). Lower the confidence and say so when the link was busy at the time. **Resolved.**
   - Effort: small.
3. **DNS cache masking failures** (§5.1).
   - Issue: probing through the system resolver gets answered from the Windows cache, so a dead DNS server looks healthy.
   - Recommendation: send a raw UDP query to each configured server with `hickory-proto`, with no resolver and no cache. **Resolved.**
   - Effort: trivial.
4. **Schema couldn't hold Wi-Fi or PC evidence** (§5.8 `samples`).
   - Issue: the table stored RTT only, so past-incident diagnosis had no Wi-Fi data.
   - Recommendation: use a generic `value` column keyed `(network_id, layer, ts)` `WITHOUT ROWID`, and sample RSSI and throughput each tick. **Resolved.**
   - Effort: small.
5. **Current state invisible outside the app process** (§5.12 `status()`).
   - Issue: `netscope-mcp` couldn't read the detector's memory.
   - Recommendation: add a `monitor_state` table, upserted every tick in the same transaction as the samples. **Resolved.**
   - Effort: small.
6. **Incident left open after a crash** (§5.8 `incidents`).
   - Recommendation: on start-up, close any `end IS NULL` incident at its last sample and note "monitor stopped". **Resolved.**
   - Effort: trivial.
7. **Sync SQLite on async workers / two writers** (§5.8).
   - Recommendation: a dedicated writer thread fed by a channel, one transaction per tick, and a read pool on `spawn_blocking`. **Resolved.**
   - Effort: small.
8. **Tick overlap** (§5.1).
   - Recommendation: `MissedTickBehavior::Skip` and a 1 s timeout per probe, so a slow network can't pile up blocked probe threads. **Resolved.**
   - Effort: trivial.
9. **Port-probe noise** (§5.4).
   - Recommendation: probe ports on first sight, daily, and on demand, never every 10 minutes. Cap concurrency at 32 with a 500 ms timeout. **Resolved.**
   - Effort: trivial.
10. **Two frontend stores** (§5.9).
    - Recommendation: TanStack Query only, with events written into its cache. Drop Zustand. **Resolved.**
    - Effort: trivial.
11. **Highest-risk untested path:** the verdict engine on noisy real-world data.
    - Recommendation: a record mode that turns real incidents into fixture regression tests (§8). **Resolved in the plan.** It still has to be exercised: run the app for at least a week before shipping M5.
    - Effort: small.
12. **PDF and anchors** (open decisions 1 and 3).
    - Recommendation: WebView2 `PrintToPdf` (reuses the HTML, no new dependency), and the 1.1.1.1 and 8.8.8.8 anchors. **Resolved.**
13. **MCP packaging** (§5.12).
    - Recommendation: ship a separate console binary as a Tauri `externalBin`, not a `--mcp` flag on the GUI exe, because stdio on a windows-subsystem exe is unreliable. **Resolved.**
    - Effort: trivial.

**Reuse check:**
- Native Windows features replace hand-rolled polling: `NotifyIpInterfaceChange` and `WlanRegisterNotification` for network changes, `GetIpNetTable2` for free neighbour hits, `GetIfEntry2` for throughput.
- Tauri's own plugins cover the tray, notifications, autostart and single instance.
- The crates already proven in the spike are carried over: `netdev`, `oui-data`, `mdns-sd`, `windows`.
- The contrast and CVD rules port the dataviz validator logic rather than inventing new thresholds.

**Still open:**
- M0 spike items: the TTL-limited `IcmpSendEcho2` trace, and `WlanQueryInterface` RSSI with Location off.
- `tauri-specta` v2 maturity. If it blocks, fall back to `ts-rs` for the IPC types.
- The product name check (§11.4).

**Verdict:** safe to start building M0–M1 against. Two things must be proven before M2's verdict work is trusted: the M0 spike items above, and a week of recorded real data.
