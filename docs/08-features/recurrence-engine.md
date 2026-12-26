---
status: accepted
---

# Recurrence Engine

Materializes Routines into Tasks. Lives in the core; runs on every device with
idempotent generation.

**The model of record is
[`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md).**
It owns the Routine shape, the occurrence key, the skip list, generation and
its horizon, catch-up, edit scope, the streak and pausing. This page covers
only what the engine adds on top: the RRULE subset shared with the calendar
integrations, when generation runs, and how the engine is tested. Where the
two disagree, the domain page wins.

## Inputs

- The Routine: its template, structured `rrule`, civil `anchor` (a `zoned` or
  `floating` wall-clock time, never an instant), `ends_at`, `skipped_keys` and
  pause state ([`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
  §Fields; [`../10-cross-cutting/time.md`](../10-cross-cutting/time.md) §6;
  [#331](https://github.com/justin13888/Sunrise/issues/331)).
- Current time and the reader's zone, passed in by the caller; the engine reads
  no clock.
- The tasks already materialized for the series (to dedup by task id).

## RRULE subset

The engine supports the following RFC 5545 RRULE features. The same subset is reused by Google Calendar and iCalendar import/export — see [`../09-integrations/`](../09-integrations/) and reference this section.

| Property | Supported |
|---|---|
| `FREQ` | DAILY, WEEKLY, MONTHLY, YEARLY; `AFTER_COMPLETION` with a `UNIT` is Sunrise's own and is never exported |
| `INTERVAL` | yes |
| `COUNT` | yes |
| `UNTIL` | yes; a UTC `UNTIL` is converted at import into the anchor's civil frame |
| `BYDAY` | plain weekdays only (e.g. `MO,WE,FR`); an ordinal such as `1MO` or `-1FR` is not supported — write it with `BYSETPOS` (`BYDAY=MO;BYSETPOS=1`, `BYDAY=FR;BYSETPOS=-1`) |
| `BYMONTHDAY` | yes |
| `BYMONTH` | yes |
| `BYSETPOS` | yes |
| `BYHOUR`, `BYMINUTE`, `BYSECOND` | no |
| `BYWEEKNO`, `BYYEARDAY` | no |
| `WKST` | yes (default `MO`) |
| `EXDATE` | yes — maps to `Routine.skipped_keys` at import |
| `RDATE` | no — dropped at import with an `int.import.rrule_lossy` warning |
| `RSCALE` | no |

`EXDATE` and `RDATE` are separate iCal properties, not RRULE parts. How an
`EXDATE` becomes an occurrence key, and how an unsupported part is refused, are
in [`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
§Recurrence rule and §Skip list.

An ordinal `BYDAY` token is refused where a rule is typed: `parse_recurrence`
names the token and gives its `BYSETPOS` spelling. A stored rule that holds
one, written by another client or a newer build, is kept verbatim as an
unknown weekday (ADR-0045 §6): it expands to no occurrences, and its summary
reads `unrecognised schedule (…)` so the routine's row says why it does not
fire.

Parsing uses a hand-written parser in `sunrise-domain` (`crates/sunrise-domain/src/rrule.rs`), not a third-party crate: the supported subset is deliberately narrow, it adds zero unvetted transitive dependencies to a security-frozen workspace, and it lets us emit an exact error taxonomy rather than remap a library's errors. See [`../01-architecture/dependencies.md`](../01-architecture/dependencies.md).

## Output and algorithm

Zero or more new Tasks, each with the deterministic id
`occurrence_task_id(series_root, key)` (`Routine::occurrence_task_id`),
`routine_occurrence` = the key's instant (the key itself is derived from the
task id), `planned_at` = the key in the anchor's kind,
and `hard_constraint_violated` set when that plan breaks a `hard` constraint
the routine carries. The per-key steps (skip, pause,
dedup against live or tombstoned tasks, catch-up, template fields) and the
look-ahead horizon, which is a fixed function of `FREQ`, are specified in
[`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
§Generation. Read-time catch-up of occurrences already materialized is in the
same page's §Catch-up for occurrences already materialized.

Because the id is a pure function of the series root and the civil key, any
device generating the same occurrence emits the same task id, and the merge
layer dedups it.

## Edge cases

- **DST transitions.** The rule is expanded in civil space with no zone
  ([`../10-cross-cutting/time.md`](../10-cross-cutting/time.md) §6). A key is
  resolved to an instant only when something needs one, in the anchor's `tz`
  for a `zoned` anchor and in the reader's zone for a `floating` one, with
  jiff's `Disambiguation::Compatible`, the one rule in
  [`../10-cross-cutting/time.md`](../10-cross-cutting/time.md) §3:
  - **Gap** (the wall-clock time does not exist on a spring-forward night): the occurrence moves **forward by the length of the gap**. A 02:30 routine in `America/New_York` fires at 03:30 on that night; a 02:10 routine in `Australia/Lord_Howe`, whose gap is 30 minutes, fires at 02:40. A 09:00 routine is never in a gap in any zone that shifts at night, and fires at 09:00.
  - **Fold** (the wall-clock time happens twice on a fall-back night): the occurrence fires once, at the **earlier** instant.
  - **Keys stay civil.** The occurrence key, skip key and streak key are the intended wall-clock value (`…T02:30`), never the resolved instant, so all three agree across a transition ([`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md) §Occurrence key).
- **Zone changes.** See [`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
  §Anchors are civil: travelling never moves a `zoned` anchor, and changing a
  routine's zone changes when occurrences fire, never which occurrences exist
  or what their keys are.
- **Routine deletion.** Stops generation and takes back the untouched
  occurrences ahead. The others remain unless the user deletes them.
- **Edits.** An edit takes a scope (*this* or *all*). *All* propagates to the
  occurrences no user has edited, in one commit with the edit
  ([`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
  §Edit scope, §Template propagation).
- **Missed occurrences.** Catch-up applies at generation to keys first scanned
  in the past, and at read time to occurrences generated earlier and left
  open; the read-time view writes nothing
  ([`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
  §Catch-up for occurrences already materialized).
- **After-completion routines** have one open occurrence, and the next is made
  where the one before is resolved rather than ahead of the clock
  ([`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
  §After-completion routines).
- **Streaks** are derived from `streak_keys` and never stored
  ([`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
  §Streak).

## Generation timing

- On every app launch, except where the vault has another device and every running
  routine was generated from here within the last day: that device may have changed
  a routine, so generation waits for the sync or the timer. Every horizon is much
  longer than a day, so nothing due is missing meanwhile.
- On a periodic core timer while the client runs. `Core::start_routine_timer` exists and is bound as `SunriseCore::start_routine_timer` (`crates/sunrise-core-bindings/src/lib.rs`). The caller picks the interval: the Apple app starts it every 15 minutes (`AppSurfaces.routineIntervalMs`), and no other client starts it.
- On a Routine edit.
- After a sync session has caught up, and when a routine op arrives after that
  (`Core::generate_after_sync`): what this device made from an older version of a
  routine is settled then
  ([`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
  §After a merge). Any other run settles it too, so a client that does not sync
  this way still ends in the same state.

## Tests

- Property tests: random RRULEs across DST transitions; assert generation is deterministic and idempotent.
- Multi-device convergence test: two devices with different clocks generate the same Routine's occurrences; assert no duplicates after merge.
- The engine's tests are in `crates/sunrise-core/src/engine/tests/`:
  `occurrences.rs` (what a change of the routine takes back and what it keeps),
  `series.rs` (edit scopes, template propagation, catch-up, the hard-constraint
  flag), `routine_views.rs` (keys, skips, deadlines, shifts),
  `after_completion.rs`, `routine_merge.rs` (what a merge leaves),
  `routine_cycles.rs` (occurrences that wait on each other), `routine_skips.rs`
  (a skip, an un-skip and an edit of one occurrence, in every order),
  `routine_split.rs` (routines an older build split) and `routine_fleet.rs` (two or
  three devices, offline at random, that must agree and lose nothing touched). The pure halves are in
  `crates/sunrise-domain/src/routine_gen/`.
