---
status: accepted
---

# Planning Views

The views the user uses to *decide* what to work on. Not the editor; the planner.

Every view is a query in the Rust core plus a renderer. Grouping, ordering, day
boundaries, lateness and membership are computed in Rust; a client never
re-derives them. Times follow [`../10-cross-cutting/time.md`](../10-cross-cutting/time.md):
days are planner days in the reader's zone, bounded by the day schedule
([`../02-domain/day-schedule.md`](../02-domain/day-schedule.md) §Planner day)
where one is set and civil days otherwise, and never a rolling 24-hour window. Task times are `planned_at`,
`target_at` and `hard_due_at`, per
[ADR-0047](../11-adr/0047-deadlines-and-lateness.md). Every gesture that moves
work in time goes through the planner ([`planner.md`](./planner.md)).

## Today

The default landing view.

Composition, in order:

1. **Blocks** for today, in time order, with external calendar events among
   them ([ADR-0049](../11-adr/0049-calendar-integrations-per-device-oauth.md)).
2. **Planned for today**: tasks whose `planned_at` falls on today, grouped by
   Stream.
3. **Carried over**: open tasks whose `planned_at` fell on an earlier planner
   day and that are not late. A slipped plan is intent, not lateness
   ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md) §2), so it is carried
   into Today without any write; nothing rolls `planned_at` forward. Each row
   shows the day it was planned for and offers Defer and "Plan my day". A
   carried-over task that is also late appears under **Late** instead.
4. **Due today**: tasks whose `hard_due_at` or `target_at` falls on today and
   that are not planned for today, each marked with which deadline it is.
5. **Late**: open `LateHard` then `LateSoft` tasks, each with its state
   ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md)). Folded by default,
   with a count badge, and a link to **Needs decision**.

A row names a date by its planner day, so at 00:30 with a 01:00 bedtime a task
under **Due today** still reads "today". It colours a target or deadline late
once the core calls it missed, which can be earlier the same day.

Above them, the pinned **Unplanned** section (§Unplanned) lists the open
tasks that carry no date at all.

Today is **computed**, not edited directly. Pulling a task into Today sets its
`planned_at` to today, and capture into Today's own bar gives an otherwise
undated line `planned_at = today` so the row appears where it was typed
([`inbox-and-capture.md`](./inbox-and-capture.md) §Capture UX patterns, *Today
default*).

