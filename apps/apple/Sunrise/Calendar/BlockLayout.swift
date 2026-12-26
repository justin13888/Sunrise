import Foundation

/// One block, placed on the grid.
///
/// The times are already resolved to instants — by `timeValueMs`, which is the
/// domain deciding what each of the four `SunriseTime` kinds means on this
/// device. Nothing below re-reads the kind, and that is the point: layout is
/// arithmetic on two numbers, and the moment it started branching on "is this
/// floating" it would be a second implementation of the thing the seam exists
/// to own.
struct PlacedBlock: Equatable, Identifiable {
    let row: BlockGridRow
    /// Resolved start, epoch ms.
    let startMs: Int64
    /// Resolved end, epoch ms.
    let endMs: Int64
    /// Where the two are drawn down the column.
    let clock: ClockBounds
    /// Which lane this block sits in, among the blocks and tasks it overlaps.
    let lane: Int
    /// How many lanes that run of overlapping blocks and tasks needs.
    let laneCount: Int

    /// The row's grid key: one event of a repeating block is its own chip,
    /// and a weekly block on a week grid would otherwise be seven chips with
    /// one identity.
    var id: String { row.gridKey }

    /// The block this chip draws, or draws one event of.
    var blockId: EntityRef { row.block.id }
}

/// One timed task, placed on the grid: a task whose `planned_at` is a time
/// (`docs/08-features/planner.md` §`PlanIntent`), drawn among the blocks and
/// sharing the column's width only with what is on at the same time.
///
/// Its span is the slot the planner gives it: from `planned_at`, as long as
/// its estimate, or the `planner.default_task_duration_s` preference when it
/// has none. Resolved to instants by `timeValueMs`, as a block is.
struct PlacedTask: Equatable, Identifiable {
    let task: TaskItem
    /// Resolved start, epoch ms, clamped to the column.
    let startMs: Int64
    /// Resolved end, epoch ms, clamped to the column.
    let endMs: Int64
    /// Where the two are drawn down the column.
    let clock: ClockBounds
    /// Which lane it sits in, among the blocks and tasks it overlaps.
    let lane: Int
    /// How many lanes that run of overlapping blocks and tasks needs.
    let laneCount: Int

    var id: EntityRef { task.id }
}

/// One day's column, ruled by the clock: 9:00 is at one height on every day,
/// the two a year the clocks change included. What that does to the hour they
/// skip or repeat, and which moment a place on the column is, are the core's
/// (`sunrise_client_core::calendar::clock`).
struct DayClock: Equatable {
    let fromMs: Int64
    let toMs: Int64
    let timeZone: String

    private var day: BlockBounds { BlockBounds(startMs: fromMs, endMs: toMs) }

    /// Where `[startMs, endMs)` is drawn, clamped to the column.
    func place(startMs: Int64, endMs: Int64) -> ClockBounds {
        (try? clockBounds(range: BlockBounds(startMs: startMs, endMs: endMs), day: day, tz: timeZone))
            ?? ClockBounds(topMs: 0, bottomMs: 0)
    }

    /// The hours the clocks skip or repeat on this day.
    var changes: [ClockChangeItem] { (try? clockChanges(day: day, tz: timeZone)) ?? [] }

    /// The block a drag between two heights draws, snapped.
    func drawn(from: Int64, to: Int64, snapMinutes: Int) -> GridSpan? {
        (try? drawnBlockBounds(
            fromClockMs: from, toClockMs: to, minutes: Int64(snapMinutes), dayStartMs: fromMs, tz: timeZone
        )).map { GridSpan(startMs: $0.startMs, endMs: $0.endMs) }
    }

    /// When a task dropped at the height `clockMs` starts, snapped.
    func dropped(at clockMs: Int64, snapMinutes: Int) -> Int64 {
        (try? droppedTaskStart(
            clockMs: clockMs, minutes: Int64(snapMinutes), dayStartMs: fromMs, tz: timeZone
        )) ?? fromMs
    }

    /// The moment the edge a drag holds is over once `item` has been dragged
    /// `delta` down the clock, snapped: its start, or its end for a resize.
    func dragged(_ mode: BlockDragMode, _ item: GridSpan, by delta: Int64, snapMinutes: Int) -> Int64 {
        (try? draggedBlockEdge(
            gesture: mode == .move ? .move : .resizeEnd,
            bounds: BlockBounds(startMs: item.startMs, endMs: item.endMs),
            deltaClockMs: delta,
            minutes: Int64(snapMinutes),
            dayStartMs: fromMs,
            tz: timeZone
        )) ?? (mode == .move ? item.startMs : item.endMs)
    }
}

