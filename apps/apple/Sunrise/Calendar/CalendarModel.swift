import Foundation

/// Day or week. The two queries behind them differ, so this is not a display
/// toggle over one result set.
enum CalendarSpan: String, CaseIterable, Identifiable {
    case day
    case week

    var id: Self { self }
    var title: String { self == .day ? L10n.Calendar.spanDay : L10n.Calendar.spanWeek }
    /// How many civil days the grid draws.
    var dayCount: Int { self == .day ? 1 : 7 }
    /// The span as the core names it.
    var grid: CalendarGridSpan { self == .day ? .day : .week }
}

/// How a newly drawn block records its time.
///
/// The four `SunriseTime` kinds are the reason this picker exists rather than
/// a default nobody can see. `docs/02-domain/time-blocks.md` is explicit: a
/// 09:00 block and a block at a fixed instant are different commitments, and
/// flying to another timezone must move one and not the other. A calendar that
/// silently picked one for you would be deciding which of your meetings move.
enum BlockTimeKind: String, CaseIterable, Identifiable {
    /// 09:00 in this device's zone, named. Travels with the place.
    case zoned
    /// 09:00 wherever you are. Travels with you.
    case floating
    /// A fixed point on the timeline. Moves for nobody.
    case instant

    var id: Self { self }

    var title: String {
        switch self {
        case .zoned: L10n.Calendar.kindZoned
        case .floating: L10n.Calendar.kindFloating
        case .instant: L10n.Calendar.kindInstant
        }
    }

    var explanation: String {
        switch self {
        case .zoned: L10n.Calendar.kindZonedExplanation
        case .floating: L10n.Calendar.kindFloatingExplanation
        case .instant: L10n.Calendar.kindInstantExplanation
        }
    }
}

/// The calendar grid: day and week time-blocking.
///
/// One query per span (`DayBlocks` / `WeekBlocks`) and one call to
/// `blockConflicts` on the result. The overlap rule, the merge, the days a
/// week holds and the lanes are the core's: two clients must not answer them
/// differently.
///
/// Beside the blocks it draws the open tasks planned for a time of day, read
/// through `Upcoming` (``timedTasks()``): a task dropped on the grid is
/// planned there, not turned into a block (``CalendarPlanner``).
@MainActor
@Observable
final class CalendarModel {
    var span: CalendarSpan = .day {
        didSet { Task { await refresh() } }
    }

    /// Minutes a drag snaps to. `interaction-patterns.md` sets the default and
    /// the choices.
    var snapMinutes = 15
    static let snapChoices = [5, 10, 15, 30, 60]

    /// Any instant inside the day or week on screen. Not "the start of": the
    /// two queries take an instant and resolve the boundary themselves, so the
    /// grid never has to agree with the core about when a week begins.
    private(set) var anchorMs: UInt64 = 0
    private(set) var rows: [BlockGridRow] = []
    /// The open tasks planned for a time of day in or around the window,
    /// drawn apart from blocks (``placedTasks(dayOffset:)``).
    private(set) var tasks: [TaskItem] = []
    private(set) var conflicts: [BlockConflict] = []
    private(set) var names = NameBook()
    private(set) var nowMs: UInt64 = 0
    private(set) var timeZone: String = TimeZone.current.identifier
    private(set) var errorMessage: String?
    /// Set after a Resolve action, so the grid can say what it did.
    private(set) var note: String?

    /// What ``days`` was last asked for, and the answer: every chip on the
    /// grid asks where its day starts.
    private struct DaysKey: Equatable {
        let anchorMs: UInt64
        let span: CalendarSpan
        let weekStart: Weekday
        let zone: String
    }
    @ObservationIgnored private var drawnDays: (key: DaysKey, days: [CalendarDayBounds])?

    /// The clock and zone the grid was last read under, which decide where
    /// ``anchorMs`` belongs once either has moved (``refresh()``).
    @ObservationIgnored private var readAt: (ms: UInt64, zone: String)?

