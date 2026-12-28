---
status: accepted
---

# Routines and Recurrence

A Routine is a template plus a recurrence rule. It generates Tasks (occurrences) on a schedule. Routines are first-class because multi-stream operators rely heavily on them — gym, journaling, weekly review, paying bills, watering plants.

> **Amended** by [`../10-cross-cutting/time.md`](../10-cross-cutting/time.md)
> (civil anchors, one DST rule, expansion in civil space),
> [ADR-0044](../11-adr/0044-per-field-ops.md) (skip and streak sets merge as
> OR-sets), [ADR-0046](../11-adr/0046-optional-stream.md) (the template's
> stream is optional) and [ADR-0047](../11-adr/0047-deadlines-and-lateness.md)
> (occurrences are planned with `planned_at`; nothing is changed
> automatically). §Status in the tree lists what the code does today.

## Fields

Shared types are defined in
[`overview.md` §Common CDDL types](./overview.md#common-cddl-types), and `stime`
in [`time.md` §1](../10-cross-cutting/time.md#1-every-stored-time-is-a-sunrisetime).

```cddl
Routine = {
    id:                tstr .regexp "rtn_[0-9A-HJKMNP-TV-Z]{26}",
    created_at:        timestamp,
    updated_at:        timestamp,
    template:          TaskTemplate,        ; what each occurrence looks like
    rrule:             RRule,               ; a STRUCTURED MAP, not an RFC 5545 string
    anchor:            stime,               ; "floating" (default), "zoned" or "all_day": the first occurrence's wall clock
    ends_at?:          stime,               ; "floating" or "all_day"; no occurrence after it
    skipped_keys:      [* occurrence-key],  ; OR-set; the skip list
    streak_keys:       [* occurrence-key],  ; OR-set; occurrences completed within the grace window
    catchup_policy:    CatchupPolicy,
    grace_window_s?:   uint,                ; seconds; absent = the 24h default
    forgiveness_enabled?: bool,             ; default TRUE; only `false` hits the wire
    paused:            bool,
    paused_until?:     stime,               ; the pause ends here; see §Pausing
    scheduling_constraints?: [* SchedulingConstraint], ; copied to each occurrence; one register (max 16)
    archived:          bool,
    deleted:           bool,
    shift_policy?:     ShiftPolicy,         ; absent = "pause"; see ADR-0073 §3
    unknown-fields,                         ; see overview.md
}

; What the routine does while a context shift is in force (ADR-0073 §4).
; "pause" is never written, so a routine that keeps it encodes as it did
; before DOC_SCHEMA_V 31; writing another value needs `routine.shift_policy`.
ShiftPolicy = "pause"         ; covered occurrences are not generated, and never become catch-ups
            / "shift_tz"      ; generated at the key's wall clock in the shift's zone
            / "skip"          ; not generated; the streak excuses them
            / "unchanged"     ; generated as if there were no shift
            / tstr            ; unknown: preserved; generates as "pause"

; What an occurrence is called: its intended civil start, minute precision, no
; zone, or, of a routine that repeats after completion, its place in the
; series. It is the single identity of an occurrence: task id, skip, streak and
; merge all use it. Only the core makes one. See §Occurrence key.
occurrence-key = tstr .regexp "[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}|#[1-9][0-9]*"

TaskTemplate = {
    title:             text<512>,
    stream_id?:        entity-ref,          ; absent = no stream (ADR-0046)
    contexts:          [* entity-ref],
    energy?:           Energy,
    priority?:         1..5,
    estimated_duration_s?: uint,            ; SECONDS, matching Task
    body?:             NoteBody,
    target_offset?:    CivilOffset,         ; each occurrence's target_at, after its plan (§Deadlines)
    hard_due_offset?:  CivilOffset,         ; each occurrence's hard_due_at, after its plan
    unknown-fields,
}

CivilOffset = {
    days:              0..366,              ; civil days after the planned day; 0 is the day itself
    time?:             time,                ; the time of day; absent = by the end of the day
    unknown-fields,
}

; The RRULE is parsed at the edge and stored decomposed. Storing the string
; would put an unnormalized value under a signature: `FREQ=DAILY;INTERVAL=1`
; and `INTERVAL=1;FREQ=DAILY` mean the same rule and encode to different
; bytes, so two devices expressing one intent would disagree byte-for-byte.
; The part names below are the RFC 5545 ones, snake_cased.
RRule = {
    freq:              Frequency,           ; required
    interval:          uint,                ; required on the wire; 1 when unspecified
    by_day?:           [* Weekday],
    by_month_day?:     [* int],             ; negative counts from the month's end
    by_month?:         [* 1..12],
    by_set_pos?:       [* int],
    count?:            uint,
    until?:            stime,               ; "floating" or "all_day", in the anchor's civil frame; inclusive
    wkst?:             Weekday,
    unit?:             CompletionUnit,      ; what `interval` counts; only with "AFTER_COMPLETION"
    unknown-fields,
}

Frequency = "DAILY" / "WEEKLY" / "MONTHLY" / "YEARLY"
          / "AFTER_COMPLETION"              ; no by_*, count, until or wkst (§After-completion routines)
          / tstr
CompletionUnit = "day" / "week" / "month" / tstr
; Weekday is defined once, in ../10-cross-cutting/time.md §1.

CatchupPolicy = "skip"        ; past open occurrences lapse
              / "merge"       ; past open occurrences collapse into the latest
              / "queue"       ; every past open occurrence stays
              / tstr          ; unknown: preserved; generates as "skip", shows as "queue" (below)
```

**Removed from the previous shape.** `timezone` and `starts_at` are replaced by
`anchor` (a zoned anchor carries its own zone). `skip_dates` is gone, and so is
`split_from`: a routine is no longer split (§Edit scope). `streak_counter`,
`last_completed_at`, `streak_started_at` and `forgivenesses_in_window` are no
longer stored: they are derived from `streak_keys` (§Streak), because a stored
counter beside the set it counts is two values that can disagree.

**Unknown enum values are preserved, and a rule that cannot be read generates
nothing.** An unknown `Frequency` or `Weekday` round-trips byte for byte
([#321](https://github.com/justin13888/Sunrise/issues/321)). Recurring on the wrong schedule is worse than not recurring, so a
routine whose rule contains an unknown value generates no occurrences on this
build and is flagged: its summary reads "unrecognised schedule (…)" with the
rule's RFC 5545 text in the parentheses
(`crates/sunrise-domain/src/rrule.rs#rrule_summary`), and clients see the
`.unknown` case on the rule's `Frequency` or `Weekday`. The op that carried it
is never rejected.

**An unknown `CatchupPolicy` generates as `skip` and shows as `queue`.** It
round-trips byte for byte. At generation (§Generation, step 3) it writes
nothing for a past key: this build must not author a backlog of tasks under a
policy it cannot read, and a build that can read it generates what that policy
asks for, which then syncs here. At read time (§Catch-up for occurrences
already materialized) it lapses nothing: an occurrence a newer build chose to
generate is shown as an ordinary task, not hidden.

## Occurrence key

**One key per occurrence, used everywhere.** The key is the occurrence's
**intended civil start**, `YYYY-MM-DDTHH:MM`, as produced by expanding the rule
in civil space ([`time.md` §6](../10-cross-cutting/time.md#6-recurrence-is-expanded-in-civil-space)).
It is never derived from the resolved instant. So on a spring-forward night a
02:30 occurrence has key `…T02:30` while it fires at 03:30, and:

- the materialized task's id is `occurrence_task_id(series_root, key)`;
- a skip adds `key` to `skipped_keys`;
- an on-time completion adds `key` to `streak_keys`;
- the task records the occurrence's instant in `routine_occurrence`, and the key
  is derived from the task id.

A routine that repeats after completion has no date to name an occurrence by, so
its keys are places, `#1`, `#2` and so on, compared as numbers.

**Only the core makes a key.** It is a type of its own
(`OccurrenceKey`, `crates/sunrise-domain/src/routine_gen/key.rs`), and clients
hand back the ones they were given: a routine is read as a `RoutineView`, which
carries the key and the time of its next occurrence and of each skipped one
ahead. A command that names an occurrence refuses a key that is none of the
routine's with `NotFound`.

A key is resolved to an instant only when something needs an instant: in the
anchor's `tz` for a `zoned` anchor, and in the reader's zone for a `floating`
anchor, by the DST rule in [`time.md` §3](../10-cross-cutting/time.md#3-one-dst-rule).

**`series_root`** is the routine's own id. A routine an older build split off
another still carries that one's id in `split_from`, which is kept as an unknown
field and read as its root, so its occurrences keep their task ids
(`crates/sunrise-domain/src/routine_gen/series.rs#series_root`).

### Anchors are civil

The anchor is a wall-clock time, not an instant. Changing a routine's zone
changes the anchor's `tz` and nothing else, so a 09:00 Los Angeles routine
moved to New York is a 09:00 New York routine. A `floating` anchor ("09:00
wherever I am") resolves each occurrence in the reader's zone, so it fires at
09:00 local on every device, and its keys, task ids and streak are identical
across devices because they are civil.

An `all_day` anchor is a day with no time of day. Its occurrences are the
reader's, as a `floating` anchor's are, and each is planned `all_day` on its
date. Its key is that day's last minute, `YYYY-MM-DDT23:59`
(`crates/sunrise-domain/src/routine.rs#ALL_DAY_DUE`), so the occurrence is still
ahead until its day ends and a routine made in the evening has today's.

A build before `DOC_SCHEMA_V` 40 reads that anchor as midnight and generates
there, under other keys. It does not park the op: `all_day` is a time it knows, so
the op decodes, passes the check of its fields and is applied. The only protection
is that nobody writes one while such a build may read it: an `all_day` anchor
needs the feature `routine.all_day`, and the write is refused while a current
device of the account lacks it
([ADR-0045](../11-adr/0045-schema-identity-and-feature-gating.md) §7).

## Skip list

`skipped_keys` is an **OR-set** of occurrence keys
([ADR-0044](../11-adr/0044-per-field-ops.md)):

- `Command::SkipRoutineOccurrence { id, occurrence_key }` adds the key.
- `Command::UnskipRoutineOccurrence { id, occurrence_key }` removes it, and
  gives the occurrence back, a past one too, since the user named it. Two devices
  skipping and unskipping concurrently resolve add-wins. Undo of a skip is an
  un-skip, and the other way round. An un-skip gives the occurrence back whichever
  build skipped it: `core-v0.2.0` skipped by deleting the task as a user would,
  so a task the user deleted comes back too when its occurrence is un-skipped.
- A skipped key generates no task. If the occurrence was already generated and
  is untouched (§Untouched occurrences), skipping it takes that task back in the
  same command; a touched one is left alone. One whose only user writes deleted it
  or gave it back, which is all an un-skip and a restore write, is taken back too,
  so a skip after an un-skip does what the first one did. The device that gave it
  back does so when it hears of a later skip; an occurrence restored after its skip
  stays.
- A paused or archived routine makes nothing, but an un-skip gives back the task a
  skip took from it, since the routine had that one before it stopped.
- A skipped occurrence is not a miss: the streak passes over it.

iCal `EXDATE` values map to keys. What an older build left in `skip_dates` is
kept as an unknown field and not read.

## Recurrence rule

We use **RFC 5545 RRULE** as the baseline. Supported parts: `FREQ`, `INTERVAL`,
`BYDAY`, `BYMONTHDAY`, `BYMONTH`, `BYSETPOS`, `COUNT`, `UNTIL`, `WKST`.
`BYYEARDAY` and `BYWEEKNO` are not supported, and `RRuleParseError::UnknownPart`
rejects them at the edge rather than silently dropping them.

- **Expansion is civil.** The rule is expanded over civil date-times from the
  anchor's civil value, with no zone. `until`, `count` and `ends_at` are
  applied to keys in civil space: an `all_day` `until` includes every
  occurrence on that date. For an `all_day` anchor an end at a time of day means
  that whole day, and an editor writes it so.
- **An iCal `UNTIL` in UTC** is converted at import into the anchor's civil
  frame (resolved in the anchor's zone), because a rule's end is a property of
  the series' wall clock.
- `EXDATE` maps to `skipped_keys`. `RDATE` is not supported, and import reports
  it with an `int.import.rrule_lossy` warning.

The iCal importer imports a `VEVENT` as a **Block**, never as a Routine; a
recurring event becomes a recurring Block ([`time-blocks.md`](./time-blocks.md)
§Recurring blocks), which shares this expander.

Sunrise extensions, specified and **not** modelled (each would add a field):

- **Floating windows.** "Within a 3-day window starting Monday." Useful for
  non-anchored habits ("3 workouts a week, any 3 days").

### After-completion rules

"Three days after I last did it" is a second kind of rule in the same `rrule`
register: `freq: "AFTER_COMPLETION"` with an `interval` and a `unit` of day, week
or month. A routine is one kind or the other, never both. It is typed as
`3 days after completion`. §After-completion routines says how it behaves.

## Generation

A job in the core materializes occurrences up to a look-ahead horizon, a pure
function of `FREQ` (`materialization_horizon_days` in
`crates/sunrise-domain/src/routine.rs`):

| FREQ | Horizon |
|---|---|
| `DAILY` | 14 days |
| `WEEKLY` | 60 days |
| `MONTHLY` | 180 days |
| `YEARLY` | 540 days |

The future is expanded whole on every run, from now to the horizon, so nothing
that changes what a routine generates (its rule, its zone, a shift, an un-skip)
can leave a gap. The past is looked at once, from the later of two moments:

- **the routine's last change**, read off its merged registers: the rule, the
  anchor, the end, the zone, the pause, archiving, deletion, the shift policy, the
  catch-up policy and the hard deadline, and any context shift. It is synced, so
  every device agrees on it, a newly paired one included. What came due before it
  was due under a routine nothing now describes, and is not called missed;
- **the marker**, the moment generation last ran here, which is local.

A routine just created is the exception: its own first run starts at the anchor.

Each run first settles what is there (§After a merge). Then, for each key from that
moment to the horizon:

1. Skip it if it is in `skipped_keys`, or the routine is paused at that key
   (§Pausing), or the effective stream of the template is paused.
2. Skip it if a task with `occurrence_task_id(series_root, key)` exists.
   **Generation is idempotent**, which is critical because it runs on every
   device. A tombstone counts as existing when a user made it. One the engine
   made itself, taking back an occurrence nobody had touched, does not: a key
   still ahead that the routine has again is given back.
3. If the key is already in the past, apply the catch-up policy at generation:
   `skip` generates nothing; `merge` generates only the latest such key, and only
   when it is after every one that exists; `queue` generates every one. A routine
   with a hard deadline generates every one, whatever the policy (§Deadlines).
4. Otherwise create the Task from the template, with `routine_id` = the routine,
   `routine_occurrence` = the key's instant, `planned_at` = the key in the
   anchor's kind (`zoned` with the anchor's `tz`, `floating` or `all_day`), `target_at`
   and `hard_due_at` from the template's offsets if set, and the template's
   `stream_id` resolved through `effective_stream`
   ([ADR-0046](../11-adr/0046-optional-stream.md) §4).

Tasks are never generated into a deleted stream: a template naming a deleted
stream generates into whatever the tombstone re-homes it to, or into no stream.

### Deadlines

`target_offset` and `hard_due_offset` give each occurrence a soft target and a
hard deadline ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md)), counted
from its key's date in civil days: "the next day at 18:00" is at 18:00 on the
days the clocks change too, which a number of seconds would miss. The deadline is
an `all_day` date, or, with a time, a wall-clock time of the plan's kind, so it
follows the reader or stays in a zone as its occurrence does. A deadline on the
same day may not be before the anchor's time; an `all_day` anchor has none, so
any time that day will do. The two offsets are separate
registers and need the feature `routine.deadlines`, because a build that does
not know them would generate occurrences without them.

**An occurrence with a hard deadline is missed, not lapsed.** It stays in view,
late, until it is done or dropped, whatever the catch-up policy. That needs the
routine to have been active, with that deadline, when the occurrence came due:

- a deadline added now is not given to an occurrence already due;
- one that comes due while the routine is paused lapses as the policy says, and
  resuming takes back the untouched ones.

### Untouched occurrences

An occurrence is **untouched** while every version of its task came from the
routine engine (`"origin": "generated"`,
[ADR-0065](../11-adr/0065-copy-on-write-entity-versions.md) §1, §3) **and nothing
refers to it**: no attachment, block, focus session or dependency names it. Those
point at the task from outside and write no version of it. One predicate decides
for all of a skip, a rule change, a zone change, an archive and a deletion (`UNTOUCHED` in
`crates/sunrise-core/src/engine/routine/occurrences.rs`): only an untouched
occurrence is taken back, re-planned or hidden. A touched one stays as an
ordinary task and keeps its `routine_id`.

The engine may give back what it took back itself. It never undoes a tombstone a
user made.

### After a merge

A device that was offline may have generated from the routine as it was, or changed
it too. Two rules make the merged state right
([ADR-0082](../11-adr/0082-completion-relative-routines.md) §9):

- **A touched occurrence stands.** The engine's tombstone hides an occurrence only
  while it is untouched, so an edit, a completion, an attachment, a block, a focus
  session or a dependency made elsewhere at the same moment brings it back on every
  device. It is decided when the task is projected
  (`crates/sunrise-core/src/engine/merge/touched.rs`): nothing is written. A user's
  own deletion stands. Two occurrences may come to wait on each other through edits
  made apart; each of those edits is what holds its own task, so no occurrence's
  row depends on another's in turn and a cycle settles like anything else.
- **The untouched rest is the merged routine's.** Every run of generation goes over
  every routine with open occurrences, archived and deleted ones included
  (`crates/sunrise-core/src/engine/routine/settle.rs`), and takes back each
  untouched one that the routine does not have: planned after the change that
  dropped it, skipped, of a series that ended with a change of kind, made for a
  time the routine was paused by a device that had not heard, or called late for a
  time before the routine's last change. The ones it keeps ahead are planned in the
  routine's zone and hold its template.

What is taken back and what is given back never overlap, so devices settle after
one exchange. A rule this build cannot read takes back nothing.

### Catch-up for occurrences already materialized

The watermark advances past occurrences once they are generated, so the rule
above cannot reach an occurrence generated in advance and then left open. The
catch-up policy therefore **also** applies to open occurrences at read time, as
a derived state that writes nothing (nothing changes a task automatically,
[ADR-0047](../11-adr/0047-deadlines-and-lateness.md) §4):

An occurrence is **open** while it is untouched (§Untouched occurrences) and
neither started, done nor cancelled, and **past** when its plan's resolved
instant plus the grace window is before `now`, or, for one planned `all_day`, as
soon as its planner day has ended
(`crates/sunrise-core/src/engine/routine/view.rs#occurrence_view`). For the routine's
past open occurrences, oldest first
(`crates/sunrise-domain/src/routine_gen/edit.rs#catchup_view`):

| Policy | Views show |
|---|---|
| `skip` | none of them. Each is **lapsed**: hidden from Today, lists and the triage queue, counted as missed for the streak, and listed apart from the routines (`sunrise routines lapsed`; "Missed" in the apps, with a bulk Drop). |
| `merge` | only the latest, titled with a ` (xN catch-up)` suffix computed at read time (the suffix generation's `merge` writes too); the others are lapsed. |
| `queue` | all of them, as ordinary tasks. |

A lapsed occurrence that the user edits, completes or drops is no longer open
and leaves the lapsed set by the same predicate. One with a hard deadline is
never in it. Today (and so the Today view), Upcoming, the stream lists, the context lists and the triage queue
([ADR-0047](../11-adr/0047-deadlines-and-lateness.md) §3) apply it; `Query::LapsedOccurrences`
lists the lapsed set of every routine.

### Scheduling constraints on occurrences

A Routine's `scheduling_constraints` are **copied** onto each generated Task.
The `rrule` decides *when* occurrences exist; constraints annotate and validate
the planning of the resulting Tasks, evaluated in the anchor's zone for a
`zoned` anchor ([`scheduling-constraints.md`](./scheduling-constraints.md)
§Evaluation zone). An occurrence that violates a `hard` constraint is still
generated, never silently dropped, and carries the **persisted** flag
`Task.hard_constraint_violated` (#331):

- Generation sets it, by evaluating the occurrence's plan against its copied
  constraints (`crates/sunrise-core/src/engine/routine/generate.rs#build_routine_task`).
- A template or constraint propagation (§Template propagation) and a re-plan
  re-evaluate it on the untouched occurrences they write.
- A plan the user chooses clears it: a user's plan that breaks a `hard`
  constraint is refused, so after any re-plan the occurrence breaks none.
- It is one quiet register, absent on the wire when false. A build before
  `DOC_SCHEMA_V` 22 keeps it as an unknown field, so it needs no feature.

It is stored, not derived, because it records what generation did: a reader
can tell "the routine made this occurrence against its own rule" from "the
user planned this" without re-deriving the generation. The read-time check of
a plan against constraints (`Engine::hard_constraint_violations`, which a zone
change re-runs) is separate and still derived.

## Edit scope

Editing a generated Task touches only that task. Editing the Routine takes an
explicit scope:

```rust
enum RoutineScope {
    This { key: OccurrenceKey },  // one occurrence
    All,                          // the routine
}
```

- **This** writes the change onto that occurrence's Task only, generating it
  first when it is not there yet. A time change moves its `planned_at`; the
  occurrence keeps its key. It takes only the template, the anchor's time and
  the constraint list (`RoutinePatch::is_occurrence_edit`), and returns the task.
- **All** edits the routine itself.

`Command::UpdateRoutine { id, scope, patch }` carries the scope; an absent
scope is **All**. There is no "this and future": it made a second routine that
continued the first, and every rule on this page then had to say which of the
two an occurrence belonged to. To change a routine from a date on, edit it: what
is done and what was touched stays as it is. A recurring Block keeps its
"this and future" ([`time-blocks.md`](./time-blocks.md) §Recurring blocks).

Undo of an edit puts back every field it wrote. Undo does not reverse an edit of
one occurrence. The apps ask which of the two an edit is for. For one occurrence
they open its task in the task editor, so that edit is an ordinary task edit and
is undone as one; when the next occurrence has no task yet, only the routine can
be edited.

### Template propagation

An edit of the routine reaches occurrences that already exist:

- A changed template or constraint list reaches every **open** occurrence no user
  has edited, past ones included, and never a completed or cancelled one. One
  that only has a block or an attachment is still reached: nothing is lost by it.
- It is written as a generated `Patch` of the fields it changes, so it yields to
  a concurrent user edit and leaves the occurrence untouched for the next one.
- The fields it writes are the template's (`title`, `body`, `stream_id`,
  `contexts`, `priority`, `energy`, `estimated_duration_s`), the two deadlines and
  the constraint list, and it re-evaluates the hard-constraint flag.
- A rule or anchor change re-keys nothing. An untouched open occurrence the new
  rule no longer produces is taken back, however far ahead it is, and one both
  rules have stays.
- A zone change re-plans the untouched occurrences ahead at the same wall clock
  in the new zone.
- Archiving or deleting the routine takes back its untouched future
  occurrences; a pause does not (§Pausing). Resuming it generates them again, and
  does not treat what came due meanwhile as missed.
- These writes are made by the device that issued the edit, in the same
  transaction as the edit. What another device made meanwhile is settled by the
  next generation (§After a merge).

## Streak

A streak is **derived**, never stored. Its only stored input is `streak_keys`,
an OR-set of the occurrence keys completed within the grace window:

- An occurrence's key is added on its **first** transition to `done` whose
  `completed_at` is within `grace_window_s` after the occurrence's resolved
  start (absent: the 24-hour default `DEFAULT_GRACE_WINDOW_S`; any value is
  clamped to 7 days, `MAX_GRACE_WINDOW_S`). A backdated `completed_at`
  ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md)) counts by its own
  value, so a late click does not break a streak the work did not break. An
  `all_day` `completed_at` counts if that date is the occurrence's planner
  date.
- A later `done → todo → done` finds the key present and adds nothing.
- Two devices completing different occurrences concurrently both add their
  keys, and the OR-set keeps both. That is the fix for the previous
  whole-row merge, which lost one.

```rust
fn streak(routine: &Routine, now: Timestamp, zone: &TimeZone) -> StreakState
struct StreakState { current: u32, started_at: Option<OccurrenceKey>, last_completed: Option<OccurrenceKey>, forgiveness_used: u32 }
```

`streak` walks the series' expected keys (the rule's expansion, minus
`skipped_keys` and paused keys) up to the last key whose
grace window has closed at `now`, newest first, and counts consecutive keys in
`streak_keys`. A key not in `streak_keys` ends the streak, unless forgiveness
covers it:

- **Forgiveness** (enabled by default, per routine) excuses at most
  `FORGIVENESS_ALLOWANCE` (1) missed key in any `FORGIVENESS_WINDOW_S`
  (30 days) window of the walk, both constants in
  `crates/sunrise-domain/src/streak.rs`.
- Because the walk is a pure function of the keys, the forgiveness window no
  longer needs a stored anchor or a stored usage count, and two devices can
  never disagree about how much forgiveness remains.

A streak is deliberately not a PN-counter: a streak resets, and a counter that
must be reset by subtracting its current value is not convergent under
concurrent completions. A set of keys is.

**What the code does today.** `Routine::derived_streak`
(`crates/sunrise-domain/src/streak.rs`) walks oldest first up to the newest key:
a keyed occurrence counts, a skipped one is neutral, and any other spends the
forgiveness allowance or ends the run, with the window anchored at the run's
start. A read then applies as misses the occurrences after the newest key whose
grace window has closed (`Routine::streak_as_of`). Nothing is stored but the
keys, so a late completion writes nothing to the routine. The walk newest first
with no anchor, described above, is the target.

## Pausing

A routine is paused at key `k` when `paused` is true and either `paused_until`
is absent or `k` is before `paused_until`, compared by the rule in
[`time.md`](../10-cross-cutting/time.md) §1 and §6: in the anchor's civil frame
for a `floating` value, by resolved instant for `instant` and `zoned` ones, and
for an `all_day` value of `d`, against the start of planner day `d` (a key is
paused when it resolves before `boundary(d)`). Paused keys are not generated and
are not expected by the streak. Nothing writes `paused = false` when the pause
ends: the comparison simply stops holding. A pause takes back nothing already
generated. An occurrence for a paused time that a device made after the pause,
not having heard of it, is taken back while untouched (§After a merge).

### Context shifts

A context shift ([ADR-0073](../11-adr/0073-context-shift.md)) is not a
pause: nothing is written to the routine when one starts or ends. While a
shift is in force, generation applies the routine's `shift_policy` to each
occurrence the routine itself would generate (its own pause and skips first),
as ADR-0073 §4 says. An occurrence `pause` or `skip` holds back is not
generated, is never missed and never becomes a catch-up, and the streak
excuses it. Because ending a shift early, or deleting it, gives back the
occurrences after its new end, generation expands the future whole on every pass.

An untouched occurrence generated before the shift started is read through the
same policy, and nothing is written: views hide it under `pause` and `skip`, and
show it at its wall clock in the shift's zone under `shift_tz`
(`crates/sunrise-core/src/engine/routine/view.rs`). It is as it was once the
shift ends or is deleted.

## After-completion routines

[ADR-0082](../11-adr/0082-completion-relative-routines.md) is the decision. The
code is `crates/sunrise-core/src/engine/routine/completion.rs`.

- **One open occurrence.** The first is planned at the anchor. Whatever resolves
  the highest one, completing, dropping, skipping, deleting or archiving it, on
  any path a task is written by, creates the next in the same atomic group.
- **The key is the occurrence's place in the series** (`#1`, `#2`, …), not a
  date, so two devices completing `#7` offline mint the same `#8`. Its
  `planned_at` is an ordinary register: if they computed different dates, one wins
  and nothing is duplicated.
- **The next date** is the civil date the occurrence was resolved, plus the
  interval, at the anchor's time of day. A backdated completion counts from the
  date given.
- **Reopening takes the next one back** while it is untouched; otherwise both are
  open, and the next is made when the highest is resolved.
- **Any device fills a gap.** A routine whose highest occurrence is resolved and
  has no successor gets one, whichever build resolved it.
- **A skip** drops the open occurrence and records its key, so the streak passes
  over it, and an un-skip reopens it.
- The catch-up policy does not apply: the open occurrence stays in view until it
  is resolved.
- **Changing the kind of rule** ends the series and starts another, no earlier
  than today: its counted and skipped keys are dropped, since the keys of the two
  kinds cannot be compared. The day is left with one open occurrence, in either
  direction and after an undo, unless the user touched the old one and the
  calendar rule still has one ahead today.
- A build that does not know the rule keeps the routine and generates nothing
  from it. Writing one needs the feature `routine.after_completion`.

## Merge mapping

| Field | Merge |
|---|---|
| scalars (`anchor`, `ends_at`, `catchup_policy`, `grace_window_s`, `forgiveness_enabled`, `paused`, `paused_until`, `archived`, `shift_policy`, …) | per-field LWW register |
| `template` fields, `rrule` | one register each for `template.*` field and for `rrule` as a whole (a rule is edited as a unit) |
| `scheduling_constraints` | one register for the list |
| `skipped_keys`, `streak_keys` | add/remove OR-sets |
| streak, lapsed, catch-up title | derived; not stored |

Each register merges on its own, so two devices can together leave `ends_at` before
the anchor. Such a routine has no occurrences, and an edit is checked only for the
times it writes (`crates/sunrise-domain/src/routine_gen/edit.rs#apply_to`): it can
still be paused, archived or renamed, and a new end or start sets it right.

## Status in the tree

The shape above is the design of record. A legacy vault merges a Routine as one
last-writer-wins unit; a `core.field_ops` vault merges it per field. What the
tree stores differently, or does not do yet, is below:

- The anchor is still `starts_at` beside a `timezone` string rather than one
  `anchor` field, but it is a `SunriseTime` (#506): `floating` by default,
  `zoned` when pinned, `all_day` with no time of day, expanded in civil space, and a zone change keeps its
  wall clock (`crates/sunrise-domain/src/routine.rs#rezone`,
  `crates/sunrise-domain/src/routine_gen.rs#expand`). A bare instant written
  before `DOC_SCHEMA_V` 15 reads as zoned in `timezone`
  ([`../10-cross-cutting/time.md`](../10-cross-cutting/time.md) §1).
- `paused_until` is honoured as §Pausing says
  (`crates/sunrise-domain/src/routine_gen/series.rs#is_paused_at`).
- The streak key, the skip and the task id share the intended key: the streak
  recovers it from the task id
  (`crates/sunrise-domain/src/routine_gen/series.rs#occurrence_key_of`).
- Unknown enum values already follow §Fields: an unknown `Frequency` or
  `Weekday` no longer fails the op, the rule is kept and generates nothing, and
  its flag is the rule's summary rather than a field of its own
  (`crates/sunrise-domain/src/rrule.rs#rrule_summary`). Every rule is also
  stored as CBOR in `routines.rrule_cbor` and read from there first, because
  the RFC 5545 text cannot carry a raw token containing `;`, `,` or `=`.