/// A lane as a day column draws it: how far in, and how wide.
///
/// Blocks, tasks and a plan's ghosts all take their place from here, on the
/// calendar and on Upcoming's week grid, so an item the core gave a lane of
/// its own is as wide as the column on both.
struct LaneFrame: Equatable {
    /// From the column's leading edge, in points.
    let x: CGFloat
    let width: CGFloat

    /// The narrowest a chip is drawn while the column has room for it.
    static let narrowest: CGFloat = 24
    /// The space left either side of a chip, so two lanes do not touch.
    static let gutter: CGFloat = 1

    /// Lane `lane` of `count` in a column `columnWidth` wide. Lanes share the
    /// width evenly; where an even share is under ``narrowest`` they overlap
    /// one another instead, and the last still ends at the column's edge
    /// rather than on the next day.
    init(lane: Int, of count: Int, columnWidth: CGFloat) {
        let count = max(1, count)
        let share = min(columnWidth, max(Self.narrowest, columnWidth / CGFloat(count)))
        let step = count > 1 ? (columnWidth - share) / CGFloat(count - 1) : 0
        x = step * CGFloat(lane) + Self.gutter
        width = max(0, share - 2 * Self.gutter)
    }
}

/// Everything timed on one day's column, in one set of lanes.
struct DayLayout: Equatable {
    let blocks: [PlacedBlock]
    let tasks: [PlacedTask]
    /// What the plan on screen moves, where the drop would leave it.
    var ghosts: [PlacedGhost] = []
}

/// A shaded conflict region, placed on the grid.
struct PlacedConflict: Equatable, Identifiable {
    let conflict: BlockConflict
    /// Stable across a refresh: a conflict is the pair, whichever order the
    /// grid happens to hold them in.
    var id: String { "\(conflict.a)|\(conflict.b)" }
}

/// Where blocks and timed tasks go on a time grid.
///
/// The lanes are the core's (`placeOnGrid`): what overlaps what, who shares
/// the width, and that an item running past midnight is clamped to the day it
/// is drawn on. This resolves each item to instants, asks once for the whole
/// column, and hands each answer back to the row or the task it is about.
enum BlockLayout {
    /// Place `rows` and `tasks` together on a column covering `[fromMs, toMs)`.
    static func layOut(
        rows: [BlockGridRow],
        tasks: [UpcomingEvent],
        fromMs: Int64,
        toMs: Int64,
        timeZone: String
    ) -> DayLayout {
        layOut(rows: rows, tasks: tasks, extra: [], fromMs: fromMs, toMs: toMs, timeZone: timeZone).layout
    }

    /// Place `rows` alone, where a caller has only blocks.
    static func place(
        rows: [BlockGridRow],
        fromMs: Int64,
        toMs: Int64,
        timeZone: String
    ) -> [PlacedBlock] {
        layOut(rows: rows, tasks: [], fromMs: fromMs, toMs: toMs, timeZone: timeZone).blocks
    }

    /// The column with the plan on screen applied to it, as the drop would
    /// leave it: what the plan does not move makes room for what it does, and
    /// each ghost takes the lane its item will have.
    ///
    /// What the plan moves keeps the place it has now, faded by the view, so
    /// a drag's chip does not change width under the pointer. `moving` holds
    /// their ids.
    static func preview(
        _ current: DayLayout,
        ghosts: [PlanGhost],
        moving: Set<String>,
        fromMs: Int64,
        toMs: Int64,
        timeZone: String
    ) -> DayLayout {
        guard !ghosts.isEmpty else { return current }
        let staying = layOut(
            rows: current.blocks.filter { !moving.contains($0.id) }.map(\.row),
            tasks: current.tasks
                .filter { !moving.contains($0.id) }
                .map { UpcomingEvent(task: $0.task, startMs: $0.startMs, endMs: $0.endMs) },
            extra: ghosts.compactMap { ghost in
                ghost.after.map {
                    GridSpanItem(key: ghost.laneKey, startMs: $0.startMs, endMs: $0.endMs)
                }
            },
            fromMs: fromMs,
            toMs: toMs,
            timeZone: timeZone
        )
        return DayLayout(
            blocks: staying.layout.blocks + current.blocks.filter { moving.contains($0.id) },
            tasks: staying.layout.tasks + current.tasks.filter { moving.contains($0.id) },
            ghosts: ghosts.map { ghost in
                PlacedGhost(
                    ghost: ghost,
                    before: current.lane(of: ghost),
                    after: staying.extra[ghost.laneKey] ?? GridLane()
                )
            }
        )
    }

