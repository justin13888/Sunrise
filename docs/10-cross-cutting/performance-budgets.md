---
status: accepted
---

# Performance Budgets

Numbers we promise. CI fails when a regression breaks them.

## Cold start (app launch → first render of Today)

| Platform | p50 | p95 | Hard cap |
|---|---|---|---|
| Desktop (baseline A) | 200 ms | 500 ms | 1 s |
| iOS (baseline B) | 300 ms | 700 ms | 1.5 s |
| Android (baseline C) | 400 ms | 900 ms | 2 s |
| Web (4G, cold cache, baseline A) | 1.5 s | 3 s | 5 s |
| Web (warm cache, baseline A) | 250 ms | 500 ms | 1 s |
| CLI (baseline A) | 100 ms | 250 ms | 500 ms |

### Hardware baselines (CI-pinned)

| Code | Spec | Used in CI as |
|---|---|---|
| **Baseline A** (desktop) | Apple M1 Pro, 16 GB RAM, NVMe SSD | macOS GitHub Actions runner; `bench-desktop-a` |
| **Baseline B** (iOS) | iPhone 13 (A15, 4 GB RAM) | physical device farm; `bench-ios-b` |
| **Baseline C** (Android) | Pixel 7 (Tensor G2, 8 GB RAM, UFS 3.1) | physical device farm; `bench-android-c` |

Linux/Windows desktop builds run a calibrated comparison test on a Ryzen 5 5600 (16 GB DDR4-3200, NVMe SSD) and a Dell XPS 13 9310 (i7-1185G7, 16 GB, NVMe SSD); benches must hit Baseline A within ±15 % on both. Targets above are normative on the named baseline; comparable consumer hardware is expected to track within the same envelope.

The CI names in the table (`bench-desktop-a`, `bench-ios-b`, `bench-android-c`) are specification: no
workflow defines a job by those names, and no device farm runs one.

