---
status: accepted
---

# Performance Budgets

Numbers we aim for. The nightly CI run fails when one of the enforced ones below is broken. The rest
are targets nothing measures yet, and a change can break one without anything saying so.

## What is enforced

| Budget | Status | What measures it |
|---|---|---|
| [Cold start](#cold-start-app-launch--first-render-of-today) | The core's share is enforced, as a median of 1 s at most. The per-platform figures are unmeasured. | `cold_start` bench |
| [Quick capture](#quick-capture-trigger--input-ready) | Unmeasured | |
| [Capture commit](#capture-commit-enter-pressed--confirmation-visible) | The commit is enforced at 50 ms. The confirmation on screen is unmeasured. | `search_capture_latency`, `submit` bench |
| [Op apply rate](#op-apply-rate) | Unmeasured | |
| [Initial sync](#initial-sync-10k-tasks) | Unmeasured | |
| [Sync propagation](#sync-propagation-commit-on-one-device--applied-on-another) | Enforced at 500 ms. The split between its legs is unmeasured. | `sync_latency` |
| [Planner preview](#planner-preview) | p99 enforced at 33 ms or less for three of the five gestures. `ripple` and `crowded` are held to 100 ms on Linux and 200 ms on macOS, over the budget. The p95 and Baseline B are unmeasured. | `plan_preview` bench |
| [Search](#search) | 10k tasks enforced at 100 ms. 100k tasks are unmeasured in CI, as is every phone. | `fts` bench |
| [Memory ceiling](#memory-ceiling-steady-state) | The core alone is enforced at the CLI's 80 MB. The apps and the web tab are unmeasured. | `rss` bench |
| [Background impact](#background-impact) | Unmeasured | |
| [Network](#network) | Unmeasured | |
| [Battery](#battery) | Unmeasured | |

Enforced means that the nightly run, on GitHub's `ubuntu-latest` runner and for the benches `macos-15`
too, fails over that number. Neither runner is one of the baselines below, so no figure here has been
shown to hold on the hardware it is stated for. [Regression policy](#regression-policy) has every
limit and how it was chosen.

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
`bench/baseline.json`.

**What is enforced.** The median must stay under 1 s, the desktop hard cap, and the p99 under 2 s.
The runners do not meet the p50 and p95 above on the core's share alone: over the measurements
in [Regression policy](#regression-policy) the median was 265 to 545 ms and the p99 275 to 695 ms. Those
targets are for hardware and for an app launch that nothing measures, so they are unmeasured, as is
every other row of the table.

## Quick capture (trigger → input ready)

All platforms: ≤100ms p95. Unmeasured.

## Capture commit (Enter pressed → confirmation visible)

≤50ms p95 on every platform.

The core's part, a commit, is enforced twice. The [capture beside a search](#search) measurement fails
above 50 ms at p95, and the `submit` bench above 50 ms at p99, or 33 ms on macOS. Drawing the confirmation is
unmeasured on every platform.

## Op apply rate

- Desktop (Baseline A): ≥50k ops/sec.
- iOS (Baseline B): ≥10k ops/sec.
- Android (Baseline C): ≥8k ops/sec.
- Web (V8 + WASM, Baseline A): ≥5k ops/sec.
- CLI (Baseline A): ≥40k ops/sec.

Unmeasured. The nearest bench is `rebuild`, which folds the 11k ops of a 10k-task vault again and took
2.2 to 6.3 s on the runners. That is 2k to 5k ops a second, far under every desktop figure above. A
rebuild is not an op arriving from a peer, but it does say these rates are targets, not results.

## Initial sync (10k tasks)

- Desktop: ≤5 s.
- Mobile: ≤30 s.
- Web (cold OPFS): ≤60 s.

Unmeasured.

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
solve, for five gestures: `ripple` (a 90-minute block dropped onto a busy afternoon, so the
ripple chains), `cross_day` (a task dragged onto a busy hour of the next day), `auto_place` (20
unplanned tasks into one day), `occurrence` (one event of a daily recurring stand-in dragged onto
the day's blocks, with four more series expanded into every day's inputs) and `crowded`. That last one
is not of the typical week: it drops a 90-minute block, at a five-minute snap, on a day of its own vault
filled with 45-minute blocks ten minutes apart, so the search spends its whole budget
([#1561](https://github.com/justin13888/Sunrise/issues/1561)). The rows
`plan_preview/{ripple,cross_day,auto_place,occurrence,crowded}` are in `bench/baseline.json`.

**What is enforced.** `cross_day`, `auto_place` and `occurrence` must stay under the 33 ms p99, and
on Linux `auto_place` under 30 ms and `occurrence` under 21 ms. The worst measured, in
[Regression policy](#regression-policy), was 7.5 ms on Linux and 24 ms on macOS. `ripple` is held to
100 ms on Linux and 200 ms on macOS instead: its p99 was 8 to 32 ms on Linux but 13 to 89 ms on the Mac
runner, over 33 ms in 14 of its 59 runs. That runner cannot say whether it meets its
budget. `crowded` has the same limits. The budget is for a typical week and `crowded` is the worst day the
search can meet, but it takes about as long as `ripple`, so it is expected to vary as much. No bench reports a p95, and nothing runs on Baseline B.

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
indexes occupy (`dbstat`) and the process's peak RSS. It fails when that p95 is over the budget for
its size, or when it measured nothing. Nightly it runs at 10k only (`SUNRISE_BENCH_FTS_TASKS`), where the runners measured 11 to
28 ms.

Typo correction roughly doubled the bench's rare-word query: one runner measured its p99 at 0.57 ms
before [#1492](https://github.com/justin13888/Sunrise/issues/1492) and 1.39 ms after. A word of five
letters or more is now compared with every word in the vault, and the bench adds 5 000 made-up ones
for it to be compared with. That is accepted: it is a millisecond of a 100 ms budget, and the whole
vocabulary has to be read because a mistake can be in the first letter.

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
`rss_steady_10k_tasks_p99_mib` in `bench/baseline.json`.

**What is enforced.** 76 MiB, which is the CLI's 80 MB, the lowest ceiling above. The runners measured
45 to 48 MiB on Linux and 54 to 63 MiB on macOS. This is the core with nothing drawn, so an app's or a
web tab's ceiling is unmeasured.

## Background impact

- iOS: average background CPU per day ≤30s.
- Android: average background CPU per day ≤40s; respects Doze.

Unmeasured. The fleet below is specification: no build reports these metrics to anyone.

### iOS background-CPU measurement

- **Tool**: MetricKit's `MXCPUMetric.cumulativeCPUTime`, aggregated over the `MXMetricPayload.timeStampEnd − timeStampBegin` window.
- **Window**: backgrounded period only (foreground time excluded).
- **Inclusions**: Sunrise's own `BGAppRefreshTask` CPU time.
- **Exclusions**: silent-push CPU is system-attributed and not counted.
- **Test fleet**: 10 devices enrolled in the TestFlight beta with MetricKit reporting enabled. The fleet's aggregate **p95 must be ≤ 30 s/day**; a release that exceeds this for two consecutive weekly windows blocks promotion to General Availability.

## Network

- Idle steady-state: ≤2 KB/min keepalive.
- Per-op delivery: envelope size + framing; typical 200 B – 1.5 KB.

Unmeasured.

## Battery

- A device that opens Sunrise 10 times/day and receives 100 ops/day should consume ≤1% of battery on a modern phone. Unmeasured.

## Tooling

- `cargo bench` for core operations (Criterion), and the two release-build harnesses in
  `crates/sunrise-e2e/tests` for sync and capture latency.
- Not built: Lighthouse for the web cold start, and harnesses for app launch (Instruments on macOS,
  hyperfine for the CLI).

## Regression policy

Two nightly jobs of `ci.yml` enforce the budgets, and neither is `continue-on-error`: one of them over
a limit turns the nightly run red. They run on `schedule` and on a `workflow_dispatch` with the
`nightly` input set, never on a pull request or a push, because they take 20 to 40 minutes. So a
regression is found the next morning and does not stop a merge.

**`Bench limits`** (`bench-regression`) runs the Criterion suite on `ubuntu-latest` and on the pinned
`macos-15` image, then `baseline --check`. That holds each metric to its platform's entry in the
`limits` of `bench/baseline.json`. It fails when a metric is over its limit or has none,
when a bench in `baseline.rs`'s table did not run, and when a directory the table does not name
appeared. A unit test holds the table to every bench name in `crates/sunrise-bench/benches/*.rs`, and
the limits to the table.

The limits are for the shared runners, not for the hardware baselines above, and each platform has its
own. They were chosen from every measurement CI took of the suite from 2026-11-06 to 2026-12-26: up to
447 on Linux, most of them the two halves of the A/B runs there used to be, and up to 68 on macOS. The
runs before that measured much slower code. The last column of each platform is how many times slower
or larger than usual, and than the slowest run, a metric has to be before the limit catches it:

| Metric | Linux, median and worst | Limit | Catches | macOS, median and worst | Limit | Catches |
|---|---|---|---|---|---|---|
| `cold_start_today_10k_tasks_p50_ms` | 396, 522 | 1000 | 2.5x, 1.9x | 408, 545 | 1000 | 2.5x, 1.8x |
| `cold_start_today_10k_tasks_p99_ms` | 447, 677 | 2000 | 4.5x, 3.0x | 536, 695 | 2000 | 3.7x, 2.9x |
| `compaction_fold_10k_tasks_p99_ms` | 917, 1868 | 5000 | 5.5x, 2.7x | 964, 1462 | 5000 | 5.2x, 3.4x |
| `compaction_snapshot_10k_tasks_p99_ms` | 442, 766 | 2500 | 5.7x, 3.3x | 447, 845 | 2500 | 5.6x, 3.0x |
| `fts_query_10k_p99_ms` | 1.96, 2.89 | 13 | 6.6x, 4.5x | 3.1, 5.17 | 23 | 7.4x, 4.4x |
| `plan_preview_auto_place_p99_ms` | 4.38, 6.8 | 30 | 6.8x, 4.4x | 6.57, 24.3 | 33 | 5.0x, 1.4x |
| `plan_preview_cross_day_p99_ms` | 4.16, 7.49 | 33 | 7.9x, 4.4x | 6, 22.6 | 33 | 5.5x, 1.5x |
| `plan_preview_crowded_p99_ms` | 11 | 100 | 9.1x | 22.6 | 200 | 8.8x |
| `plan_preview_occurrence_p99_ms` | 2.68, 4.71 | 21 | 7.8x, 4.5x | 3.85, 8.51 | 33 | 8.6x, 3.9x |
| `plan_preview_ripple_p99_ms` | 15.8, 31.9 | 100 | 6.3x, 3.1x | 23.5, 89.2 | 200 | 8.5x, 2.2x |
| `query_today_10k_tasks_p99_ms` | 133, 274 | 1200 | 9.0x, 4.4x | 192, 616 | 2000 | 10.4x, 3.2x |
| `query_upcoming_30d_10k_tasks_p99_ms` | 258, 529 | 2400 | 9.3x, 4.5x | 346, 891 | 3000 | 8.7x, 3.4x |
| `rebuild_refold_10k_tasks_p99_ms` | 3948, 5540 | 15000 | 3.8x, 2.7x | 3861, 6311 | 15000 | 3.9x, 2.4x |
| `rss_steady_10k_tasks_p99_mib` | 46.2, 48 | 76 | 1.6x, 1.6x | 58.3, 63.4 | 76 | 1.3x, 1.2x |
| `submit_create_task_p50_us` | 1962, 2894 | 10000 | 5.1x, 3.5x | 1315, 1710 | 7500 | 5.7x, 4.4x |
| `submit_create_task_p99_us` | 2698, 33596 | 50000 | 18.5x, 1.5x | 1794, 7357 | 33000 | 18.4x, 4.5x |
| `sync_session_p99_ms` | 0.35, 1.11 | 5 | 14.3x, 4.5x | 1.27, 3.9 | 17.5 | 13.8x, 4.5x |
| `vault_open_prime_hlc_indexed_100k_ops_p99_ms` | 0.31, 0.55 | 2.5 | 8.1x, 4.5x | 0.37, 1.68 | 7.5 | 20.3x, 4.5x |
| `vault_open_prime_hlc_indexed_10k_ops_p99_ms` | 0.26, 0.4 | 1.8 | 6.9x, 4.5x | 0.3, 0.56 | 2.5 | 8.3x, 4.5x |
| `vault_open_prime_hlc_scan_100k_ops_p99_ms` | 276, 354 | 1500 | 5.4x, 4.2x | 222, 484 | 1500 | 6.8x, 3.1x |
| `vault_open_prime_hlc_scan_10k_ops_p99_ms` | 27.4, 37.2 | 150 | 5.5x, 4.0x | 21.7, 31.5 | 140 | 6.4x, 4.4x |

The unit is the end of each name. The `fts_query` row counts only the measurements since
[#1492](https://github.com/justin13888/Sunrise/issues/1492), 95 on Linux and 10 on macOS, because typo
correction made that query two to three times slower. The limits themselves did not change. The
`crowded` row is one run's value on each platform.

A limit is about 4.5 times the slowest value its runner has measured. A lower one stands where it was
set before that rule and no run has reached half of it, or where the budget is lower, because no limit is above
the budget it stands for, `ripple` and `crowded` excepted. These are the limits that sit closer to the slowest run:

- **Held at the budget.** The median cold start at 1 s, `submit`'s p99 on Linux at 50 ms, three planner
  gestures on macOS and `cross_day` on Linux at 33 ms, and memory at the CLI's 80 MB (76 MiB). Memory
  does not swing with the runner's load, so a fifth of room is enough.
- **`ripple`, above its 33 ms budget.** Its slowest run was 32 ms on Linux and 89 ms on macOS, so a
  limit at the budget would sooner or later fail on noise. It is 100 ms on Linux and 200 ms on macOS.
- **`crowded`, at `ripple`'s limits.** It was added on 2026-12-26 and has no history to take 4.5 times
  the slowest run of. In its first run it took 11 ms on Linux, where `ripple` took 12.5 ms, and 23 ms
  on macOS, where `ripple` took 17 ms, so it has `ripple`'s limits.

**What the limits catch.** A latency has to become 2.5 to 20 times its usual value before the job
fails, which the table gives for each metric. The weakest are the p99s with a long tail: `submit` at
18 times, `sync_session` at 14, and the indexed clock read over 100k ops at 20 on macOS. They cannot be
tightened to match the others, because the runner alone has moved each of them 3 to 12 times from its
median. `fts_query` fails at about 7 times on both. `submit`'s p50, held at 5 to 6 times, is what
notices a slower commit first. The search mix's p95 fails at 100 ms, 5 to 6 times its usual 17 ms on
Linux and 20 ms on macOS, and 3.6 times the slowest. The sync p99 fails at 500 ms, 7 times its usual
71 ms at 20 ms RTT and 2.7 times the slowest. Memory fails at 1.3 to 1.6 times its usual size.

Nothing here sees a smaller move: `query_today` got about 30% slower between early October and
early December 2026 ([#1355](https://github.com/justin13888/Sunrise/issues/1355)), and that is accepted
as it stands.

To change a limit, change `bench/baseline.json` in a commit that names the runs and says why. Raising
one above the budget it stands for means the budget is no longer enforced, and the table at the top
of this page has to say so.

**The recorded values** under `platforms` in the same file are one run's, and only a point to read
from: the check prints how far each metric is from them and judges nothing by it. It once failed on a
move of more than 60%. Of the 22 macOS runs 15 did, and one commit passed one night and failed the
nights either side.

**`Sync latency`** runs the harness under
[Sync propagation](#sync-propagation-commit-on-one-device--applied-on-another), then the capture
measurement under [Search](#search). The first fails when the p99 at an RTT the budget covers reaches
500 ms. The slowest p99 of the 65 runs that passed in the same period was 189 ms. The second fails
above 50 ms at p95. It has five runs so far, the slowest with a p95 of 16 ms.

**Before merging a change to sync, the relay or anything a bench times, run it yourself.** Either
`cargo test --release -p sunrise-e2e --test sync_latency -- --ignored --nocapture` (about 17 minutes
once built), or `gh workflow run ci.yml --ref <branch> -f nightly=true`, which also starts every
other nightly job.

## Calibration cadence

Not in place. It needs hardware the project does not have, and until then no figure above is shown to
hold on its baseline.

- Benchmarks are to be calibrated on bare-metal CI runners owned by the project (rented dedicated hosts, not shared cloud VMs). Shared-VM runners introduce too much variance to judge a small move.
- Recalibration is to run **monthly**, and additionally whenever the CI runner image changes.
- If a calibration result diverges by more than 5 % from the previous calibration, page the on-call and hold baseline updates until the divergence is investigated.