    /// One call for the whole column. `extra` is what has a span and no chip,
    /// a plan's ghosts, whose lanes come back by key.
    private static func layOut(
        rows: [BlockGridRow],
        tasks: [UpcomingEvent],
        extra: [GridSpanItem],
        fromMs: Int64,
        toMs: Int64,
        timeZone: String
    ) -> (layout: DayLayout, extra: [String: GridLane]) {
        let blocks = Dictionary(rows.map { (Self.key(block: $0.gridKey), $0) }) { first, _ in first }
        let timed = Dictionary(tasks.map { (Self.key(task: $0.id), $0.task) }) { first, _ in first }
        let spans = blocks.map { key, row in
            GridSpanItem(
                key: key,
                startMs: timeValueMs(value: row.block.startsAt, tz: timeZone),
                endMs: timeValueMs(value: row.block.endsAt, tz: timeZone)
            )
        } + tasks.map { GridSpanItem(key: Self.key(task: $0.id), startMs: $0.startMs, endMs: $0.endMs) }
        var placed = (blocks: [PlacedBlock](), tasks: [PlacedTask](), extra: [String: GridLane]())
        let day = BlockBounds(startMs: fromMs, endMs: toMs)
        for place in (try? placeOnGrid(spans: spans + extra, day: day, tz: timeZone)) ?? [] {
            let (lane, count) = (Int(place.lane), Int(place.laneCount))
            if let row = blocks[place.key] {
                placed.blocks.append(PlacedBlock(
                    row: row, startMs: place.startMs, endMs: place.endMs, clock: place.clock,
                    lane: lane, laneCount: count
                ))
            } else if let task = timed[place.key] {
                placed.tasks.append(PlacedTask(
                    task: task, startMs: place.startMs, endMs: place.endMs, clock: place.clock,
                    lane: lane, laneCount: count
                ))
            } else {
                placed.extra[place.key] = GridLane(lane: lane, count: count)
            }
        }
        return (DayLayout(blocks: placed.blocks, tasks: placed.tasks), placed.extra)
    }

    /// A block's and a task's keys on the grid. Two that start together are
    /// ordered by them, so a block takes the leading lane.
    static func key(block gridKey: String) -> String { "block/\(gridKey)" }
    static func key(task id: EntityRef) -> String { "task/\(id)" }

    /// The timed tasks among `tasks` with the span each is drawn for.
    static func timed(_ tasks: [TaskItem], defaultDurationS: UInt32, timeZone: String) -> [UpcomingEvent] {
        tasks.compactMap { task in
            taskSpan(of: task, defaultDurationS: defaultDurationS, timeZone: timeZone)
                .map { UpcomingEvent(task: task, startMs: $0.startMs, endMs: $0.endMs) }
        }
    }

    /// The span `task` is drawn for: from the time it is planned for, as long
    /// as its estimate, or `defaultDurationS` — the
    /// `planner.default_task_duration_s` preference, the same slot the
    /// planner moves it in. `nil` for a task with no time of day, which has no
    /// place on a time grid.
    static func taskSpan(of task: TaskItem, defaultDurationS: UInt32, timeZone: String) -> GridSpan? {
        guard let start = timedStartMs(of: task, timeZone: timeZone) else { return nil }
        let seconds = task.estimatedDurationS.flatMap { $0 > 0 ? $0 : nil } ?? UInt64(defaultDurationS)
        // Capped as the planner caps the slot it moves the task in; a column
        // is a day, and the part on it is clamped to it.
        return GridSpan(startMs: start, endMs: start + Int64(min(max(1, seconds), maxTaskLengthS)) * 1000)
    }

    /// The longest a task is drawn: seven days, the cap the planner puts on
    /// a task's slot (`crates/sunrise-domain/src/planner/world.rs`), so the
    /// grid draws the span a planned move works with. The grid reads tasks
    /// this far back for the same reason (`CalendarModel.timedTasks()`).
    static let maxTaskLengthS: UInt64 = 7 * 86_400