    /// The grid's drags, planned by the core: see ``CalendarPlanner``.
    @ObservationIgnored let planner: CalendarPlanner
    /// Week start, home zone and the length of a task with no estimate: the
    /// settings every other screen reads too.
    let time: TimePreferences

    private let bridge: CoreBridge
    /// What the clock and the device's zone say now. The core's clock and the
    /// OS's zone; a test's own, to have a day turn or a device travel.
    private let readClock: () async -> (ms: UInt64, zone: String)

    init(
        bridge: CoreBridge,
        time: TimePreferences? = nil,
        readClock: (() async -> (ms: UInt64, zone: String))? = nil
    ) {
        self.bridge = bridge
        self.readClock = readClock ?? { (await bridge.nowMs(), TimeZone.current.identifier) }
        self.time = time ?? TimePreferences(bridge: bridge)
        planner = CalendarPlanner(bridge: bridge)
        planner.afterWrite = { [weak self] in await self?.refresh() }
    }

    // MARK: - Reading

    func refresh() async {
        await time.refresh()
        let (now, zone) = await readClock()
        followClock(to: now, zone: zone)
        (nowMs, timeZone) = (now, zone)
        names = await NameBook.load(from: bridge)
        do {
            let query: CoreQuery = span == .day
                ? .dayBlocks(dayMs: anchorMs)
                : .weekBlocks(weekMs: anchorMs)
            guard case let .blocks(rows) = try await bridge.query(query) else {
                self.rows = []
                tasks = []
                conflicts = []
                return
            }
            self.rows = rows
            // The domain's answer, not a comparison written here, resolved in
            // the zone the grid draws in.
            conflicts = blockConflicts(rows: rows, tz: timeZone)
            tasks = try await timedTasks()
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Follow the change stream. A lagged batch and a complete one get the same
    /// full re-query: the ids in an incomplete batch are not the whole story,
    /// and a grid that patched only the named blocks would be right until the
    /// first sync burst and silently wrong after it.
    func follow() async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    /// Carry the anchor over a clock or a zone that has moved since the last
    /// read: a grid left on today is on the new today, and one turned to
    /// another date keeps that date in the new zone.
    private func followClock(to now: UInt64, zone: String) {
        defer { readAt = (now, zone) }
        guard anchorMs != 0 else {
            anchorMs = now
            return
        }
        guard let readAt, let moved = try? followCalendarAnchor(
            anchorMs: Int64(anchorMs),
            thenMs: Int64(readAt.ms),
            thenTz: readAt.zone,
            nowMs: Int64(now),
            tz: zone
        ) else { return }
        anchorMs = UInt64(max(0, moved))
    }

    // MARK: - Navigating

    /// Move by whole spans, in civil days, so a week that contains a DST
    /// change is still seven days rather than 167 hours.
    func step(_ direction: Int) async {
        let moved = try? calendarStep(
            anchorMs: Int64(anchorMs), span: span.grid, direction: Int32(direction), tz: timeZone
        )
        anchorMs = UInt64(max(0, moved ?? Int64(anchorMs)))
        await refresh()
    }

    func goToToday() async {
        anchorMs = await readClock().ms
        await refresh()
    }

    /// Move the grid onto the day a block is on, and hand the row back.
    ///
    /// What a `sunrise://entity/<blk_…>` link needs, which is the link every
    /// block reminder carries (`ReminderPlan/notification(for:timeZone:)`).
    /// Opening the calendar on **today** when the block is on Thursday would
    /// land somewhere plausible and wrong.
    ///
    /// `nil` when the vault has no such block — deleted elsewhere, or an id
    /// from another vault — and the grid then stays where it was, which
    /// `docs/07-clients/interaction-patterns.md` asks for: "A link naming an
    /// entity that does not exist resolves to the nearest sensible screen
    /// rather than an error dialog."
    func reveal(_ block: EntityRef) async -> BlockGridRow? {
        guard case let .blocks(rows)? = try? await bridge.query(.entityById(id: block)),
              let row = rows.first else { return nil }
        // The start resolved through the same seam the grid draws with, so a
        // floating block lands on the day this device reads it as.
        let start = timeValueMs(value: row.block.startsAt, tz: timeZone)
        anchorMs = UInt64(max(0, start))
        await refresh()
        return self.row(block)
    }

    // MARK: - The grid's geometry

    /// Start of the first civil day the grid draws, epoch ms.
    var windowStartMs: Int64 {
        dayStartMs(offset: 0)
    }

    /// End of the last civil day, epoch ms.
    var windowEndMs: Int64 {
        dayStartMs(offset: span.dayCount)
    }

    /// The civil days on the grid, each from its first instant to the next
    /// day's. The core's, on the `week_start` preference `Query::WeekBlocks`
    /// reads (`docs/10-cross-cutting/time.md` §4), so columns and blocks agree.
    var days: [CalendarDayBounds] {
        let key = DaysKey(anchorMs: anchorMs, span: span, weekStart: time.settings.weekStart, zone: timeZone)
        if let held = drawnDays, held.key == key { return held.days }
        let days = (try? calendarDays(
            anchorMs: Int64(anchorMs), span: span.grid, weekStart: key.weekStart, tz: timeZone
        )) ?? []
        drawnDays = (key, days)
        return days
    }

    /// Start of the `offset`-th day of the grid; at ``CalendarSpan/dayCount``,
    /// the end of its last.
    func dayStartMs(offset: Int) -> Int64 {
        let days = days
        guard !days.isEmpty else { return Int64(anchorMs) }
        return days.indices.contains(offset) ? days[offset].startMs : days[days.count - 1].endMs
    }

    /// The open tasks planned for a time of day that the window can draw,
    /// read through `Query::Upcoming`, the core's fold of which open task is
    /// planned for which day. Its days start at "now", so it is asked from a
    /// day (a planner day can start early) plus the longest drawn task before
    /// the window, which finds a task that still runs into it, over 14 or 30
    /// days, the first spans reaching past the window (``placedTasks(dayOffset:)``).
    private func timedTasks() async throws -> [TaskItem] {
        let back = 86_400_000 + Int64(BlockLayout.maxTaskLengthS) * 1000
        let from = UInt64(max(0, windowStartMs - back))
        let query = CoreQuery.upcoming(nowMs: from, spanDays: span == .day ? 14 : 30, contexts: [])
        guard case let .upcoming(report) = try await bridge.query(query) else { return [] }
        return BlockLayout.timedTasks(in: report, timeZone: timeZone)
    }

    /// Everything timed on the `offset`-th day, in one set of lanes, with the
    /// plan on screen drawn into it (``BlockLayout/preview(_:ghosts:moving:fromMs:toMs:timeZone:)``).
    func layout(dayOffset: Int) -> DayLayout {
        let (from, to) = (dayStartMs(offset: dayOffset), dayStartMs(offset: dayOffset + 1))
        let current = BlockLayout.layOut(
            rows: rows,
            tasks: BlockLayout.timed(
                tasks, defaultDurationS: time.settings.defaultTaskDurationS, timeZone: timeZone
            ),
            fromMs: from,
            toMs: to,
            timeZone: timeZone
        )
        let moving = current.blocks.filter { planner.moves($0.row) }.map(\.id)
            + current.tasks.filter { planner.moves($0.id) }.map(\.id)
        return BlockLayout.preview(
            current,
            ghosts: planner.ghosts(fromMs: from, toMs: to, timeZone: timeZone),
            moving: Set(moving),
            fromMs: from,
            toMs: to,
            timeZone: timeZone
        )
    }

    /// The blocks of the `offset`-th day.
    func placed(dayOffset: Int) -> [PlacedBlock] { layout(dayOffset: dayOffset).blocks }

    /// The timed tasks of the `offset`-th day.
    func placedTasks(dayOffset: Int) -> [PlacedTask] { layout(dayOffset: dayOffset).tasks }

    /// The shaded conflict regions of the `offset`-th day.
    func shading(dayOffset: Int) -> [PlacedConflict] {
        BlockLayout.shade(
            conflicts: conflicts,
            fromMs: dayStartMs(offset: dayOffset),
            toMs: dayStartMs(offset: dayOffset + 1)
        )
    }

    /// The clock the `offset`-th day's column is ruled by.
    func clock(dayOffset: Int) -> DayClock {
        DayClock(
            fromMs: dayStartMs(offset: dayOffset),
            toMs: dayStartMs(offset: dayOffset + 1),
            timeZone: timeZone
        )
    }

    /// The row for an id, for a Resolve menu that has a conflict and needs its
    /// two blocks.
    func row(_ id: EntityRef) -> BlockGridRow? {
        rows.first { $0.block.id == id }
    }

    /// The row for an id that `conflict` names: for a repeating block, the
    /// event the overlap is in rather than the first of its events on the
    /// grid, which a conflict's two block ids alone cannot tell apart.
    func row(_ id: EntityRef, in conflict: BlockConflict) -> BlockGridRow? {
        rows.first { row in
            guard row.block.id == id else { return false }
            let start = timeValueMs(value: row.block.startsAt, tz: timeZone)
            let end = timeValueMs(value: row.block.endsAt, tz: timeZone)
            return start < conflict.toMs && end > conflict.fromMs
        }
    }

    // MARK: - Writing

    /// Create a block from a drag on the grid.
    ///
    /// `stream` is where it is filed; the Inbox when the caller has no better
    /// answer, which is the same default a capture takes. Returns why it was
    /// refused, or `nil` once it is made, as a move and an edit do.
    @discardableResult
    func createBlock(
        fromMs: Int64,
        toMs: Int64,
        title: String?,
        kind: BlockTimeKind,
        stream: EntityRef? = nil,
        tasks: [EntityRef] = []
    ) async -> String? {
        do {
            let draft = try gridBlockDraft(
                fromMs: fromMs, toMs: toMs, kind: kind.timeKind,
                streamId: stream ?? inboxStreamId(), title: title, tasks: tasks, tz: timeZone
            )
            return await run(.createBlock(draft: draft), label: L10n.Calendar.undoCreateBlock)
        } catch {
            return refused(error)
        }
    }

    /// Set a block's times outright: from the Adjust times sheet, where the
    /// person typed both. A drag goes through the planner instead
    /// (``CalendarPlanner``), one event of a repeating block too.
    ///
    /// The kind is preserved: dragging a floating block an hour later must
    /// not quietly pin it to a zone. `reach` is the answer to "which
    /// events?" for one event of a repeating block, and is ignored for a
    /// block that does not recur.
    @discardableResult
    func moveBlock(
        _ row: BlockGridRow, toStartMs: Int64, toEndMs: Int64, reach: BlockEditReach? = nil
    ) async -> String? {
        do {
            var form = try blockEditorForm(block: row.block, tz: timeZone)
            form.startsAtMs = toStartMs
            form.endsAtMs = toEndMs
            let label = L10n.Calendar.undoMoveBlock
            return await update(row, with: form, reach: reach, zone: timeZone, label: label)
        } catch {
            return refused(error)
        }
    }

    func bind(task: EntityRef, to block: EntityRef) async {
        await run(.bindTask(block: block, task: task), label: L10n.Calendar.undoBindTask)
    }

    /// Unbind `task` from `block`: from the occurrence `occurrenceKey` names,
    /// or with none from the whole block.
    func unbind(task: EntityRef, from block: EntityRef, occurrenceKey: String? = nil) async {
        await run(
            .unbindTask(block: block, task: task, occurrenceKey: occurrenceKey),
            label: L10n.Calendar.undoUnbindTask
        )
    }

    /// Unbind `task` from the block `row` shows. An occurrence's row lists
    /// the tasks bound to that occurrence beside those bound to the whole
    /// block, and the core removes an occurrence binding only when the
    /// unbind names its key, so a task bound to this occurrence is unbound
    /// from it, and any other from the whole block.
    func unbind(task: EntityRef, from row: BlockGridRow) async {
        let key = row.occurrenceKey.flatMap { key in
            row.block.occurrenceTasks.contains { $0.key == key && $0.task == task } ? key : nil
        }
        await unbind(task: task, from: row.block.id, occurrenceKey: key)
    }

    /// Delete a block, or as much of a repeating one as `reach` says.
    func delete(_ row: BlockGridRow, reach: BlockEditReach? = nil) async {
        guard let command = Self.deleteCommand(row: row, reach: reach) else { return }
        await run(command, label: L10n.Calendar.undoDeleteBlock)
    }

    /// Apply the block editor's `form`, as far as `reach` says for one event
    /// of a repeating block. `timeZone` is the zone the form was opened in.
    @discardableResult
    func apply(
        _ form: BlockEditorForm, to row: BlockGridRow, reach: BlockEditReach? = nil, timeZone: String
    ) async -> String? {
        await update(row, with: form, reach: reach, zone: timeZone, label: L10n.Calendar.undoEditBlock)
    }

    /// Send what `form` changes on `row`. An edit of every event moves the
    /// series' anchor, which is not on the row, so it is read first.
    private func update(
        _ row: BlockGridRow, with form: BlockEditorForm, reach: BlockEditReach?, zone: String, label: String
    ) async -> String? {
        do {
            var anchor: BlockItem?
            if row.recurs, reach == .allEvents {
                guard case let .blocks(stored) = try await bridge.query(.entityById(id: row.block.id)),
                      let first = stored.first else { throw BindingError.Core(message: "no such block") }
                anchor = first.block
            }
            guard let command = try Self.updateCommand(
                row: row, form: form, reach: reach, anchor: anchor, timeZone: zone
            ) else { return nil }
            return await run(command, label: label)
        } catch {
            return refused(error)
        }
    }

    // MARK: - Resolving a conflict

    /// **Keep both** — the documented no-op. It exists so the menu has three
    /// entries and the user can say "yes, on purpose"; nothing is written.
    func keepBoth() {
        note = L10n.Calendar.noteKeptBoth
    }

    /// **Merge** — tombstone the two blocks and create their union.
    ///
    /// The draft is `merged_block_draft`'s, not one composed here: the union's
    /// time *kind* is a domain decision, and getting it wrong would silently
    /// re-anchor one of the two commitments.
    ///
    /// Three commands, not one. The core has no multi-op transaction, so a
    /// failure part-way leaves the earlier ones applied — which is why the
    /// create is submitted last: a merge that fails to create leaves two
    /// tombstones and no block, and a merge that fails to tombstone leaves the
    /// user looking at three blocks. The second is recoverable by hand and the
    /// first is not, so the create is validated by the seam *before* anything
    /// is deleted.
    ///
    /// A repeating block is not merged: the tombstone would remove every
    /// event of it, not the one that overlaps. The note says to adjust its
    /// times instead, which asks how far the change reaches.
    func merge(_ conflict: BlockConflict) async {
        guard let first = row(conflict.a, in: conflict),
              let second = row(conflict.b, in: conflict) else { return }
        guard !first.recurs, !second.recurs else {
            note = L10n.Calendar.noteMergeRepeating
            return
        }
        do {
            let draft = try mergedBlockDraft(a: first, b: second, tz: timeZone)
            for id in [first.block.id, second.block.id] {
                _ = try await bridge.submit(.deleteBlock(id: id))
            }
            _ = try await bridge.submit(.createBlock(draft: draft))
            note = L10n.Calendar.noteMerged
            await refresh()
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func dismissNote() { note = nil }

    func dismissError() { errorMessage = nil }

    // MARK: - Submitting

    /// Show why a write was refused, and tell whoever asked for it.
    private func refused(_ error: Error) -> String {
        errorMessage = error.localizedDescription
        return error.localizedDescription
    }

    @discardableResult
    private func run(_ command: CoreCommand, label: String) async -> String? {
        do {
            let outcome = try await bridge.submitUndoable(command, label: label)
            if let refusal = outcome.notUndoable {
                note = undoRefusalExplanation(refusal: refusal)
            }
            await refresh()
            return nil
        } catch {
            return refused(error)
        }
    }
}
