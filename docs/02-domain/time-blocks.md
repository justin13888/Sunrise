---
status: accepted
---

# Time Blocks

A Block is a scheduled time range, optionally bound to one or more Tasks. Blocks are the time the user schedules in Sunrise and carry its time-blocking workflows. Events fetched from an external calendar are **not** Blocks: they are `ExternalEvent`s ([ADR-0071](../11-adr/0071-calendar-read-write-through-synced-intents.md)), and see §Calendar integration.

> **Amended** by [ADR-0046](../11-adr/0046-optional-stream.md) (`stream_id` is
> optional), [ADR-0048](../11-adr/0048-interactive-planner.md) (the planner
> moves only `flexible` blocks) and
> [ADR-0044](../11-adr/0044-per-field-ops.md) (per-field merge). Recurrence
> shares the series model of
> [`routines-and-recurrence.md`](./routines-and-recurrence.md), and every time
> rule is in [`../10-cross-cutting/time.md`](../10-cross-cutting/time.md).
> Implementation is tracked in [#342](https://github.com/justin13888/Sunrise/issues/342).

## Fields

`stime` is the four-kinded `SunriseTime` defined in
[`time.md` §1](../10-cross-cutting/time.md#1-every-stored-time-is-a-sunrisetime).
A 09:00 block and a block at a fixed instant are different commitments, and
flying to another timezone must move one and not the other.

Shared types are defined in
[`overview.md` §Common CDDL types](./overview.md#common-cddl-types).

This is the whole of what a device writes and signs; there is no second, richer Block on the wire:

```cddl
Block = {
    id:           tstr .regexp "blk_[0-9A-HJKMNP-TV-Z]{26}",
    created_at:   timestamp,
    updated_at:   timestamp,
    stream_id?:   entity-ref,                 ; str_ ref; absent = no stream (ADR-0046)
    kind:         BlockKind,                  ; fixed / flexible
    starts_at:    stime,                      ; for a recurring block, the series ANCHOR
    ends_at:      stime,                      ; same kind as starts_at; resolves after it
    title?:       text<256>,                  ; defaults to the bound task's title
    title_track_task: bool,                   ; default false; recompute title from the one bound Task
    tasks:        [* entity-ref],             ; tsk_ refs bound to this Block; OR-set
    occurrence_tasks?: [* [occurrence-key, entity-ref]], ; tsk_ refs bound to one occurrence; OR-set
    rrule?:       RRule,                      ; recurring blocks; see §Recurring blocks
    exceptions?:  { * occurrence-key => BlockException }, ; per-occurrence changes; map of registers
    split_from?:  entity-ref,                 ; blk_ ref of the series this one continues
    location?:    text<128>,                  ; free text; never matched to a Place automatically
    notes?:       NoteBody,
    source?:      BlockSource,
    external_id?: tstr,                       ; the FOREIGN id; .ics export/import only
    deleted:      bool,
    unknown-fields,                           ; see overview.md
}

BlockKind   = "fixed"                         ; never moved by the planner
            / "flexible"                      ; the planner may move it
            / tstr                            ; unknown values preserved, read as "fixed"

BlockSource = "sunrise"                       ; created in Sunrise
            / "import:ics"                    ; imported from a one-shot .ics file
            / tstr                            ; unknown values preserved

BlockException = { cancelled: true }
               / { ? starts_at: stime, ? ends_at: stime, ? title: text<256>,
                   ? location: text<128>, ? notes: NoteBody, unknown-fields }
```

### Fixed and flexible

`kind` says whether the planner may move the block
([ADR-0048](../11-adr/0048-interactive-planner.md)):

- **`fixed`**: a commitment with other people or the world (a meeting, a
  flight). The planner treats it as immovable, and only the user moves it.
  Every block imported from an `.ics` file is `fixed`, and an unknown `kind`
  reads as `fixed`, the safe answer.
- **`flexible`**: time the user reserved for themselves (a focus block). The
  planner may move it within its day to make room. A user-created block is
  `flexible` by default.

A block that has already ended, or is in progress at `now`, is treated as fixed
by the planner whatever its `kind`.

**Migration default for existing rows.** `kind` is additive, so a Block written
before it existed carries no value, and a reader fills one in by the same rule
a new Block gets: an absent `kind` reads as **`flexible`** when `source` is
absent or `sunrise` (a user-created block), and as **`fixed`** when `source` is
`import:ics` (or any other value, the safe answer). `ImportBlock` writes
`source = import:<source>` (`import:ics` for a file import) onto a Block that
holds none, so an imported block reads as `fixed`. A block imported by a build
before it carries no marker and reads as `flexible`; re-importing the same file
recomputes the same id (§`external_id` is not the dedup key) and rewrites it
with `source = import:ics`.

`rrule`, `location`, `notes`, `source` and `external_id` are what
[ADR-0025](../11-adr/0025-integration-account-entity.md) adds, and each answers
a concrete loss: without `rrule` a recurring calendar event has nowhere to put
its rule, without `location` and `notes` an imported event's `LOCATION` and
`DESCRIPTION` have nowhere to land, and without `source` / `external_id` a
foreign id cannot be round-tripped back out. They are additive fields, so a
build that predates them preserves them through `unknown-fields` rather than
dropping them, and `DOC_SCHEMA_FLOOR` does not move. `kind`, `exceptions` and
`split_from` are additive in the same way.

**Status in the tree.** All eight are on the wire and in storage since
`DOC_SCHEMA_V` 24 ([#1147](https://github.com/justin13888/Sunrise/issues/1147)):
`crates/sunrise-domain/src/block.rs#Block` carries them, each absent when
unset, so a block that sets none encodes as it did before them. `BlockKind`
and `BlockSource` are lossless enums, and `Block::effective_kind` applies the
migration default above. Migration 0049 gives each its own `blocks` column.
An op carrying `rrule`, `exceptions` or `split_from` uses the feature
`block.recurrence` (ADR-0045 §7): a build without it keeps them as unknown
fields but would draw a recurring block as its anchor alone, so no series is
written until every device has advertised it. `kind`, `location`, `notes`,
`source` and `external_id` need no feature. `Block::series` hands the series
to `expand_block` (§Recurring blocks). `ImportBlock` marks `source` (above)
and writes `rrule`, `exceptions`, `location`, `notes` and `external_id` from
the imported item (§Importer status); the edit-scope commands are
[#1148](https://github.com/justin13888/Sunrise/issues/1148).
A block created in Sunrise leaves `kind` and `source` absent, which reads as
`flexible`.

Two notes on the shape:

- **`stream_id` is optional** ([ADR-0046](../11-adr/0046-optional-stream.md)).
  A stream-less Block is sealed under the private key domain and drawn in the
  neutral palette colour.
- **There is no `timezone` field.** `SunriseTime` subsumes it — a `zoned`
  bound carries its own IANA zone, and a `floating` or `all_day` bound
  deliberately carries none. A second, Block-level zone would be a third
  answer to a question the bounds already answer, and the three could
  disagree.

### `external_id` is not the dedup key

**Import dedup is by the Block's own id, and adding `external_id` does not
change that.** The importer hashes `(source, uid)` into the Block id, exactly
as a materialized routine occurrence hashes `(routine, occurrence)` into a
Task's. Re-importing the same file therefore computes the same id and updates
the Block already there, which is what makes re-import idempotent **with no
side table to keep in step with the vault** — see
[`../09-integrations/icalendar.md`](../09-integrations/icalendar.md).

`external_id` exists for the opposite direction: to carry a *foreign* id back
out on `.ics` export and to read it on `.ics` import. It serves nothing else;
calendar-integration events are `ExternalEvent`s with their own id, not Blocks.
Wiring dedup to it would replace an id-derivation that cannot drift with a
lookup that can, and would need an index the schema does not have.
ADR-0025 records this as a consequence precisely so that a later reader does
not "simplify" the importer onto the new field.

### Specified but not modelled

The remaining calendar fields. They are **not** on the wire, and a build that
adds them round-trips through this one without loss, because the forward-compat
`unknown-fields` map preserves them verbatim:

```cddl
; Not yet modelled. Landing these is a DOC_SCHEMA_V bump, not a break.
color?:                BlockColor  ; defaults to stream color
travel_time_before_s?: uint        ; seconds, matching the rest of the domain
travel_time_after_s?:  uint
```

### Recurring blocks

A recurring block reuses the routine **series model**
([`routines-and-recurrence.md`](./routines-and-recurrence.md)), and the
expansion is the same Rust function:

- **Anchor.** `starts_at` is the anchor and MUST be `zoned` or `floating`
  ([`time.md` §6](../10-cross-cutting/time.md#6-recurrence-is-expanded-in-civil-space)).
  The occurrence duration is `ends_at − starts_at` in civil terms, so a
  09:00–11:00 block stays 09:00–11:00 on a DST day.
- **Occurrence keys** are the intended civil start (`YYYY-MM-DDTHH:MM`), as for
  routines, and never depend on how a DST gap resolved.
- **Expanded on read, never stored.** `expand_block(block, window, zone)` yields
  the occurrences that intersect a query window. No per-occurrence row is
  written, so a recurring block costs one entity however long it runs.
- **Exceptions** are a map of registers keyed by occurrence key: `cancelled`
  removes one occurrence (iCal `EXDATE`), and an override changes one
  occurrence's time or fields. Two devices changing two different occurrences
  both keep their change.
- **Edit scope** is *this* (writes an exception), *this and future* (splits the
  series: the old block's `rrule.until` ends before the chosen occurrence and a
  new block with `split_from` starts at it) or *all* (edits the series). The
  split block's id is derived from `(series root, split key)`, so two devices
  splitting at the same occurrence converge on one new block.
- **Binding a task** to a recurring block binds it to one occurrence: the
  binding carries the occurrence key, as an element of `occurrence_tasks`.

What is built is the pure half, in `crates/sunrise-domain/src/block/series.rs`:

- `expand_block(series, window, zone)` expands a `BlockSeries` (anchor range,
  rule, exceptions) through `routine_gen::expand`, so a block's keys are a
  routine's for the same rule and anchor. It yields every occurrence that
  intersects the window, including one that starts before it and runs in.
- The anchor and end must both be `zoned` in one zone, or both `floating`,
  with the end after the start (`BlockSeries::validate`). A series with a time
  of a kind this build does not know yields nothing (ADR-0045 §6).
- A block repeats on a calendar. The rule that repeats after completion
  (`FREQ=AFTER_COMPLETION`, ADR-0082) is a routine's, as a block has no
  completion to count from: `BlockSeries::validate` and `ImportBlock` refuse
  it, and an `.ics` event with it imports as its first occurrence with a
  notice. A block that another device stored with one is never refused, since
  that would leave the devices with different vaults. The rule is kept, and
  every reader takes the block as one that does not recur (`Block::recurs`):
  it shows once, at its own times, and is moved, edited, bound and exported as
  a single block.
- An exception applies by key. A cancelled occurrence is not yielded. An
  override of fields only keeps the rule's time. An override that moves the
  occurrence is yielded where it moved to, and a bound it leaves absent keeps
  the rule's. An exception whose key the rule does not produce applies to
  nothing, and `BlockSeries::except` refuses to write one.
- `BlockSeries::split_at(key)` is *this and future*: the ended series' `UNTIL`
  is the last occurrence before `key`, a `COUNT` carries over reduced by the
  occurrences before it, and each half keeps the exceptions on its side. A
  split at the first occurrence leaves no ended series. `split_block_id` derives
  the continuation's id under its own hash domain.

A Block stores its series in `rrule`, `exceptions` and `split_from`, and
`Block::series` reads it off ([#1147](https://github.com/justin13888/Sunrise/issues/1147)).
The core uses it ([#1148](https://github.com/justin13888/Sunrise/issues/1148)):

- `DayBlocks` and `WeekBlocks` (`crates/sunrise-core/src/engine/block.rs#query_blocks_between`)
  expand every live recurring block over the window, one row per occurrence
  with its key in `BlockRow::occurrence_key`, the block read at it by
  `Block::at_occurrence`. So do Upcoming and the block reminders, which read
  the same rows.
- `UpdateBlock` and `DeleteBlock` take the routine `EditScope`. *This* writes
  or cancels one exception (an edit sets only the times and a title), *this
  and future* writes the ended block and the continuation at
  `split_block_id(series root, key)` as one group (ADR-0065 §6), and *all*
  edits the block. At the first occurrence *this and future* is *all*, and
  splitting again at a key edits the continuation already there.
- An edit that moves a series' anchor, of the whole block or of a
  continuation, moves each exception's key by the civil distance the anchor
  moved (`BlockSeries::follow_anchor`, [#1200](https://github.com/justin13888/Sunrise/issues/1200)),
  so a cancelled occurrence stays cancelled and an override keeps applying.
  An override's own times do not move. Where the rule would not produce a
  moved key that it produced before, as when its `BYDAY` holds the weekday
  while the anchor's date moves, the edit is refused. A re-import writes the
  exceptions the file states and moves none. As for occurrence bindings
  below, the move re-keys only the exceptions the moving device holds: one
  another device writes concurrently is not moved, so it applies to nothing
  or the move's write replaces it. Neither is repaired yet.
- The continuation a split writes takes no whole-block task bindings and no
  `source` or `external_id`: a task bound to the whole block stays bound to
  the block it was bound to, and a re-import of the external item writes the
  original block only. Its title is the one the series showed at the split,
  fixed (`title_track_task` off), since it has no task whose title to track.

The macOS calendar draws one chip per occurrence row, keyed by block id and
occurrence key, and asks *this event*, *this and following events* or *all
events* before a move, edit or delete of one, sending the matching scope; a
block that does not recur asks nothing. A drag of one event is planned
(`../08-features/planner.md` §Recurring blocks) and offers all three.
*All events* moves the anchor by as much as the occurrence moved; *this and
following* splits the series there, as above, and moves the continuation by
as much. A fixed block is drawn solid with a pin, a
flexible one dashed. Merging an occurrence is refused, since the tombstone
would take the whole series.

A task is bound to one occurrence
([#1162](https://github.com/justin13888/Sunrise/issues/1162)):

- `Block.occurrence_tasks` is an OR-set of `[occurrence-key, task]` pairs
  beside `tasks`, absent when empty. An op carrying it uses the feature
  `block.occurrence_tasks` (`DOC_SCHEMA_V` 25): a build without it keeps the
  pairs as an unknown field but would show the occurrence with no task.
  `block_tasks` holds both sets, `occurrence_key` empty for a binding to the
  whole block (migration 0051).
- `BindTask` and `UnbindTask` take an optional occurrence key. A recurring
  block requires one to bind; a key the series does not produce is not
  found, a cancelled occurrence is not there to bind, and a key on a one-off
  block is refused. Unbinding with no key removes a binding to the whole
  block, which on a recurring block is one made before occurrence bindings;
  it is refused for a task the block binds only to occurrences, which it
  would leave bound. A client unbinding from an occurrence's row names the
  row's key when the task is bound to that occurrence.
- An occurrence's row lists the tasks bound to the whole block and those
  bound to it (`Block::tasks_at`), and `Task.blocks` names the block once
  however many of its occurrences the task is bound to.
- A split *this and future* carries the bindings at or after the key to the
  continuation and leaves the ones before; with no edit (a delete) they end
  with the occurrences they named. An edit that moves the series' anchor,
  of the whole block, of a continuation or by a re-import, moves each
  binding's key by the same civil distance, so it keeps naming its
  occurrence. Where the rule would not produce a moved key that it
  produced before, as for an exception, an edit is refused
  (`Block::follow_bindings`, [#1275](https://github.com/justin13888/Sunrise/issues/1275));
  a re-import moves the binding anyway, since the file states the series.
  A re-import otherwise keeps every occurrence binding.
- The move re-keys only the bindings the moving device holds. A binding
  another device makes concurrently keeps the key it named before the move,
  which no occurrence of the moved series has: no row lists the task, though
  `Task.blocks` still names the block. Two devices splitting one series at
  the same key with different moves likewise each shift the moved bindings
  by their own distance. Neither is repaired yet.
- Binding to an occurrence lends the series no shadow title: the series'
  title is every occurrence's.

### Importer status

`crates/sunrise-integrations` maps a `VEVENT` onto these fields
([#1149](https://github.com/justin13888/Sunrise/issues/1149)): `RRULE` to
`rrule`, each `EXDATE` to a `cancelled` exception, each `RECURRENCE-ID`
override to an exception holding what it changes, `LOCATION` to `location`,
`DESCRIPTION` to `notes` and the `UID` to `external_id`, while
`(source, uid)` stays the id derivation. `ImportBlock` carries them in its
`ImportedFields` and writes them whole on every import, as it writes the
times and the title. A rule outside the engine subset, a whole-day recurring
event, or a paired device without `block.recurrence` makes the event import
as its first occurrence, and is reported; nothing is silently dropped.
[`../09-integrations/icalendar.md`](../09-integrations/icalendar.md)
§Recurrence holds the mapping's rules.

## Block title

A Block's `title` is a **shadow copy** of the bound task's title at creation/binding time, not a live binding. Subsequent edits to the bound task's title do not propagate to the Block.

- Optional `title_track_task: bool = false`. When true, the Block recomputes its title on read from the bound task's current title. Default false to preserve user-edited Block titles.
- Multi-task Blocks (N ≥ 2) ignore `title_track_task` and require an explicit `title`.

## Symmetry with `Task.blocks`

Binding is **one** op, not two. The `block_tasks` index is the only writer of
the relation, and `Task.blocks` is derived from it on read — the same shape
`Task.blocked_by` already has against `task_blockers`.

Two ops would mean the Block's `tasks` set and the Task's `blocks` set are
separate LWW registers on separate entities. A concurrent edit of the Task on
another device would then win the Task's register and silently drop the
binding, leaving the Block still claiming a Task that no longer claims it back.
Deriving makes "Bound Task's `blocks` field updates symmetrically" true by
construction instead of by repair.

A binding may name a Task this replica has not materialized yet — ops arrive
out of order — so `block_tasks` carries no foreign key on `task_id`. The
binding is a fact; the Task turns up later.

## Why Blocks aren't Tasks

We tried collapsing Block into Task. It caused:

- A "task" with `starts_at` + `ends_at` made the data model murky (two completion semantics: "ran the block" vs. "did the work").
- Calendar imports flooded the task list.

Decision: keep them distinct. A Block can *bind* one-or-more Tasks; completing a bound Task is what matters for productivity, not "completing" a Block.

## Lifecycle

- **Create.** From Today/calendar UI, or by drag-from-Task onto calendar grid.
- **Bind.** Add a Task. Bound Task's `blocks` field updates symmetrically.
- **Complete bound tasks.** When all bound tasks are done before `ends_at`, UI offers to shrink the block.
- **Run / no-show.** No "ran the block" state. We trust the user.
- **Move.** A drag goes through the planner's preview and commit
  ([ADR-0048](../11-adr/0048-interactive-planner.md)), which writes
  `starts_at`/`ends_at` on the dragged block and on any `flexible` block it had
  to move. On a recurring block the drag asks for an edit scope.

## Calendar integration

Calendar integrations read and write
([ADR-0071](../11-adr/0071-calendar-read-write-through-synced-intents.md),
specified in [`../09-integrations/overview.md`](../09-integrations/overview.md)),
and they never produce Blocks:

- An event fetched from Google Calendar, Microsoft Graph or CalDAV becomes an
  **`ExternalEvent`**, a separate entity. A recurring event is one series with its
  overrides, under a deterministic id, so two devices fetching it converge on one
  entity.
- The planner treats every `ExternalEvent` as fixed
  ([ADR-0048](../11-adr/0048-interactive-planner.md)), and the calendar view
  draws it beside the user's Blocks. A user edit reaches the provider as a synced
  intent.
- A Block reaches a provider only when the user publishes it. Publishing creates
  a separate `BlockPublication`, not an `external_id`, is busy-only by default, and
  leaves the Block as the source of truth. There is no `import:gcal` source.

The only calendar path that writes Blocks is the one-shot `.ics` file import
([`../09-integrations/icalendar.md`](../09-integrations/icalendar.md)), which is
what `source` and `external_id` serve. Not built; ranked on the roadmap
([`../roadmap.md`](../roadmap.md)).

## Merge mapping

Per [ADR-0044](../11-adr/0044-per-field-ops.md): every scalar field is a
per-field LWW register on `(hlc, device_id, seq)`; `tasks` and `occurrence_tasks` are
add/remove OR-sets; `exceptions` is a map of registers, one per occurrence key. A
`core.field_ops` vault merges every field this way: an edit of one
occurrence's exception writes that key alone, and dropping one writes a
tombstone for it. A legacy vault
merges the whole Block as one full-state unit, so a concurrent bind on one
device and unbind on another resolves by timestamp there.

The `block_tasks` projection is the sole writer of the binding relation and
`Task.blocks` is derived from it, so the two never disagree — see §Symmetry
with `Task.blocks`.

## Conflicts

When two devices schedule overlapping Blocks for the same task, both Blocks coexist. UI surfaces the conflict; user resolves manually. We do *not* auto-merge or auto-delete a Block.

Overlap is decided by resolving both blocks' bounds in the reader's zone
([`time.md` §2](../10-cross-cutting/time.md#2-comparisons-resolve-through-the-readers-zone-never-through-index_ms)),
never on the storage index key, and recurring blocks overlap per occurrence.
`overlaps` resolves both bounds in the reader's zone
(`crates/sunrise-domain/src/block/conflict.rs#overlaps`), and reports each
side's effective kind, so the planner can tell which side it may move.
A block with a bound this build cannot place (an unknown time kind with no
`at` instant, or the 9999-01-01 instant a client mirror shows it as) conflicts
with nothing, and loses a merge's union to the other block's bound.

The Calendar view shades the overlap region and shows a "Resolve" overflow menu with three actions:

- **Keep both** — no-op; closes the menu.
- **Merge** — combines the two Blocks into one with the union time range and concatenated tasks. Mechanically: create the union and tombstone the two original Blocks, as one command, `Command::MergeBlocks` (`crates/sunrise-core/src/engine/block.rs#merge_blocks`). The three writes are one group ([ADR-0065](../11-adr/0065-copy-on-write-entity-versions.md) §6, D13): the writer folds them in one transaction, and a peer holds each until it has all three, so no device shows the union beside an original, or the originals gone with no union.
- **Adjust times** — opens a side-by-side editor for both Blocks.
