# NetScope M0 + M1: decisions made during execution

These decisions were taken on the owner's behalf while the M0+M1 plan ([2026-12-13-netscope-m0-m1-foundation-monitor.md](2026-12-13-netscope-m0-m1-foundation-monitor.md)) was executed task by task. Each line gives the decision, why it was made, and what it costs if it turns out wrong. They are copied verbatim from the execution ledger, in the order they were made. Rework any you disagree with.

## Pre-flight: conflicts between tasks

| Pair / task | Produces → consumes | Finding | Ruling |
|---|---|---|---|
| T1 → all | model types | T1 says "specta::Type behind feature specta"; T12 adds the feature | T1 adds NO specta; T12 adds `cfg_attr(feature="specta", derive(specta::Type))` + feature |
| T1 text | workspace members | T1 says "Tasks 2 and 10 add theirs"; actually T2 (spikes/m0) and T12 (src-tauri) | T12, not T10 |
| T2 → T4/T6/T9 | findings doc verdict lines | consistent | — |
| T3 → T4 | Prober/ProbeResult/dns | consistent | — |
| T4 ↔ T5 | T4 live DNS test uses current_iface (T5 later) | ordering conflict | T4 DNS live test targets 1.1.1.1 permanently; no back-edit in T5 |
| T5 → T6/T9 | IfaceInfo, IfaceError, network_id, in_lan, looks_like_vpn | current_iface must fill is_vpn | T5 sets is_vpn via looks_like_vpn |
| T3 → T9 | FakeProber.panic_on_call | T9 needs panics across 3 supervisor runs | deps_factory builds a fresh FakeProber per run (panic_on_call(1) for runs 1–3) — no T3 change |
| T7 → T8/T9/T10 | Tick, DetectorEvent, CloseReason | Tick.wifi_rssi matches fixture format | — |
| T8 → T9/T10 | StoreWriter, WriteBatch, IncidentOp | T10 extends writer (rollup/prune/settings/profile) | allowed: T10 modifies writer.rs, keeps single writer |
| T9 → T12 | MonitorEvent (incl RestartStorm, NetworkChanged.vpn) | consistent after plan fix | — |
| T10 → T12/T13 | Overview, LayerRow, IncidentRow | Pc row "derived from monitor_state freshness" but no gateway field | Pc = Ok if monitor_state.updated_at within 15 s of now, else Down (UI labels Down for Pc as "Not connected") |
| T11 → T13 | Sidebar/StatusBar/StatusLabel/Banner, theme.ts | T11 gallery applyTheme only; T13 wires set_theme | as plan |
| T12 → T13/T14 | commands/events/bindings | crate name netscope-app, binary NetScope | — |
| T14 | 6 themes × 8 routes = 48 | consistent | — |
| every task | self-consistency | tests match interfaces; no assert-nothing tests found | — |
| Global | CI clippy -D warnings | later tasks must stay clippy-clean | every implementer runs `cargo clippy --workspace --all-targets -- -D warnings` before commit |

## Rulings