> **Today's build** has the composition above as `Query::TodayView { now_ms,
> contexts }` (`crates/sunrise-core/src/engine/lateness.rs#query_today_view`,
> #334): each open task planned, or with a deadline of either kind, on or
> before the reader's planner day, with its group
> (`sunrise_domain::today_group`: Planned, Carried over, Due today with which
> deadline, Late) and its lateness, in that order; Late rows lead with the
> hard ones, oldest first. The day is bounded by the day schedule
> ([`../02-domain/day-schedule.md`](../02-domain/day-schedule.md), #338), and
> is the civil day without one. `sunrise today` prints it. `Query::Today`
> returns the same set as a flat list. The Apple apps, their widget and their
> menu bar draw the same groups (`CoreQuery.todayView`). Blocks in Today are the
> calendar's.

## Upcoming

A rolling, day-by-day view of what is coming. [#351](https://github.com/justin13888/Sunrise/issues/351) builds it.

- **Span:** 7, 14 or 30 days, chosen from a chip group in the view header. The
  span is a device-local preference (`views.upcoming.span_days`, default 7).
- **Layout:** on a desktop or a tablet at regular width the span picks a grid:
  7 days a week time-grid (the calendar's hours, with an all-day strip above
  them), 14 days a two-week grid of days without hours, 30 days a month grid
  whose days show a few items and "+N more". A time-blocked task (bound to a
  block that day, or planned for a time) is drawn as an event at its time;
  every other task on a day is a chip in the all-day strip, a deadline marked
  Due or Target by glyph and word. The week grid's hours are civil days, as
  the calendar's are, so a block or timed task the day schedule lists under
  the previous planner day (after midnight, before wake) is drawn in the
  column of the day its time falls on; one past the grid's last midnight is
  a line, with its time, in the strip of the day that lists it. Today is set apart by name
  as well as colour. A phone keeps the agenda, a section per day, its rows marked the
  same way ([#1387](https://github.com/justin13888/Sunrise/issues/1387)).
- **Query:** `Query::Upcoming { now, zone, span_days, contexts }` returns one
  entry per planner day from today, each holding:
  - blocks and external events, in time order;
  - tasks whose `planned_at` falls that day, timed ones in time order, then
    date-only ones by Stream;
  - tasks whose `target_at` or `hard_due_at` falls that day and are not planned
    that day, marked by which deadline it is.
- **Day boundaries** come from the day schedule: a task planned for 00:30 on a
  night whose sleep time is 01:00 belongs to the previous day. Without a
  schedule, civil midnight.
- **No-date lane:** below the days, open tasks with no `planned_at`, grouped by
  Stream with a "No stream" group ([ADR-0046](../11-adr/0046-optional-stream.md)),
  at most 5 per Stream with "N more", ordered deterministically (target date,
  then priority, then id).
- **Rescheduling:** dragging a task onto another day (or into the no-date
  lane) sends a `BulkDefer` or `Unschedule` intent to `plan_preview` and shows
  its ripple live before the drop ([`planner.md`](./planner.md)). Committing a
  `BulkDefer` is a deferral: it writes `planned_at` and `+1` on
  `deferred_count` for each dragged task, the same ops as triage Defer. The keyboard
  equivalent moves the selection a day with ⌥←/⌥→ and previews the same diff.
- **Bindings:** ⌘3 opens Upcoming ([`keyboard.md`](./keyboard.md)).
- **Surfaces:** a sidebar entry on desktop, an entry in Browse on phone and
  tablet, and `sunrise upcoming [7|14|30]` on the CLI.

> **Today's build** has the query, the CLI and the Apple surfaces. `Query::Upcoming { now_ms,
> span_days, contexts }` (`crates/sunrise-core/src/engine/upcoming.rs`) folds
> through the pure `crates/sunrise-domain/src/upcoming.rs#build_upcoming`: days
> are planner days in the reader's zone (`Clock::timezone`, ADR-0066 §5, rather
> than a `zone` argument), each carrying its own `[start, end)` so a DST day
> is 23 or 25 hours, and civil days with no day schedule; a task is on the day
> `sunrise_domain::planner_day_of` puts it, keeping its kind. A day's hard
> deadlines are its `due` list and its soft ones its `targets` list, a task
> whose two deadlines fall on one day listed once, under `due` (#334); the
> no-date lane orders by target, then hard deadline, then priority, then id.
> "No stream" is listed last. `span_days: None` reads `views.upcoming.span_days`; any
> span but 7, 14 or 30 is refused. Blocks overlap a day as on the calendar
> grid. The seam carries it as `CoreQuery.upcoming` / `UpcomingReport`, and
> `sunrise upcoming` prints it.
>
> On macOS and iOS, `TaskListKind.upcoming(span:)`
> (`apps/apple/Sunrise/Browse/Destination.swift`) is a sidebar entry, a
> Browse entry on the phone, and ⌘3. `TaskListView` draws the report's days
> in the order they arrive (`UpcomingLayout`, in
> `apps/apple/Sunrise/Tasks/UpcomingPlanner.swift`), with every day kept so
> it can be dropped on, a deadline row marked Due or Target, and the 7 / 14 /
> 30 chips writing `views.upcoming.span_days` for this device. On the Mac and
> an iPad at regular width the days are the grids of §Layout
> (`UpcomingGrid.swift`, `UpcomingGridViews.swift`): a chip clicked selects
> its task and the inspector follows, ↑/↓ walk the tasks day by day as the
> agenda's rows, a chip drags to another day like a row, and a whole day is
> its drop target. A timed task with no estimate is drawn for
> `planner.default_task_duration_s`, and the 14 and 30 day grids' weeks start
> on `week_start`, both as on the calendar. Blocks and time-blocked tasks
> share one set of lanes there and on the calendar
> (`crates/sunrise-client-core/src/calendar.rs#place_spans`): an item has the
> whole width of its day, and shares it only with what overlaps it. Both grids
> are ruled by the clock, on the days it changes too
> ([`time.md`](../10-cross-cutting/time.md) §7). Blocks are
> drawn, not edited: the calendar edits them. The phone, and an iPad at compact width,
> keep the agenda, a time-blocked row marked by its time. The Apple app
> does not draw the report's per-stream no-date lane: the pinned Unplanned
> section (§Unplanned) takes its place above the days, so an undated task is
> listed once. A task with no plan whose only deadline falls past the span is
> not unplanned, so Upcoming lists it nowhere; Today lists it once that
> deadline arrives. A task dragged onto a day's heading or row sends
> `BulkDefer { to: day, place: false }`, and onto the Unplanned heading or
> its rows `Unschedule { keep: Nothing }`, to `plan_preview` while it
> hovers; the heading shows the plan's summary, and the drop commits
> that diff as one undo step (`UpcomingPlanner`). A hover cannot read a
> drag's payload, so the row records what it lends when the drag starts. On
> the phone that drag is unverified: no drop target inside the list receives
> it on the simulator ([#1234](https://github.com/justin13888/Sunrise/issues/1234)). ⌥←
> / ⌥→ preview moving the selection a day from its plan, never from the
> deadline's day it may be drawn under (an undated task's first ⌥→ is
> today), Return commits and Esc cancels. A drop whose diff went stale is
> previewed once more and committed if it moves the same tasks the same way;
> a changed plan waits for Move or Cancel, and a refused one says so and
> writes nothing. Upcoming has no capture bar: a line dated past the span
> would be written and drawn on no day, so ⌘N opens the capture panel.
> "Save this view…" saves it as an `upcoming` saved view (§Saved views). Not
> built on Apple: the context filter (the client sends none).

## Unplanned

Open tasks with no `planned_at`, no `target_at` and no `hard_due_at`: the
tasks no dated view lists, so they never slip
([#1386](https://github.com/justin13888/Sunrise/issues/1386)).

- **Membership:** open (todo or in progress), not archived, not deleted, and
  carrying no date of any kind, whatever its Stream and whether or not it was
  triaged.
- **Order:** newest first, by `created_at` then id, both descending.
- **Pinned section:** Today and Upcoming pin a collapsible **Unplanned**
  section above their rows: the newest five, then "Show all N tasks", which
  lists the rest in place, and "Show fewer" after it. Its heading carries the
  count and folds the section. Nothing is drawn while no task is unplanned.
- **Sidebar:** an **Unplanned** row after Upcoming, badged with the count,
  opens the whole list. Capture there writes an undated line, which lands in
  it.
- **Not the `is:unplanned` search filter.** That operator
  ([`search.md`](./search.md) §Operators) means no `planned_at` only, so it
  also matches a task with a deadline and no plan. The search
  `is:unplanned -has:deadline` applies the lane's date rule. The two keep
  their own meanings: the filter answers "what has no plan", and the lane
  "what no dated view lists".

> **Today's build** has it as `Query::Unplanned { limit, contexts }`
> (`crates/sunrise-core/src/engine/query.rs#query_unplanned`), returning the
> total beside the first `limit` tasks (`None` is all, `Some(0)` the count
> alone). `contexts` is the OR-filter Today applies. The seam carries it as
> `CoreQuery.unplanned` / `UnplannedReport`.
>
> On macOS and iOS, `TaskListModel` reads the section with every refresh of
> Today or Upcoming (`apps/apple/Sunrise/Tasks/UnplannedLane.swift`); a Today
> filtered by contexts passes them, Upcoming passes none, and the Focus filter
> does not narrow it. The fold is one device-local default for both lists
> (`views.unplanned.folded`), and a folded section's rows leave the keyboard
> order too. In Upcoming the heading and its rows are the drop target that
> clears a task's plan, with the plan's summary while a drag hovers. The
> sidebar row is `TaskListKind.unplanned`, pushed on Browse on the phone; it
> is not reorderable. "Save this view…" saves it as an `unplanned` saved view
> (§Saved views, [#1416](https://github.com/justin13888/Sunrise/issues/1416)),
> which recalls the whole list. The CLI has no command for it beyond
> `sunrise views apply` on such a view.

## Needs decision (triage)

The triage tray from [ADR-0047](../11-adr/0047-deadlines-and-lateness.md): every
open task that is late (soft or hard) or stale and not yet acknowledged, in the
core's order (`LateHard`, then `LateSoft`, then `Stale`; oldest first; then id).
An open task whose plan breaks a `hard` scheduling constraint in the reader's
zone now is in it too, flagged and listed first, until it is re-planned
([`scheduling-constraints.md`](../02-domain/scheduling-constraints.md) §Hard
and soft, [#1084](https://github.com/justin13888/Sunrise/issues/1084)).
[#335](https://github.com/justin13888/Sunrise/issues/335) builds it: the
core's `Query::Triage` and `Command::Triage`, and `sunrise triage
[list|defer|done|drop|keep]` on the CLI; the Apple apps show it as a sheet,
from the toolbar or the More menu and on ⌘4.

- **Where it appears:** a sidebar entry with a count badge (hidden at zero), ⌘4;
  the folded Late section of Today links to it; the morning brief's **Open
  Triage** action opens it ([`notifications.md`](./notifications.md)).
- **Rows** show the task, its lateness state and since when, and its Stream.
- **Five actions**, each on a single row or a multi-selection, each with its key
  hint:
  - **Defer** (`D` for the next free slot, `Shift+D` to pick a day or a time): the
    slot is the planner's ([`planner.md`](./planner.md) §Placing tasks). Next
    free slot writes at once, with no preview: it is one press and one undo
    step, and the queue then says what time was chosen. Spreading a selection
    over the coming days shows the plan first and commits it with
    `plan_commit`. Each writes `planned_at` and `+1` on `deferred_count`
    ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md) §4).
  - **Already done** (`X`, with `Shift+X` to choose when): completes with a backdated
    `completed_at`.
  - **Drop** (`Backspace`): cancels, with an optional reason.
  - **Keep** (`Shift+K`; plain `k` is vim's "up"): acknowledges; the task
    leaves the tray until its next lateness transition.
  - **Never ask again** (no key to begin with): stops asking about a task for
    lying untouched. Offered only on tasks with no target or deadline.
- **Bulk is one command.** A multi-selection issues one `Command::Triage` over
  all its ids, validated all-or-nothing, and is one undo step.
- **Nothing is automatic.** Nothing leaves the tray except by one of these
  actions or by the task changing.

## Stream view

Per Stream:

- Header: name, color, paused/archived state, share status.
- Default sort: soonest first — the earliest of `planned_at`, `target_at` and
  `hard_due_at`, then id as a deterministic tiebreak so two replicas render one
  order. A manual order, where the user has arranged the list, is
  `Task.sort_order`, a synced fractional index computed in Rust by
  `Command::MoveTasks` ([#340](https://github.com/justin13888/Sunrise/issues/340)): the placed tasks lead, by key and then by
  id, and the rest follow in the default sort. `Query::StreamTasks`,
  `Query::Inbox` and `Query::ContextTasks` return their lists in that order
  (`crates/sunrise-core/src/engine/query.rs#sort_listing`).
  `Stream.sort_order` orders the sidebar, not this list.
- **Sub-tabs (mutually exclusive)**: Open / Done / All / Routines. Rendered as
  full-width tabs at the top of the pane, not filter chips, since chips imply
  combinable filters and these states are mutually exclusive.
- Filters as chips: contexts, priority, energy, lateness, deadline window.

## Saved views

A user creates a saved view by filtering the current view to taste and choosing
"Save this view as…", or by saving a search with ⌘S ([`search.md`](./search.md)).

A saved view is a **synced `SavedView` entity** (`svw_`) in the vault ([#341](https://github.com/justin13888/Sunrise/issues/341)),
written only by `Patch`, one register per field
([ADR-0044](../11-adr/0044-per-field-ops.md)), so a view saved on one device
exists on every device, and an edit of one field on one device and of
another on a second both survive. The shipped shape
(`crates/sunrise-domain/src/saved_view.rs`):

```rust
pub struct SavedView {
    pub id: EntityRef,
    pub name: String,                  // tracked; not unique
    pub view: ViewKind,                // tracked; lossless (today, inbox, stream, search, calendar, upcoming, unplanned, focus, routines, review, morning, evening)
    pub filter: ViewFilter,            // tracked; one register for the whole filter
    pub sort: ViewSort,                // quiet; default, manual (#340), created, updated, title, priority, due, scheduled
    pub sort_order: Option<String>,    // quiet; position in the saved-views list
    pub deleted: bool,                 // tombstone; Restore brings it back
}

pub struct ViewFilter {                // every part optional, ANDed; values inside a part ORed
    pub streams: Vec<EntityRef>,
    pub no_stream: bool,               // the tasks of no stream, ORed with `streams` (ADR-0046)
    pub contexts: Vec<EntityRef>,      // by id, so a rename keeps working
    pub context_names: Vec<String>,    // names an import could not resolve: reported, matched by nothing
    pub priority: Option<PriorityRange>,
    pub energy: Vec<Energy>,
    pub window: Option<DateWindow>,    // over planned_at ("scheduled"), hard_due_at ("due") or target_at ("target"), in planner days from the reader's today
    pub lateness: Vec<LatenessPart>,   // late_hard / late_soft / stale / on_track for the reader now
    pub text: String,                  // a Search view's query; a title match otherwise
    // + any part a newer build added, kept verbatim
}
```

The **result** is recomputed on each device by the core
(`Query::SavedView`, `crates/sunrise-core/src/engine/saved_view.rs#evaluate_saved_view`);
it is never stored. The view's base list is Today, the Inbox view, the
Unplanned list (§Unplanned), the named
Streams and, with `no_stream`, the tasks of no stream (every task when none),
or the search for a Search view; the filter
then narrows it in the reader's zone, and the sort orders it. A view of a
screen with no list (calendar, upcoming, focus, routines, review, the briefs)
returns no tasks, and the client opens that screen. An Upcoming view saves no
span: the span is the device-local `views.upcoming.span_days`, so it opens
over each device's own (`upcoming`, added at `DOC_SCHEMA_V` 29 ([#1229](https://github.com/justin13888/Sunrise/issues/1229)),
is a view an older build keeps as unknown and reports incomplete). `unplanned`
was added at `DOC_SCHEMA_V` 36 ([#1416](https://github.com/justin13888/Sunrise/issues/1416))
on the same terms: an older build keeps it as unknown, lists no tasks for it
and reports it incomplete. The result names any context the
filter holds that no longer exists, and says when a filter part or view kind
from a newer build could not be applied (`complete: false`): it then shows
more than that build would, never silently less. A filter part this build
does not know is written back unchanged by every edit
([ADR-0045](../11-adr/0045-schema-identity-and-feature-gating.md) §6).
Per-device scroll position and collapsed sections stay in the device-local
overlay.

The entity is the feature `saved_view.entity`: no view is written into a
vault until every paired device has advertised it, because a build without
it cannot decode a `Patch` naming `svw_`. Views are found by search under
`kind:view`, by name.

Examples:

- "Errands today" — context `@errands`, Today.
- "Waiting on" — context `waiting-on`, sorted by `created`.
- "This week's deep work" — `@deep-work`, `scheduled` within 0 to 6 days.

The per-device `~/.config/sunrise/views.toml` of earlier builds is imported
once into each vault (`sunrise_client_core::views::plan_import`): context
names resolve to ids, a name that resolves to nothing is reported and kept in
`context_names`, a view the vault already has by name is left alone, and a
marker beside the vault records the import. The CLI runs it the first time
`sunrise views` meets a vault and no longer writes the file.

> **Not built yet.** A place predicate for Place
> ([#339](https://github.com/justin13888/Sunrise/issues/339)), which arrives
> as a new part of `ViewFilter`, which older builds keep. The lateness part
> and the window over all three times are built (#334): a build before
> `DOC_SCHEMA_V` 20 keeps `lateness` and the `target` field as unknown and
> reports the view incomplete. The full
> search grammar as a filter over every view is [#345](https://github.com/justin13888/Sunrise/issues/345).
> The Apple client still reads and writes `views.toml`; its import
> (`plan_saved_views_import` across the seam) and its switch to the entity
> are its remaining part of #341.

## Calendar (week view)

Vertical day columns × hour rows, spanning each planner day. Blocks render as
coloured rectangles tinted by Stream; external events in their calendar's
colour, visibly fixed to the planner. Tasks with no time live in a tray beside the grid ([`interaction-patterns.md`](../07-clients/interaction-patterns.md#drag-and-drop-matrix)); dragging one onto
the grid, or placing it from its row, plans it, and every drag previews its ripple before the drop
([`planner.md`](./planner.md)).

## Stream of streams

One screen showing every Stream as a card with: count of open tasks, count
late, next deadline, recent activity. Useful for the "where am I overall"
zoom-out.

## What we explicitly don't ship

- A single "all tasks" mega-view sorted by date. Multi-stream operators get
  drowned in such a list.
- Kanban boards. Decided non-goal — we are not a project management tool. (A
  Stream view *can* group by `state`; that's as far as we go.)
- Gantt charts.

## View composition rules

- Every view is built from the same primitives: a query against the local DB,
  evaluated in Rust, and a renderer.
- New views are added via spec changes, not user-built — saved views fill that
  gap.
- Clients of one device class present the same views
  ([`../07-clients/parity-matrix.md`](../07-clients/parity-matrix.md)).

## States

Empty / loading / error states for every planning view follow the three-state
contract in [`../07-clients/shared-ui-system.md`](../07-clients/shared-ui-system.md#three-state-view-contract).
Per-view empty copy lives in the same file's "Per-view empty-state copy" table,
and on desktop each empty state names the key of the action that fills it
([`keyboard.md`](./keyboard.md) §Rules).
