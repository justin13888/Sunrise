# 0082 — A routine can repeat after it was last done, as another kind of rule in the same register

**Status:** accepted

**Amends** [`../02-domain/routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md):
its "adaptive cadence" extension becomes this design, and its convergence rule is
replaced.

**Depends on** [ADR-0044](./0044-per-field-ops.md),
[ADR-0045](./0045-schema-identity-and-feature-gating.md) and
[ADR-0065](./0065-copy-on-write-entity-versions.md).

**Built by** [#1465](https://github.com/justin13888/Sunrise/issues/1465), which
closed the gaps §Amendments lists.

## Context

"Water the plants three days after I last did it" is not a calendar rule. On a
fixed schedule, a late watering is followed by one that is too soon.

The spec sketched this and left it unmodelled, with a convergence rule: derive the
next occurrence from the latest key in `streak_keys`, snapped to a planner day.
That rule does not hold.

- `streak_keys` records only *on-time* completions, so a late one would not count.
- An occurrence's identity is its intended civil start. Here that date depends on
  when the last one was completed, and two offline devices can complete it on
  different days, or in different zones. They would then mint two next
  occurrences, and both would survive the merge.

## Decision

**1. The rule is one register with two kinds.** `rrule` is already merged as a
whole. A new `freq` value makes the second kind:

```
RRule = { freq: "AFTER_COMPLETION", interval: uint, unit: "day" / "week" / "month" }
```

It takes no `by_*` part, `count`, `until` or `wkst`, and the parser refuses them.
A routine therefore cannot be both kinds, and concurrent edits leave one or the
other whole, never a mixture.

**2. An older build keeps the routine and does nothing with it.** An unknown
`freq` already round-trips, generates nothing and reads as an unrecognised
schedule. Writing the new value also requires a `routine.after_completion` feature
(ADR-0045 §7). The user is told which device needs an update before it is used.

**3. An occurrence is identified by its place in the series, not its date.** Keys
are `#1`, `#2`, and so on, and the task id derives from the series root and the
key as today. Two devices completing `#7` both mint `#8`: one task. Its
`planned_at` is an ordinary per-field register, so if they computed different
dates, one wins and nothing is duplicated.

**4. At most one occurrence is open.** `#1` is planned at the anchor. Resolving
the highest one creates the next in the same atomic group. Completing, dropping
and skipping all resolve it.

**5. The next date counts from the day it was resolved.** It is the civil date of
`completed_at`, or of the drop or skip, in the zone of the device that resolves
it, plus the interval, at the anchor's time of day. A month is added by calendar
month and clamped to its last day. A backdated completion counts from the date
the user gave.

**6. Any device can fill a gap.** Generation looks for a routine whose highest
occurrence is resolved and which has no next one, and creates it. This is how an
occurrence completed on a build that does not know this rule still gets its
successor. The id is the same whoever creates it.

**7. Reopening takes the next one back.** Reopening `#7` tombstones `#8` if it is
untouched. If `#8` has been touched, it stays, both are open, and the next is
created when the highest is resolved.

**8. The rest follows from there being one open occurrence.**

- `catchup_policy` does not apply: there is never a backlog.
- A skip resolves the occurrence, and records its key (§Amendments).
- Pausing stops the successor being created. On resuming, it is planned for the
  later of its computed date and the day of resuming.
- An occurrence is on time if resolved by its planned date plus
  `grace_window_s`, and the streak counts on-time keys as it does now.
- Editing offers *this one* or *all*.
- Deadline offsets ([#1465](https://github.com/justin13888/Sunrise/issues/1465))
  count from the planned date.

## Amendments

Made when it was built ([#1465](https://github.com/justin13888/Sunrise/issues/1465)).

- **Every path is followed, not only commands.** What resolves an occurrence is a
  write of `state`, `completed_at`, `archived` or `deleted`, and the successor is
  added where a write is appended. A bulk edit, a triage action, a finished focus
  session and a deletion are therefore covered alike.
- **Deleting the open occurrence resolves it.** The next is made as after a drop.
  Otherwise deleting one task would silently end the routine. To end it, archive
  or delete the routine.
- **Reopening** takes the successor back only when the reopened occurrence is the
  one before the highest, and the highest is untouched. Completing it again gives
  the same successor back, planned from the new completion.
- **Places are compared as numbers.** `#10` is after `#2`, and only digits after
  the `#` with no leading zero name a place.
- **A skip records its key in `skipped_keys`** beside dropping the occurrence.
  The streak can then tell it from one that was dropped, and an un-skip can name
  it. An un-skip reopens it.
- **The next one is planned no earlier than the anchor**, the day a pause that
  ran out ended, or the day the routine was resumed.
- **A new interval re-plans the open occurrence** from the last completion, while
  it is untouched, and no earlier than the day it was made.
- **A change of kind** takes back the old series' untouched occurrences ahead, clears
  the counted and skipped keys, and moves an anchor in the past to today, so the
  new series does not begin with a backlog. Undo puts the rule and the anchor
  back, not the keys.
- **The open occurrence never lapses**, and a context shift hides it as it does
  any other untouched occurrence (ADR-0073 §4).

## Alternatives considered

| Option | Why not |
|---|---|
| **A separate `cadence` field beside `rrule`** | Both could be set after a merge, and code would have to rank them. |
| **Keep civil-date keys** | Duplicates occurrences across devices, as above. |
| **Derive the next date at read time and store no task** | The occurrence could not hold notes, a block, an attachment or a reminder until completed. |
| **Reschedule one task for ever** | Loses the history, the streak and the review's counts. |

## Consequences

- Code that parses an occurrence key as a date must handle the new form. The key
  stays opaque to clients.
- Changing a routine from one kind to the other ends its series and starts a new
  one, because the keys are not comparable. The streak starts again.
- Routines like "every Monday, or a week after I last did it, whichever is
  later" stay unsupported.