    /// Every task an Upcoming report plans for a time of day, once each: a
    /// task is listed under one day, but the report's days and the grid's
    /// need not be the same days.
    static func timedTasks(in report: UpcomingReport, timeZone: String) -> [TaskItem] {
        var seen = Set<EntityRef>()
        return report.days
            .flatMap(\.planned)
            .filter { timedStartMs(of: $0, timeZone: timeZone) != nil && seen.insert($0.id).inserted }
    }

    /// When `task` is planned for, as an instant, when that is a time of day:
    /// `nil` for no plan, an all-day plan, or a kind this build cannot read.
    static func timedStartMs(of task: TaskItem, timeZone: String) -> Int64? {
        switch task.scheduledAt {
        case nil, .allDay?, .unknown?: nil
        case let value?: timeValueMs(value: value, tz: timeZone)
        }
    }

    /// The conflicts that fall inside `[fromMs, toMs)`, clamped to it.
    ///
    /// The conflicts themselves come from `blockConflicts`, which is the
    /// domain's answer to what overlapping means — including that back-to-back
    /// blocks do not.
    static func shade(
        conflicts: [BlockConflict],
        fromMs: Int64,
        toMs: Int64
    ) -> [PlacedConflict] {
        conflicts
            .filter { $0.toMs > fromMs && $0.fromMs < toMs }
            .map { PlacedConflict(conflict: $0) }
    }
}

/// Which end of a block a drag is holding.
enum BlockDragMode: Equatable, Sendable {
    /// Both ends together — the block keeps its length and changes when it is.
    case move
    /// The bottom edge only — the block keeps its start and changes how long
    /// it is.
    case resizeEnd
}

/// A stretch of one day column, epoch ms, half-open.
struct GridSpan: Equatable, Sendable {
    let startMs: Int64
    let endMs: Int64
}

/// One item a previewed plan moves, as a day column draws it: a ghost where
/// it goes and a faint outline where it was (`docs/08-features/planner.md`
/// §Client contract).
///
/// Every position here is the core's. The client resolves the diff's
/// `TimeValue`s to instants through `timeValueMs`, the same seam the grid
/// draws blocks with, and clamps them to the column; it decides nothing.
struct PlanGhost: Equatable, Identifiable {
    let item: EntityRef
    let role: MoveRole
    /// Where it was, on this column; `nil` when that was another day, a
    /// day with no time, or nowhere.
    let before: GridSpan?
    /// Where it goes, on this column; `nil` likewise.
    let after: GridSpan?
    /// The worst violation naming it after the move, if any.
    let severity: PlanSeverity?

    var id: EntityRef { item }

    /// Whether the item is a task rather than a block.
    var isTask: Bool { !DropPayload.taskIDs([item]).isEmpty }

    /// The key its item takes on the grid.
    var laneKey: String { isTask ? BlockLayout.key(task: item) : BlockLayout.key(block: item) }
}

/// A lane, and how many share the width with it. One of one is the whole
/// column.
struct GridLane: Equatable {
    var lane = 0
    var count = 1
}

/// A ghost with the lanes its two outlines take: `before` where the item is
/// drawn now, `after` where the drop would draw it.
struct PlacedGhost: Equatable, Identifiable {
    let ghost: PlanGhost
    let before: GridLane
    let after: GridLane
    var id: EntityRef { ghost.id }
}

extension DayLayout {
    /// The lane the item `ghost` moves is drawn in now. A repeating block has
    /// an event a day, so the one on this column is the one meant.
    func lane(of ghost: PlanGhost) -> GridLane {
        if ghost.isTask {
            return tasks.first { $0.id == ghost.item }.map { GridLane(lane: $0.lane, count: $0.laneCount) }
                ?? GridLane()
        }
        let same = blocks.filter { $0.blockId == ghost.item }
        return (same.first { $0.startMs == ghost.before?.startMs } ?? same.first)
            .map { GridLane(lane: $0.lane, count: $0.laneCount) } ?? GridLane()
    }
}

