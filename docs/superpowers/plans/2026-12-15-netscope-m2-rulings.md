# NetScope M2 (Diagnose): execution rulings

These are the decisions the controller made while running the M2 plan
(`2026-12-15-netscope-m2-diagnose.md`). Each one gives what was decided, why,
and what it costs if it turns out wrong. They are copied verbatim from the
execution ledger, in the order they were made.

Review trail:
- Per-task reviews: Tasks 1–8, each with a fix loop.
- An opus whole-branch review: 2 Critical, 6 Important and 10 Minor findings, fixed in one wave.
- `/simplify`: 3 refactor commits with no behaviour change.
- An end-of-milestone `/code-review`: 5 Important findings and 3 nits, all fixed and checked.

Deferred, not fixed in M2:
- The writer loads the whole incident window at close (perf).
- The chart shows "timeout" for an empty bucket. This is plan-mandated; it gets a later pass.
- Bigger refactors from `/simplify`, carried as tech debt:
  - the network id in every UI query key
  - a typed command error enum over IPC
  - moving the router-rescue rules into pure tick helpers
  - a `WifiState` enum
  - hop state computed in core
  - a per-key single-flight map
- A transient WLAN enumerate failure maps to NoAdapter and isn't retried.

Note for M3: M2 used schema migration **V3** (`incidents.verdict_json`), so the
M3 plan's first migration becomes **V4**. The user's real database was already
at V2 during M2, which is why V2 could not be amended.

## Rulings

- Ruling (preflight): T5 live Wi-Fi = 6 reads at 500 ms and DNS = 6 queries/server — the plan's own "<6 samples = no data" rule would otherwise make both rows permanently "No data" — test takes ~3 s of the ~10 s budget, concurrent
- Ruling (preflight): T5 adds WifiUnavailable::NotConnected — M2 done-when ("turning Wi-Fi off gives Wi-Fi") is impossible while a disconnected adapter reads as NoAdapter — one enum variant touching M1 link.rs/monitor
- Ruling (preflight): T3 incident trace runs on any non-fallback network (no profile check) — runner can't see profiles and hourly discovery already traces all networks — 3× the packets of discovery once per incident on café networks
- Ruling (preflight): T3 silent hop role = Transit — plan left it open — none
- Ruling (preflight): T6 updates ui fixtures + e2e mock when IncidentRow grows — keeps typecheck green between T6 and T7 — none
- Ruling (Task 1): "earlier layers good" checks Pc/Wifi/Router only for Provider/Beyond verdicts — DNS is a symptom when the anchors are bad (plan DNS rule) — a broken DNS during a provider outage doesn't lower confidence
- Ruling (Task 1): "slow carries downstream" checks Router/Dns/Internet, not the ISP hop — hop pings are unreliable (eng review 1) — none
- Ruling (Task 1): a DNS culprit that is only Slow is always Low — follows the plan's confidence rule literally (downstream is good by definition); conservative per spec "wrong verdict worse than none" — slow-DNS cases read "Not sure yet" even when DNS clearly is slow; revisit with real fixtures
- Ruling (Task 1): plan text "a culprit of None is High" amended — None is High only when every layer is Good or NotUsed (ISP hop_normal counts as Good); otherwise Low: if an un-blamed layer is Slow/Bad, low detail names it ("The first layer that looked wrong was X, but the evidence is mixed."), if only NoData layers, detail "There were too few readings to be sure." — spec: wrong verdict worse than none — more "Not sure yet" results on sparse data
- Ruling: stats_from_rollups gains threshold: Option<f64> — over_threshold is impossible without it; Task 4 passes Thresholds — cost if wrong: one signature change
- Ruling: heavy_own_traffic from roll-ups uses max minute p95 (no max column read) — conservative, slightly under-reports peaks — cost: Low-confidence flag missed at the margin
- Ruling: T4 ∥ T5 in worktrees D:/netscope-wt/m2-t4 (branch m2/t4) and D:/netscope-wt/m2-t5 (branch m2/t5) from 5a4fb8a, separate CARGO_TARGET_DIRs; each reviewed on its own branch, then merged into feat/m2-diagnose (T4 first, T5 rebased/merged; expected overlap only diagnose/mod.rs + maybe evidence.rs) — user asked for parallel build — cost: a merge-conflict fix
- Ruling: code-review findings 3+4 (commands.rs network-switch join, panic leaves slot → hang) go into Task 6's fix loop (they are Task 6 code); findings 1+2 (live.rs known_trace w/o Provider; incident evidence window excludes opening samples) + nits go to the M2 final review fix wave — cost: none, they get fixed before merge either way
- Ruling: route hop states — only the Internet (anchor) hop can read Failed (no reply); intermediate hops are neutral: "Replied" / "Some replies (normal)" / "No reply" — ISP rule (eng review 1): hop loss is normal and never blamed — cost: a real provider-hop failure shows neutrally in the route list (the verdict still names it)
- Ruling: I6 stored verdict goes in a NEW migration V3 (incidents.verdict_json), not an amended V2 — the real DB is already at V2 — cost: M3 plan's "first migration V3" becomes V4 (rebase the M3 plan)
- Ruling: I4 fixed by (a) Slow culprit carried only by Slow downstream, (b) Low when a later layer's loss exceeds the culprit's by >20 points; 3-in-a-row rule kept — cost: a genuine short router failure during a long ISP outage reads Low ("Not sure yet") rather than Router
- Ruling: I2 ISP layer NotUsed when no hop is known (spec §7 merge) — cost: none expected
- Ruling: I1 right-now uses latest Provider trace; re-trace only when needed (implementer picks incident-trace or 24 h rule) — cost: an extra ~15 s trace on some runs
- Ruling: deferred final-review minors 5 (writer materialises window) and 6 (empty bucket shown as timeout); all others fixed in the wave
- Ruling: residual Wi-Fi read regression fixed now with the smallest change (read until 6 successes, cap 10 reads at 500 ms, test with one failed read) via the fix agent + a scoped check — load-bearing for every live verdict on Wi-Fi; no later task to carry it — cost: up to ~5 s Wi-Fi reads, still parallel with the burst
- Ruling: weak Wi-Fi with good router may give High on a later layer (Minor 9) — accepted: a good router measured through the link is direct evidence the link works — cost: if wrong, some Wi-Fi-caused verdicts are overconfident
- Ruling: R2 live burst judged by loss only (no 3-in-a-row rule) + DNS 12 rounds — monitor-window run rule fires on a 0.75 s blip at live cadence — cost: a real ~1 s outage during a live test reads Slow/Good instead of Bad
- Ruling: R3 an anchor reply is never the ISP hop (supersedes the T3 "discover_isp_hop unchanged" ruling for this case only) — ISP==Internet measurement blames the provider for internet faults — cost: networks whose only outside reply is the anchor show ISP "Not found"
- Ruling: R1 router TCP check whenever every ICMP round is silent, regardless of anchors — cost: up to ~3 s extra on a truly dead router
- Ruling: R4 failed re-test shows the error above the previous result labelled "Previous check"; R5 newest discovery trace beats an older Provider trace