**How the core's share is measured.** `crates/sunrise-bench/benches/cold_start.rs` seeds a vault with
10k tasks through the command path and closes it. Each iteration is `Core::open` on that vault,
then the first `Query::Today` result, timed as one unit; the `Core` is closed outside the timed
span. That is the part of the budget the core spends: the lock, the SQLCipher key derivation, the
keychain, `prime_hlc` and the open-time checks, then the query. The app's own launch and first
render are not in it. Each open is a new connection with an empty page cache, but the operating
system's file cache is warm after the first, because dropping it needs root. The row
`cold_start/today_10000` records `cold_start_today_10k_tasks_p50_ms` and `_p99_ms` in
`bench/baseline.json`, taken from the nightly runners like every value there (its `_provenance`
names the run; [#1250](https://github.com/justin13888/Sunrise/issues/1250)).

## Quick capture (trigger → input ready)

All platforms: ≤100ms p95.

## Capture commit (Enter pressed → confirmation visible)

≤50ms p95 on every platform.

## Op apply rate

- Desktop (Baseline A): ≥50k ops/sec.
- iOS (Baseline B): ≥10k ops/sec.
- Android (Baseline C): ≥8k ops/sec.
- Web (V8 + WASM, Baseline A): ≥5k ops/sec.
- CLI (Baseline A): ≥40k ops/sec.

## Initial sync (10k tasks)

- Desktop: ≤5 s.
- Mobile: ≤30 s.
- Web (cold OPFS): ≤60 s.

## Sync propagation (commit on one device → applied on another)

The end-to-end number, and the one the user feels. **p99 < 500 ms** for a peer that is online and
subscribed, over a relay with ≤ 50 ms RTT to each device. That is the typical case: the same
city, or the same network. The clock starts when the authoring device's local commit returns. It
stops when the receiving device's engine has applied the op and published it on its change feed,
because the UI repaints from that feed.

| Leg | Budget (p99) | Measured by |
|---|---|---|
| Author: commit → batch on the wire | 50 ms | not measured on its own; inside the harness total |
| Relay: batch accepted → handed to the last subscriber's stream | 100 ms | `sunrise_sync_fanout_latency_seconds` ([`metrics.md`](../06-server/metrics.md)) |
| Network, both hops | 2 × RTT (≤ 100 ms at the stated RTT) | harness-injected as one RTT on the op's path (half up, half down), held on the author's send; the second RTT is budgeted, not injected |
| Receiver: frame read → applied and published | 50 ms | not measured on its own; inside the harness total |
| Headroom | 200 ms | — |

**How it is measured.** `crates/sunrise-e2e/src/latency.rs` boots the real relay and two paired
cores on loopback. Each device reaches the relay through a fault-injecting link that holds every
send for the stated RTT, ±20 % from a seeded RNG: on the SSE transport a send is a `POST` whose reply
is its ack, and an op's trip up to the relay and down to the peer adds to one round trip. Device A
commits 10 000 tasks, ten a second. Each sample runs from A's `submit` returning to B publishing that
task's `Created`, both timestamps read from one monotonic clock, and the p99 is nearest-rank over
every op. An op that never arrives is reported, not dropped from the sample.
`crates/sunrise-e2e/tests/sync_latency.rs` runs that at 0, 20 and 80 ms RTT in the nightly
`Sync latency` CI job. It fails if any op is missing at any RTT, or if the p99 reaches 500 ms at 0
or 20 ms. The 80 ms leg falls outside the budget's conditions, so its percentiles are reported and
not judged.

Measured on an Apple M3 Pro, release build, at this revision:

| RTT | Ops arrived | p50 | p95 | p99 | max |
|---|---|---|---|---|---|
| 0 ms | 10 000 of 10 000 | 9.3 ms | 27.0 ms | 51.9 ms | 163.6 ms |
| 20 ms | 10 000 of 10 000 | 33.6 ms | 63.9 ms | 89.6 ms | 377.8 ms |
| 80 ms | 10 000 of 10 000 | 150.6 ms | 236.0 ms | 271.3 ms | 576.5 ms |

Ten commits a second is the rate a bulk edit reaches, and the harness is not limited to it. Until
[#475](https://github.com/justin13888/Sunrise/issues/475), 40 a second at 20 ms, or 10 a second at
80 ms, collapsed the author's session: the driver polled its submit wake and its retransmit timer
ahead of the acks those sends had already queued, so it resent delivered batches until the retry
policy gave up. It now reads a queued frame first. On the same machine,
`SUNRISE_SYNC_LATENCY_INTERVAL_MS=25` at 20 ms delivered 4 000 of 4 000 ops with a p99 of 74.2 ms.

The wider-network rows in [`../05-sync/overview.md`](../05-sync/overview.md) §Latency targets (LTE, a
phone woken by push) are budgets for those conditions, not relaxations of this one.

## Planner preview

`plan_preview` ([`../08-features/planner.md`](../08-features/planner.md)) runs whenever a drag
crosses a snap boundary, at most once per frame, so it has a frame budget: **≤ 16 ms p95, ≤ 33 ms p99** on Baseline A for a typical week
(200 open tasks, 60 blocks, 40 external events, 20 dependencies). On Baseline B the ceiling is
2 ×. A preview over budget is a bug in the solver's incrementality, not a reason to throttle the drag.

**How it is measured.** `crates/sunrise-bench/benches/plan_preview.rs` seeds that week through the
command path, from the Monday after the bench's fixed now: 200 open tasks (20 of them unplanned),
60 Sunrise blocks (no `kind`, so `flexible`: the planner may ripple them), 40 more blocks standing
in for external events and 20 dependencies. External events are not stored
until [#930](https://github.com/justin13888/Sunrise/issues/930) and are always fixed, so their
stand-ins are written through `ImportBlock` as an `.ics` import writes them, marked
`source = import:ics`, which reads as `fixed`. Each iteration is one `Engine::plan_preview`, the input gather and the
solve, for four gestures: `ripple` (a 90-minute block dropped onto a busy afternoon, so the
ripple chains), `cross_day` (a task dragged onto a busy hour of the next day), `auto_place` (20
unplanned tasks into one day) and `occurrence` (one event of a daily recurring stand-in dragged onto
the day's blocks, with four more series expanded into every day's inputs). The rows
`plan_preview/{ripple,cross_day,auto_place,occurrence}` join `bench/baseline.json`, with the
values a nightly run's runners reported.

Measured on an Apple M3 Pro under load from other work (not Baseline A), release build, rustc
1.91.1, at the revision that built [#343](https://github.com/justin13888/Sunrise/issues/343):

| Gesture | p50 | p95 | p99 |
|---|---|---|---|
| `ripple` | 7.2 ms | 7.5 ms | 12.5 ms |
| `cross_day` | 2.3 ms | 2.3 ms | 2.3 ms |
| `auto_place` | 2.4 ms | 2.5 ms | 2.6 ms |

All three are inside the budget. `occurrence` joined the bench after these figures were taken
([#1292](https://github.com/justin13888/Sunrise/pull/1292)) and has no measurement here yet. The ripple's search is most of its cost: about 5 ms of it is the
bounded search the other two gestures do not run.

## Search

- p95 ≤100 ms over 10k tasks on all platforms, and ≤ 250 ms over 100k tasks on Baseline A and B,
  across every indexed entity kind ([`../08-features/search.md`](../08-features/search.md)).
- A search MUST NOT push a capture past its own budget, a commit within 50 ms at p95, while a sync
  runs.
- The index's memory, resident while searching, counts against the ceilings below. A 100k-task
  vault MUST NOT push iOS past its 200 MB ceiling.

**How it is measured.** `crates/sunrise-bench/benches/fts.rs` seeds each size through the command
path: a third of the tasks carry a note, one block per twenty tasks, one stream per thousand, and
1% of titles and notes carry the rare word and a CJK phrase. It runs `Query::SearchGrouped` for a
rare word, a substring, a two-character CJK term, a stream filter with a word, a negation with a
state filter, a typed prefix and a mistyped word, which is compared with a vocabulary widened
by one made-up word for every two tasks, 20 rounds each, and prints the p95 over all of them, the bytes the
indexes occupy (`dbstat`) and the process's peak RSS. Nightly, at 10k only
(`SUNRISE_BENCH_FTS_TASKS`); it does not gate.

Measured on a shared Linux x86-64 host under load (not Baseline A), release build, at the revision
that built #345:

| Tasks | p95, the query mix | Slowest shape, its p95 | Rare-word query, Criterion median | Index bytes | Peak RSS |
|---|---|---|---|---|---|
| 10k | 12 ms | `budget -report state:open`, 12 ms | 0.69 ms | 4.0 MiB | 19.3 MiB |
| 100k | 126 ms | `budget -report state:open`, 142 ms | 13 ms | 40.3 MiB | 34.5 MiB |

Both sizes are inside the budget. The slowest shape is a word in about a quarter of the vault
with a state filter, which reads every candidate task's row; a rare word is an order of magnitude
cheaper. The RSS is the whole bench process, the seeded vault's
connection included, at the default page cache.

Measured again with typo correction, the open-and-recent order and the mistyped shape in the mix
([#1492](https://github.com/justin13888/Sunrise/issues/1492)), on a shared Apple M3 Pro at a
load average of 8 to 18, release build. The hosts differ, so the two tables do not compare:

| Tasks | p95, the query mix | Slowest shape, its p95 | Rare-word query, Criterion median | Index bytes |
|---|---|---|---|---|
| 10k | 13 ms | `budget -report state:open`, 13 ms | 1.1 ms | 4.1 MiB |
| 100k | 125 ms | `budget -report state:open`, 141 ms | 27 ms | 41.1 MiB |

A run at 100k beside a heavier build measured 191 ms, still inside the budget.

**A capture beside a search.** Searches run on a read-only connection of their own, so a commit does
not wait for one ([`../08-features/search.md`](../08-features/search.md#beside-a-capture)).
`crates/sunrise-e2e/tests/search_capture_latency.rs` measures that in a release build, nightly in
the `Sync latency` job, and gates at 50 ms: a device holding 10k tasks captures twenty a second
while another device's ops arrive through a real relay at up to forty a second, first with no search
running and then with searches back to back. On the same Mac, at a load average of 14 to 25:

| 300 captures | p50 | p95 | Max |
|---|---|---|---|
| no search running | 1.3 ms | 3.2 ms | 5.1 ms |
| beside 1 723 searches (p50 7.6 ms, p95 17.6 ms) | 1.6 ms | 3.8 ms | 32.3 ms |

The second connection keeps a page cache of its own, 2 MB at most. None of this is measured on a
phone yet ([#1502](https://github.com/justin13888/Sunrise/issues/1502)).

## Memory ceiling (steady-state)

- Desktop: ≤300 MB.
- iOS: ≤200 MB.
- Android: ≤200 MB.
- Web tab: ≤150 MB.
- CLI: ≤80 MB (a one-shot process; the number is a ceiling on the core, not on a long-running UI).

**How it is measured.** `crates/sunrise-bench/benches/rss.rs` seeds a vault with 10k tasks through
the command path, closes it, opens it through `Core::open`, and runs `Query::Today` repeatedly. Each
sample is the process's resident set after its queries: `VmRSS` from `/proc/self/status` on Linux,
`ps -o rss=` elsewhere. It is the whole bench process, the async runtime and Criterion's
bookkeeping included, so it overstates the core slightly and never understates it. The value goes
through a custom Criterion measurement whose unit is bytes, and the row `rss/steady_10000` records
`rss_steady_10k_tasks_p99_mib` in `bench/baseline.json`, taken from the nightly runners
([#1250](https://github.com/justin13888/Sunrise/issues/1250)). Nothing compares it with the ceilings
above yet; the regression comparisons in [Regression policy](#regression-policy) compare it with
itself.

## Background impact

- iOS: average background CPU per day ≤30s.
- Android: average background CPU per day ≤40s; respects Doze.

### iOS background-CPU measurement

- **Tool**: MetricKit's `MXCPUMetric.cumulativeCPUTime`, aggregated over the `MXMetricPayload.timeStampEnd − timeStampBegin` window.
- **Window**: backgrounded period only (foreground time excluded).
- **Inclusions**: Sunrise's own `BGAppRefreshTask` CPU time.
- **Exclusions**: silent-push CPU is system-attributed and not counted.
- **Test fleet**: 10 devices enrolled in the TestFlight beta with MetricKit reporting enabled. The fleet's aggregate **p95 must be ≤ 30 s/day**; a release that exceeds this for two consecutive weekly windows blocks promotion to General Availability.

## Network

- Idle steady-state: ≤2 KB/min keepalive.
- Per-op delivery: envelope size + framing; typical 200 B – 1.5 KB.

## Battery

- A device that opens Sunrise 10 times/day and receives 100 ops/day should consume ≤1% of battery on a modern phone.

## Tooling

- `cargo bench` for core operations (Criterion).
- Lighthouse for web cold-start budget.
- Custom harnesses for app-launch numbers (Instruments on macOS, hyperfine for the CLI).

## Regression policy

- **As specified:** any benchmark exceeding budget by >5% is a P1 and blocks
  merge via a required check, and a "Hard cap" violation on the user's path
  blocks release.
- **As built, the Criterion suite:** the `bench-regression` job in `ci.yml`
  runs on `schedule`, and on a `workflow_dispatch` with the `nightly` input
  set — never on a pull request, a push or a default dispatch —
  on `ubuntu-latest` and on the pinned `macos-15` image, one leg per platform
  key in `bench/baseline.json`. It carries `continue-on-error: true` and
  compares with a **60%** tolerance rather than 5%. It reports; it blocks
  nothing, and no automated check enforces the hard caps in the table above.
- The job's own comment records why: measured on the shared runner, the same
  binary against its own recorded baseline swings +270% (`ws_handshake`, since
  renamed `sync_session`) and −39% (`submit_create_task`) from scheduling noise
  and a short measurement window alone. A gate that red-lights on noise is
  ignored within a week, and then it protects nothing. The 5% figure assumes
  the dedicated hardware named under "Calibration cadence" below, which the
  project does not have yet.
- **What the comparison reads.** `crates/sunrise-bench/src/bin/baseline.rs`
  keeps one row per directory Criterion writes, and a unit test holds that
  table to every `bench_function` and `benchmark_group` name in
  `crates/sunrise-bench/benches/*.rs`, in both directions. A row whose bench did
  not run, or a directory no row names, is printed and fails `--check`; it is
  never skipped in silence, which is how `sync_session` went uncompared after
  it replaced `ws_handshake`.
- **As built, the same-runner A/B:** the `Bench A/B (base vs head)` job in
  `ci.yml` benches the base and the head one after the other on one runner and
  compares the two with `baseline --compare`, so the runner's speed cancels.
  It runs after a merge to master and on a dispatch, never on a pull request.
  Its tolerance comes from a recorded A/A run; until one is recorded it reports
  and judges nothing
  ([`testing.md`](./testing.md#perf-bench-ci-integration),
  [#1250](https://github.com/justin13888/Sunrise/issues/1250)).
- **As built, the sync propagation budget:** the `Sync latency` job runs the
  harness under [Sync propagation](#sync-propagation-commit-on-one-device--applied-on-another)
  nightly and on a dispatch with `nightly` set, and it does gate: it fails when
  the p99 at any RTT the budget covers reaches 500 ms. An absolute budget with the measured tail far
  below it is not at the mercy of runner noise the way a 5% relative gate is.
  It is still not a pull-request check — it takes minutes — so a regression
  there turns the nightly run red rather than stopping a merge. **Before
  merging a change to sync or the relay, run it yourself:** a default dispatch
  leaves it out, so use
  `cargo test --release -p sunrise-e2e --test sync_latency -- --ignored --nocapture`
  (about 17 minutes once built), or
  `gh workflow run ci.yml --ref <branch> -f nightly=true`, which also starts
  every other nightly job.
- Otherwise a budget regression is something a human notices in the nightly
  report, not something that stops a merge or a release. Tracked in
  [#33](https://github.com/justin13888/Sunrise/issues/33).

## Calibration cadence

- Benchmarks are calibrated on bare-metal CI runners owned by the project (rented dedicated hosts, not shared cloud VMs). Shared-VM runners introduce too much variance to defend a 5 % gate.
- Recalibration runs **monthly**, and additionally whenever the CI runner image changes.
- If a calibration result diverges by more than 5 % from the previous calibration, page the on-call and hold baseline updates until the divergence is investigated.