/// A previewed plan, laid out for the grid and put into words.
enum PlanGhosts {
    /// The ghosts of `diff` that touch the column `[fromMs, toMs)`: each
    /// move whose old or new slot overlaps it.
    static func place(
        diff: PlanDiffItem,
        fromMs: Int64,
        toMs: Int64,
        timeZone: String
    ) -> [PlanGhost] {
        func onColumn(_ position: PlanPositionItem) -> GridSpan? {
            guard case let .slot(start, end) = position else { return nil }
            let from = timeValueMs(value: start, tz: timeZone)
            let to = timeValueMs(value: end, tz: timeZone)
            guard to > fromMs, from < toMs else { return nil }
            return GridSpan(startMs: max(from, fromMs), endMs: min(to, toMs))
        }
        return diff.moves.compactMap { move in
            let before = onColumn(move.before)
            let after = onColumn(move.after)
            guard before != nil || after != nil else { return nil }
            return PlanGhost(
                item: move.item,
                role: move.role,
                before: before,
                after: after,
                severity: severity(of: move.item, in: diff)
            )
        }
    }

    /// The worst violation on `item` after the diff. The core orders
    /// violations most severe first, so the first one naming it is the one.
    static func severity(of item: EntityRef, in diff: PlanDiffItem) -> PlanSeverity? {
        diff.violations.first { $0.item == item }?.severity
    }

    /// The line under a drag: "Moves 3 · 1 unscheduled · misses its hard
    /// deadline", or that the drop would be refused. The rule named is the
    /// worst one the drop introduces; one already there before it is not
    /// news about this drop. A search that stopped early says so.
    static func summary(of diff: PlanDiffItem) -> String {
        guard diff.committable else { return L10n.Calendar.planRefused }
        var parts = [L10n.Calendar.planMoves(count: diff.moves.count)]
        if !diff.unscheduled.isEmpty {
            parts.append(L10n.Calendar.planUnscheduled(count: diff.unscheduled.count))
        }
        if let worst = diff.violations.first(where: { $0.introduced && $0.severity != .info }) {
            parts.append(words(for: worst.rule))
        }
        let line = parts.joined(separator: " · ")
        return diff.truncated ? L10n.Calendar.planSearchStopped(summary: line) : line
    }

    /// A rule, as the summary line says it. A table rather than a `switch`
    /// so each rule is one row; a rule a newer core adds and this build has
    /// no words for reads as "not a time this block can have".
    static func words(for rule: PlanRule) -> String {
        let words: [PlanRule: String] = [
            .overlapsFixed: L10n.Calendar.planRuleOverlapsFixed,
            .overlaps: L10n.Calendar.planRuleOverlaps,
            .afterHardDeadline: L10n.Calendar.planRuleAfterHardDeadline,
            .afterTarget: L10n.Calendar.planRuleAfterTarget,
            .beforeBlocker: L10n.Calendar.planRuleBeforeBlocker,
            .outsideTimeOfDay: L10n.Calendar.planRuleOutsideTimeOfDay,
            .wrongDayOfWeek: L10n.Calendar.planRuleWrongDayOfWeek,
            .outsideDateRange: L10n.Calendar.planRuleOutsideDateRange,
            .outsideDay: L10n.Calendar.planRuleOutsideDay,
            .inPast: L10n.Calendar.planRuleInPast
        ]
        return words[rule] ?? L10n.Calendar.planRuleInvalid
    }
}

/// The one-in-flight rule for previews (`docs/08-features/planner.md`
/// §Client contract): at most one `plan_preview` call runs at a time, a newer
/// position replaces the one queued behind it, and a result for a position
/// that has since been superseded is dropped rather than drawn.
///
/// Pure, so the rule is tested without a vault or a clock. The caller sends
/// what ``request(_:)`` and ``finished()`` hand back, and draws a result only
/// when ``finished()`` says it is current.
struct PlanPreviewPump<Intent> {
    private(set) var inFlight = false
    private(set) var queued: Intent?

    /// A new snapped position. Returns the intent to send now, or `nil` when
    /// one is already in flight, in which case this one waits behind it in
    /// place of any older one.
    mutating func request(_ intent: Intent) -> Intent? {
        guard inFlight else {
            inFlight = true
            return intent
        }
        queued = intent
        return nil
    }

    /// The call in flight returned. `current` is whether its result is still
    /// the newest position (nothing queued behind it); `next` is the queued
    /// position to send now, if there is one.
    mutating func finished() -> (current: Bool, next: Intent?) {
        guard let next = queued else {
            inFlight = false
            return (true, nil)
        }
        queued = nil
        return (false, next)
    }

    /// The gesture ended. Anything queued is dropped; a call still in flight
    /// finishes, and its result is not drawn, because the caller's gesture
    /// generation moved on.
    mutating func reset() {
        queued = nil
    }
}
