---
status: accepted
---

# Time

The normative rules for every time Sunrise stores, compares or displays. A rule
here wins over any other document that disagrees with it. It builds on
[ADR-0011](../11-adr/0011-datetime-jiff.md) (jiff is the only datetime library)
and [ADR-0017](../11-adr/0017-sunrise-time-representation.md) (the four-kind
`SunriseTime`), and it **amends ADR-0017** in three places, each marked below:
routine anchors are no longer instants, `index_ms` is no longer a comparison
key, and a civil time in a DST gap resolves by one stated rule.

The work still open against these rules: constraints in
[#333](https://github.com/justin13888/Sunrise/issues/333), the day schedule in
[#338](https://github.com/justin13888/Sunrise/issues/338), and blocks in
[#342](https://github.com/justin13888/Sunrise/issues/342).

## 1. Every stored time is a `SunriseTime`

```cddl
stime = { "kind": "instant",  "at":    timestamp }
      / { "kind": "zoned",    "civil": civil-datetime, "tz": tstr }   ; tz = IANA zone name
      / { "kind": "floating", "civil": civil-datetime }
      / { "kind": "all_day",  "date":  civil-date }
      / { "kind": tstr, * tstr => any }                                ; unknown kind, preserved (C4)
```

| Kind | Means | Resolves in |
|---|---|---|
| `instant` | a fixed point on the timeline | nothing; it is one |
| `zoned` | a wall-clock time in a named place | its own `tz` |
| `floating` | a wall-clock time wherever the reader is | the reader's zone |
| `all_day` | a date, with no time of day | the reader's zone, as a planner day (§4) |

**MUST.** A field that stores a moment or a date is an `stime`. No stored field
is a bare epoch number, a bare `Timestamp` standing for a civil time, or a
civil time with a zone in a sibling field.

**System-stamped moments** (`created_at`, `updated_at`, `triaged_at`,
`late_acknowledged_at`, focus session bounds, op stamps) are the `instant` kind.
On the wire they keep the bare `timestamp` encoding, which ADR-0017's decoder
already reads as `instant`, so no existing byte changes.

**An `instant` is stored to the millisecond.** The wire carries an instant to
the nanosecond; a storage column holds it as its `index_ms`, so a fraction
finer than a millisecond is truncated toward zero, and
`SunriseTime::from_parts` reads `2024-01-01T00:00:00.123456Z` back as
`2024-01-01T00:00:00.123Z`. That is the contract, not a loss to repair: the op
log's envelope keeps the value as written, and keeping the fraction in the
projection would take a `STORAGE_V` migration adding a column. Every
millisecond in the timestamp range reads back as itself, the last second up
to `Timestamp::MAX` included, and a key past either end reads as that end,
never as the epoch (ADR-0066 §3;
[#898](https://github.com/justin13888/Sunrise/issues/898)).

**An unknown kind** (a newer build added a fifth) is carried as
`Unknown { kind, raw }`, round-trips byte for byte, never fails the op that
contains it, and sorts by its `index_ms` when it has one ([#322](https://github.com/justin13888/Sunrise/issues/322)).

**Civil patterns are not stored times.** A time-of-day window
(`09:00–17:00`), a weekday set, a date range in a constraint, a wake or sleep
time, and quiet hours are *recurring civil patterns*, not moments. They are
jiff civil types (`civil::Time`, `civil::Date`) with no zone, and they are
always evaluated against a moment that has already been resolved (§5).

A day of the week is written as its RFC 5545 two-letter code. This is the one
definition; every other document that uses `Weekday` refers here:

```cddl
Weekday = "SU" / "MO" / "TU" / "WE" / "TH" / "FR" / "SA" / tstr   ; unknown value preserved (C4)
```

An unknown `Weekday` round-trips byte for byte and is never read as some other
day; each document that uses the type says what an unknown value does there
(for a routine's rule, the routine generates nothing).

### Which kind each field uses

| Field | Allowed kinds | Written by capture as | Why |
|---|---|---|---|
| `Task.planned_at` | all four | `floating` for a time with no zone ("at 9", "tonight"); `all_day` for a date ("friday"); `instant` for a relative offset ("in 2 hours"); `zoned` when a zone is named | a plan follows the user unless they pin it |
| `Task.target_at`, `Task.hard_due_at` | all four | `all_day` for a date, otherwise as above | a deadline "Friday" is a day, not 00:00 UTC Friday |
| `Task.completed_at` | `instant`, `all_day` | `instant` (now); `all_day` only from a backdated "done yesterday" ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md)) | a completion is a recorded fact; a date is the honest record when the time is unknown |
| `Block.starts_at`, `Block.ends_at` | all four; both bounds MUST be the same kind, and the same `tz` when `zoned` | per the calendar UI | a 09:00 block and a fixed-instant block are different commitments |
| Routine and recurring-block **anchor** | `floating` (default), `zoned` | `floating` ("follows me"); `zoned` when the user pins a zone or an import carries a `TZID` ([ADR-0066](../11-adr/0066-times-survive-travel.md) §1) | **amends ADR-0017**, which kept occurrences as instants: an anchor is a wall-clock time, and changing the zone never moves it |
| `Routine.ends_at`, `RRule.until` | `floating`, `all_day` | from the rule editor or an iCal `UNTIL` converted into the anchor's civil frame | compared against occurrence keys in civil space (§6), so it needs no zone |
| `Routine.paused_until`, `Stream.paused_until` | all four | `all_day` for "pause until Monday" | resumes at the start of that planner day |
| `Task.reminder_lead_s` and other durations | not a time; seconds | — | a duration is not a point |

Capture writes the kinds in the third column through one function,
`crates/sunrise-domain/src/capture.rs#parse_when_time`, which `capture::parse`
and the annotate line both use. No capture phrase names a zone yet, so capture
never writes `zoned`.

`Routine.starts_at`, `ends_at`, `paused_until` and `last_completed_at`,
`RRule.until` and `Stream.paused_until` are `SunriseTime`s from `DOC_SCHEMA_V`
15 ([#506](https://github.com/justin13888/Sunrise/issues/506),
`crates/sunrise-domain/src/routine.rs#Routine`,
`crates/sunrise-domain/src/rrule.rs#RRule`). They were bare instants, and they
keep that wire form for the instant kind (`CompatTime`,
`crates/sunrise-domain/src/time/codec.rs`, module `compat`), so a value that means what
it meant before reads on an older build as it always did. **A bare instant in
one of them reads as follows** (`crates/sunrise-domain/src/routine.rs#read_legacy_instant`):
a routine's anchor, end and `UNTIL` as `zoned` at that instant's wall clock in
the routine's `timezone`, which is what expansion always made of it, or as
`floating` at its wall clock in UTC when `timezone` names no zone this build
knows; a pause and a last completion stay `instant`s, a kind they allow. A
routine draft or patch that sends an instant means the same.

A routine op requires the feature `routine.civil_times`
(`crates/sunrise-core/src/engine/routine/mod.rs#require_routine_features`): its
anchor is a wall-clock time, which a build before `DOC_SCHEMA_V` 15 cannot read.
A stream op whose
`paused_until` is not an instant is written the same way behind the feature
`stream.civil_times` (`crates/sunrise-core/src/engine/stream.rs#stream_op_form`):
the edit is refused with `FeatureUnsupportedByDevices` while a paired device
has not advertised it, and an instant expiry needs no feature.

## 2. Comparisons resolve through the reader's zone, never through `index_ms`

`index_ms` (`crates/sunrise-domain/src/time.rs#index_ms`) anchors `floating`
and `all_day` values in UTC. It is stable and lossless, and it is up to 14 hours
from the true instant in any real zone. It is a **storage key**, and that is all
it is.

**MUST.**

1. **Two `stime` values are compared by resolving both** with
   `to_instant(reader_zone)` (for `all_day`, the start of its planner day, §4)
   and comparing the instants. This is the only comparison a validator, a view,
   lateness, overlap detection, the planner or a sort may use. **One
   exception:** a deadline's due instant, `due()` in
   [ADR-0047](../11-adr/0047-deadlines-and-lateness.md) §Due instant, resolves
   `all_day(d)` to the **end** of its planner day, `boundary(d+1)`. Lateness and
   the planner's deadline rules use `due()`; every other `all_day` comparison
   stays start-of-day.
2. **`index_ms` is used only as a SQL prefilter.** A query that selects by time
   widens its bounds by **48 hours** on each side (14 h for UTC offsets and up
   to 24 h for a planner day that extends past midnight, rounded up) and then
   filters exactly in Rust after resolving. No result is decided by
   `index_ms` alone.
3. **Sorting** a mixed list is by resolved instant, then by kind (`all_day`
   before timed on the same instant), then by id. `Ord for SunriseTime` on the
   index key (**amends ADR-0017**, which defined it there) is retained only as
   an implementation detail of storage ordering and MUST NOT be used for a
   domain decision. A lint-style test
   (`crates/sunrise-domain/tests/index_ms_lint.rs`) fails on any use of
   `index_ms` or `index_key` outside `sunrise-storage`, the value's own
   definition and codec, and the named storage projections it lists with
   their reasons. A comparison through `Ord` cannot be told apart by a grep
   from any other `<`, so that half of the rule is held by review.

The comparisons are `SunriseTime`'s own (`crates/sunrise-domain/src/time.rs`):
`resolve_in(tz)` is rule 1's instant, `due_in(tz)` its deadline exception,
`day_in(tz)` the date a reader sees a value on (§4), `cmp_in(other, tz)` rule
3's order, and `PREFILTER_SLACK_MS` rule 2's 48 hours. On a reader's planner
days they are `sunrise_domain::starts_at` (an `all_day` value at
`boundary(d)`) and `sunrise_domain::deadline_at` (at `boundary(d+1)`), which
lateness, the briefs and the ordering warnings read
(`crates/sunrise-domain/src/day_schedule.rs`, #334); with no day schedule
they are `resolve_in` and `due_in`. The ordering warnings compare the
deadline as a deadline, so a task planned for 09:00 Friday and due "Friday"
is consistent.

**No time falls back silently**
([ADR-0066](../11-adr/0066-times-survive-travel.md) §3). `to_instant(tz)`
returns an error (`crates/sunrise-domain/src/time/resolve.rs#Unresolvable`)
when a value has no instant: an unknown kind with no `at`, or a civil value at
the edge of the calendar. It never answers with the Unix epoch. `resolve_in`
reads that as `None`. Each caller then applies one policy. A sort places the
value last (`cmp_in`, and `instant_or_last` where a caller needs one number).
Lateness, Today and constraints compare it with nothing. A reminder is not
scheduled, and `plan_reminders_reported`
(`crates/sunrise-domain/src/notify/pipeline.rs#plan_reminders_reported`) lists it with
the reason. A view shows the stored text (`Display`). The storage key of a
civil value with no instant even in UTC is the nearer end of the timestamp
range, never the epoch.

**The reader's zone** is the zone `Clock::timezone` reports
(`crates/sunrise-core/src/config.rs#timezone`) at the moment of the read: the
zone a client last reported through `on_time_zone_changed` (§7), and the
injected clock's own until one has. It is always passed in explicitly; no
domain function reads an ambient zone. A name the tzdb cannot resolve is never
read as UTC (`crates/sunrise-core/src/engine/zone.rs#device_zone`). The engine
keeps reading in the last zone it resolved. Only an engine that has never
resolved one reads in UTC, and `Core::zone_unknown` then says so. That memory
lasts as long as the process, because the clients report the zone on every
vault open (§7). The production clock answers with no name, not `"UTC"`, when
the OS names no zone.

`jiff::tz::TimeZone::system()` is called in one place, `SystemClock`
(`crates/sunrise-core/src/config.rs#system_iana_name`). `clippy.toml` forbids
it, `TimeZone::try_system` and `Zoned::now` everywhere else (ADR-0066 §5).

## 3. One DST rule

A civil date-time that is converted to an instant uses jiff's
**`Disambiguation::Compatible`**, everywhere, with no per-site variation:

- **Gap** (the civil time does not exist, e.g. 02:30 on a spring-forward
  night): the instant is **shifted forward by the length of the gap**. In
  `America/New_York` 02:30 becomes 03:30 EDT. In `Australia/Lord_Howe`, whose
  gap is 30 minutes, 02:10 becomes 02:40. A whole missing date (`Pacific/Apia`,
  2011-12-30) resolves to the same wall-clock time on the next date that
  exists.
- **Fold** (the civil time happens twice, e.g. 01:30 on a fall-back night):
  the **earlier** instant, the one with the pre-transition offset.

This is the rule `routine_gen` already implements and documents
(`crates/sunrise-domain/src/routine_gen.rs#expand`), and it is what
`TimeZone::to_zoned` does inside `to_instant`. It supersedes ADR-0017's sentence
that a civil time in a gap "falls back rather than failing": the resolution is
not a fallback; it is the defined answer, and it does not depend on whether the
zone name resolved. [`recurrence-engine.md`](../08-features/recurrence-engine.md)
§Edge cases applies this rule and states no other.

**Moving a time by days** keeps its kind
(`crates/sunrise-domain/src/time/shift.rs#shift_civil_days`, ADR-0066 §4). A
`floating` or `zoned` value moves its civil date and keeps its wall-clock
time, even one in the new date's gap: it is stored as meant and resolves by
this rule when read. An `all_day` value moves its date. An `instant` moves by
civil days in the reader's zone, so across a DST change a day is 23 or 25
hours, never 86,400 seconds. `DeferTaskTo` writes the result
(`crates/sunrise-core/src/engine/task.rs#defer_task`).

**An instant in the second pass of a fold has no civil value** that reads back
as it. A range's **end** picked or worked out there is stored as the wall clock
at which the repeated hour finishes, so what is stored is longer than was meant
by at most the time repeated, never shorter and never empty. A **start** there
keeps its wall clock and reads as the first pass, which shortens nothing. The
rule is one function, `crates/sunrise-domain/src/planner/civil.rs#stored_end`,
and every way a block gets an end follows it:

- the planner, for the end a move works out and one a resize drags there
  ([`planner.md`](../08-features/planner.md) §`PlanIntent`,
  [#1541](https://github.com/justin13888/Sunrise/issues/1541)). Its search
  places nothing else there;
- a new block and the block editor
  (`crates/sunrise-client-core/src/calendar.rs#new_block_draft`,
  `crates/sunrise-client-core/src/editor.rs#block_patch`,
  [#1544](https://github.com/justin13888/Sunrise/issues/1544)). A client sends
  what was picked and never writes a `SunriseTime` from an instant itself.

**An edit of more than one event of a repeating block has one rule**
([#1544](https://github.com/justin13888/Sunrise/issues/1544),
[#1576](https://github.com/justin13888/Sunrise/issues/1576)): a bound that was
picked is the clock time picked, on every event; one left alone keeps the clock
time it stores; and a length that is kept is kept as clock times, never worked
out from an instant. The block editor, the Adjust times sheet, `sunrise block
move`, and the planner's drag and resize all follow it, for *this and following
events* and *all events* alike. It is one pair of functions in
`crates/sunrise-domain/src/planner/series_edit.rs`: `edited_event` gives the
edited event its clock times, and `carried` moves the series' anchor as far.

The two nights a clock changes differ from the others in what they can show:

- **A time the night skips** is shown later than it is stored. In New York on
  2026-03-08 a 02:15–02:45 event is shown as 03:15–03:45. Set to 10:00–10:30, or
  to 03:30–04:00, it is that on every event: a small change stores the time
  picked too, not the 02:30 that is as far from 02:15. A time put back where it
  was shown was not picked, and stays at 02:15.
- **The other bound** is not touched. With only its end set, to 03:50, that event
  is 02:15–03:50 on every night: 95 minutes, and 35 on the night it was made. An
  end the start has passed cannot stay, so with only its start set, to 03:30, the
  end is the 03:45 that was shown.
- **An end picked in the second pass of a repeated hour** has no clock time, and
  the longer end above would lengthen every other night. The series changes
  length by as much as the edited event did: 09:00–09:45 moved to
  01:30 EDT–01:15 EST makes every event 01:30–02:15.
- **A kept length** in the skipped hour stays there: 09:00–10:00 moved to 01:30
  is 01:30–02:30 on every night, and shows as 01:30–03:30 on that one.

Where every event gets other clock times than the form or the drag shows, *which
events?* says what they are before anything is saved
(`crates/sunrise-client-core/src/editor.rs#series_times`), also where they are
the ones the series already had. An end picked in the second pass of a repeated
hour can come out as the end already stored: 00:15–01:00 in Havana on
2026-11-01, ended at the second 00:15, stays 00:15–01:00. An edit that would
change nothing for that reason is refused, for a series and for a single block
([#1601](https://github.com/justin13888/Sunrise/issues/1601)).

**Keys never depend on the rule.** An occurrence key, a skip key, a streak key
and a day-schedule lookup are all **civil**, the intended wall-clock value, and
never the resolved instant. So a spring-forward day's 02:30 occurrence has key
`…T02:30` whether it fires at 03:30 or not, and all three keys agree
([`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md)
§Occurrence key).

**Windows never resolve their bounds.** A civil window (a constraint's time of
day, quiet hours, a wake/sleep pair used as a filter) is evaluated by converting
the **moment** to civil time in the evaluating zone (always unambiguous) and
testing the civil value against the window. So a `02:00–03:00` window is simply
empty on a spring-forward night, and a `01:00–02:00` window matches both passes
through the fold. No window bound is ever disambiguated.

**An unresolvable zone name** (a `zoned` value written by a device with newer
tzdata, naming a zone this build does not know) resolves in the reader's zone
and is flagged `zone_unknown` for display (`SunriseTime::zone_unknown`). Its
stored value is unchanged, in storage too: every `SunriseTime` column has a
`*_civil` sidecar (migration 0041, ADR-0066 §2) holding the wall-clock value a
civil kind means, and `SunriseTime::from_parts` rebuilds a value from it and
the zone name alone, never from `index_ms`. So a tzdata change cannot move a
stored 09:00. A row folded before 0041 has no civil value until the
projection is rebuilt from the op log, which the first open after the
migration does (`FOLD_V` 3); only such a row is still derived from
`index_ms`.

## 4. "Today", days and weeks

- **A planner day** is defined by the day schedule and the reader's zone
  ([`../02-domain/day-schedule.md`](../02-domain/day-schedule.md) §Planner day).
  With no schedule it is the civil day, midnight to midnight. Every instant
  belongs to exactly one planner day.
- **Today** is the planner day that contains `now` in the reader's zone. It is
  not a rolling 24-hour window.
- **An `all_day` value** occupies its planner day: it starts at that day's
  start and is *missed* at that day's end
  ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md) §Due instant).
- **A week** is seven planner days starting on the `week_start` preference
  (default **Sunday**, [`../02-domain/preferences.md`](../02-domain/preferences.md)).
  The core and every client read the preference. No code hard-codes a first
  weekday.
- **Month and year boundaries** are civil, in the reader's zone.

## 5. Evaluating constraints and requirements

Scheduling constraints ([`../02-domain/scheduling-constraints.md`](../02-domain/scheduling-constraints.md))
are evaluated in:

- the **anchor's zone** for a routine or recurring block whose anchor is
  `zoned`;
- the **reader's zone** for everything else.

The evaluation converts the candidate moment to civil (§3, windows never
resolve their bounds) and tests each dimension against the civil value. A
window whose end is before its start wraps midnight and ends on the next civil
day; it belongs to the day it starts on, so the part after midnight is tested
against the weekday and date range as the previous day
(`crates/sunrise-domain/src/constraint/mod.rs#TimeOfDayRange`, #333). A window
whose start equals its end is refused. The evaluation zone is
`crates/sunrise-domain/src/constraint/mod.rs#PlannedFor`: a routine occurrence
planned `zoned` evaluates in that zone, everything else in the reader's.

## 6. Recurrence is expanded in civil space

A rule is expanded over **civil date-times**, starting from the anchor's civil
value, with no zone involved. The expansion yields occurrence keys. A key is
resolved to an instant only when something needs one (a reminder, a calendar
position, a comparison with `now`), and it resolves in:

- the anchor's `tz` for a `zoned` anchor;
- the reader's zone for a `floating` anchor, so a "09:00 wherever I am" habit
  fires at 09:00 local on every device in every zone.

Because expansion is zone-free, `RRule.until` and `Routine.ends_at` (always
`floating` or `all_day`) and a `floating` `paused_until` are compared against
keys in civil space. An `all_day` `paused_until` of `d` follows §1 instead: the
pause ends at the start of planner day `d`, so a key is paused when it resolves
before `boundary(d)`. Changing a routine's zone changes when occurrences fire but
never which occurrences exist or what their keys are. This closes ADR-0017's
first revisit trigger ("recurring blocks or tasks with a floating anchor").

## 7. Time-zone changes

- **Observed.** Each client observes the OS zone change
  (`NSSystemTimeZoneDidChange` on Apple platforms, the equivalent broadcast
  elsewhere) and also compares the zone on every foreground. On a change it
  calls the one core entry point `on_time_zone_changed(zone)`.
- **Re-evaluated.** The core recomputes everything derived from the reader's
  zone: Today and the planner day, lateness and the triage queue, constraint
  violations on open planned tasks, and the reminder schedule. A `floating`
  09:00 reminder moves to 09:00 in the new zone; a `zoned` one does not.
  Nothing stored is rewritten. A zone change is not an edit.
- **Hard violations surface.** A planned task that now violates a `hard`
  constraint in the new zone is flagged in views and the triage queue. It is
  never moved automatically.
- **Optional notification.** When `notifications.timezone_changed.enabled` is
  true (default **false**,
  [`../08-features/notifications.md`](../08-features/notifications.md)), the device posts one local notification naming the new zone and
  the count of tasks whose time or status changed. When `home_timezone` is set
  and differs from the new zone, views show times in both zones for `zoned`
  values.

In the tree, `crates/sunrise-client-core/src/time_settings.rs` decides both
halves of that: `shows_home_time` for one value, and `home_hours` for a grid's
hour lines. Both compare what the two clocks read at the instant rather than
the zones' names, so two zones that agree show one time. The Apple apps write
the home reading under each hour of the calendar and of Upcoming's week grid,
and beside a `zoned` block's or task's own time.

A day grid is ruled by the clock, not by elapsed time
(`crates/sunrise-client-core/src/calendar/clock.rs`): every day column is 24
equal hours, so an item, the hour label beside it and the place a drag lands
are one time on every day, and the days of a week stay level. An hour the
clocks skip is drawn empty and marked: an item ending at the change stops above
it, one starting there starts below it, and anything dropped in it lands on the
change. An hour that happens twice is one marked row holding both passes, with
items in different passes side by side. A place in it is the first pass, but a
moved item stays on its side of the change and an end is never put before its
start.

In the tree, the entry point is `Core::on_time_zone_changed`
(`crates/sunrise-core/src/core/mod.rs`), which returns a `TimeZoneChange`
(`crates/sunrise-core/src/commands.rs`): it is not a `Command`, because it
writes no op. It makes the reported zone the reader's zone
(`crates/sunrise-core/src/config.rs#ReportedZoneClock`), counts the open tasks
whose resolved time or lateness moved, reports whether the notification
preference is on, and publishes `DomainEvent::TimeZoneChanged`, on which every
view re-reads; that re-read is the re-evaluation, since every derived view is
computed on read. A client may report the zone on every foreground: the same
zone again is `changed: false` and does nothing. "The same zone" is decided on
the zones' rules, not their names (`sunrise_domain::time::same_zone`): an alias
such as `Asia/Calcutta` for `Asia/Kolkata`, or `Etc/UTC` for `UTC`, is no
change. The event is published before the count is read, so a view re-reads
even when that read fails. The Apple apps report it from
`apps/apple/Sunrise/Core/TimeZoneWatch.swift` on vault open, on
`NSSystemTimeZoneDidChange` and on every foreground. A changed zone also
re-evaluates the hard scheduling constraints of every open planned task in
the new zone, and `TimeZoneChange::hard_violations` lists those that now
break one (`Engine::hard_constraint_violations`, #333): flagged, never moved.
The report is a one-off; `Query::Triage` recomputes the same rule on every
read and flags each such task in the queue (`TriageRow::hard_violation`,
#1084), so a flag nobody acted on at the change is still there on the next
launch.

**The day turns too.** Nothing in the vault changes at midnight, or at the
wake that ends a planner day, but Today, lateness and every "today" on a
screen does. `crates/sunrise-client-core/src/day_turn.rs` names the day a
client is drawing and when it ends (`day_mark`), and says whether it has
turned since. `TimeZoneWatch` asks when that moment comes, and on a clock
change, a wake from sleep and every foreground, and publishes
`CoreChange.dayTurned`, on which every screen re-reads. The calendar's grid
stays on today when it was on today, and on its date otherwise
(`time_settings::follow_anchor`), over a zone change as over a midnight.

A name the tzdb does not know is refused with `CoreError::UnknownTimeZone`.
The reader's zone stays as it was (§2), and nothing is published. The reminder
schedule is re-planned the same way as every other view: by being read again.
`Query::ReminderIntents` resolves each candidate in the reader's zone at the
time of the read, so a `floating` 09:00 reminder moves to 09:00 in the new
zone and a `zoned` one keeps its instant. A reminder's identity is
`ReminderIntent::identity`, the entity and its source rule, never its fire
time ([#520](https://github.com/justin13888/Sunrise/issues/520)).
`Core::reminder_plan` returns the same intents together with the candidates
it could not schedule (§2). The Apple client still builds its notification
identifier from the fire time as well
(`apps/apple/Sunrise/Notifications/ReminderPlan.swift`). It replaces a moved
reminder by cancelling the old identifier and adding the new one.

## 8. Test matrix

Every row runs against tasks (lateness, Today membership), blocks (overlap,
week view), routines (expansion, key, skip, streak), constraints (including a
wrapping window), and the day schedule (a sleep time past midnight). Clock and
zone are injected; no test reads the host zone.

| Zone | Transitions and properties exercised |
|---|---|
| `UTC` | the identity case; `index_ms` equals the resolved instant for every kind |
| `America/New_York` | spring gap 2026-03-08 02:00→03:00; fall fold 2026-11-01 01:00–02:00 twice |
| `Australia/Lord_Howe` | 30-minute DST: gap 2026-10-04 02:00→02:30, fold 2026-04-05 01:30–02:00 twice |
| `Pacific/Apia` | the date-line move: civil date 2011-12-30 does not exist; an `all_day` value on it, a daily routine across it, and a planner day of zero length |
| `Asia/Kolkata` | a +05:30 offset with no DST; a floating value read here and in `UTC` |
| `Pacific/Kiritimati` / `Pacific/Honolulu` | the +14 and −10 extremes; the 48-hour prefilter still admits every row the exact filter keeps |

Travel scenarios, each asserting that nothing stored changes and every derived
value is recomputed:

| Scenario | Asserts |
|---|---|
| New York → Kolkata mid-day | a `floating` 09:00 task moves to 09:00 IST; a `zoned` New York task stays at its instant; Today is the Kolkata planner day |
| Los Angeles → New York with a `zoned` 09:00 LA routine | occurrences still fire at 09:00 LA (12:00 NY); keys unchanged |
| Los Angeles → New York with a `floating` 09:00 routine | occurrences fire at 09:00 NY; keys unchanged; no occurrence duplicated or lost on the travel day |
| `Pacific/Apia` ↔ `Pacific/Pago_Pago` (same longitude, 24 hours apart) | an `all_day` deadline is late in one zone and on track in the other at the same instant, and both answers are the reader's |
| A zone change on a spring-forward night | a `hard` constraint window that became empty is flagged, and nothing is rewritten |

Where the rows run: lateness, with every state, the midnight boundary, a DST
day each way, a floating deadline in two zones, the Apia date line and a
sleep past midnight, in `crates/sunrise-domain/src/lateness/tests.rs`, and
against a vault, two readers of one floating target and a zone change that
moves staleness, in `crates/sunrise-core/src/engine/tests/lateness.rs`;
resolution, the DST rule, validation, lateness, overlap,
the prefilter bound, deferral by civil days (the gaps of `America/New_York`,
`Australia/Lord_Howe`, `Pacific/Apia`, `Asia/Kathmandu`'s 1986 move to +05:45,
and `Pacific/Chatham`) and reminders across a zone change in
`crates/sunrise-domain/tests/time_matrix.rs`; Today and the calendar windows
at the UTC−10 and UTC+14 extremes, and the New York → Kolkata row against a
vault (Today, lateness, reminders, defer, and nothing stored rewritten), in
`crates/sunrise-core/src/engine/tests/time_zones.rs`; the entry point in
`crates/sunrise-core/src/core/tests.rs`. The routine rows (expansion in civil
space, the key, skip and streak across a gap and a fold, a pause that runs
out, a zone change, Lord Howe and the Apia date line, and the wire form older
builds read) run in `crates/sunrise-domain/tests/routine_times.rs`, and the
wrapping-window rows in `crates/sunrise-domain/src/constraint/tests.rs`. The travel
scenarios run in the traveller harness,
`crates/sunrise-core/src/engine/tests/traveller.rs`: a phone that crosses New
York's spring-forward night, Kathmandu, Chatham, an offline stretch and Lord
Howe's fall-back while a peer at home keeps working, asserting each day's
routine wall-clock times and reminder instants, no duplicated or reset
occurrence, streak continuity and convergence, plus the zoned re-pin and the
hard-window flag after a zone change. The day schedule's rows (a sleep past
midnight, the gaps and folds of `America/New_York`, `Australia/Lord_Howe` and
`Pacific/Chatham`, the skipped Apia date, and the reader's zone moving the
planner day) run in `crates/sunrise-domain/src/day_schedule/tests.rs`, Today,
Upcoming and the briefs on planner days in
`crates/sunrise-core/src/engine/tests/day_schedule.rs`, and the traveller
through the CLI in `crates/sunrise-e2e/tests/cli_day_schedule.rs`
([#338](https://github.com/justin13888/Sunrise/issues/338)).