- Ruling (T6): WifiLink becomes { ssid: Option<String>, rssi_dbm: i32, link_mbps: Option<u32> }; wifi() returns Ok with ssid/link None when only RSSI is readable; Err(LocationOff) only when RSSI also fails — spec wants Wi-Fi evidence even without Location; cost if wrong: one struct change in T6/T10.
- Ruling (T5/T9): network identity cannot rely on SSID (unreadable with Location off) — network_id uses gateway MAC + SSID when available, else gateway MAC + adapter name; the label falls back to "Network <first 4 of id>" — gateway MAC alone already separates home from café; cost if wrong: two networks behind same-MAC routers merge (rare).
- Ruling (T4): ICMP reply buffer must be 8-byte aligned ([u64; N]) — carry into T4 dispatch.
- Ruling (T6, plan amended): ISP hop = first responding hop outside the LAN regardless of address class; TTL 1..=15; record first_public hop; double-NAT "second router" detection DEFERRED (spec §5.1 asked for it) — the spike showed 7 private hops inside a real ISP (10.x/172.20.x/192.168.204.x), so private-address = second-router would mislabel the ISP on this very network; cost if wrong: a real double-NAT user sees their 2nd router as "ISP" until M2 adds a smarter check.
- Ruling (T5, plan amended): network_label falls back to "Network xxxx" without SSID.
- Ruling: fold three tiny tests into Task 4's dispatch (panic_on_call nth-call + cross-method, parse_response(&[1,2,3]) is Err, every DNS_NAMES entry builds a query that round-trips) plus debug_assert in build_query — Task 9 relies on panic_on_call; cost: ~20 lines in T4's diff.
- Ruling: IPv6 ICMP unsupported in M1 (returns Error 10047) — router, ISP hop and anchors are IPv4; DNS (UDP) handles v6 servers; cost if wrong: an IPv6-only network shows router/internet as errors — revisit when such a user appears.
- Ruling: InterfaceType path is netdev::interface::types::InterfaceType (brief path was wrong) — real API wins — none
- Ruling: missing RED capture accepted — tests exist and pass; reviewer judges test quality — weak tests slip through
- Ruling: 'tun' substring kept as specified — spec list; false positive only flags VPN banner — a misleading VPN warning on odd adapter names
- Ruling: fold into Task 6 — prefer non-link-local ipv4, network_id known-answer test, in_lan prefix 0/32 tests — they pin persisted ids & cheap — none
- Ruling: WinLinkReader::new() no args; bytes_total uses GetBestInterface(1.1.1.1)+GetIfEntry2 — keeps LinkReader trait unchanged, no if_index plumbing — wrong adapter if a VPN owns the best route (VPN already flagged)
- Ruling: wifi() with no connected WLAN interface → NoAdapter — Ethernet users have no Wi-Fi row — UI wording may need tweak
- Ruling (Task 7): p95 = linear interpolation (R-7) and needs >=3 Rtt values in window — with 12 samples nearest-rank p95 == max, so one spike would open an incident — slightly later Slow detection
- Ruling (Task 7): loss-based Slow needs >=2 timeouts in window (3% < one sample of 12); Down = >20% loss or last 3 Timeout — spec deviation: one dropped ping must not log an outage — record in spec §5.2 after M1 — single-loss blips go unrecorded
- Ruling (Task 7): recovery streak counts consecutive ticks whose own Obs is clean (Rtt<=threshold); Missing neither counts nor breaks; Slow/Down->Ok needs streak>=24 AND window Clean — makes plan test "open after 23 clean, closed on 24th" consistent with "two clean windows" — none
- Ruling (Task 7): test 2 asserts router reaches Down by the 3rd timeout + IncidentOpened{Router}; Ok->Slow->Down path allowed — plan test assumed Ok->Down directly, impossible with the >=2-timeout Slow rule — none
- Ruling (Task 7): gap (dt>30s or dt<0) on tick T: IncidentClosed{end_ms:last_ts,Asleep}; StateChanged x->Asleep at last_ts for each kind; clear rings/streaks; StateChanged Asleep->Ok at T; then evaluate T — timeline shows the asleep span — event volume per wake (≤10)
- Ruling (Task 7): IncidentOpened then IncidentUpdated (initial peaks) on opening tick; peaks = max window loss% / max window p95 over Router,Dns,Internet,Isp during incident — store needs initial peaks — none
- Ruling (Task 7, amends ruling 1): p95 Slow also requires >=2 Rtt values above threshold in window (mirrors >=2-timeout loss rule) — one spike of any size must not log an outage — sustained-but-sparse slowness detected one sample later
- Ruling (Task 7): loss-based Down needs timeouts>=3 (and loss>20) — 12-window equivalent unchanged; kills cold-start false Down — none
- Ruling (Task 8): only SQLITE_NOTADB/SQLITE_CORRUPT or quick_check != "ok" trigger rename; BUSY/LOCKED/CANTOPEN → StoreError — never move a healthy db that another instance holds — a truly corrupt db reporting another code fails to open (visible error)
- Ruling (Task 8): rename also moves -wal/-shm siblings with same suffix; suffix from now_ms (UTC), collision → append -1.. — stale WAL must not replay into fresh db — none
- Ruling (Task 8): pub fn flush() blocks until writer has processed all prior sends; Drop of StoreWriter = shutdown (close channel, retry buffer once, join) — deterministic tests + no lost tail on drop — Drop can block up to one write
- Ruling (Task 8): Open with an already-open incident for that network closes the old one at new start_ms note "monitor stopped"; Update/Close target newest open incident; Close notes = CloseReason::note()
- Ruling (Task 8): add tracing (workspace dep) to core for the full-channel warning; rusqlite bundled + rusqlite_migration as workspace deps; tempfile dev-dep
- Ruling (Task 9): MonitorDeps gains `clock: Arc<dyn Fn() -> i64 + Send + Sync>` (system_clock() helper) and `store: Arc<StoreWriter>` (shared across restarts, no reopen) — deterministic paused-time tests; sleep gap needs wall time — CARRY TO TASK 12 deps_factory
- Ruling (Task 9): per-tick iface re-check (spawn_blocking); gateway_mac/adapter change → same path as net_changes — NetWatcher becomes accelerator; covers Task 6 registration-failure fallback — ~1 GetAdaptersAddresses per 5s
- Ruling (Task 9): ISP discovery runs in background spawn_blocking (start, net change, retry hourly if Unavailable); isp Obs=Missing until known — discovery takes up to 15s, must not block ticks
- Ruling (Task 9): ProbeResult::Error → Obs::Missing; internet = best of 2 anchors, Timeout only if both time out; DNS no servers → Missing; gateway_mac None → [0;6] in network_id
- Ruling (Task 9): probe-task panic (JoinError) re-raised via resume_unwind → supervisor restart; backoff resets after a run reaches 12 good ticks; RestartStorm emitted when trailing-10-min restarts reach 3, re-armed when window drops below 3
- Ruling (Task 9): NoNetwork emitted once per no-network episode; events use try_send (drop on full, never block monitor); cfg(test) stall hook allowed; ProbeExec Inline allowed in tests only if paused-time + spawn_blocking proves flaky
- Ruling (Task 9): ssid latched once per network episode from link.wifi() when NetCtx is built; change detection stays on gateway MAC/IP/adapter only — avoids id flapping on transient wifi() failures — a transient failure at episode start gives adapter-based id for that episode
- Ruling (Task 9): accept is_wifi guard on SSID latch — wired adapter must not take a Wi-Fi SSID — none
- Ruling (Task 10): rollup/prune scheduled inside writer thread (recv_timeout loop): each minute roll previous 2 complete minutes (idempotent upsert); at writer start roll last 60 min; prune hourly, 10k per batch per txn — single writer, no runner timer — none
- Ruling (Task 10): record dump runs on writer thread as WriterJob after the closing batch; record::dump takes &Connection; MonitorConfig.record_dir: Option<PathBuf> (Task 12 sets it from NETSCOPE_RECORD + %APPDATA%) — ordering guaranteed, core reads no env — CARRY TO TASK 12
- Ruling (Task 10): Profile store strings "unknown"/"home"/"not_mine" via store helpers; replace PROFILE_UNKNOWN literal — closes Task 8 minor
- Ruling (Task 10): Overview: Pc Ok if monitor_state.updated_at within 15s else Down; layer state from states_json; now = latest sample value in range (None if timeout); spark 24 equal buckets ending now (H1 mean of raw values; H24/D7 mean of p50); p95 H1 nearest-rank raw, rollup ranges nearest-rank over minute p95s; loss = sum lost / sum n; unknown network → error NotFound
- Ruling (Task 11): file map says T11 creates all of ui/ except Overview/e2e, but T13 creates client.ts/events.ts/Sparkline — T13 wins for those; T11 writes ui/src/ipc/bindings.ts as a hand-written stand-in (LayerState, MonitorHealth, StoreHealth, Range, Profile in serde externally-tagged shape) that T12 replaces with generated output; "/" renders a stub until T13 — avoids two tasks owning one file — T12 may need to rename imports
- Ruling (Task 11): Task 10 folds (rollup PK-prefix scans, .expect removal, fixture path via CARGO_MANIFEST_DIR) ride in T11's dispatch as a separate fix(core) commit, as the T10 ruling said — one review seat — mixed-language diff for the reviewer
- Ruling (Task 11): window controls call @tauri-apps/api/window lazily inside handlers, guarded so jsdom/browser (Playwright T14) never throws — e2e must run without Tauri — none
- Ruling (Task 12, pre-dispatch): no cargo-tauri on this PC — add @tauri-apps/cli as a ui devDependency and run `pnpm -C ui tauri dev/build` (plan already offers this form) — avoids a global cargo install on a near-full disk — none
- Ruling (Task 12, pre-dispatch): debug_panic_monitor = a debug-only prober decorator in src-tauri holding an AtomicBool "panic next call", shared via AppState and wrapped around WinProber in deps_factory — WinProber has no panic hook; FakeProber's is test-only — none
- Ruling (Task 12, pre-dispatch): deps_factory runs per restart and MonitorDeps owns net_changes: keep one long-lived NetWatcher in AppState and forward its notifications through a fresh mpsc per run (latest receiver wins) — re-registering the OS callback on every restart is pointless churn — none
- Ruling (Task 12, pre-dispatch): network-changed payload needs profile but MonitorEvent::NetworkChanged lacks it — app looks it up via ReadPool::network(id) (Unknown if absent) and tracks current_network from NetworkChanged/Tick — keeps core unchanged — one extra read per network change
- Ruling (Task 11): accept tokens.css selectors `html[data-theme=x],[data-preview=x]` — gallery cards/swatches need per-element theme scoping; values still verbatim — none
- Ruling (Task 11): accept jsdom ^26 (local Node 22.14 < jsdom 31's 22.22) — none
- Ruling (Task 11): theme choice in localStorage `netscope.theme-choice`, resolved id in `netscope.theme`; T13 makes get_settings the source of truth and keeps both keys as anti-flash mirrors — CARRY TO T13
- Ruling (Task 12): devUrl 1420 (vite strictPort from T11) instead of plan's 5173 — the two must agree; the number is arbitrary — none
- Ruling (Task 12): log cap = 7 daily files, lines past 5 MB/day dropped (tracing-appender has no size rotation) — same 35 MB disk bound as spec — a very noisy day loses its tail lines
- Ruling (Task 12): extra src-tauri/src/monitor.rs (deps factory + debug panic prober) and ui/scripts/tauri.mjs (TAURI_APP_PATH) accepted — keeps lib.rs focused; CLI can't find src-tauri from ui/ — none
- Ruling (Task 12): manual tray / close-to-tray / Quit / toast checks not observed by implementer → CARRY TO T14 acceptance checklist (user's desktop) — a tray bug surfaces at acceptance, not now
- Ruling (Task 12): bindings `X_Serialize|X_Deserialize` split — reviewer to judge; T13 uses the _Serialize types if it stays — CARRY TO T13
- Ruling (Task 12 minor → T13): health/network events emitted during setup before the webview listens are lost (latest-value only) — T13 adds a `get_status` command (src-tauri) returning current MonitorHealth, StoreHealth and last network-changed payload, called on UI start — banners must not depend on catching a startup event — one extra command beyond plan
- Ruling (Task 12 minor → T13): bindings X_Serialize|X_Deserialize split from specta-serde Option modelling; T13 tries a single-phase export if specta-typescript exposes it cheaply, else uses the _Serialize names — UI types readability — none
- Ruling (Task 13): theme.ts useSyncExternalStore module stays — it mirrors the applied data-theme/localStorage (DOM state), while settings live in TanStack Query as the source of truth; rewriting would break chrome tests for no user gain — reviewer may still flag a genuine dual-source bug — a second "store" by a strict reading of the constraint
- Ruling (Task 13): live values on screen not observed (no GUI access, ticks not logged at info) → CARRY TO T14 acceptance checklist — none
- Ruling (Task 13): bindings `_Serialize` aliases in client.ts accepted; single-phase export not investigated — cosmetic — none
- Ruling (Task 13): activity log can show 11 rows (open + 10 recent) vs spec "last 10 incidents" — confirmed spec gap, joins round 1; banner-hides-after-Home test joins round 1 (brief names the behaviour) — cheap — none
- Ruling (Task 14): Playwright runs against `vite preview` of the built UI via webServer; reuse installed chromium-1243 if the pinned @playwright/test matches, else install to PLAYWRIGHT_BROWSERS_PATH=D:\ms-playwright — C: is nearly full — none
- Ruling (Task 14): stage explicit paths, not `git add -A` (plan step 5) — avoids sweeping stray files — none
- Ruling (Task 14): automate what acceptance allows: (a) release build `pnpm -C ui tauri build` (fall back to --no-bundle if bundler tooling download fails, noted); (b) a src-tauri test driving the debug panic prober through spawn_supervised asserting health goes Paused → Running within 2 s; (c) Playwright screenshots of Overview vs the mockup into the plan workspace for a fidelity look. 24 h run, CPU/RAM, hotspot, sleep, tray/close/Quit/toasts/single-instance, live values within 10 s and the real-incident fixture test are the user's manual steps, listed as PENDING in m1-acceptance.md — they need a human desktop and real time — M1 isn't fully accepted until the user runs them
- Ruling (Task 14): Playwright pinned 1.63.0 (uses installed chromium-1243) — no browser download on near-full C: — a later Playwright bump needs a browser install
- Ruling (Task 14): search button aria-label removed to fix axe label-content-name-mismatch — visible text is the accessible name — none
- Ruling (final): fix wave = C1-C2, I1-I7, questioned ruling ledger:99 (close orphan at last sample), G1 Inspector + G2 breadcrumb, cheap minors M1-M11 (see final-fix-findings.md) — all are wrong-data or wrong-blame paths a user would hit; I7 kept in M1 rather than moved to M2 because a permanent false "Internet down" + toast on office/hotel Wi-Fi is the app's core claim failing — larger wave, one fixer
- Ruling (final): reviewer's "Declined to judge" list accepted as out of scope (amber Win32-error note, double-NAT, heartbeat column, IPv6-only, later-milestone UI, WebView2 RAM measured separately, theme mirror, toast existence, logoff path, wifi/throughput percentiles, tun substring, two-id SSID case) — each is either a later milestone or an earlier recorded ruling — none
- Ruling (final): stay deferred: toast throttling, writer-thread restart after panic, "asleep" note after no-network spell — real but no wrong data stored — noisier toasts/log until M8 polish
- Ruling (final fix): fixer choices accepted pending re-review — I1 waits for MAC (no provisional id); I2 LayerRow.state optional (None = "No recent reading"); I7 tries TCP 443 to anchors on the same tick, not after 3 — opening an incident+toast on launch is the bug being fixed — up to ~1 s extra per tick on ICMP-blocked networks (still < 5 s tick)
- Ruling (final, residual): I1(c) MAC-less route — real and user-facing but no later M1 task builds on it; no second fix wave allowed → SURFACE TO USER with recommended fix (after ~3 ticks without a MAC, fall back to an id from gateway IP + adapter name, marked so it is never offered as Home) — a VPN-only user gets no monitoring until fixed
