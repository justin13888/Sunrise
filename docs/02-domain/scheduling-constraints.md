---
status: accepted
---

# Scheduling Constraints and Dependencies

A **scheduling constraint** is a requirement restricting *when* or *where* a
Task (or a Task materialized from a Routine) should be planned or done. It
captures intents like "only on weekday mornings", "not during the trip
(Aug 3–17)", "any time after 22:00 until 02:00" or "only at the office". Each
constraint carries a `severity`: a `hard` time constraint rejects any write
that would violate it and is flagged when violated without one; a `soft`
constraint is a warning that only demotes ranking. A place requirement never
rejects anything (§Place).
Constraints are a value type on Task and Routine: not a standalone entity, and
they mint no id.

This document also owns the rule that keeps **dependencies** (`blocked_by`)
acyclic across devices (§Dependencies).

> **Amended** by [ADR-0051](../11-adr/0051-places.md) (the `at_place`
> dimension) and [`../10-cross-cutting/time.md`](../10-cross-cutting/time.md)
> (evaluation zone, wrapping windows, re-evaluation on a zone change).
> [#333](https://github.com/justin13888/Sunrise/issues/333) delivered the
> dependency cycle rule, wrapping windows and re-evaluation on a zone change.
> [#339](https://github.com/justin13888/Sunrise/issues/339) delivered place
> evaluation and in-memory presence ([`places.md`](./places.md));
> [#1128](https://github.com/justin13888/Sunrise/issues/1128) delivered the
> `at_place` dimension.

## Fields

```cddl
; Carried on Task and Routine as an optional list (max 16); the whole list is
; one register. See tasks.md and routines-and-recurrence.md.
SchedulingConstraint = {
    ? time_of_day:  TimeOfDayRange,                            ; local wall clock; may wrap midnight
    ? days_of_week: [* Weekday],                               ; set of weekdays; empty/absent = all days; an unknown day lifts it (below)
    ? date_range:   { start: civil-date, ? end: civil-date, unknown-fields }, ; inclusive; open-ended if end absent
    ? at_place:     [+ entity-ref],                            ; plc_ refs; any one satisfies
    severity:       ConstraintSeverity,                        ; required
    unknown-fields,
}

TimeOfDayRange = { start: civil-time, end: civil-time, unknown-fields }
                 ; start < end: same-day window [start, end)
                 ; start > end: wraps midnight: [start, 24:00) ∪ [00:00, end) of the next day
                 ; start = end: invalid

ConstraintSeverity = "hard" / "soft" / tstr         ; unknown values preserved, read as "soft"

; Weekday is defined once, in ../10-cross-cutting/time.md §1.

; Civil (wall-clock) types serialize as jiff civil strings; see
; ../11-adr/0011-datetime-jiff.md.
civil-time = tstr .regexp "([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]"   ; "HH:MM:SS"
civil-date = tstr .regexp "[0-9]{4}-[0-9]{2}-[0-9]{2}"                 ; "YYYY-MM-DD"
```

A constraint restricts along up to four independent **dimensions**: time of
day, days of week, date range, and place. At least one MUST be present; a
constraint with only a `severity` is meaningless and rejected at validation.

Every nested map carries `unknown-fields`, so a dimension a newer build adds is
preserved by an older one ([#322](https://github.com/justin13888/Sunrise/issues/322)).

**An unknown day token keeps the set but lifts the day restriction.** A
`days_of_week` entry this build does not know is kept and written back
verbatim, after the known days (which are written in `MO..SU` order), and it
matches no day. A set that holds one places no restriction on the day at all
(`crates/sunrise-domain/src/constraint/weekday_set.rs#WeekdaySet`). Reading the set as only
its known days could turn a newer peer's "Mondays or a day this build has no
name for" into a hard block on every day but Monday, and an unknown value must
never invent a block, as an unknown severity reads as `soft`
([ADR-0045](../11-adr/0045-schema-identity-and-feature-gating.md) §6). The
constraint's other dimensions still apply.

## Semantics

### Combination

- Constraints with the **same set of populated dimensions** OR together: any
  one satisfied means the group is satisfied. This expresses "weekday mornings
  *or* weekend afternoons".
- Groups with **different dimensions** AND together: all must hold. "On
  weekdays" AND "after 18:00" AND "before the trip ends" must all be satisfied.
- Within one constraint, the populated dimensions AND together.

### Time of day, including a wrap past midnight

A window with `start > end` wraps: `22:00–02:00` is satisfied from 22:00 until
midnight and from midnight until 02:00. **The wrapped tail belongs to the day
the window started on** for the `days_of_week` and `date_range` dimensions of
the same constraint: "Fridays 22:00–02:00" is satisfied at 01:00 on Saturday,
because that 01:00 is the tail of Friday's window.

### Hard and soft

One rule, on every write path:

- A `hard` **time** constraint (time of day, days of week, date range) is
  **structural**. Any write that would leave the task violating it, evaluated
  in the evaluation zone below, is rejected: by an ordinary submit, by
  `Command::Triage`, and by the planner's `plan_commit` alike.
  `plan_preview` reports such a violation as **Blocking**, for the dragged item
  too, so the drop is shown as refused and the diff is not committable
  ([`../08-features/planner.md`](../08-features/planner.md) §Severity).
- An existing task that comes to violate a `hard` constraint **without** a write
  (the reader's zone changed, or a concurrent edit landed) is **flagged in the
  triage queue**, which recomputes the violation on every read in the reader's
  zone, and never moved automatically. No other read recomputes it, so Today,
  the lists and the task detail do not flag it. Generating a
  routine occurrence is not a user write: an occurrence whose key violates a
  `hard` constraint is still generated and flagged
  ([`routines-and-recurrence.md`](./routines-and-recurrence.md) §Scheduling
  constraints on occurrences).
- A `soft` violation never rejects. It is returned as a warning and only
  **demotes ranking** in planning views (see
  [`../08-features/planning-views.md`](../08-features/planning-views.md)) so the
  item sinks rather than disappears.
- `at_place` is never a rejection, at any severity (§Place).

### All-day plans

An `all_day` plan names a day, not a moment, so it satisfies a time-of-day window
when any part of that day does. Weekday and date dimensions judge the date
itself: the wrapped tail of Friday's `22:00–02:00` does not make an all-day
Saturday a Friday. A day has a part in the window when its clock shows a time in
it, so only a window a DST gap swallows whole is on no part of a day.

### Evaluation zone

Evaluation follows [`time.md` §5](../10-cross-cutting/time.md#5-evaluating-constraints-and-requirements):

- the **anchor's zone** for a Routine (or recurring Block) whose anchor is
  `zoned`;
- the **reader's zone** for everything else, including every Task.

The candidate moment is converted to civil time in that zone, and each
dimension is tested against the civil value. Window bounds are never converted
to instants, so a DST gap or fold never needs disambiguating: a `02:00–03:00`
window is empty on a spring-forward night, and a `01:00–02:00` window matches
both passes through a fold.

### Re-evaluation

Violations are derived, never stored. They are recomputed on every read and
whenever the core is told the reader's zone changed
([`time.md` §7](../10-cross-cutting/time.md#7-time-zone-changes)). A write-time
check that passed in one zone does not keep a task valid in another.

### Place

`at_place` is satisfied when the device's in-memory presence says the user is
at any listed Place ([`places.md`](./places.md)). It evaluates to one of
`Satisfied`, `Violated` or `Unknown`, and `Unknown` (no permission, not
monitored, deleted or unreadable Place) is never treated as a violation.
Because presence is only known for *now*, `at_place` is never used to place,
move or refuse work: the planner does not read it when choosing positions, and
no write is rejected for it. A planner preview may annotate a slot with it at
`Info` severity and never higher ([ADR-0051](../11-adr/0051-places.md) §4). The
dimension drives the "here now" view, arrival notifications, and the "not
actionable here" flag for a `hard` violation.

## Editing

One editor serves tasks and routines: `sunrise_client_core::constraint_rules`
holds what a rule may be, and `sunrise_client_core::places::requirement` the
places. Each rule restricts one dimension (time of day, weekdays or dates), so
two of a kind are alternatives and two kinds both apply, by §Combination. A rule
a newer build or another client wrote with several dimensions is shown in one
line, and can be removed or have its severity changed. A rule that is not valid
yet (no day picked, two equal times, an end before its start) stays on screen
and nothing is written until it is. So does a `hard` rule that does not allow
the time or day the task is planned at, which the core would refuse: the editor
says so, and saves the rule once the plan or the rule changes.

The CLI's `sunrise edit <id>` and `sunrise routines create|edit --rules` read the
same rules as tokens:

| Token | Meaning |
|---|---|
| `only:<rule>` | a `hard` requirement |
| `prefer:<rule>` | a `soft` one |
| `only:-<rule>`, `prefer:-<rule>` | remove that rule, or that place |
| `only:-`, `prefer:-` | remove every one of that severity |

A `<rule>` is a time window (`9am-12pm`, `22:00-02:00`), weekdays (`mon,wed`,
`mon-fri`, `weekdays`, `weekends`), dates (`2026-08-03..2026-08-17`, or
`today..` with no end), or a place (`at:office`).

## Dependencies

`blocked_by` is an add/remove OR-set on each Task
([ADR-0044](../11-adr/0044-per-field-ops.md)). A device rejects, at submit, an
addition that would close a cycle in its **current** graph. That check cannot
see a concurrent edit: device A adds `A→B` while device B adds `B→A`, both
submits pass, and the merged set holds a cycle. Rejecting at merge is not
possible (the ops are valid, and refusing one depends on arrival order), so the
cycle is **resolved at read time by a pure function of the merged state**.

### The rule

Each live edge `(task, blocker)` in the merged OR-sets has a **stamp**: the
`(hlc, device_id, seq)` of the **earliest** add-op among its surviving add tags.

```
resolve_cycles(edges) -> (dag, suppressed):
    dag := {}
    for edge in edges, sorted by (stamp ascending, task id, blocker id):
        if adding edge to dag closes a cycle:
            suppressed += edge
        else:
            dag += edge
```

- **Deterministic.** The order is total, so every replica holding the same OR-set
  state computes the same DAG, in any delivery order, without coordination.
- **The older edge wins.** An edge that existed first is kept, and the edge that
  closed the cycle is suppressed, which matches what each device's own submit
  check would have done had it seen the other's edge.
- **Derived, not deleted.** A suppressed edge stays in the OR-set. No op is
  written. If a later edit removes an edge that was part of the cycle, the
  suppressed edge revives on every replica, because the function is re-run over
  the new state.
- **Visible.** Each suppressed edge is reported to views as one dependency
  conflict on the task whose `blocked_by` holds it, listing the loop it would
  close, and asking for the conflicts of any task on that loop returns it.
  Removing any edge of the loop (a normal OR-set remove) ends it:
  `Query::Conflicts` class `dependency_cycle`
  ([ADR-0065](../11-adr/0065-copy-on-write-entity-versions.md) D18).

`blocked`, the planner and every dependency view read the resolved `dag`, never
the raw sets. `resolve_cycles` lives in `sunrise-domain` beside `would_cycle`
(`crates/sunrise-domain/src/deps.rs#would_cycle`), and a property test asserts
that any permutation of the same ops yields the same `(dag, suppressed)`.

A dependency on a task in another stream is permitted. A reader who cannot
decrypt the blocker (a shared stream's recipient) sees the edge by id and a
redacted title, and treats the blocker as open.

## Merge mapping

The **entire list** of `SchedulingConstraint` values on a Task or Routine is one
per-field LWW register on `(hlc, device_id, seq)`
([ADR-0044](../11-adr/0044-per-field-ops.md)). Constraints are always edited as
a unit in the UI; there is no per-constraint identity and no add/remove of
individual entries. Modelling the list as an OR-set would buy nothing (users do
not concurrently edit individual entries) and would complicate convergence.
Unknown keys inside a constraint survive because each nested map carries
`unknown-fields`, not because the list happens to be replaced whole.

## Storage projection

The list is stored as a single canonical-CBOR blob column
`scheduling_constraints BLOB` on the `tasks` and `routines` tables (`NULL` =
empty). It is a **projection**, rebuildable from the op log, and is opaque to
SQL; evaluation happens in Rust. See
[`../04-storage/local-database.md`](../04-storage/local-database.md).

## Validation

- A Task or Routine MAY carry **at most 16** constraints.
- Each constraint MUST populate **at least one** dimension.
- `time_of_day.start` MUST NOT equal `time_of_day.end`. `start > end` is a wrap.
- `date_range.start` MUST be `≤ date_range.end` when `end` is present.
- `days_of_week` entries MUST be distinct; an empty set means "all days".
- `at_place` MUST hold 1..=8 distinct `plc_` refs. A ref to a deleted Place is
  valid and evaluates `Unknown`.
- A write that would leave a Task violating a `hard` time constraint in the
  evaluation zone is rejected, on every write path including `plan_commit`
  (§Hard and soft). `soft` violations pass as warnings and only affect ranking.
  `at_place` never rejects.

## Status in the tree

- A window wraps when `end` is before `start`, and `start == end` is refused
  (`crates/sunrise-domain/src/constraint/mod.rs#TimeOfDayRange`).
- Every write path checks `hard` constraints in the reader's zone
  (`crates/sunrise-core/src/engine/task.rs#check_schedule_constraints`). A
  reported zone change re-evaluates the open planned tasks in the new zone and
  lists those that now break one in `TimeZoneChange::hard_violations`
  (`crates/sunrise-core/src/engine/task.rs#hard_constraint_violations`). A
  routine occurrence generated against one carries
  `hard_constraint_violated`.
- An all-day plan is judged as its whole civil day, on every path that checks a
  plan and by the planner's no-time lane
  (`crates/sunrise-domain/src/constraint/mod.rs#is_satisfied_on`).
- `Query::Triage` recomputes the violation on every read, in the reader's
  zone now (`crates/sunrise-core/src/engine/task.rs#breaks_hard_constraint`):
  an open, unarchived `todo` or `in_progress` task whose plan breaks a `hard`
  constraint is in the queue whatever its lateness, flagged
  `TriageRow::hard_violation`, ahead of every unflagged row
  (`crates/sunrise-core/src/engine/triage.rs`). A Keep does not clear the
  flag; a re-plan inside the window, a completion or a drop does. A paused
  stream and a lapsed routine occurrence hide it from the queue as they hide
  lateness. The Apple app's triage row says so
  (`apps/apple/Sunrise/Views/TriageView.swift`), and so does the CLI's
  `triage list`, as a `hard_violation` column in text and a `hard_violation`
  key in JSON (`crates/sunrise-cli/src/cmd/triage.rs`). The triage queue is
  the only read that flags it (§Hard and soft).
- `at_place` (`DOC_SCHEMA_V` 26,
  `crates/sunrise-domain/src/constraint/mod.rs#ScheduleConstraint`) is
  validated as 1..=8 distinct `plc_` refs and never joins the time kind key,
  so `list_violations` and `violations_by_severity` never read it. A task's
  place requirement is every ref of every constraint that names one, `hard`
  when any of those constraints is
  (`crates/sunrise-domain/src/place.rs#TaskPlaceReq`), evaluated by
  `Core::here_now` and `Core::place_requirements`
  (`crates/sunrise-core/src/core/place.rs`). It needs no feature: a build
  before 26 keeps it as an unknown field, which restricts nothing.
- The cycle rule is `sunrise_domain::resolve_cycles`
  (`crates/sunrise-domain/src/deps.rs#resolve_cycles`), applied at read time
  over the dependency index
  (`crates/sunrise-core/src/engine/task.rs#resolved_dependencies`) by every
  dependency read, search's `is:blocked` and `has:dependency` included.

## See also

- [`./tasks.md`](./tasks.md): the `scheduling_constraints` and `blocked_by` fields.
- [`./routines-and-recurrence.md`](./routines-and-recurrence.md): how constraints propagate to occurrences.
- [`./places.md`](./places.md): the Place entity and presence.
- [`../08-features/planning-views.md`](../08-features/planning-views.md): where `soft` violations affect ranking.
- [`../08-features/time-blocking.md`](../08-features/time-blocking.md): scheduling Tasks into Blocks against these windows.
