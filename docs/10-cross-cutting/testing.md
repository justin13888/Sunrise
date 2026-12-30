---
status: accepted
---

# Testing Strategy

Test pyramid plus a few specialized layers for what makes Sunrise distinctive.

## Layers

### 1. Unit (broad, fast)

- Pure-function tests in `sunrise-core` for parsers, RRULE expansion, LWW merge, crypto envelopes.
- Run on `cargo test`; <30 seconds in CI.
- Coverage target: 80% lines on the core; 90% on crypto and on the merge path (`sunrise-core::engine::merge` and the materialization it drives). No Rust coverage tool is wired (CI runs `bun run test:coverage` for the TS side only), so neither target is measured or enforced today.

### 2. Property tests (thinner, deep)

- Merge convergence: random op streams across simulated devices.
- Capture parser fuzz.
- RRULE expansion across DST boundaries.
- Op envelope round-trip (encode/decode/encrypt/decrypt/sign/verify).

#### Counterexample persistence

When a property test fails, proptest shrinks the case and writes the seed to a
persistence file, which every later run replays before generating anything new.
Those files are **committed**: a shrunken counterexample is a test input the
suite discovered by itself, and it is the one output of a property test that
cannot be regenerated on demand.
`crates/sunrise-core/proptest-regressions/tests/apply_remote.txt` and
`crates/sunrise-core/proptest-regressions/tests/search.txt` are the standing
example — two cases from the control-op ordering bug, still replayed on every
`cargo test`.

There is exactly one shape, `<crate>/proptest-regressions/<source path>.txt`.
proptest's default (`FileFailurePersistence::SourceParallel`) produces it only
for proptests under `src/`, because it walks up from the source file looking for
a directory holding `lib.rs` or `main.rs` and an integration test has none above
it; it then prints `failed to find lib.rs or main.rs` and falls back to a flat
`<name>.proptest-regressions` beside the test. Every proptest in `tests/`
therefore sets `failure_persistence` to
`FileFailurePersistence::Direct("proptest-regressions/tests/<name>.txt")`
explicitly — the path is relative to the crate root, which is the working
directory cargo gives a test binary.

`.gitignore` deliberately carries no rule for either shape. The directory shape
is tracked; the flat shape means a proptest is missing that setting, and it
should be visible in `git status` rather than hidden.

`.github/scripts/proptest-persistence-gate.py` enforces all of that
(`mise run proptest-persistence`): every `proptest!` block under a crate's
`tests/` carries a `#![proptest_config(…)]`, the file names the
`proptest-regressions/tests/<name>.txt` derived from its own path, git ignores
neither that path nor an existing counterexample file, and no flat
`<name>.proptest-regressions` sits beside a test. Noticing the untracked file in
`git status` was the previous enforcement, which is the kind this repository has
replaced with a gate everywhere else.

#### Convergence property-test determinism

