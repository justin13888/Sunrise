---
status: accepted
---

# Planner

The interactive planner: every gesture that moves work in time is previewed by
the Rust core as a `PlanDiff`, rendered live while the gesture is in progress,
and committed exactly as previewed when it ends.
[ADR-0048](../11-adr/0048-interactive-planner.md) is the decision and its
reasoning; this page is the contract. [#343](https://github.com/justin13888/Sunrise/issues/343) builds the solver and the seam,
and [#344](https://github.com/justin13888/Sunrise/issues/344) builds the client surfaces.

> **Status: solver and seam built ([#343](https://github.com/justin13888/Sunrise/issues/343)); the Apple calendar uses them ([#344](https://github.com/justin13888/Sunrise/issues/344)).**
> `sunrise_domain::planner::solve` is the solver, `Core::plan_preview`,
> `Core::plan_commit` and `Core::plan_cancel` are the seam, and all three
> cross UniFFI (`crates/sunrise-core-bindings/src/planner.rs`). The Apple
> client's calendar block move and resize send `MoveBlock` and `ResizeBlock`
> (edge `End`) on each snapped position, draw the diff, and commit it on drop
> (`apps/apple/Sunrise/Calendar/CalendarPlanner.swift`); the keyboard path is
> the planning keys ([`keyboard.md`](./keyboard.md#calendar)). A task dragged over the grid, from a list or along the
> grid where it is drawn, sends `MoveTask` the same way, and its drop commits
> that diff as one undo step: the drop **plans the task** (it writes the
> task's `planned_at`, in the slot the planner gave it: its estimate, or
> `default_task_duration_s`) and does **not** make a block. It can, because
> the grid draws every open task planned for a time beside its blocks, so a
> planned task stays where it was dropped; a block bound to the task is a
> separate act (the block editor, or a block's grip dropped on the task row).
> Where that client stops short of the contract below:
>
> - A drag of one event of a repeating block is planned through
>   `MoveBlockOccurrence` and `ResizeBlockOccurrence` (§Recurring blocks):
>   it previews as *this event*, with the ghost on the event dragged and on
>   no other, and its drop, or Return after a planning key, asks "which
>   events?" with the plan still drawn. The question offers *this event*,
>   *this and following* and *all events*, each committed at its scope
>   ([#1324](https://github.com/justin13888/Sunrise/issues/1324)).
> - A block's top edge is not draggable, so `ResizeBlock { edge: Start }` is
>   never sent.
> - The undo step is ordered against the command stack in Swift
>   (`UndoJournal`, beside `CoreBridge`), not in `sunrise-client-core`, and a
>   planner commit has no redo.
> - Task → day in Upcoming sends `BulkDefer { to: day, place: false }`, and
>   a task dropped onto its pinned Unplanned section sends `Unschedule { keep: Nothing }`,
>   previewed while the drag hovers and committed on drop by the Apple
>   client's `UpcomingPlanner` (`planning-views.md` §Upcoming). Triage Defer
>   to a day is written without a preview; to the next free slot, the core
>   solves a `Spread` and writes what it finds (§Placing tasks).
>
> What this build does differently from the contract below:
>
> - `plan_preview` takes only the intent: `now` is the core's clock and the
>   zone is the reader's zone every query reads in.
> - `PlanBase` digests the planner inputs themselves (every field the solve
>   reads, independent of order), not each row's HLC: an edit to a field the
>   planner does not read, such as a title, does not make a diff stale.
> - `solve` returns `Result`: an intent naming an item the inputs do not hold,
>   or the wrong kind, is an error rather than a diff.
> - There are no external events to read yet ([#930](https://github.com/justin13888/Sunrise/issues/930)).
>   A task bound to a block is not placed on its own.
> - `Unschedule` takes tasks only.
> - A task's places are shown from `Query::DayToPlan` and not as an annotation of
>   the diff (§Places), and there is no
>   per-gesture day-line cache: each preview gathers its days afresh.
> - `committable` is false only for a Blocking violation the diff introduces
>   or one standing on an item it writes. A hard constraint already broken on
>   an item the gesture leaves alone is reported (§Hard and soft in
>   `scheduling-constraints.md` only flags it) and refuses nothing.
> - The ripple search branches over at most 4 snapped candidate slots per
>   item besides unscheduling it (`BRANCH` in `planner/search.rs`): the best
>   by the objective among those generated outward until four are clean.
> - UniFFI carries `NotCommittable` and `Invalid` as one
>   `BindingError::PlanRefused(String)`, whose message names which; `Stale`
>   and `Unknown` keep their own variants, and `Closed` and `Engine` cross as
>   `BindingError::Core`. A client knows a refused drop before committing it
>   from the diff's `committable`. `PlanError::code` answers a registered
>   `ErrorCode` for every variant: `PLAN_NOT_COMMITTABLE`, `PLAN_INVALID`,
>   `PLAN_CLOSED` and `PLAN_FAILED` besides `PLAN_STALE` and `PLAN_UNKNOWN`.
> - `plan_commit` stores the inverse in `planner_commits` and
>   `planner_commit_fields` (migration 0050), and only for each field whose
>   register its write changed. `Core::plan_undo` and its UniFFI binding are
>   built ([#1158](https://github.com/justin13888/Sunrise/issues/1158)).
>   The newest 64 commits keep their inverse (`PLAN_UNDO_HISTORY`), and an
>   undone commit is forgotten, so a second undo is `PLAN_UNKNOWN`.
>   `PlanUndoSkip::field` is a `PlanField` (`PlannedAt`, `StartsAt`,
>   `EndsAt`, `OccurrenceStartsAt` and `OccurrenceEndsAt` for the
>   exception a drag of one event wrote, and `Until` for the rule a drag of
>   this and the following events ended), and `restored` counts fields. An item deleted since the commit,
>   or one its restored fields would leave invalid, is skipped whole. In a
>   vault an older device shares, every write is a full-state op that writes
>   every field, so an edit of any field of an item since the commit skips
>   its undo.

## Principles

1. **The core decides, the client draws.** A client never computes a position,
   a conflict or a violation. It sends an intent and renders the diff it gets
   back.
2. **You get what you saw.** A drop commits the diff that was on screen, or
   nothing. It never commits a re-solved variant.
3. **The subject lands where the user put it.** The solver moves other items out
   of the way and reports what the target violates. It never overrides the
   user's drop.
4. **Minimal surprise.** The fewest items move, by the smallest distance, inside
   the day the gesture touched. Fixed things never move.
5. **Deterministic.** Same inputs, byte-identical diff, on every device.
6. **Nothing is automatic.** The planner acts on a gesture. "Plan my day" is a
   gesture too.

## API

### Solver (pure, `sunrise-domain`)

```rust
/// Pure and total. No clock, no I/O, no locale, no hash-ordered iteration,
/// no floating point. Bounded by `PlanInputs::search_budget` evaluations.
pub fn solve(inputs: &PlanInputs, intent: &PlanIntent) -> PlanDiff;
```

### Core seam (`sunrise-core`, exposed over UniFFI)

```rust
impl Core {
    /// Gathers PlanInputs for the window the intent touches, runs `solve`,
    /// keeps the result in a bounded in-memory cache under `diff.id`,
    /// and returns it. Writes nothing.
    pub fn plan_preview(&self, intent: PlanIntent, now: Timestamp, zone: TimeZone)
        -> Result<PlanDiff, PlanError>;

    /// Applies exactly the cached diff, in one local transaction, as per-field
    /// ops. Refuses (writing nothing) if the diff is unknown or its base changed.
    /// Stores the commit's inverse with the commit, outside the preview cache.
    pub fn plan_commit(&self, diff_id: PlanDiffId) -> Result<PlanCommitResult, PlanError>;

    /// Undoes one commit from its stored inverse, per field. Never refuses as
    /// stale: a field changed since the commit is skipped and reported.
    pub fn plan_undo(&self, commit: PlanCommitId) -> Result<PlanUndoResult, PlanError>;

    /// Drops a cached preview. Optional: the cache evicts on its own.
    pub fn plan_cancel(&self, diff_id: PlanDiffId);
}
```

The preview cache holds the **8** most recent diffs per core, least recently
previewed evicted first, and is cleared when the vault closes. It holds only
diffs, never inputs, and never a commit's inverse (§Undo).

### `PlanIntent`

```rust
pub enum PlanIntent {
    /// Drag a task onto the grid, or along it. `to` is the new start;
    /// the duration is the task's estimate, or `default_task_duration_s`.
    MoveTask { task: EntityRef, to: SlotTarget },
    /// Drag a block. Its duration is kept. For a recurring block, `occurrence`
    /// names the event dragged and how far the drag reaches, and `to_start`
    /// is that event's; it is `None` for a block with no rule.
    MoveBlock { block: EntityRef, occurrence: Option<PlanOccurrence>, to_start: SunriseTime },
    /// Drag a block's top or bottom edge. A `to` that is an `Instant` is
    /// written in the kind the edge has.
    ResizeBlock { block: EntityRef, occurrence: Option<PlanOccurrence>, edge: Edge, to: SunriseTime },
    /// Move many tasks to a day (Upcoming drag, triage Defer, "Move to tomorrow").
    /// `place` = false keeps them date-only on that day; true slots them into
    /// free time as AutoPlace would, and one that does not fit goes to the
    /// day's no-time lane.
    BulkDefer { tasks: Vec<EntityRef>, to: CivilDate, place: bool },
    /// Take items off the grid.
    Unschedule { items: Vec<EntityRef>, keep: UnscheduleKeep },
    /// Put tasks into a day's free time ("Plan My Day"). A pinned one goes
    /// where the user put it. One that does not fit stays as it is.
    AutoPlace {
        tasks: Vec<EntityRef>, day: CivilDate, not_before: Option<SunriseTime>, pinned: Vec<PlanPin>,
    },
    /// Defer tasks into the free time of the 7 planner days from `from`
    /// (spreading a selection, "Next free slot"). One that does not fit stays
    /// as it is.
    Spread { tasks: Vec<EntityRef>, from: CivilDate },
}

/// A listed task the user gave a time of their own.
pub struct PlanPin { task: EntityRef, at: SunriseTime }

pub enum SlotTarget {
    /// A time on the grid.
    At(SunriseTime),
    /// A day, with no time: the task becomes date-only on that day.
    Day(CivilDate),
}

pub enum Edge { Start, End }

/// One event of a recurring block, by its occurrence key (the key the
/// calendar query gives its row), and how far a drag of it reaches.
pub struct PlanOccurrence { key: String, scope: OccurrenceScope }

pub enum OccurrenceScope {
    /// That event alone: the commit writes its exception.
    This,
    /// Every event: the commit moves the series' anchor by as much as the
    /// event moved.
    All,
    /// That event and every later one: the commit splits the series at it
    /// and moves the block that continues it by as much as the event moved.
    ThisAndFollowing,
}

pub enum UnscheduleKeep {
    /// Keep the civil date; drop the time of day. The item moves to the
    /// day's no-time lane.
    Day,
    /// Clear `planned_at` entirely (tasks only; a block cannot be unplanned).
    Nothing,
}
```

`SunriseTime` keeps its kind through the planner
([`../10-cross-cutting/time.md`](../10-cross-cutting/time.md)): a drop onto a
zoned grid writes a `Zoned` time in the grid's zone, and a drop onto a day
writes `AllDay`. The solver never flattens a kind to `Instant`. A resize sends
the instant its edge was dragged to, which the planner writes in the kind that
edge has: a wall clock could not say which pass of a repeated hour was meant.

The next two paragraphs are for a block that does not repeat and for *this
event* of one that does. A drag of more than one event keeps a length as clock
times, by the series rule under [Recurring blocks](#recurring-blocks).

A moved block keeps its elapsed length, so its end is an instant the planner
works out, and on a night the clock goes back a `Zoned` or `Floating` value may
have no way to say it: the second pass of the repeated hour reads as the first
(time.md §3). Such an end is stored as the wall clock at which the repeated
hour finishes (`crates/sunrise-domain/src/planner/civil.rs#end_at`). The block
is longer by at most the time repeated, never shorter and never empty, and the
rules judge the end that is stored. A task stores no end, so its rules read the
one its estimate gives, and only the slot drawn for it is rounded.

A resized end follows the same rule: dragged into the second pass, it is stored
where the repeated hour finishes, so the block is never shorter than it was
dragged to. A start dragged there is stored as it reads, in the first pass,
which makes the block longer and not shorter.

### `PlanDiff`

```rust
pub struct PlanDiff {
    /// BLAKE3 over the canonical encoding of (base, intent, moves, unscheduled,
    /// unplaced, violations), truncated to 16 bytes. Equal diffs have equal ids on every
    /// device.
    pub id: PlanDiffId,
    /// Digest of every PlanInputs row the solve read (entity id + row HLC),
    /// plus `now` truncated to the snap and the zone. `plan_commit` recomputes
    /// it and refuses on mismatch.
    pub base: PlanBase,
    pub intent: PlanIntent,
    /// Every item whose position changes, the subject first, then by id.
    pub moves: Vec<PlanMove>,
    /// Items that no longer fit in their day and are moved to its no-time lane.
    pub unscheduled: Vec<PlanUnscheduled>,
    /// Listed tasks an AutoPlace or a Spread found no slot for: they stay as
    /// they are.
    pub unplaced: Vec<PlanUnplaced>,
    /// Every violation present *after* the diff on any item in the window,
    /// ordered by (severity desc, item id, rule).
    pub violations: Vec<PlanViolation>,
    /// False when any violation is `Blocking`, the subject's included; the
    /// client renders the drop as refused and `plan_commit` would refuse it.
    pub committable: bool,
    /// True when the search budget ran out before the space was exhausted.
    /// The diff is still valid and deterministic; it may not be minimal.
    pub truncated: bool,
}

pub struct PlanMove {
    pub item: EntityRef,           // Task or Block
    pub role: MoveRole,            // Subject | Rippled
    pub before: PlanPosition,
    pub after: PlanPosition,
}

pub enum PlanPosition {
    Slot { start: SunriseTime, end: SunriseTime },
    Day(CivilDate),
    Unplanned,
}

pub struct PlanUnscheduled {
    pub item: EntityRef,
    pub before: PlanPosition,
    pub day: CivilDate,
    pub reason: UnscheduleReason,  // NoRoomInDay | WouldViolateHard
}

pub struct PlanUnplaced { pub item: EntityRef, pub reason: UnplacedReason }

pub enum UnplacedReason {
    NoRoom,             // no free time long enough
    PastDeadline,       // free time only after its hard deadline
    Constraint,         // free time only where a `hard` constraint forbids it
    WaitsOn(EntityRef), // its blocker is not done and has no time ahead
    PlannedLater,       // Spread: planned for after the days being filled
    NotSearched,        // the search budget ran out first
}

pub struct PlanViolation {
    pub item: EntityRef,
    pub rule: PlanRule,
    pub severity: Severity,
    /// True when this diff introduces it; false when it was already there.
    pub introduced: bool,
    /// The other party, where there is one (the event overlapped, the blocker).
    pub with: Option<EntityRef>,
}

pub enum PlanRule {
    OverlapsFixed,          // overlaps an external event or a fixed block
    Overlaps,               // overlaps a flexible item
    AfterHardDeadline,      // slot ends after due(hard_due_at), ADR-0047 §Due instant
    AfterTarget,            // slot ends after due(target_at)
    BeforeBlocker,          // starts before a blocked_by task ends
    OutsideTimeOfDay,       // ScheduleConstraint time_of_day
    WrongDayOfWeek,         // ScheduleConstraint days_of_week
    OutsideDateRange,       // ScheduleConstraint date_range
    PlaceUnknown,           // annotation only, always Info: requires a Place; the slot says nothing about location
    PlaceMismatch,          // annotation only, always Info: the slot is inside a block at a different Place
    OutsideDay,             // outside the day's plannable window (wake to sleep)
    InPast,                 // the slot starts before `now`
    Invalid(DomainViolation), // the write would fail the entity's invariants
}

pub enum Severity { Info, Soft, Hard, Blocking }

pub struct PlanCommitResult {
    /// Names the commit for `plan_undo`. Its inverse is stored with it.
    pub commit: PlanCommitId,
    pub moved: u32,
}

pub struct PlanUndoResult {
    pub restored: u32,
    /// Fields written again since the commit, left as they are.
    pub skipped: Vec<PlanUndoSkip>,
}

pub struct PlanUndoSkip { pub item: EntityRef, pub field: FieldName }

pub enum PlanError {
    Stale,        // PLAN_STALE (commit only): an input changed since the preview; preview again
    Unknown,      // PLAN_UNKNOWN: a diff evicted or the vault reopened, or no such commit
    NotCommittable, // the diff carries a Blocking violation
    Invalid(String), // the intent names nothing, or the wrong kind; or, at commit, a block move would strand a recurring block's exception or occurrence binding
}
```

`PlanError::code` answers the registry's `ErrorCode` (`PLAN_STALE` and
`PLAN_UNKNOWN` among the six in `crates/sunrise-error/codes.toml`, listed in
[`../10-cross-cutting/error-handling.md`](../10-cross-cutting/error-handling.md)),
and UniFFI carries those two as `BindingError::PlanStale` and
`BindingError::PlanUnknown`.

## Inputs

```rust
pub struct PlanInputs {
    pub now: Timestamp,
    pub zone: TimeZone,                 // the reader's zone; resolves Floating and AllDay
    pub window: Vec<PlannerDay>,        // the planner days the intent touches, resolved
    pub tasks: Vec<PlanTask>,           // open tasks placed in, or targeted at, the window
    pub blocks: Vec<PlanBlock>,         // Sunrise blocks in the window, recurrences expanded: one per occurrence, with its key
    pub events: Vec<PlanEvent>,         // external calendar events in the window
    pub snap_s: u32,                    // preference `planner.snap_s`; default 900 (15 min)
    pub default_task_duration_s: u32,   // preference `planner.default_task_duration_s`; default 1800
    pub min_gap_s: u32,                 // preference `planner.min_gap_s`; default 0
    pub search_budget: u32,             // constant; see §Solver
}

/// `day` is the planner day [boundary(d), boundary(d+1)); `plannable` is its
/// wake-to-sleep plannable window, the only span the solver places work in
/// (day-schedule.md §Planner day).
pub struct PlannerDay {
    pub date: CivilDate,
    pub day: (Timestamp, Timestamp),
    pub plannable: (Timestamp, Timestamp),
}
```

| Input | Source | Treated as |
|---|---|---|
| Task `planned_at`, estimate | [ADR-0047](../11-adr/0047-deadlines-and-lateness.md), `Task.estimated_duration_s` | Movable, unless it has ended or is in progress at `now` |
| Task `target_at` | ADR-0047 | Soft deadline (`AfterTarget`, Soft), missed at `due(target_at)` |
| Task `hard_due_at` | ADR-0047 | Hard deadline (`AfterHardDeadline`, Hard), missed at `due(hard_due_at)` |
| Task `blocked_by` | [`../02-domain/tasks.md`](../02-domain/tasks.md) | Ordering: a task starts no earlier than each timed blocker's end (`BeforeBlocker`, Hard). An untimed blocker gives `Info`. |
| Task `scheduling_constraints` | [`../02-domain/scheduling-constraints.md`](../02-domain/scheduling-constraints.md) | A `hard` time dimension (time of day, day of week, date range) is **Blocking**; a `soft` one is Soft |
| Task Place requirement | [ADR-0051](../11-adr/0051-places.md) | Not a placement input: an `Info` annotation only (§Places below) |
| Block `kind` | [`../02-domain/time-blocks.md`](../02-domain/time-blocks.md) ([#342](https://github.com/justin13888/Sunrise/issues/342)) | `fixed` never moves; `flexible` may. The planner reads `Block::effective_kind`, so a block with no `kind` is `flexible` when Sunrise created it and `fixed` when it was imported (`time-blocks.md` §Migration default). |
| Tasks bound to a block | `Block.tasks` | Move with their block; they are not placed independently |
| External events | [ADR-0049](../11-adr/0049-calendar-integrations-per-device-oauth.md) | Always fixed. An event whose busy treatment is `free` is drawn and never blocks. |
| Day schedule | [ADR-0050](../11-adr/0050-preferences-and-day-schedule.md), [`../02-domain/day-schedule.md`](../02-domain/day-schedule.md) | Each planner day's **plannable window** `plannable(d)`, wake to sleep; civil midnight to midnight when unset |
| `now`, zone | The client, per call | Past and in-progress items are fixed; `InPast` for a subject dropped into the past |

A routine occurrence is read at the time a view shows it, not as it is stored:
one a context shift re-anchors is busy where it is shown, and one a shift or the
catch-up policy hides takes no time
([ADR-0073](../11-adr/0073-context-shift.md) §4).

A task with no estimate is placed with `default_task_duration_s`, and the
client shows the assumed duration on its ghost.

A deadline is compared at its due instant (ADR-0047 §Due instant). An `AllDay`
deadline on `d` is due at `boundary(d+1)`, the end of planner day `d`, so a slot
anywhere on its due date meets it and is not flagged.

### Places

Places are shown in the preview and never affect placement. The Plan My Day
preview names, beside each task, the places it has to be done at
(`Query::DayToPlan`).

The planner cannot know where the user will be, so the solver **never places,
moves or refuses work by Place** ([ADR-0051](../11-adr/0051-places.md) §4). A
Place requirement is not a solver input: it is not in the objective, it never
unschedules an item, and it never makes a diff uncommittable.

After the solve, the preview MAY annotate a slot for a task that requires a
Place, at `Info` severity and never higher:

- `PlaceMismatch` when the slot lies inside a block or external event whose
  `location` names a *different* Place (an exact match on a Place's name after
  case folding and whitespace trimming);
- `PlaceUnknown` otherwise, because on-device presence is a fact about now, not
  about a future slot.

The name match serves this annotation and nothing else.

### Severity

- **Blocking**: the write would be rejected by an ordinary submit. That is
  either a failure of the entity's own invariants (for example a block whose
  end precedes its start after a resize, or a recurring block whose move
  would leave an exception applying to nothing) or a violation of a `hard` time
  constraint (`OutsideTimeOfDay`, `WrongDayOfWeek`, `OutsideDateRange`), which
  is structural ([`../02-domain/scheduling-constraints.md`](../02-domain/scheduling-constraints.md)
  §Hard and soft). It holds for the subject too: the drop is shown as refused,
  and `plan_commit` refuses it. `plan_preview` also tries every write of the
  diff against the validation a commit runs, and flags one it would refuse for
  a reason the solve does not read (a peer's block with an invalid title) as
  `Invalid`. The solver never moves a rippled item to a
  Blocking position; it unschedules the item instead.
- **Hard**: a hard deadline, a dependency, or an overlap with a fixed item.
  Commit is allowed for the subject, because the user's drop is deliberate. The
  solver never *introduces* one on a rippled item when a placement without one
  exists within budget.
- **Soft**: a soft constraint, a target date, the plannable window's bounds for
  the subject, or an overlap between flexible items.
- **Info**: something the user should see and nobody can decide yet (an
  unplanned blocker, a Place annotation).

## Solver

1. **Apply the intent** to the subject. The subject's new position is fixed for
   the rest of the solve.
2. **Build the day line** for each touched day: fixed intervals (events, fixed
   blocks, past and in-progress items, the subject) and movable items, all
   snapped to `snap_s`.
3. **Collect the conflict set**: movable items that overlap a fixed interval,
   that overlap each other, or whose rules the subject's move now breaks (a
   dependent that must now start later).
4. **Search.** For each item in the conflict set, in order of (earliest current
   start, id), candidate positions are generated nearest-first: the nearest free
   snapped slot after, then before, alternating outward within the day. A
   bounded depth-first search assigns candidates and scores each complete
   assignment by the lexicographic objective in
   [ADR-0048](../11-adr/0048-interactive-planner.md) §Decision 4. Items pushed
   into by a candidate join the conflict set, so a ripple chains. A slot that
   starts or ends in the second pass of a repeated hour is never a candidate,
   here or for `AutoPlace`: stored, it would read as another slot. That holds
   for a slot that ends on the window's last instant too, which can be the
   change itself in the item's own zone.
5. **Stop** when the space is exhausted or `search_budget` (a count of
   evaluated assignments, **4096**) is spent. Looking at more slots for one
   item than its day has at the default snap counts as one more assignment for
   each time as many again, so a fine snap does not buy a longer search. Keep
   the best assignment found; set `truncated` if the budget ran out.
6. **Unschedule** what does not fit: a task with no candidate in its day that
   avoids a new Hard or Blocking violation moves to the day's no-time lane
   (`PlanUnscheduled`), rather than into another day. A block has no such lane,
   and neither has a task whose own hard rules exclude it: one may instead
   stay where it is, under the drop, and the overlap is reported. An
   arrangement that leaves nothing there is preferred, however many items it
   moves; then the one that leaves the fewest items overlapping the drop; then
   the one that leaves the fewest closer to it than the gap. That holds among
   the arrangements the search reaches: one it would take more than
   `search_budget` to find is missed, and `truncated` is set. An item whose
   place a moved one has taken may not stay, so the only overlaps a drop makes
   are between it and what it landed on. Only the few nearest slots of each
   item are tried at first; where that leaves an item under the drop, the rest
   of the budget goes to every slot of the day.
7. **Report** every violation in the window after the diff, marking the ones the
   diff introduced.

### Placing tasks

`AutoPlace`, `Spread` and `BulkDefer { place: true }` put listed tasks into free
time and move nothing else (`crates/sunrise-domain/src/planner/place.rs`).

- **Order.** A task is taken after every task it waits on that is listed too;
  among those free to go, the nearest deadline first, a blocker counting as
  urgent as what waits on it, less the time that takes; then the listed order.
  Where that leaves a task with free time only after its hard deadline, a second
  pass takes the hard deadlines before the targets, and the better of the two is
  kept.
- **Slot.** Each gets the earliest free slot of its estimate (or
  `default_task_duration_s`) inside the plannable window, at or after now and
  `not_before`, that breaks none of its own soft constraints and ends by its
  target; failing that, the earliest that breaks no hard rule. A hard deadline
  ahead is never passed. One missed already holds nothing back.
- **Waiting.** A task is never placed before a task it waits on ends. One whose
  blocker is not done and has no time ahead is not placed (`WaitsOn`). A blocker
  bound to a block that does not repeat ends when the block does.
- **What does not fit** is in `PlanDiff::unplaced`, each with its reason, and
  keeps the plan it had. Where that is a time still ahead, the time is taken: no
  other task is placed over it, and one that waits on the task that stays goes
  after it. `BulkDefer` alone sends it to the day's no-time lane:
  its day is already decided.
- **Spread** fills 7 planner days from `from`, and gives no task a slot earlier
  than its plan. It is a deferral: committing it adds one to `deferred_count`
  of each task it moves. "Next free slot" is a `Spread` from today, or from the
  first day the selection is planned for where that is later. It is all or
  nothing: a task with no slot refuses the whole selection, by name and reason
  ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md) §4).
- **Bound.** Looking at a day's worth of default-snap slots for one task costs
  one of the 4096 evaluations; what is left when they run out is `NotSearched`,
  and the diff is `truncated`. 500 tasks placed on or spread from a day that
  holds 500 more stay within it, counted in slots looked at.

**Incremental.** Only the planner days the intent touches are loaded and
solved. A move within one day loads one day; a move across days loads two. The
core keeps each day's line from the previous preview of the same gesture and
rebuilds it only when an input row's HLC changed, so a drag that moves a block
by one snap re-solves one day's movable set and no more.

## Plan My Day

`Query::DayToPlan { now_ms }` says what the day takes, so that every client and
the CLI plan the same tasks (`sunrise_domain::to_plan`):

- open tasks **planned for today with no time**, **carried over** from an earlier
  day, or with a **target or hard deadline today** and no plan for today, in that
  order. A task planned at a time today keeps it, and so does one bound to a
  block still to end. A task whose deadline was missed on an earlier day and that
  has no plan is for triage to decide;
- apart from those, the open tasks with **no date**, newest first. They are shown
  to add from, and none is planned unless the user adds it;
- apart from those, what a **context shift** in force sets aside
  ([ADR-0073](../11-adr/0073-context-shift.md)), with the shift's name. These are
  the tasks Today groups under "Paused for NAME", by the same rule, so one whose
  hard deadline has come is in the plan. A client says how many were left out and
  offers to plan them too;
- each task with the names of its places.

A client previews `AutoPlace` over the first list. The user leaves tasks out,
adds undated ones, or gives one a time of their own (`pinned`), and each change
is a new preview; Apply commits the one on screen, as one undo step. Nothing is
written before that. Where that one is stale, Apply previews again and commits
only if the moves are the same and none of them starts before now; if not, it
shows the plan again and writes nothing. So a time set by hand that has passed is
asked about again. A selection being spread loses a task once it is completed or deleted.

- **Apple:** the morning summary's Plan My Day button, ⌘⌥P, the
  View menu on the Mac, the palette, `sunrise://plan` and the morning brief's action all open the same sheet. The
  undated tasks are closed at first: an inspector on the Mac, a sheet of their
  own on iPhone and iPad.
- **CLI:** `sunrise plan` prints the plan and asks before it writes
  ([`../07-clients/overview.md`](../07-clients/overview.md)). `sunrise undo`, in
  any later process, takes it all back.

## Commit

`plan_commit(diff_id)`:

1. Looks the diff up in the cache; `PLAN_UNKNOWN` if absent.
2. Recomputes `PlanBase` from the current rows and the current time;
   `PLAN_STALE` on any difference. So a plan is stale once a task in it is
   completed or deleted, once `now` has passed into the next snap, and once the
   day it plans is over: none is written into the past.
3. Refuses `NotCommittable` if any violation is Blocking.
4. In one local transaction, writes one per-field op per changed field
   ([ADR-0044](../11-adr/0044-per-field-ops.md)): `planned_at` for tasks,
   `starts_at` and `ends_at` for blocks. A `BulkDefer` or a `Spread` is a deferral: each task
   it moves also gets `+1` on its `deferred_count` PN-counter, the same ops
   `Command::Triage` with `Defer` writes
   ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md) §4). Rippled items get
   positions only. Nothing else is written, and `target_at` and `hard_due_at`
   are never written. A recurring block is written as §Recurring blocks
   says: a drag of one event writes that occurrence's exception, a drag
   of every event moves the series anchor, and a drag of this and the
   following events splits the series. A move of the anchor carries its
   exceptions and occurrence bindings with
   the occurrences they named, through the same path an edit of the whole
   block takes (`time-blocks.md` §Recurring blocks). A move that would leave
   an exception applying to nothing, or a binding naming no occurrence, is
   flagged by the preview, through the
   same check, as a Blocking `Invalid` violation the diff introduces on the
   block, so the diff is not committable and step 3 refuses it. The base
   digests a block's occurrences in the window but not its rule, so a rule
   changed since the preview can still strand one here: that commit is
   refused as `PLAN_INVALID`, and nothing is written.
5. Stores the inverse (each written field's prior value, and the stamp this
   commit wrote) with a commit record in the local database, and returns the
   commit's id.

The staleness check (step 2) is a commit rule. It does not apply to undo.

### Recurring blocks

The planner reads a recurring block as its occurrences, as the calendar query
expands them (`time-blocks.md` §Recurring blocks): each occurrence overlapping
the window is one `PlanBlock` with its occurrence key, at the times its
exception gives it, and a cancelled one is not there. A block intent on a
recurring block names the event dragged, by key, and how far the drag
reaches; one that names no occurrence, a key the rule does not produce, or a
cancelled event is `PLAN_INVALID`, and so is an occurrence named on a block
with no rule. The diff's subject move carries the occurrence key; nothing
else that moves ever has one.

- **This event.** Only that occurrence moves. Every other occurrence in the
  window, of this series or another, is fixed: rippling one would write an
  exception nobody asked for. The commit writes the occurrence's exception
  (its `starts_at` and `ends_at`, over whatever else it overrides), as an
  edit of one occurrence does, and leaves the series alone.
- **All events.** The other occurrences of the series in the window move with
  the dragged one, so none is in its way. The drag follows the one rule for an
  edit of a series ([`time.md`](../10-cross-cutting/time.md) §3,
  `crates/sunrise-domain/src/planner/series_edit.rs`): the clock time the held
  edge was dropped at is the one every event gets, also from an event that night
  shows later than it is stored, because it skips the hour it is in. The commit
  moves each of the anchor's bounds as far on the clock as the event's went, in
  its own kind. A moved event keeps the length its clock times say, so no series
  grows by one night's repeated hour. A drag of one edge moves that edge alone,
  and the other keeps the time it stores, except where no clock time says what
  was picked, or the start passes an end that is shown later than it is stored:
  then the length changes by as much as the drag changed the event's. An event an
  exception already moved on its own would stay where its exception puts it, so a
  drag of every event from it is flagged as a Blocking `Invalid` violation.

  A client previews a drag as *this event* and asks which events it is for once
  it is dropped, so nothing on the grid shows what the others will get. Where
  that is not the clock times on screen, the question says it before anything is
  saved, as the block editor's and the Adjust times sheet's does: the core works
  the times out (`crates/sunrise-client-core/src/editor.rs#series_times`,
  [#1576](https://github.com/justin13888/Sunrise/issues/1576)).

- **This and following.** The later occurrences of the series in the window
  move with the dragged one, so none of them is in its way; the earlier ones
  are fixed. The commit splits the series at the dragged event, as an edit of
  "this and future" events does (`time-blocks.md` §Recurring blocks): the
  block's rule ends before the event (its `UNTIL`), keeping the exceptions
  and occurrence bindings before it, and the block at
  `split_block_id(series root, key)` continues the series from the event with
  the ones at or after it. The continuation's anchor then moves by as much as
  the dragged event moved, as a drag of every event moves a series, carrying
  its exceptions and bindings, both blocks in one group. A drag from an event
  an exception already moved on its own is flagged as a Blocking `Invalid`
  violation, as for every event, and so is one at a key the series was
  already split at, whose continuation is live. From the series' first
  event nothing is left before it, so the drag moves every event, as **All
  events** does, and splits nothing
  ([#1324](https://github.com/justin13888/Sunrise/issues/1324)).

A drag of this and the following events stores its inverse as three rows: the
ended block's rule (`Until`, the prior value its `UNTIL`, `None` where it had
none), and the continuation's `StartsAt` and `EndsAt`, whose prior values are
where the split put its anchor before the drag moved it. Its undo joins the
series back whole or not at all: where all three rows are still held, both
blocks are live, the continuation is bound to no task as a whole, and its
rule is still the one the split gave it (the series' own, a `COUNT` reduced
at most), the
continuation's anchor goes back, which carries its exceptions and bindings
back to the keys the series gave them, the ended block's `UNTIL` is restored
and it takes those exceptions and bindings, and the continuation is
tombstoned, in one group. Otherwise both blocks are left as they are and all
three rows are reported skipped. A later commit or undo that renews the
ended block's rule and leaves it as it was keeps the split's undo, as for any
other field below. A later drag of this and the following events of the
continuation renews its anchor the same way, but it writes the
continuation's `UNTIL`, so the first split's undo then leaves the series
split: joining it would restore the whole series beside the second
continuation, every event from that continuation's key on shown twice. Undone newest first, the second split's
undo gives the continuation its rule back, and the first split's undo then
joins the whole series.

A drag of one event stores its inverse against the occurrence's entry in the
`exceptions` map (`OccurrenceStartsAt`, `OccurrenceEndsAt`, the prior value
`None` where the exception overrode nothing), and its undo writes the
exception's start and end back. An exception the undo leaves overriding
nothing, neither cancelled nor setting any field, is removed from the map, so
the event is the rule's again: it is not exported as a `RECURRENCE-ID`
override, and a later move of the anchor does not count it as an exception it
could strand. A block's every write is full-state, so it
renews every field's stamp; a planner commit or undo moves every kept
commit's record of a field it renewed and left as it was on to the new stamp,
so dragging a second event of a series keeps the first drag's undo.

### Undo

`plan_undo(commit_id)` is its own path, not a `plan_commit` of an inverse diff.
The inverse is stored with the commit, so the preview cache's eviction never
loses it; it lives as long as the undo history holds the step. Undo applies the
inverse **per field**, in one local transaction:

- a field whose register still holds this commit's write is restored to its
  prior value;
- a field written again since, by any device, is **skipped and reported** in
  `PlanUndoResult::skipped`, and the undo toast says so ("Restored 4 of 5;
  ‘Standup’ was changed since"). The inverse-command undo
  (`crates/sunrise-client-core/src/undo/mod.rs`) has this rule for a task's
  ending and for a deletion only: it writes any other prior value back as a new
  write over a later one, unless
  [the vault refuses it](../07-clients/interaction-patterns.md#undo);
- a restored deferral writes `-1` on `deferred_count`;
- a recurring block's restored anchor carries its exceptions and occurrence
  bindings back with it, as the commit carried them; one it would leave
  applying to nothing skips the block whole, like a restore that would leave
  it invalid;
- a drag of one event restores that occurrence's exception's start and end;
  an exception gone or cancelled since skips them, and one the restore would
  leave ending before it starts skips the block whole.

Undos of successive commits on one item restore newest-first. Undoing the
newer commit writes the field back to the older commit's value, and the older
commit then counts the field as its own again, so its undo restores it. This
holds only where the newer commit wrote over the older one's write directly,
and where the newer undo wrote the field back. A write by anyone else in
between, or a newer undo that left the field as it was, keeps the older
commit's field skipped. Undoing the older commit while the newer one's write
stands skips the field.

Undo never refuses as stale and never re-solves.

## Client contract

Every client that has a planning surface MUST implement all of this. Clients of
one device class reach parity: the macOS behaviour below is the desktop
contract for every desktop client, and the phone/tablet contract differs only
where a touch gesture replaces a pointer.

- **During a drag**, on each change of snapped position, the client calls
  `plan_preview` off the main thread. At most one call is in flight: a newer
  position replaces a queued one, and a result for a superseded position is
  dropped. A slow preview never blocks the drag itself; the ghosts lag, the
  pointer does not.
- **Ghosts.** Each `PlanMove` renders a ghost at `after` and a faint outline at
  `before`. The subject's ghost is the dragged item. Items in `unscheduled`
  render in the day's no-time lane with a marker.
- **Conflict colouring.** Violations tint the item they name: Hard and Blocking
  in the danger colour, Soft in the warning colour, Info as an outline badge.
  Colours come from the design tokens
  ([`../07-clients/shared-ui-system.md`](../07-clients/shared-ui-system.md)),
  never from a local palette, and each tint is paired with an icon so colour is
  not the only signal ([`../10-cross-cutting/accessibility.md`](../10-cross-cutting/accessibility.md)).
- **A summary line** under the pointer names the consequence in words:
  "Moves 3 · 1 unscheduled · misses hard deadline". When the diff is
  `truncated` it ends "There may be a better way to fit everything in." It is
  also announced to VoiceOver when it changes.
- **Drop** commits the diff on screen. `PLAN_STALE` or `PLAN_UNKNOWN` triggers
  one immediate re-preview at the same position and a second commit only if
  the new diff has the same moves; otherwise the new diff is shown and the drop
  waits for the user, with a commit and a cancel control on screen beside the
  note that says so: a touch client has no Return or Esc to press.
- **Cancel** (Esc, or dropping back at the origin) commits nothing.
- **Undo** is one step, labelled by the gesture ("Undo move ‘Standup’ (moved
  3)"), and calls `plan_undo` with the commit's id (§Undo).
- **Keyboard parity.** Every drag has a keyboard path that previews the same
  diff: ⌥↑/⌥↓ nudge by one snap, ⇧⌥↑/⇧⌥↓ resize, ⌥←/⌥→ move a day, Return
  commits and Esc cancels. Return commits the last nudge pressed, also while
  only an earlier one is drawn, and does nothing on a block other than the one
  nudged. The bindings come from the keymap and show their
  hints wherever the action appears ([`keyboard.md`](./keyboard.md)).

Surfaces that send intents: calendar block move and resize, task onto the grid,
block onto a task list (unbind), task onto a day in Upcoming
([`planning-views.md`](./planning-views.md)), triage Defer, and "Plan my day".

## Budget and bench

`plan_preview` is ≤ 16 ms p95 and ≤ 33 ms p99 on Baseline A, 2× on Baseline B,
for the typical week defined in
[`../10-cross-cutting/performance-budgets.md`](../10-cross-cutting/performance-budgets.md)
§Planner preview (200 open tasks, 60 blocks, 40 external events, 20
dependencies). The bench `plan_preview` in `sunrise-bench` measures a
single-block move dropped onto three tasks (the ripple chains through the
day's own tasks), a cross-day move, an `AutoPlace` of 20 tasks, and a drag of
one event of a daily recurring stand-in, over that fixture with five
recurring stand-ins added; and a drop on a day with hardly any room at a
five-minute snap, which spends the whole search budget. The nightly run fails
over a limit on each; the limits and the measured figures are in
`performance-budgets.md` §Planner preview.

## Tests

- **Determinism** (property): the same `PlanInputs` and intent give a
  byte-identical `PlanDiff`, including across shuffled input order.
- **Fixed never moves** (property): no external event, fixed block, past or
  in-progress item appears in `moves` as `Rippled`.
- **No-op**: an intent that puts the subject where it already is yields an empty
  `moves`.
- **Idempotence**: preview, commit, then the same preview again yields a diff
  with no moves.
- **No gratuitous hard violation** (property, within budget): when a placement
  with no introduced Hard violation exists, the diff introduces none.
- **Placing** (`planner/tests/placing.rs`, `engine/tests/plan_day.rs`): order by
  dependency and deadline, a deadline never passed, what did not fit and why,
  and 500 tasks within the search budget, counted in steps and not in time.
- **Stale**: a write to any input row between preview and commit, a task of the
  plan completed or deleted, and time passing into the next snap or past
  midnight each refuse with `PLAN_STALE` and write nothing.
- **Undo**: after the preview cache has evicted every diff, `plan_undo` still
  restores a commit; a field edited since the commit is skipped and reported,
  and the other fields are restored.
- **Hard constraint and Place**: dropping the subject outside a `hard`
  time-of-day window yields a Blocking violation and `committable = false`; a
  Place requirement never yields more than `Info`.
- **Fixtures**: a dependency chain, a hard time-of-day constraint, a sleep time
  past midnight, a hard deadline, a DST transition day, and a floating task read
  in two zones.

## What the planner does not do

- It never moves anything without a gesture.
- It never moves work into another day to make room.
- It never writes a deadline.
- It never places, moves or refuses work by Place.
- It never edits an external calendar. External events are fixed planner inputs.
  A user can edit one, and can publish a Block to a calendar, but a planner move
  never writes an external event
  ([ADR-0071](../11-adr/0071-calendar-read-write-through-synced-intents.md)).