- **Library**: `proptest` (Rust) — a real dependency used by the property tests. Wire-bytes coverage beyond what proptest reaches comes from the `cargo-fuzz` binaries in `fuzz/` — see [Continuous fuzz targets](#continuous-fuzz-targets) for the target set, the seed corpus and the CI shape, rather than restating them here. The division of labour is the point: a property test generates *valid* structures, a fuzzer generates arbitrary bytes, and the first crash the `rrule` target found was an `INTERVAL` value the property test's `1u32..=3` strategy could never draw.
- **Reproducing a failure**: two mechanisms, and they answer different questions. proptest's own **persistence file** replays the shrunken counterexample — the specific minimal case a failing CI run hands you, which no seed can regenerate once a strategy changes. **`SUNRISE_FUZZ_SEED`** replays the *run*: the same cases, in the same order. Where the persistence files land is settled in [§2](#2-property-tests-thinner-deep): a `tests/` proptest names its own path under `proptest-regressions/tests/`, the files are tracked rather than ignored, and a flat `<name>.proptest-regressions` beside a test file is the visible symptom of a proptest that forgot to say so.
- **Seed**: `crates/sunrise-test-seed` is the workspace's single reader of `SUNRISE_FUZZ_SEED`, and every `proptest!` block plumbs its answer into `ProptestConfig::rng_seed`:

    ```rust
    rng_seed: sunrise_test_seed::proptest_rng_seed(),
    ```

  Precedence is proptest's own `PROPTEST_RNG_SEED` first (its dial must keep working), then `SUNRISE_FUZZ_SEED`, then a fresh random seed drawn once for the process. The last of those is proptest's own default behaviour and is kept deliberately: pinning a constant would mean every CI run forever explores the same cases out of an infinite space. What changes is that the seed is no longer secret — every configured block **announces** the resolved value on stderr, which `cargo test` shows you for exactly the tests that failed:

    ```text
    proptest: RNG seed 0x00000000deadbeef — reproduce with SUNRISE_FUZZ_SEED=0x00000000deadbeef
    ```

  The chaos harness announces through the same function, so one grep over a CI log finds the reproduction for either half of the suite. This does not remove the need for the persistence file: a seed reproduces the run, the file replays the minimal case. Closed [#119](https://github.com/justin13888/Sunrise/issues/119).
- **Case count**: a block that names its count takes it from `sunrise_test_seed::proptest_cases`, never from a literal, and the argument is the count CI runs:

    ```rust
    cases: sunrise_test_seed::proptest_cases(2048),
    ```

  Precedence is proptest's own `PROPTEST_CASES` first, when it is set to a number; then `SUNRISE_PROPTEST_DEPTH=full`, which runs the named count; otherwise the count is capped at `LOCAL_PROPTEST_CASES` (48), so a local `cargo test` pays for 48 cases where CI pays for 2048. `.github/workflows/ci.yml` sets `SUNRISE_PROPTEST_DEPTH: full` workflow-wide, so CI runs every block at exactly its named count. A value other than `local` or `full` panics rather than quietly running the local count. A block with no count of its own takes proptest's default (256, and `PROPTEST_CASES` already moves it), so it is the same locally and in CI. To reproduce CI's depth locally, export `SUNRISE_PROPTEST_DEPTH=full`.
- **Volume**: 1 000 random op sequences per CI run; release branches run 100 000 nightly.
- **Assertion**: for every permutation of the same op set across N simulated devices, the final state is byte-identical (canonical CBOR comparison).

### 3. Integration (medium)

- End-to-end inside one process: spin up an in-memory server + N simulated clients; orchestrate scenarios:
  - Multi-device offline / online dance.
  - Sharing accept / edit / revoke.
  - Migration from old schema fixture.
  - Recovery code restore.

#### The CLI end to end

The in-process scenarios above share one address space; these do not.
`crates/sunrise-e2e/tests/cli_two_vaults.rs`,
`crates/sunrise-e2e/tests/cli_traveller.rs`,
`crates/sunrise-e2e/tests/cli_day_schedule.rs`,
`crates/sunrise-e2e/tests/cli_pair_relay.rs`,
`crates/sunrise-e2e/tests/cli_snapshot_catchup.rs`,
`crates/sunrise-e2e/tests/cli_recover_trimmed.rs`,
`crates/sunrise-e2e/tests/cli_recover_rotated.rs`,
`crates/sunrise-e2e/tests/cli_lateness.rs`,
`crates/sunrise-e2e/tests/cli_notifications.rs`,
`crates/sunrise-e2e/tests/cli_optional_stream.rs`,
`crates/sunrise-e2e/tests/cli_routine_series.rs`,
`crates/sunrise-e2e/tests/cli_settle_outage.rs` and
`crates/sunrise-e2e/tests/cli_triage.rs` boot the real relay and drive two or more
vaults with the **real `sunrise` binary**, one process per command, through the
harness in `crates/sunrise-e2e/src/cli.rs`. It is how stabilisation is shown on
a host with no Apple tooling: everything a user at two terminals does, with
nothing shared between the devices but the relay.

- **Setup.** Device A is published with `sunrise bootstrap` (the harness writes
  the stored sign-in `sunrise login` would leave; the self-host relay accepts
  any bearer), and device B joins with `sunrise recover` from the 24 words A
  printed. Both then `sync --once` until level.
- **Concurrent edits** to different fields of one task, made while apart:
  both devices agree, and both edits survive. Every vault
  requires `core.field_ops`, so every command writes a `Patch` of the fields
  it changed (ADR-0083 §1).
- **Concurrent defers** converge on one plan, which keeps its floating wall
  clock and kind.
- **Delete on one device, edit on the other**: the delete wins on both, and
  both report the edit as made while deleted, a conflict on `deleted`
  (ADR-0065 §3). `sunrise restore` brings the task back on both, with the
  edit, and clears the conflict.
- **Concurrent retitles**: one title on both, and both report one `tracked`
  conflict on `title` whose loser is the other title.
  `sunrise conflicts resolve <id> title --pick <loser>` makes the loser the
  title on both and empties the list.
- **The traveller**: A writes in `America/New_York` (`SUNRISE_TZ`), then reads
  and edits in `Asia/Kolkata`. A floating 09:00 stays 09:00 at another instant,
  a zoned block keeps its own zone, a read or a zone change rewrites nothing
  (`updated_at_ms` does not move), and B reads the same stored values in UTC.
  The zone precedence (`--tz`, `SUNRISE_TZ`, `sunrise tz set`, the OS) and the
  refusal of an unknown zone are asserted through the binary too.
- **Pairing over the relay** (`cli_pair_relay.rs`): the path the Apple apps
  pair by. B has no vault; `sunrise pair join` on it prints a code,
  `sunrise pair add` on A takes it, both print the same six digits and each
  confirms them, B registers with the relay, and a task written on either
  device then shows on the other after sync. Digits declined on either side —
  typed wrong at A's prompt, or named wrong with `--confirm-sas` on B — end
  the pairing on both: no vault on B and one device on the account. With no
  relay or no sign-in the command says so, and which way still works.
- **Catching up past the relay's retention** (`cli_snapshot_catchup.rs`,
  ADR-0068): the relay's durable log keeps a few frames per channel. A writes
  its history over three syncs; the first pins the inbox's snapshot record,
  the second pushes the frame it covers out of the relay. B, paired over the
  relay afterwards, is told the inbox has a gap on its first `sync --once`,
  catches it up from the pinned record, takes the rest from the relay, and
  reports `live` with every task rather than ending `Degraded`.
- **Recovering from the code past the relay's retention**
  (`cli_recover_trimmed.rs`, ADR-0069, #580): the relay keeps thirty seconds
  of each channel. A writes its history; C pairs, revokes A, and so rotates
  every stream past the genesis; C's last write, after the window, leaves the
  relay holding no vault-meta frame that carries a key. B runs `sunrise
  recover` with A's 24 words, takes its keys from the account's key bundle,
  applies the snapshot records sealed under them, and reports `live` holding
  every task. With the bundle route removed it ends `Degraded` holding none.
- **Recovering across an identity rotation** (`cli_recover_rotated.rs`,
  ADR-0070, #583): A writes, runs `identity rotate --keep-code`, writes again,
  and syncs once; a write past the relay's thirty-second window leaves no frame
  that carried the rotation. B recovers with the words A was given before the
  rotation, walks the identity chain record to the identity in force, takes the
  keys from the bundle sealed to it, and reports `live` holding every task as a
  current device. Then a plain `identity rotate` on another account: the new
  words recover a current device holding every task, the old words fail with
  "this recovery code was retired on …" and write no vault, and a stranger's
  words still fail as a code.

Run them with `mise run e2e-cli`, which builds the binary first. The harness
also builds it (`cargo build -p sunrise-cli --bin sunrise --features
test-cheap-kdf`, a no-op when fresh) when `SUNRISE_CLI_BIN` does not name one,
so `cargo test -p sunrise-e2e` never runs a stale binary. They read every
result through `--json`, whose field names are the documented contract
(`docs/07-clients/overview.md` §JSON output).

#### The recovery KDF in tests

The recovery blob's Argon2id runs at 64 MiB, t=3, p=1 in production
(`docs/03-crypto/recovery.md` §Argon2id parameters), and every account a
test creates seals one. Outside `sunrise-crypto` that cost buys nothing, so
tests that are not about the KDF run it cheaply; inside `sunrise-crypto` it
stays at production strength.

- `sunrise-crypto`'s `test-cheap-kdf` feature swaps in 8 KiB, t=1, p=1. The
  cheap set is compiled only where `debug_assertions` is on as well, so a
  release build has the spec's parameters whatever features reach it, and
  `crates/sunrise-crypto/tests/test_cheap_kdf.rs` fails the suite if the
  normal dependency graph of a shipped package (`sunrise-server`,
  `sunrise-cli`, `sunrise-core-bindings`, `sunrise-core-wasm`) enables it.
- `sunrise-core`, `sunrise-client-core`, `sunrise-cli` and `sunrise-e2e`
  enable it as a dev-dependency. The `sunrise` binary the CLI scenarios spawn is built with
  `sunrise-cli`'s `test-cheap-kdf`, so a blob crosses the process boundary
  under one set. The Apple scenarios (`apple_*`) drive the bindings
  in-process, so they share the set too; the cross-version baseline driver
  carries no recovery blob.
- `sunrise-crypto`'s unit tests use the spec's set with the feature on, a unit
  test pins its values, and the frozen recovery-blob vector opens inside
  `test_cheap_kdf::at_production_strength`. Because `cargo test --workspace`
  unifies features, every crate's tests in that run use the cheap set, while
  `cargo test -p <crate>` on a crate that does not enable it uses the spec's.
- The blob names no parameters, so a blob sealed under one set opens only
  under that set. A build with the feature reports one from the other set as
  `RecoveryError::KdfParamsMismatch`, not as a wrong code; a build without it
  cannot tell and reports a wrong code.

### 4. Per-platform UI tests (narrow)

- Critical-path smoke tests on each platform:
  - Cold launch → Today renders.
  - Capture → save → see in Today.
  - Mark done → state persists across relaunch.
- Platform-specific tooling: XCTest on macOS; Espresso and Playwright when Android and Web are scheduled. The CLI needs none — `crates/sunrise-cli/tests/cli.rs` runs the real binary against a real vault, which covers the same three critical paths without a UI harness at all.
- The iOS UI suite runs whole on an iPhone simulator. `mise run ios-app` then runs a chosen part of it on an iPad simulator, from the same build: what only an iPad draws or takes, such as Upcoming's grids and the hardware keyboard, and five of the accessibility audits. Which tests those are, what is left out and what the pass costs is in [`apps/apple/README.md`](../../apps/apple/README.md#tests-on-an-ipad). A failure in either pass fails the task and names the device it was on. CI gives each pass a job of its own, `ios-app` and `ipad-app`.
- The web client's worker is unit-tested without a browser: `apps/web/src/vault-root.ts` and `worker-core.ts` take the OPFS directory, the passphrase functions, the reply channel and the message source as arguments. `vault-root.test.ts` covers a root minted on first run and never beside a database that has lost its key, a file of the wrong length or a damaged one being refused, and setting, changing and removing a passphrase with the tab dying in each write and delete, after each of which the same root still opens. `worker-core.test.ts` covers the locked vault, a wrong passphrase, secrets wiped after use, replies in arrival order with no two calls overlapping, and a throw answered with `ok:false`. `wasm.test.ts` covers the page side against a fake worker, and that no failure gives the stub to a vault with a passphrase or without its key.
- The seam between them runs in headless Chromium under Playwright: `mise run web-e2e` builds the wasm bundle (`web-wasm`), builds the app, serves it with `vite preview`, and runs `apps/web/e2e/*.e2e.ts`. The page starts the real `core.worker.ts`, which loads the real `sunrise-core-wasm` bundle and opens its vault in real OPFS. One spec checks the worker reports `ready`, creates a task, reads it back from the Inbox, reloads, and finds the same task and the same 32-byte vault root, with nothing in the `localStorage` stub. One reads `vault.db` out of OPFS and fails if it is plaintext SQLite or holds a task's title, then checks that the vault opens with the root stored unprotected beside it and with no other: a vault with no passphrase is encrypted, and is still not safe at rest ([ADR-0055](../11-adr/0055-web-wasm-core.md)). One puts a vault written at `STORAGE_V` 61 (`apps/web/e2e/fixtures/`), with its task in the op log alone, in place of the browser's, and checks the open migrates it and rebuilds its projection. One writes a 5-byte vault-root file first and checks the worker refuses it, the page falls back to the stub and still renders, and the file is left as it was. `passphrase.e2e.ts` sets, changes and removes a passphrase through the page. It searches everything in OPFS, IndexedDB and `localStorage` for the old root and the passphrase, before (when it must find the root) and after (when it must find neither), and checks the locked screen, a wrong passphrase, a second tab that waits for the first and is then asked, the warning in both views while the browser has not deleted the unprotected key, a lost key, a browser that refuses storage, and that neither a missing bundle nor a damaged file brings up the stub ([ADR-0087](../11-adr/0087-web-vault-passphrase.md)). The app has no capture UI and shows only Today, so the specs do not create the task through the UI: `apps/web/e2e/harness.ts` wraps `Worker` before the page's scripts run and sends the worker's own `CoreRequest`s to the worker the page started. Capture, completion and their rendering are not covered by a browser run. Without the bundle the specs skip and name the command that builds it. CI's `web-e2e` job runs them on every pull request, on every push to `master`, on schedule and on dispatch, beside `wasm-core`, which lints the same build: a filesystem call on the open path compiles for wasm32, passes every native test, and fails only in a browser (#1512).

### 5. Network / chaos tests

- Toxic-proxy between client and server: drop packets, corrupt bytes, delay, partition.
- Verify clients converge once the partition heals.
- Verify integrity warnings fire on tampered envelopes.
- **Seed**: the harness's RNG seed comes from `SUNRISE_FUZZ_SEED` when set — hex, a leading `0x` forcing hex, and a plain decimal also accepted — and otherwise from the fixed `DEFAULT_FUZZ_SEED` (`0x5352_5f43_4841_4f53`, "SR_CHAOS"), so a chaos run reproduces out of the box without reading git state. `sunrise_test_seed::seed_from_env` is the reader, re-exported on `sunrise_e2e::chaos` where callers already name it, and its unit tests cover hex, `0x`, decimal and absence; `crates/sunrise-e2e/tests/chaos.rs` xors the resolved value with a per-scenario tag so two scenarios never draw the same stream, and `Toxic::new` announces the base value. **The variable is workspace-wide** — the property tests read the same one (see [§2](#convergence-property-test-determinism)) — but the two harnesses fall back differently when it is unset, because a chaos run wants the same fault schedule twice and a property run wants a wider search.

#### Cross-version merge

The one place two builds of `sunrise-core` meet: `crates/sunrise-e2e/tests/cross_version_convergence.rs`, designed in [ADR-0057](../11-adr/0057-cross-version-merge-harness.md). What it asserts is [`../02-domain/schema-versioning.md`](../02-domain/schema-versioning.md) §Compatibility testing.

- **The control** (`head_and_head_merge_without_loss_or_break`, `every_fixed_scenario_runs_clean_between_head_devices`, `a_snapshot_and_a_compaction_cross_head_devices`) runs `HEAD` against `HEAD` and needs nothing built. It is part of `cargo test --workspace`, so it runs on every push to `master`, nightly and on dispatch (not on a pull request), and in `mise run rust-test`.
- **The baseline run** (`baseline_and_head_merge_without_loss_or_break`, `baseline_regressions_run_clean`, `a_snapshot_and_a_compaction_cross_the_two_builds`, `an_op_the_baseline_dropped_is_there_after_an_update`, `baseline_known_gaps_still_reproduce`) is `#[ignore]`d, because it needs the baseline driver, which is built from another tree:

    ```sh
    SUNRISE_BASELINE_DRIVER=$(crates/sunrise-e2e/baseline-driver/build-baseline.sh 9b89787c39245e858aeb018a80ed92c88171f7e9 | tail -n1) \
      cargo test -p sunrise-e2e --test cross_version_convergence -- --ignored
    ```

  With `SUNRISE_BASELINE_DRIVER` unset, the ignored tests fail and say how to build it. They never pass with nothing run. The `Cross-version merge` CI job runs them on every merge to master, nightly, and on a manual dispatch, once per baseline in its matrix.
- **Cases:** `SUNRISE_CROSS_VERSION_CASES`, 4 by default and 64 in CI. Every case boots a relay and three vaults, about 0.2 s each locally.
- **Reproducing a failure:** the same two mechanisms as every other property test (§2). The counterexample is persisted at `proptest-regressions/tests/cross_version_convergence.txt` under `crates/sunrise-e2e/`, which the CI job uploads when it fails, and the run is replayed with `SUNRISE_FUZZ_SEED`.
- **Baselines:** `core-v0.2.0` and each core release after it ([ADR-0083](../11-adr/0083-one-write-format.md) §2). A release joins the matrix as its last step ([`../07-clients/releasing.md`](../07-clients/releasing.md)).
- **Expected failures:** a violation listed in `crates/sunrise-e2e/src/cross_version/gaps.rs` is reported against its issue and passes. A violation not listed fails. Each entry carries a fixed reproduction, which fails the day the violation stops happening, and that is when its entry is removed.

### 6. Performance tests

- Per-platform benchmark suite (op apply rate, capture latency, search latency).
- Run on representative hardware in CI (a Mac mini, an Android reference device, a Pixel emulator, a Linux runner).
- A hard limit on each metric, which fails the nightly run.

#### Perf-bench CI integration

- The `Bench limits` job in `ci.yml` (`bench-regression`) runs the Criterion
  suite on `ubuntu-latest` and on the pinned `macos-15` image, on `schedule` and
  on a `workflow_dispatch` with the `nightly` input set, never on a pull
  request. Its last step is
  `cargo run -q -p sunrise-bench --bin baseline -- --check target/criterion bench/baseline.json`,
  which fails the job when a metric is over its hard limit.
- The `Sync latency` job runs the release-build harnesses
  `crates/sunrise-e2e/tests/sync_latency.rs` and `search_capture_latency.rs` on
  the same triggers, and fails over the sync propagation and capture budgets. A
  40-op run of the first is an ordinary test in the workspace suite; it asserts
  that every op is measured, not a latency bound.
- **A missing bench fails too.** `baseline --check` names the directory when a
  bench in its table did not run or a directory it has no row for appeared, and
  a unit test holds the table to `crates/sunrise-bench/benches/*.rs`.
- **A new bench needs a limit.** It gets a row in `baseline.rs`, and a limit and
  a recorded value per platform in `bench/baseline.json`; a unit test holds the
  three to the same keys.
- The limits, the runs they were chosen from and which budgets nothing measures
  are in
  [`performance-budgets.md`](./performance-budgets.md#regression-policy). The
  hardware listed above, a Mac mini and the phones, is specification: the two
  hosted runners are the part that exists.
- `bench/baseline.json` is edited by hand, from the values `baseline` prints, in
  a commit that says where they were taken. Its `_provenance` field records that
  per platform.

### 7. Privacy / safety tests

- Redaction allowlist, the control: `RedactionLayer` panics in debug builds on an event field name outside the allowlist in `crates/sunrise-log/src/field.rs`, so any test that emits one fails, and the `event_catalog` test (`mise run log-fields`) fails on one in shipped source ([`logging.md` §6.3](./logging.md#63-ci-enforcement)).
- `Plain<T>`, an optional guard: the `log-redaction` CI grep fails the build on a `.expose()` call on a `plain*` binding in the crates and modules `logging.md` §6.3 lists. It protects only values a crate chose to wrap.
- Server-side: no log statement contains task IDs from a fixture vault (regex check on test logs).

## Running the suite under nextest

`mise run rust-test-nextest` runs the same tests as `mise run rust-test`
(`--workspace --all-targets`) under
[cargo-nextest](https://nexte.st/), and then the doc tests through
`mise run rust-doctest`, because nextest cannot run doc tests. mise fetches the
cargo-nextest version the task pins on its first run. It is opt-in:
`mise run rust-test` and CI still run plain `cargo test`, and
nothing they check reads `.config/nextest.toml`.

What the profile in `.config/nextest.toml` changes:

- **Per-test timeouts.** A test still running after 60 s is reported as `SLOW`,
  and after eight such periods (8 min) it is killed and reported as a failure
  that names it. `sunrise-e2e` tests are killed after five 120 s periods
  (10 min), since one CLI step can wait up to 180 s (`WAIT` in
  `crates/sunrise-e2e/src/cli.rs`). Some property tests are legitimately slow
  under load (the slowest measured beside the e2e set took 159 s), so a `SLOW`
  line alone is not a failure. Plain
  `cargo test` has no per-test timeout: a scenario stuck in one of the
  harness's waits holds the whole run until the wait gives up.
- **At most four `sunrise-e2e` tests at once.** Each one boots a relay, and the
  CLI scenarios spawn `sunrise` processes on top of it; running all of them
  beside the unit tests is what loads a host. The rest of the suite keeps the
  full thread count.
- **No retries.** A timeout or a failure stays a failure. A retry would turn a
  load-dependent flake such as #799 into a pass nobody sees.
- **Every failure is reported.** `fail-fast` is off, so one failure does not
  hide the rest of the run.

nextest runs each test in a process of its own. A property test still prints
its seed: `sunrise_test_seed::proptest_rng_seed` announces it on every call, so
the captured output of each failing test carries the seed that reproduces it.
Different tests in one run may now print different seeds; pin one with
`SUNRISE_FUZZ_SEED` as usual.

## Test data

- Synthetic vault generator that produces known-shape data (N tasks, N streams, recurring routines).
- Fixture vaults for migration tests.

## CI matrix

- Per PR: format, lint, typecheck, `cargo-deny` and the small gate jobs, with the web core's wasm32 lint and browser specs (`wasm-core`, `web-e2e`).
- Per merge to master: Rust core unit + property + integration; the JS/TS suite; the Apple apps.
- Nightly: full mobile UI on real-device simulators; chaos suite; performance benchmarks; the cross-version merge against every baseline (also on every merge to master).
- Per release: manual a11y; manual cross-platform pairing flow.

## Manual end-to-end QA

The script a person runs to exercise every surface, top to bottom, from the
repository root. The automated suites decide correctness; the manual runs are
for visual and interaction QA.

1. **Automated gates.** A green run here answers "is everything correct?":

    ```bash
    bun run validate                          # Biome CI + typecheck + Vitest coverage
    cargo test --workspace --all-targets      # entire Rust workspace
    cargo clippy --workspace --all-targets -- -D warnings
    cargo fmt --check
    mise run rust-deny                        # advisories, bans, licences, sources
    ```

    `mise run validate && mise run rust-test` is the same pass as mise tasks,
    and `mise run pre-push` runs both suites whole. The `sunrise-e2e` crate is
    the cross-crate release-gate proof: it boots the server binary and hits
    `/health`, `/meta`, `/metrics` and `/api/v1/accounts`, runs two `Core`
    vaults side by side to prove vault-lock isolation, and in
    `two_core_relay_convergence` drives two synced `Core`s through the relay to
    prove live convergence, offline catch-up, LWW conflict resolution and
    routine dedup.

2. **Headless, no client at all.** `cargo test -p sunrise-cli` runs the real
   `sunrise` binary against a real vault and boots a relay in-process to watch
   two replicas converge (§3, The CLI end to end):

    ```bash
    cargo test -p sunrise-cli     # the whole stack, headless
    cargo test -p sunrise-e2e     # relay convergence, pairing, four chaos scenarios
    ```

3. **Live sync, two devices.** Run a relay, pair two vaults and sync them, as
   [`../07-clients/overview.md`](../07-clients/overview.md#two-devices-on-one-machine)
   walks through.

4. **Apple clients.** `mise run macos-run` and `mise run ios-run` are the only
   tasks that put an app on screen;
   [`../07-clients/mobile-ios.md`](../07-clients/mobile-ios.md#the-apple-tasks)
   lists every Apple task and what each does not do.

5. **Benchmarks.** `bench/baseline.json` carries the CI runners' numbers;
   `bench-baseline` runs the criterion suite (`crates/sunrise-bench/benches`)
   and merges this platform's results back (§6):

    ```bash
    mise run bench            # run the criterion suite only
    mise run bench-baseline   # run benches, then update bench/baseline.json for this platform
    ```

6. **Chaos.** Heavy drop, corruption, delay and partition, each proving the
   cores reconverge after the transport heals (§5):

    ```bash
    cargo test -p sunrise-e2e --test chaos -- --nocapture
    ```

7. **Web PWA.** The real core compiled to wasm, in a worker over OPFS, with no
   sync yet ([`../07-clients/web.md`](../07-clients/web.md)); clear browser
   storage in DevTools to reset:

    ```bash
    mise run web-wasm                     # build the core into apps/web/public/wasm/
    bun run --filter @sunrise/web dev     # dev server at http://localhost:5174
    bun run --filter @sunrise/web build   # production build
    bun run --filter @sunrise/web preview # serve the production build
    ```

## Coverage and what we don't measure

- We don't measure UI coverage by lines (false-precision).
- We measure UI by:
  - Critical-path scenarios passing.
  - Performance budgets met.
  - A11y audit clean.

## Mutation testing

`cargo test` answers "do the tests pass". It cannot answer "would the tests
notice if the code were wrong", and the two come apart quietly. The first
`cargo-mutants` run against this workspace made the point in six mutants:

```
MISSED crates/sunrise-sync/src/backoff.rs:61:37:
       replace * with + in Backoff::next_delay
```

`Backoff::next_delay` could add where it multiplies and the whole suite stayed
green.

### Scope

Six crates: `sunrise-core`, `sunrise-crypto`, `sunrise-sync`, `sunrise-domain`,
`sunrise-cbor`, `sunrise-id`. The last two are small wire-format crates — the
canonical encoder, the HLC and the relay-side envelope header decoder; the
Crockford codec — where a survivor is a protocol defect and the population is
cheap. Widening past these six is a separate cost decision. The scope is
enforced by the `-p <crate>` in `mise.toml`'s `mutants` task and in `ci.yml`'s
two nightly mutation jobs, and nowhere else.

Five of them are mutated whole every night by the `mutants` matrix and scored
against a floor. `sunrise-core` is not, because no schedule can hold it: more
than 5,000 mutants at two to four minutes each is about 200 runner-hours, and
neither the nightly nor a weekly pass of 47 six-hour shards ever completed one.
The `mutants-core-changed` job mutates only the lines of it that changed since
the last nightly that tested its own (`cargo mutants --in-diff`, from the commit
`.github/scripts/mutants-core-base.py` picks), over six shards that each stop
at a time limit. It has no floor and no survivor fails it: a rate over one day's
diff compares with nothing.

A day can change more than those shards have time for: a night tests about 380
mutants, or some 5,500 added lines. It then tests a sample.
`.github/scripts/mutants-sample.py` shuffles the mutants of the whole diff, so
no file is left out by its place in the list. The seed is the run's id, which the
shards' logs and the run's summary print.

The `Changed core report` job after the shards writes the run's summary: how
many mutants were tested and how many were not, the survivors, the tested share
of each file with an untested mutant, and every such mutant by name. What a night
can come to:

| The night | Its jobs | The next night starts from |
|---|---|---|
| tested every mutant | green | this night's commit |
| ran out of time | green, with a warning that has the counts and the files with none or few tested | this night's commit |
| ran out of time with fewer than 60 tested, ten a shard, and under half of what it was given | the shards green, the report red | this night's commit |
| had a shard that could not measure (its build or its unmutated tests failed, its runner died, or its limit ran out before the first mutant) | the shard and the report red | the same commit as this one |
| never wrote its report | the report red | the same commit as this one |

Sixty is under a sixth of what a night tests, and ten a shard under a quarter of
what the slowest one did on the night that was measured. Fewer than that says the
suite or the runners broke, not that the day was large. A night given under 120
needs only half of them, so that one mutant left over does not turn it red.

Nothing is carried over, from a night under that floor either, so no later night
tests the rest unless its lines change again. To test it, run
`mise run mutants sunrise-core --base <base>`, with the base that night's
`Changed core lines` job printed. To repeat a shard of that night in its order,
check out its commit and run

```bash
git diff <base> HEAD -- crates/sunrise-core > /tmp/changed.diff
PROPTEST_CASES=8 .github/scripts/mutants-sample.py <seed> <k>/6 <new directory> \
  cargo mutants -p sunrise-core --all-features --jobs 1 --in-diff /tmp/changed.diff
```

Each mutant pays for the crate's whole test suite, and two property tests are
over half of its wall clock. A changed-lines run, nightly or `--base`, therefore
runs eight cases a property (`PROPTEST_CASES=8`): 70 s a suite in place of 163 s
on a laptop, at the price of listing a survivor that only a rarer case would
catch. The five scored crates keep the full depth their floors were measured at.

The limit is enforced by `.github/scripts/mutants-limit.py`, which stops
cargo-mutants and everything it started and exits 124. `timeout` did not: it
exited 137, which reads as a broken run, and left the compiler running.

No other crate is scored. `sunrise-client-core` is out because only its pure
half is deterministic logic: its default `relay` feature pulls in tokio,
`sunrise-relay-client` and `sunrise-sync/sse`, and the `--all-features` run
would mutate that half too. `sunrise-http-sig`, `sunrise-pairing` and
`sunrise-wire-protocol` are pure logic and would suit a floor. They have none
because every floor is a nightly gate somebody has to keep green, and the ones
that exist had not all finished in one night for weeks (#1366). `sunrise-cli`,
`sunrise-integrations`, `sunrise-private-file` and `sunrise-core-wasm` are a
binary, I/O wrappers and a thin seam rather than core logic.

`.cargo/mutants.toml`'s `exclude_globs` names six crates it would be actively
wrong to score, and those exclusions are reasoned rather than convenient — the
UniFFI seam (`sunrise-core-bindings`) is half Swift and cannot be scored
honestly from one side; `sunrise-bench` is benchmarks, not correctness code;
`sunrise-e2e` is a harness, and mutating a harness measures the harness's own
tests; `sunrise-relay-client` is excluded for cost: its generated client goes
to `OUT_DIR`, where cargo-mutants never sees it, so what the exclusion skips is
the hand-written `src/` (bootstrap, account, push, recovery refusals);
`sunrise-crypto-test-vectors` is frozen literals, where flipping a constant
tests the test; `sunrise-test-seed` is test scaffolding that decides which cases
a property test draws.

That is six of twenty-seven, which leaves fifteen crates neither scoped nor
excluded — `sunrise-server`, `sunrise-storage`, `sunrise-auth` and the rest.
The config does not keep them out; the `-p` does. A bare `cargo mutants` with
no `-p` mutates all fifteen, takes far longer than the numbers below, and
produces a run the gate fails with "no floor recorded" for each of them. Run it
through `mise run mutants <crate>`. That task does not check the name against
the six either — the argument goes straight to `-p` — so
`mise run mutants sunrise-storage` mutates an unscoped crate and the gate fails
that run the same way.

### Features

**Every mutation run passes `--all-features`, and a run that does not is not a
coverage measurement.**

cargo-mutants mutates the *source file*. cargo decides whether that file is
compiled. A module behind a non-default feature is therefore mutated and then
not built: the mutant changes nothing, the suite passes, and the mutant is
recorded MISSED — which in `outcomes.json` is the same value a mutant gets when
a test genuinely failed to kill it. The two are indistinguishable downstream,
so the gate scores the feature flag as though it were a test gap.

This was not hypothetical. `sunrise-sync` puts its SSE + POST client transport
behind a non-default `sse` feature, and neither `mise run mutants` nor `ci.yml`
enabled it. At `1d4b484`, on one tree and one 135-mutant population, with the
flag the only difference:

| | caught | missed | timeout | unviable | caught_pct |
|---|---:|---:|---:|---:|---:|
| without `--all-features` | 26 | 104 | 1 | 4 | 19.85% |
| with `--all-features` | 45 | 76 | 1 | 13 | 36.89% |

All 94 of `src/sse.rs`'s mutants missed — 94 of 94 — while the crate's own ten
`sse` tests (the module was then that one file; it is now the `src/sse/`
directory, its tests in `src/sse/tests/`), including the one asserting that every transport operation carries
a device binding, never compiled. Seventeen points of the crate's score were a
build configuration, and #193 read them as untested security code.

Why it went unnoticed for so long is worth keeping, because it is the part that
generalises. `cargo test --workspace` compiles the `sse` module and runs its
tests — `sunrise-cli`, `sunrise-e2e`, `sunrise-bench` and
`sunrise-core-bindings` each depend on `sunrise-sync` with `features = ["sse"]`,
and Cargo unifies features across a workspace build. cargo-mutants does not do a
workspace build: it builds `-p sunrise-sync` alone, where nothing asks for the
feature and the default is off. So the ordinary suite and the mutation run
disagreed about which files existed, and only the mutation run was wrong.

`sunrise-sync`'s `sse` is the only feature any of the six scoped crates has
today, so the flag is a no-op for the other five. It is passed unconditionally
anyway, because the failure it prevents is silent: the next feature-gated module
would otherwise start under-reporting with nothing to say so.

That leaves the rule written in three places — the `mutants` task in
`mise.toml`, the `mutants-shard` composite action that both of `ci.yml`'s
nightly mutation jobs run, and the
sentence in bold at the top of this section — with nothing keeping them in step.
`.github/scripts/mutants-flags-gate.py` now enforces the executable copies: it
joins shell continuations, splits each joined line into the commands it actually
runs, drops comments, and fails unless every `cargo mutants` invocation carries
`--all-features`. It fails separately, with a different exit code, when no file
it read holds an invocation at all, because a gate reporting green on a matrix
that no longer runs cargo-mutants is reporting on nothing.

Five details in that are load-bearing — the unit it checks, lexing once, lexing
everything, what satisfies the flag test, and the file set with its count and
roles — and every one of them was established by defeating an earlier version of
the gate against real copies of these files.

The unit is an **invocation, not a line**. Shell puts several commands on one
line, so asking whether `--all-features` appears anywhere in a line is satisfied
by any of them. `cargo mutants --list -p X --all-features > population.txt &&
cargo mutants -p X --jobs 1` is one line, two invocations, a legitimate flag on
the one that measures nothing and no flag on the one that produces the floor —
and it reported exit 0. So does a trailing `# dropped --all-features
temporarily`, and so does a preceding `echo "we run with --all-features" && …`.
The gate lexes each joined line **once**, splits it at the separators `&&`,
`||`, `&`, `;` and `|` that the lexer finds unquoted, applies one comment rule
(a `#` that starts a word), and reads every `cargo mutants` pair in each command
as an invocation of its own, ending where the next one begins.

Two positions where one of those characters is **not** a separator, both of them
false reds on a tree in step rather than holes. A `&` **adjacent to a
redirection operator** belongs to the redirection: `2>&1`, `>&2`, `<&3`, `&>`
and `&>>` are one command. Scanning the `&` in `2>&1` as a separator ended the
invocation at `cargo mutants -p "$usage_crate" 2>` and reported the flag missing
while `bash` passed every argument through — `ARGC=5` on a probe. The remedy is
adjacency and not dropping `&` from the set, because a bare `&` really does
background and really should end a command; the two shapes are one character
apart and need opposite answers. `release.yml` writes the redirection form
twice, once inside a `$( )`.

And a **`${{ … }}` in a workflow is not shell at all**. GitHub substitutes it
before any shell reads the line, so `&&` and `||` inside one are the expression
language's operators choosing between two strings, and the whole construct is
one opaque word — occupying one argument position, vouching for nothing, and
unable to separate or quote anything. `cargo mutants -p ${{ inputs.crate ||
'sunrise-core' }} --all-features` was exit 1 on a workflow that runs correctly.
This one is scoped to `*.yml` and `*.yaml`, because `${{` means nothing in
`mise.toml` or a `.sh` and a gate claiming otherwise would be asserting a rule
it cannot support. It is **latent** here rather than live: the `mutants-shard`
action's invocation is `-p "$CRATE"`, which holds no `${{`, and its callers
pass `${{ matrix.crate }}` and a literal, neither holding an operator. The shape is live in `release.yml`'s `runs-on:`.

A **command substitution is a command too**. `$( … )` and backticks open a
nested context whose words are its own, and the enclosing command resumes after
the close with the substitution standing in it as one opaque word. Until it did,
`cargo mutants -p $(cargo metadata --all-features --no-deps --format-version 1)
--jobs 1` was exit 0 on the strength of a flag belonging to `cargo metadata`,
and its control — the same line without that flag — was exit 1; an unclosed
`$(` was not noticed at all. Both halves of the shape matter. The substitution
has to leave a word behind, because deleting it vacated the argument position it
held and made `-p $(…) --all-features` red on a correct tree; and the words
inside it have to stay a command, because a `cargo mutants` written inside `$( )`
really runs and dropping it would lose it from the count.

Double quoting is **state in that one scanner**, not a loop of its own, for the
reason every other rule in it is one rule: `$( … )` and backticks are special
inside a double quotation too, and a separate loop missed that silently.
`out="$(cargo mutants -p x --jobs 1)"` was one opaque word — the invocation
inside it never seen, the count never moved, the gate green on a tree running an
unflagged campaign — while the identical text unquoted was exit 1. A bare `)`
inside a quotation is not special, and reading it as the close made
`.github/scripts/changelog.sh`'s `$(… grep -vE "(a|b)(\(…\))?" …)` stop lexing.

Lexing once is the load-bearing half of that sentence. Splitting the raw line
and then lexing the pieces put two quote rules in one file, and a single
backslash-escaped double quote — `--output "out/\"$slug"`, which is ordinary,
and which `mise.toml` already writes in the `fuzz-build` task's `run = "…"` — was
enough to desynchronise them. After the desync the splitter believed it was
inside a quotation to end of line, so it stopped splitting on `&&` and stopped
honouring `#`, while the lexer read the same text as words of the invocation:
three shapes reported green with the measuring invocation unflagged, one of them
the trailing-comment hole above restored verbatim. The mirror direction, an
escaped quote inside a legitimate `--exclude-re`, was exit 2 on a correct tree.
Two lexical rules for one thing are wrong in both directions at once, which is
the same argument that had already collapsed the two comment rules into one.

What satisfies the test is the flag **as written, before any `--`**. Three more
shapes carried the gate without carrying the feature selection: a second
invocation inside a single command, because only the first pair was read;
`--exclude-re '--all-features'`, because lexing threw the quotes away and a
regex that mentions the flag lexed to the flag; and `-- --all-features`, which
is an argument to `cargo test` and says nothing about what cargo-mutants built.
The two halves of that rule point in opposite directions, so only one of them is
about source text. The flag counts when a word is written `--all-features`, or
is that text under one consistent pair of quotes — `-p X "--all-features"` is a
feature selection somebody quoted, and going red on it is how a gate gets
switched off in a week. It does not count when it sits **where an option's value
sits**, and that test is decided by a named set of the cargo-mutants options
that take a value, applied before either source-text test so that
`--exclude-re --all-features` and `--exclude-re '--all-features'` get the same
verdict. Deciding it from the predecessor's *shape* instead — "starts with
`-`" — enforced the rule in one spelling of two and could not tell a boolean
switch from an option with a value, so `--no-times "--all-features"` was red on
a tree whose feature selection is genuinely present. The set is a whitelist on
purpose: an option-shaped word that is not in it lets the flag count, so a set
that goes stale against a future cargo-mutants costs a false green on an oddly
written tree and never a false red on a correct one. The `--`
terminator is recognised by its **value**: `"--"` and `\--` are the separator as
far as the shell is concerned, and matching its source text meant quoting it
turned the passthrough guard off while cargo-mutants still received the `--`.
**Every line is lexed**, and the lexer is the only thing that decides what an
invocation is. A regular expression over the raw text used to decide whether a
line was worth lexing, which is two grammars for one decision with the halves
further apart than the two the paragraph above collapsed — and they disagree:
`cargo "mutants" -p X --jobs 1` and `car\go mutants -p X --jobs 1` are real,
unflagged invocations that the pattern never matches. At the previous head the
gate did not report a missing flag for either; it reported a count that had
moved, and only because the count is an equality.

The pattern survives as the **escalation trigger** and nothing else. A line that
will not lex yields no invocation, and is exit 2 only when its raw text names
cargo-mutants — positive evidence that a real invocation may be going unread,
and the reason an unbalanced quote in an invocation is still never a lenient
reading. Every other unlexable line is skipped and counted, because the file set
is mostly not shell: a TOML `run = '''` fence and a YAML scalar with an
apostrophe in it are both unbalanced quotations to a shell lexer, and blocking a
merge for one is how a gate gets switched off. The tally is printed rather than
kept quiet, so that a number which grew from forty-odd to four hundred would say
so. On this repository it is 84: **64** of `mise.toml`'s triple-quote fences,
the first and last lines of the single-quoted `python3 -c` program `ios-app`
picks its simulator with, and three unclosed `$(` at `mise.toml:634`, `:930`
and `:1301`; **three** in `.github/scripts/sparkle-tools.sh` where one `awk`
program's single-quoted body spans three lines inside a `$( )`, **four** in
`.github/scripts/grep-gate.sh` where two such `awk` programs each count at their
opening and closing line, **three** in `ci.yml` where the `fuzz-plan` job
pipes `$(cargo metadata …` into a multi-line `jq` program, and **five**
`- name:` scalars whose English apostrophe is an unbalanced quotation — three in `ci.yml`, two in `release.yml`. Fifteen of the
84 are not in `mise.toml`, which matters because the five `- name:` entries are
the visible half of the limit two paragraphs up: the gate cannot tell an
executable line from prose.
Prose that does not lex lands in this tally and is skipped, which is the safe
direction; prose that *does* lex is counted as an invocation, which is the
other one. The composition is asserted by the contract suite, not just the
total — the total was right at 45 while every written statement of what made it
up was wrong. Lexing every line rather than two costs about 21 ms — the gate's run
goes from ~50 ms to ~73 ms, median of fifteen — which is measurable, and nothing
against a five-minute job.

The file set is **`mise.toml` plus every `*.yml`, `*.yaml` and `*.sh` under
`.github/`**, at any depth, together with an **expected invocation count**. A
third executable copy was invisible to a gate that knew about two files; after
the set became `.github/workflows/*.yml` it was still invisible in
`.github/actions/rust-checks/action.yml`, which has eight `run:` steps, and in a
script under `.github/scripts/`. The count is there because the set being
discovered is what makes "no invocation anywhere" judgeable over the union —
moving the matrix from one workflow to another leaves a tree that is entirely in
step, and calling that a broken gate is how a gate gets switched off — and a
union cannot see a count fall from two to one. Move the matrix out of everything
globbed and `mise.toml`'s invocation keeps the union non-empty, so only a number
notices. It lives at `EXPECTED_INVOCATIONS` in the gate, and it is an
**equality**, not a floor: a floor is silent in the direction a tree actually
moves in. Add a third invocation and a floor of two needs no edit, so the number
stops describing the tree while the gate stays green — and from three, deleting
the matrix invocation outright lands back on the floor and is still green. Both
were executed. Requiring the number to match is what makes "adding or removing
an invocation means editing it in the same change" true rather than merely
written here.

A total cannot say **where**, and the argument for it is an argument about two
roles. Executed: delete the `ci.yml` matrix invocation and add a second one to
`mise.toml`, and the total is still two, every invocation carries the flag, and
the gate exits 0 with `OK: 2` while CI runs no mutation testing at all — on one
edit. So on the default file set the gate also requires at least one invocation
in `mise.toml` and at least one in the `mutants-shard` action: what a person
runs locally, and what the nightly runs. A floor per role rather than an
equality, because either acquiring a second invocation is a legitimate change
and should not need the gate edited; the total equality is what notices that.
The rule is not applied to a caller-supplied path set, and
`--expect-invocations` restates the total only.

What neither the count nor the roles can tell you is whether an invocation is
one anything runs. The shape that used to satisfy the count — the matrix
invocation deleted and a replacement put in `.github/release.yml` or in a shell
script nothing calls — is exit 2 now, because `ci.yml` no longer holds one. What
survives is narrower: a third invocation in a file nothing runs, in a tree whose
two roles are both intact, counted because somebody raised the expected total to
admit it. Deciding otherwise would need the gate to know what CI executes, which
is a different tool.

The count is asserted against this repository in the contract test, not only by
the live job. `Mutation flag gate` is not a required check, so a number that had
stopped describing the tree would otherwise have had nothing blocking to say so.
That one case costs a coupling worth knowing about: an **untracked**
`.github/**/*.sh` holding a `cargo mutants` line fails the contract suite
locally while the tracked tree is perfectly in step.

`.github/scripts/test_mutants_flags_gate.py` asserts that contract against files
it synthesises — every case but the one above — so watching the gate go red
never requires editing the two real ones. Both run as `Mutation flag gate` and `Mutation flag gate contract`,
on every pull request rather than on the nightly — the divergence is introduced
in a pull request, and the `mutants` matrix that would eventually notice it does
not report until 04:00 the next morning, by which time a floor has already been
compared against a differently-measured population.

What it deliberately does not check is this paragraph and the one above it.
Asserting a sentence checks the wording, not the rule, so the prose copy stays a
copy; the gate names this file in its failure output instead, so whoever is
changing the flags is told the third copy exists.

### Cost, measured

| Crate | mutants | `cargo test -p`, rebuilt (2026-09-07) |
|---|---:|---:|
| `sunrise-domain` | 1 356 | 4.9 s |
| `sunrise-core` | 1 259 | 14.0 s |
| `sunrise-crypto` | 519 | 2.7 s |
| `sunrise-sync` | 135 | 1.2 s |
| `sunrise-cbor` | 134 | — |
| `sunrise-id` | 109 | — |

Both columns are reproducible, and the left one is cheap enough that there is no
excuse for it being wrong:

```
cargo mutants --list -p <crate> --all-features | wc -l
```

The left column was re-taken at `1d4b484`; it had drifted on every row, by 28%
on `sunrise-core`, which had just gained `src/blob_fetch.rs`. The right column
is the original measurement, taken 2026-09-07, and was **not** re-taken with it
— which is why its heading carries that date. The two columns are from
different commits, and the right one is a cost estimate rather than a number
anything checks. The `sunrise-cbor` and `sunrise-id` rows joined later and were
counted at `ed50b37`; they have no right-hand figure because nobody took one.

`--all-features` changes nothing about this command's output. `--list` returns
an identical population with and without it for all six crates today: five
have no features at all, and it makes no difference to `sunrise-sync` either,
because discovery mutates the *source file* and ignores the gate — which is
§Features' whole mechanism, a gated module mutated and then not built. The
§Features table above is the measurement: both of its rows are the same
135-mutant population, and `.cargo/mutants.toml` records `sunrise-sync` at 135
either way. The flag rides in this command only so the listing invocation
matches the campaign invocation, which is where it is load-bearing — see
§Features above.

`--list` parses the crate and prints one line per mutant **without building
anything**, so all these counts take seconds. The right column is
`cargo clean -p <crate> && cargo test -p <crate>` — the crate and its test
binaries rebuilt against already-built dependencies, wall clock, which is the
shape of the work `cargo-mutants` repeats once per mutant. Two runs agreed to
within 7%. It is *not* a from-cold figure and it is not the per-mutant cost:
`cargo-mutants` copies the whole source tree per job and builds inside the copy.
An earlier version of this table gave the column no definition at all, which is
why its numbers could not be checked and drifted by up to a third before anyone
noticed.

At `--jobs 1`: **604 MB peak RSS** — about one `cargo build`. (That one is the
original measurement and was not re-taken.)

Per-mutant cost does **not** transfer between crates, and assuming it does was
how this job's CI timeout came to be derived from the wrong crate. It spans a
factor of eight. Full local passes at `--jobs 1`, 2026-09-16 at `1d4b484`:

| Crate | mutants | wall | per mutant |
|---|---:|---:|---:|
| `sunrise-crypto` | 519 | 16 m | ~1.9 s |
| `sunrise-sync` | 135 | 7 m | ~3.1 s |
| `sunrise-domain` | 1 356 | 2 h | ~5.3 s |
| `sunrise-core` | 1 259 | — | ~15.4 s |
| `sunrise-cbor` | 134 | 2 m | ~0.9 s |
| `sunrise-id` | 109 | 72 s | ~0.7 s |

The last two rows were measured on 2026-10-31 at `ed50b37`, and stretch the
factor of eight above to about twenty across the six.

The right-hand column is the `wall` column divided by the `mutants` column —
full-pass wall clock ÷ mutants. It is an average over a whole pass, not a
marginal cost per additional mutant, so everything `cargo mutants` spends
inside one invocation is already amortised into it, **the unmutated baseline
build it runs once before any mutant included**. The completed rows recompute
from the table itself: 960 / 519 = 1.85, 420 / 135 = 3.11,
7 200 / 1 356 = 5.31, 120 / 134 = 0.90, 72 / 109 = 0.66. The `wall` column is rounded to whole minutes, which is
the whole of the gap between 1.85 and the 1.9 recorded beside it.

That definition is what the column means anywhere it is reused. Multiplying it
by a *shard's* mutant count charges that shard a baseline build already, and
splitting a crate into more shards adds baseline builds this column does not
price — which is why `.github/workflows/ci.yml`'s `mutants` timeout comment
treats more shards as sub-proportional relief rather than free.

`sunrise-core`'s row is a partial sample over its first 76 mutants — it is the
one crate no local pass has run to completion — and projects to roughly 5.4
hours whole. Both figures are from a crate a quarter of today's size. It is
also the one row that cannot be recomputed here, because
its `wall` cell is empty: nothing in this repository records whether 15.4 is
the same full-pass average, taken over those 76 mutants, or a marginal rate
read off `cargo mutants`' own output. The two differ by one baseline build's
cost spread across 76 mutants — the average carries a 76th of it, the marginal
rate carries none — so anything derived from 15.4 inherits that ambiguity
until a completed pass records its wall clock.

Each additional job is another copy of the source tree on
disk and another resident rustc, which is why `mise run mutants` pins one and
says so. A full pass over the five that are scored is hours, which is why it runs
nightly and sharded rather than on a pull request.

**A mutant can exhaust the machine before the test timeout reaches it.** One that
turns a loop that ends into one that allocates forever is a mutant like any
other. `SseTransport::take_event` returning a constant `Some` is caught by the
receive loop, which refuses an event that took nothing from the buffer, but not
by the test helper `drain` (`crates/sunrise-sync/src/sse/tests/buffer.rs`), which
collects events until there are none: its test process passed 2 GB in under 80
seconds on a laptop. On a hosted runner that ended the whole machine, with `The
runner has received a shutdown signal` and no outcomes uploaded, at the same
point in the crate night after night. The `mutants-shard` action therefore runs
each test process under `prlimit --as`, at half the machine's memory. Past it the
allocation fails, the test aborts, and the mutant counts as caught. macOS
enforces no such limit, so a local run there relies on swap until the test
timeout.

`sunrise-crypto` needs the generous `timeout_multiplier`: its own tests run
Argon2id at production parameters (64 MiB, t=3, p=1) even though
`--all-features` turns `test-cheap-kdf` on (§The recovery KDF in tests), and
every surviving mutant pays that cost again.

### The gate

`.github/scripts/mutants-gate.py` scores a run against `mutants/baseline.json`
and fails on a drop. Caught rate is `caught / (caught + missed + timeout)`:
timeouts sit in the denominator and not the numerator, so a mutant that hung is
not scored as one a test refuted. Unviable mutants — ones that do not compile —
are excluded from both sides, being an artifact of mutating typed code rather
than a statement about the tests.

Which exit code means "scored, and the answer is no" and which means "nothing
was scored, do not read a verdict into this" is the contract `ci.yml` and the
gate's own printed remedies are built on, so it is asserted rather than
described: `.github/scripts/test_mutants_gate.py` synthesises its own outcomes
files and checks the code for every route in about a second. `mise run
gate-contracts` locally, and the `Mutation gate contract` job in CI, which
carries no schedule condition and so runs on every push, pull request and
nightly alike. It is one of three such jobs — `Mutation flag gate` and `Mutation
flag gate contract`, above under §Features, are the others — and between them
they are the whole of mutation testing that does not wait for 04:00. What they
have in common is that none of them runs a mutant: they check the parts of the
campaign that are text, which is why they can report in seconds on a pull
request while the measurement itself cannot.

A floor also has to say what produced it. `malformed()` in
`.github/scripts/mutants-gate.py` requires every crate carrying a `caught_pct`
to carry a `provenance` object with a non-empty `sha`, `date` and `command`, and
`--update` writes all three from the run it is banking — one change rather than
two, because the update path replaces each crate entry wholesale, so a
`provenance` added by hand would not survive the next `mise run
mutants-baseline`.

Four fields, of which the first three are required of every floor carrying a
`caught_pct` and `dirty` is required of a *stamp* rather than of a floor — see
below. They have fixed meanings, and they are fixed because the object is only
comparable across floors if they are:

| Field | Means |
|---|---|
| `sha` | the full 40-hex revision the mutants were **measured** at |
| `date` | the day the **measurement** ran |
| `command` | the invocation a person would type to reproduce it |
| `dirty` | whether the measured tree had uncommitted changes |

**The measurement, not the recording.** `--update` does not ask git what HEAD
is. It reads the revision from a `revision.json` written beside each
`outcomes.json` while the measurement was running — `mise.toml`'s `mutants` task
and the `mutants-shard` action both CI jobs run call `mutants-gate.py --record-revision`
around the cargo-mutants run — and refuses, exit 2, when an outcomes file
carries no stamp or when two stamps name different revisions. The gap between
the two is the reason: a `sunrise-domain` pass is hours, the tests that motivated the run are committed
while it is going, and `mise run mutants-baseline` may not run until the next
day. A floor stamped with HEAD at recording time names a revision that does not
produce the number beside it. Refusing is recoverable, because the outcomes are
still on disk; a floor banked against the wrong tree is not.

`dirty` comes from `git status --porcelain` at the same moment, and a dirty
measurement is recorded rather than refused — it measured something real, it
just does not reproduce at the named revision on its own. The three floors this
file shipped before the stamp existed carry no `dirty` at all, and its absence
means **unknown**, not clean: nobody can now establish whether those trees were
modified, and writing `false` would be exactly the invention the requirement
exists to stop.

Which is why a `revision.json` stamp must carry it, and is refused with exit 2
when it does not — the same refusal `sha` and `date` get, and not the leniency
the baseline's own `dirty` gets. The two rules point the same way read forwards
and backwards. A floor from before the stamp existed cannot answer the question
and says so by omission; a stamp is written at the one moment the question is
answerable, so a stamp that omits it is not an old floor, it is somebody who did
not look. Defaulting that to `false` would bank a floor asserting a clean tree
on nobody's authority, which is the invention again, one file along. The refusal
above invites a hand-written stamp, so this is a thing to get wrong by following
the instructions: `sha`, `date` and `dirty`, all three.

`command` is the human-facing invocation because the field exists so a reader
can re-run the measurement, and nobody re-runs one by typing the gate's argv.
`mise run mutants-baseline` passes it with `--command`; a person handing the
gate a nightly's artifacts by hand gets the argv, which in that one case *is*
the recipe.

**Re-recording a baseline written before any of this.** Running the full check
before `--update` writes makes such a file impossible to repair: every crate the
run did not measure fails it, so the write never happens, and the only way out
is to hand-edit the one field the design says must never be hand-added — after a
measurement that costs hours. So `--update` checks the shape of the entries it
is not replacing, without the provenance requirement, records what it measured,
and then runs the full check on the merged file. A crate still carrying no
provenance is reported by name with exit 2, and the floor just measured is
already saved, so the file is repaired one crate at a time by re-recording
rather than by hand.

That check is structural, and the distinction matters more here than it looks.
It establishes that a floor says where it came from. It cannot establish that
what it says is true — whether the named revision carried the tests the floor
beside it is worth, and whether a percentage quoted in prose was computed by the
rule it names, are both decidable only by re-running the campaign at that
revision, which is the work a recorded floor exists to avoid. Both of those
defects have occurred in this repository's own baseline, and neither is
something any check here can catch.

**≥ 90 % caught, in each of the five scored crates, is the release sign-off
requirement, and the baseline is what climbs toward it.** The two are deliberately separate. A gate that failed from
day one would be switched off within a week, and then it would protect nothing. So the
floor ratchets: a run may hold or improve it and may not fall below it, and
moving it up is an explicit `mise run mutants-baseline --expect-shards
sunrise-sync=1` — the counts are required, see "Running it" below — in a commit
that says what was added to earn it.

**When it runs, and what that costs.** The `mutants` and `mutants-gate` jobs in
`ci.yml` run on `schedule` (04:00 UTC) and on a `workflow_dispatch` with the
`nightly` input set — never on a pull request, because a full pass is hours and
no pull request waits that long.
So this is a nightly ratchet on the trunk, not a merge gate: a pull request that
deletes the test pinning `Backoff::next_delay` merges green, and the gate says
so the next morning, against a trunk that already contains it. That is a
deliberate trade — a check nobody can wait for is a check that gets bypassed —
but it means the floor is a detector with up to a day of lag, not a barrier. To
score a branch before merging it rather than after, run the job on demand:

```bash
gh workflow run ci.yml --ref <branch> -f nightly=true
```

That runs every nightly job beside the post-merge ones, up to 48 more, and they
hold the account's runners for hours. Without `-f nightly=true` a dispatched run
does what a push to `master` does: the post-merge suites, with no mutation
testing, no full fuzz run, no `Bench limits` and no `Sync latency`. `.github/scripts/test_ci_triggers.py` holds each trigger to its
jobs.

### Running it

```bash
mise run mutants sunrise-sync                 # one crate
mise run mutants sunrise-domain --shard 0/6   # one slice of a big one
mise run mutants sunrise-core --base origin/master   # only the lines you changed

# record a floor, naming what it is meant to cover
mise run mutants-baseline --expect-shards sunrise-sync=1
```

`--expect-shards` is required when recording, because the task scores every
run sitting under `out/mutants/` and what is sitting there is whatever you last
ran. One shard of `sunrise-domain` banked unchecked becomes that crate's floor:
a rate measured over a sixth of its mutants, recorded as though it covered all
of them, and thereafter too low to fail on anything. For a deliberately partial
floor, call `.github/scripts/mutants-gate.py … --update --allow-partial`, which
skips the check and says so.

Shards are zero-based: a crate split six ways is `0/6` through `5/6`, and
`cargo mutants` rejects `6/6`. Each invocation writes its own directory —
`out/mutants/sunrise-domain-0-6/` and so on — because `cargo mutants` always
puts `mutants.out` directly under the directory it is given, so a shared one
means every shard overwrites the last. Surviving mutants land in that run's
`mutants.out/missed.txt`; `mise run mutants-baseline --expect-shards
sunrise-domain=6` scores every run under `out/mutants/` together, so a crate
covered in six local shards records one floor rather than six — and a stale
directory from an earlier crate is scored with them, which is what the gate's
"undeclared crate" failure means when it names one you did not ask for.

It is deliberately **not** in a git hook (`hk.pkl`): adding hours to a push is how a
hook gets bypassed. For the same reason the pre-push hook runs no test suite at
all (#1117): format, lint and typecheck only. The whole suite runs in CI on
every push to `master`, nightly and on dispatch, and locally through
`mise run pre-push`; `mise run rust-test-changed` and `mise run test-changed`
(which `.github/scripts/prepush-scope.py` scopes) run only what a push can
affect.

## Release gates

- All CI green.
- No P1 a11y regression.
- No new unfamiliar crash (per crash reporting baseline).
- The latest nightly run is within every hard performance limit
  ([`performance-budgets.md`](./performance-budgets.md#regression-policy)). Nothing checks for a
  smaller slowdown: the runners' own noise is larger than one of 5%.
- Sync convergence test: green across the version pair (current vs N-1).

## Security testing

Security testing is a first-class layer alongside unit and property tests. It
has four pillars: continuous fuzzing, a constant-time comparison gate, the
quarterly pen test, and an external cryptographic review whose scope lives in
[`../03-crypto/audit-scope.md`](../03-crypto/audit-scope.md)
([ADR-0061](../11-adr/0061-crypto-audit-scope.md)).

What is wired today, in one place:

| Check | Where | Runs on |
|---|---|---|
| Every fuzz target, 30 minutes each | `ci.yml` `fuzz` | nightly, and a `workflow_dispatch` with `nightly` set |
| The fuzz targets a change reaches, 120 seconds each | `ci.yml` `fuzz-pr-plan` and `fuzz-pr`, contract in `test_fuzz_pr_plan.py` | a push to `master`, nightly, and a `workflow_dispatch` |
| No variable-time `==` over a secret-named value | `ci.yml` `constant-time`, contract in `constant-time-gate-contract` | every trigger |
| External cryptographic review | [`../03-crypto/audit-scope.md`](../03-crypto/audit-scope.md) | scoped, not yet commissioned |

### Constant-time comparison gate

`.github/scripts/constant-time-gate.sh` rejects `==`, `!=`, `.eq(` and `.ne(`
where an operand's last path segment contains `mac`, `tag`, `digest`, `hash`,
`sig`, `secret`, `key`, `nonce`, `checksum`, `token` or `proof` (either case),
in `sunrise-crypto`, `sunrise-pairing`, `sunrise-http-sig` and
`sunrise-server::auth`. The fix for a hit is `subtle::ConstantTimeEq`. The
exception is an entry in `.github/scripts/constant-time-allowlist.tsv` — the
path, the exact trimmed line and the reason it is not a timing oracle — and an
entry whose line has gone fails the gate. `clippy.toml` cannot carry this rule:
`disallowed-methods` never sees the `==` operator.

It reads names, not types. A secret under a name without one of those words,
a comparison split across lines, an operand that is a call with arguments or
a method chain (`compute_mac(k, m) == received`,
`mac.finalize().into_bytes() == expected`), and `matches!` or `assert_eq!` all
pass it,
and [`audit-scope.md`](../03-crypto/audit-scope.md) asks the external reviewer
to look for exactly those. `test_constant_time_gate.py` plants a `==` over a
`[u8; 32]` tag in `sunrise-crypto` and asserts the gate goes red.

### Continuous fuzz targets

`cargo-fuzz` harnesses live in `fuzz/`, one binary per target. **Every
target is built and run.** Each drives a workspace crate through its
ordinary public API — nothing was widened to `pub` for the fuzzer's benefit,
because a surface only a fuzzer can reach is one no attacker reaches either.

| Target | Scope | What it asserts beyond "does not panic" |
|---|---|---|
| `op_envelope` | `sunrise-crypto` envelope decode + signature verify path, and the relay's routing-header decoder `sunrise_cbor::decode_envelope_header` over the same bytes. | An envelope the client decoder accepts also passes the relay's decoder, with the same `(stream_id, device_id, seq)`; re-signing a decoded envelope yields a signature this build verifies, and changes no field but `sig`. |
| `wire_frame` | `sunrise-wire-protocol` framing + magic-prefix parser, and the canonical-CBOR payload codec behind each `MsgKind`. | Header and payload survive an encode/decode round trip, and the payload is exactly `decompressed_len` bytes long; a payload its `MsgKind`'s codec decodes re-encodes to exactly its own bytes. |
| `rrule` | RRULE parser and DST-aware expansion (`sunrise-domain`). | `to_rfc5545` round-trips and is idempotent; `expand` stays inside its window and honours `COUNT`, across four zones including a 30-minute DST shift and a 12:45 base offset. |
| `ical` | inbound iCalendar feed parser (`sunrise-integrations`). | `ical::write` is a fixed point over `ical::parse`, and re-parsing its own output raises no notices. |
| `capture` | capture-bar line parser `sunrise_domain::capture::parse` on UTF-8 input, against one named stream and one named context, read in `America/New_York` and in UTC at a fixed instant on the day New York springs forward. | Every word of the parsed title is a word of the line, in the line's order. |
| `annotate` | annotate-prompt line parser `sunrise_domain::parse_annotate` on UTF-8 input, and the `preview`, `patch_for` and `error_note` built from its result, in the same two zones at the same instant. | A line with a word in it is either applied or reported (the edit is non-empty, or `errors` is), and a blank line is neither. |
| `oauth_state` | bearer-token verification in `sunrise-server::auth`: JWT header parse, JWKS resolution, algorithm pinning, claim checks. | Verification never *succeeds*. No seed carries a private key, so an `Ok` is an accepted forgery — including the `HS256`-signed-with-the-public-key and `alg: none` classics. |
| `recovery_blob` | recovery-blob decode + KDF input validation (`sunrise-crypto`). | A payload that comes back is bound to the identity the caller demanded. |
| `identity_transition` | identity-transition chain verify (`sunrise-crypto`, ADR-0037): canonical body decode, `verify_identity_transition`, `verify_successor_signature`. | Nothing but the frozen transition verifies under the frozen outgoing identity, and nothing but the frozen body and `prev_sig` passes the successor check for a body naming the frozen successor key (a body naming another key passes it whenever that key signed it, which is all the check claims); full verification implies the successor check; the signature pair never verifies swapped. |
| `device_cert` | device cert decode + verify (`sunrise-crypto`): `from_cbor`, `verify`, `verify_binding`. | Nothing but the frozen cert verifies under the frozen identity; `verify_binding` holds only for the identity that signed; `from_cbor(to_cbor(c)) == c`, signed bytes included. |
| `key_envelope` | key-envelope / Stream-key unwrap (`sunrise-crypto`, ADR-0024): `hpke_open` under the `key_envelope` info, and `unwrap_stream_key` under the vault root. | Only the frozen blob opens on each path, to the frozen Stream key, and never for another `(stream_id, epoch)`. |
| `key_bundle` | account key-bundle decode, verify and open (`sunrise-crypto`, ADR-0069): `decode_key_bundle` over the bytes the relay pins and serves to a recovering device, then `KeyBundle::verify` under the frozen identity and the open under the frozen `ID_D_priv`. | Whatever decodes is rebuilt from the returned header and the input's `sealed` and `sig` fields into exactly the input bytes; a bundle that verifies carries the seed's fields one to five, everything the signature covers; a verified bundle that opens yields keys whose manifest is the header's. |
| `identity_chain` | identity-chain record decode, verify and carry walk (`sunrise-crypto`, ADR-0070): `IdentityChain::decode` over the record the relay serves beside the recovery blob, then `IdentityChain::verify` from the frozen genesis and `IdentityChain::carry_walk` under the frozen `ID_D_priv`. | Whatever decodes encodes back to exactly the input bytes and decodes again to the same chain; a chain that verifies is the genesis alone or the genesis and the one frozen transition, body and signatures exactly; the carry walk from the genesis either reaches the last link or names a link the chain has. |
| `pairing_messages` | the five pairing decoders that read the other device's or a camera's bytes (`sunrise-pairing`): `decode_pairing_offer`, `decode_pairing_request`, `decode_pairing_grant`, `decode_pairing_payload`, and `decode_qr_payload` on UTF-8 input. Every input goes through all five. | Whatever a decoder accepts, its encoder encodes, the encoding decodes to the same value, and encoding that yields the same bytes. Byte identity with the input is not asserted: each decoder skips unknown keys and none demands canonical input. |
| `core_snapshot` | the snapshot record reader `Engine::apply_snapshot` (`sunrise-core`, ADR-0059): magic prefix, canonical map and frontier parse, writer lookup and signature check, against one in-memory vault stood up once on a fixed clock and a seeded generator and reused for every input. | Every refusal is `EngineError::SnapshotRefused`, or `EngineError::NewerBuild` where the input has a snapshot prefix with a version above `SNAPSHOT_FORMAT_V` and nowhere else (ADR-0083 §4); a record that is accepted carries the vault's own record's fields one to ten (everything the signature covers, and the signature), and is `Covered`, writing nothing. |

No target drives `sunrise-http-sig` (`header_sig_v2`), so the fuzz plan names
none for a change to it; the external review in
[`audit-scope.md`](../03-crypto/audit-scope.md) covers it instead, and a harness
for it is the obvious next target.

One scope has been corrected against the original specification. `oauth_state`
was written as "OAuth/PKCE state-machine transitions in `sunrise-server::auth`",
and those are two different things: the PKCE and `state` exchange is a *client*
concern, implemented in `crates/sunrise-auth/src/login.rs`, where
`parse_redirect` is private and reachable only through a real loopback
listener. What `sunrise-server::auth` owns is the other half of the same trust
decision — a bearer token from an unauthenticated caller plus a discovery
document and a JWKS from a remote issuer — and that is what the target drives.

#### Running them

`cargo-fuzz` needs a **nightly** toolchain for `-Zsanitizer=address`, and this
workspace builds on stable (ADR-0077). `fuzz/` is therefore its own cargo workspace, excluded from the root one
for the same class of reason `tools/uniffi-bindgen` is; `fuzz/Cargo.toml`
carries the argument. Nothing in `fuzz/` enters the root `Cargo.lock` and
nothing there is built by an ordinary workspace command.

```sh
cargo install cargo-fuzz --locked   # once
mise run fuzz-build                 # compile every target
mise run fuzz-smoke                 # 10s each against the committed seeds
mise run fuzz op_envelope 3600      # one target, one hour
```

`SUNRISE_FUZZ_TOOLCHAIN` pins the nightly when a run has to be reproducible;
`SUNRISE_FUZZ_SECONDS` raises the smoke budget. Neither is
[`SUNRISE_FUZZ_SEED`](#5-network--chaos-tests), which seeds the chaos harness
and the property tests. `cargo-fuzz` keeps its own corpus and its own `-seed=`
flag and reads none of the three.

Being a separate workspace means every gate has to name the manifest to reach
it, and three now do. `mise run rust-fmt-check`, `mise run rust-clippy` and
`mise run rust-doc` each run twice — once over the workspace, once over
`fuzz/Cargo.toml` — so the harnesses are formatted, linted and
rustdoc-checked on the same terms as everything else. CI's `rust` job carries
the clippy and rustdoc halves as steps of their own, on stable: only
`cargo fuzz run` needs the nightly, for `-Zsanitizer=address`. The root
`clippy.toml` applies to `fuzz/` too, its lookup walking up out of that
directory. Formatting is the one of the three CI does not repeat for `fuzz/`;
the pre-commit hook runs `mise run rust-fmt-check`, which does.

Two details are worth knowing before editing any of it. Every `[[bin]]` in
`fuzz/Cargo.toml` sets `doc = true`; it was `false` with `test` and `bench`
until the rustdoc gate arrived, which would have made that gate document
nothing and pass. And `mise run rust-check` and `mise run rust-test` are still
workspace-only: the harnesses have no tests to run and `mise run fuzz-build` is
what proves they still compile against the crates they drive.

#### Seed corpus

`fuzz/seeds/<target>/` is **tracked**; `fuzz/corpus/`, `fuzz/artifacts/` and
`fuzz/target/` are ignored. The split matters: an empty corpus means a fuzzer
spends its whole budget rediscovering a six-byte magic prefix, and a corpus
that libFuzzer writes into is not something a reviewer can read a diff of.
Every seed comes from something the tree already had:

| Target | Seeds | Provenance |
|---|---|---|
| `op_envelope` | `signed_only`, `sealed` | The two frozen envelope vectors in `crates/sunrise-crypto-test-vectors` — `signed_only_envelope::ENCODED` and `sealed_envelope::ENCODED`, byte for byte. The harness's fixed device key is that crate's `DEVICE_SIGNING_SECRET`, so the seeds verify rather than merely decode. |
| `wire_frame` | `ping`, `ack`, `subscribe`, `stream_update_caught_up`, `stream_update_backlog`, `close`, `op_batch`, `op_batch_zstd` | `encode_frame` output for each `MsgKind` that has a canonical payload codec, over the same `STREAM_ID` / `DEVICE_ID` the crypto vectors use. `StreamUpdate` carries two codecs, so it has a seed for each: `stream_update_backlog` is a `BacklogPayload` (`ops: 2`), which the harness tries first, and `stream_update_caught_up` a `CaughtUpPayload`. `op_batch` carries both frozen envelopes as its `ops`; `op_batch_zstd` is the same batch with the compression bit set, and is the only seed that reaches the decompression path and its bomb caps at all. |
| `rrule` | nine rule bodies | Every distinct valid `RRULE` the workspace's own tests and `.ics` fixtures use, plus `regression_interval_overflow` (below). |
| `ical` | `apple.ics`, `google.ics`, `fastmail.ics`, `outlook.ics` | `crates/sunrise-integrations/testdata/<vendor>/basic.ics`, unmodified. Four vendors fold, escape and time-zone their output differently, so the fuzzer starts from four shapes of line folding rather than one. |
| `ical` | `regression_negative_year.ics` | The minimized reproducer for the second finding (below). Not a vendor shape — a `DTSTART` no client emits, kept because the round trip it broke is the property the target asserts. |
| `ical` | `regression_byday_ordinal_overflow.ics` | A small file written around the one deciding line of the fourth finding (below), not the 1009-byte input the fuzzer saved. |
| `capture` | `full_line`, `deadlines`, `unresolved`, `regression_duration_overflow`, `regression_non_ascii_relative` | Hand-written lines in the token forms `capture`'s own documentation and tests use: every token resolving, the deadline tokens, and every token failing to resolve. `regression_duration_overflow` carries `~` durations too large for the checked seconds arithmetic, and `regression_non_ascii_relative` a relative date ending in a multi-byte character (`^+3é`), the case `parse_relative` reads by character rather than byte. |
| `annotate` | `full_line`, `clears`, `errors`, `regression_non_ascii_relative` | Hand-written lines in the token forms `annotate`'s own documentation and tests use: every token set, every token cleared, and every token rejected. `regression_non_ascii_relative` ends `^`, `~` and `due:` values in a multi-byte character. |
| `oauth_state` | `rs256_full`, `no_keys`, `symmetric_jwks` | Hand-built `<bearer>\0<discovery>\0<JWKS>` triples: a well-formed RS256 token against a 2048-bit RSA key set, the same token against an empty key set, and the same token against an `oct` key set — the algorithm-confusion branch. |
| `recovery_blob` | `sealed` | `seal_recovery_blob` output for a fixed seed, identity and CSPRNG state; the harness unseals against the same constants. |
| `identity_transition` | `frozen` | `identity_transition::transition::BODY_CBOR`, `PREV_SIG` and `NEXT_SIG` from `crates/sunrise-crypto-test-vectors`, concatenated in that order — the harness's input encoding. The harness verifies against that crate's `IDENTITY_SIGNING_PUBLIC`, so the seed verifies rather than merely decodes. |
| `device_cert` | `frozen` | `identity_transition::device_cert::ENCODED`, byte for byte, signed by the same frozen identity the harness verifies against. |
| `op_envelope`, `device_cert` | `regression_deep_nest` | The out-of-memory reproducers of the third finding (below), as the nightly uploaded them. Not shapes anything emits — each is a deep, unclosed nest of arrays, maps and tags — kept so every run starts at the nesting bound. |
| `key_envelope` | `hpke_sealed`, `wrapped` | `key_envelope::SEALED` and `at_rest::wrapped_stream_key::WRAPPED`, byte for byte. Each opens under its own path's frozen key and context, and is refused by the other path. |
| `key_bundle` | `frozen` | `at_rest::key_bundle::BUNDLE` from `crates/sunrise-crypto-test-vectors`, byte for byte, signed by the frozen device under the frozen identity the harness verifies against, so the seed verifies rather than merely decodes. |
| `identity_chain` | `genesis_only`, `carried`, `retired` | `IdentityChain::encode` over the frozen `identity_transition` identity: the genesis alone, and the genesis with the frozen transition, once carrying the code forward (a share sealed to the frozen `ID_D_pub`) and once retiring it. |
| `pairing_messages` | `offer`, `offer_rotated`, `request`, `grant`, `payload`, `qr` | Each message type's own encoder over the frozen constants in `crates/sunrise-crypto-test-vectors`: the `identity_transition` identity (and, for `offer_rotated`, its successor in force over the original genesis), the frozen device's `DEVICE_SIGNING_PUBLIC`, `device_cert::DEVICE_ID` and `device_cert::ENCODED`, the `key_envelope` Stream key and recipient, and the `at_rest` vault root. Every seed decodes, so the fuzzer starts past the id-against-key checks rather than at them. `qr` is `encode_qr_payload` over `MAGIC_V1_HEX` and the first `EMAIL_HASH_VECTORS` entry, and carries no `.json` extension so Biome leaves the encoder's exact bytes alone. |
| `core_snapshot` | `frozen` | The record the harness's own vault writes at setup (`Engine::write_stream_snapshot` over the Inbox, holding one task), byte for byte: the clock is fixed and the generator seeded, so every run writes the same record, and the seed is accepted rather than merely parsed. Changing the harness's root, clock or seed changes the record, and this seed has to be minted again. |
| `core_snapshot` | `regression_newer_format` | The input that failed the target once a newer record format was refused as `NewerBuild` (issue #1524), as CI uploaded it: the fuzzer's mutation of a record, cut short, whose prefix names format version 0x2e00. The refusal was intended and the target's assertion was out of date, so it is not one of the findings below. |

Any new crash a target finds opens a P1 bug, and the minimized input joins the
seed corpus. That has happened four times.

`fuzz/seeds/ical/regression_negative_year.ics` carries `DTSTART:-202
0302T100000` (issue #190). `jiff`'s `%Y` implements a superset of RFC 5545's
`date-fullyear`: it takes a sign and as few as one digit, and the directives
after it skip whitespace, so that value read as the year −202. No year outside
`0000`–`9999` has an iCalendar spelling, and `strftime`'s `%Y` pads to four
*columns including the sign*, so `ical::write` emitted `-2020302T100000`, which
its own parser then read as year −2020 and month 30 and dropped — the
`write(parse(write(x))) == write(x)` the target asserts, failing on every
nightly for as long as the target had run. Fixed in
`crates/sunrise-integrations/src/ical/time.rs` by holding a `DTSTART`/`DTEND` value
to the grammar before handing it to `strptime`, which makes the parser's output
range exactly what the writer can spell.

The first finding, on the first run:
`fuzz/seeds/rrule/regression_interval_overflow` is
`FREQ=DAILY;INTERVAL=700017975`, which aborted the process inside
`routine_gen::expand` — jiff's `Span::new().days(n)` panics outside
±7,304,484 and the guard around it was a `checked_add` that never ran. Fixed in
`crates/sunrise-domain/src/routine_gen.rs` with a regression test beside the
golden DST cases. The property test in the same file could not have found it:
it samples `interval in 1u32..=3`.

The third finding was two out-of-memory reports on the same night, from
`op_envelope` and `device_cert`, with one cause. Neither input allocates much:
each reproducer runs alone in under 60 MB. Both decoders read a whole CBOR item
into a `ciborium` `Value` tree at `ciborium`'s default bound of 256 nested
arrays, maps and tags, so the fuzzers drifted into deep nests inside fields the
decoders keep or skip. Address Sanitizer records the call stack of every
allocation in a depot it never frees, and each different interleaving of
container levels is a new stack, so RSS rose with the number of distinct nests
tried. It crossed libFuzzer's 2 GiB limit inside the 30-minute budget with
under 30 MB of live heap. Twenty thousand distinct depth-200 nests reproduce it
offline (1.5 GB, against 45 MB for one nest repeated twenty thousand times).
Fixed in `crates/sunrise-cbor/src/bounded.rs`: `decode_value` holds an item to
`MAX_VALUE_DEPTH` (8) levels, and the op envelope decoder, the relay's envelope
header decoder and both device-cert decoders go through it. The regression
tests are `crates/sunrise-crypto/tests/nesting_bound.rs`.

The fourth finding (issue #1552) was a `VTIMEZONE` rule with `BYDAY=-128SU`.
Its range check took `abs` of an `i8`, and `i8::MIN` has none. Fixed in
`crates/sunrise-integrations/src/ical/zones.rs` by naming the two ranges.

#### CI shape

The earlier text of this section said the targets "run on every CI build (short
budget) and nightly (long budget)", and then withdrew the first half. ADR-0061
wires a narrower version of it:

- **Nightly — wired.** `.github/workflows/ci.yml`'s `fuzz` job, one matrix leg
  per target, 30 minutes each, gated to `schedule` and a dispatch with
  `nightly` set exactly like the `mutants` job, on the floating `nightly`. A finding uploads
  its reproducer as an artifact. Its timeout is derived rather than measured,
  and the job's comment says so.
- **A change that touches a decoder — wired, path-filtered, after the merge.**
  `.github/scripts/fuzz-pr-plan.py`, in the `fuzz-pr-plan` job, reads what a
  push landed on `master`, or everything a dispatched branch changed since it
  left `master`, and names the targets that change reaches:
  - A change to a crate picks every target whose harness names that crate, read
    from the harnesses and from `fuzz/Cargo.toml`'s path dependencies rather
    than from a list. `crates/sunrise-domain/` picks `capture`, `annotate`,
    `rrule` and `core_snapshot`; `crates/sunrise-integrations/` picks `ical`.
  - Two exceptions are written in the script. `crates/sunrise-cbor/` also picks
    the targets of `sunrise-crypto`, `sunrise-pairing` and
    `sunrise-wire-protocol`, which decode through it. `crates/sunrise-server/`
    picks `oauth_state` only for `src/auth/`.
  - A crate's own tests, benches and Markdown pick nothing.
  - A target's own harness or seeds pick that target, and `fuzz/Cargo.toml` or
    `fuzz/Cargo.lock` every target.

  A crate that a harness compiles but does not name picks nothing, because
  almost every target compiles the crates at the bottom of the tree; the nightly
  job covers it. The plan fails, rather than name no target, when it cannot make
  its comparison or finds no changed file. `test_fuzz_pr_plan.py` fails when no
  change to a crate can start some target.
  `fuzz-pr` then runs each named target for 120 seconds from the committed
  seeds. A finding uploads its reproducer, and the reproducer joins
  `fuzz/seeds/<target>/` in the commit that fixes it.
- **The two objections the earlier text raised, and what answers them.** A
  nightly rustc on a pull request's critical path: `fuzz-pr` uses the
  floating nightly (`RUSTUP_TOOLCHAIN` in the job, ADR-0077), and a toolchain
  that will not install, will not build `cargo-fuzz`, or will not build the
  target turns into a warning annotation, not a red check. A harness that does not
  compile is still red, in the `rust` job's clippy step over `fuzz/` on
  stable. And a short budget explores little: true, which is why the
  budget is spent only where the diff is, and the corpus-building search stays
  in the nightly job.
- **Every pull request — still not wired.** The path filter is the point:
  every target at two minutes each, on every pull request, is a runner-hour
  spent mostly re-reading seeds for changes that touch no decoder.

### Quarterly external pen test

A scoped external penetration test runs once per quarter. The standing scope covers: pairing/onboarding (Noise-XX), sync wire protocol (auth, replay, downgrade), crypto suite (envelope tampering, recovery-blob misuse), server auth surface (`sunrise-server::auth`), and integration OAuth flows. Findings are tracked in the same issue tracker as internal bugs; high/critical findings block the next minor release.

The cryptographic design itself gets a separate, deeper review, scoped in
[`../03-crypto/audit-scope.md`](../03-crypto/audit-scope.md): the key
hierarchy (ADR-0024), the identity chain (ADR-0037), the revocation fold
(ADR-0041), `header_sig_v2` (ADR-0022), the recovery blob, and
`sunrise-crypto` as a whole. It is held to the same rule — a high or critical
finding blocks the next release — and that document records the commit it is
pinned to and links every finding. **No external review of either kind has
run yet**; both are scoped, and commissioning one is an act for a person.

### Security-review gate

Changes to any of these modules get a security-focused review in addition to the normal one:

- `sunrise-crypto`
- `sunrise-sync`
- `sunrise-server::auth`
- `sunrise-storage::migrations`
- pairing/onboarding code paths in `sunrise-core`
- the gates themselves: `.github/workflows/`, `.github/scripts/`, `clippy.toml`,
  `deny.toml` — a change that weakens a check is as visible as a change to what
  it checks

Nothing *requires* this review: `require_code_owner_review` is off in the
`Protect master` ruleset, and turning it on would deadlock the sole maintainer's
own pull requests rather than add a reviewer — GitHub does not let an author
satisfy a review requirement on their own. `CODEOWNERS` only ever requested one,
and only on the pull requests the maintainer did not author. The list above is
the standing scope for a review held by the reviewer, not a check.
