import Foundation

/// One day of Upcoming as the list draws it.
///
/// Everything in it is the core's (`Query::Upcoming`): which days, which
/// tasks on each, and in what order. This only flattens the report into the
/// rows a `List` draws, in the order they arrived. The undated tasks are not
/// here: they are the Unplanned section pinned above the days
/// (`Query::Unplanned`, #1386), which replaced the per-stream no-date lane
/// the report still carries, so no task is listed twice.
struct UpcomingSection: Equatable, Identifiable {
    /// The civil day.
    let date: CivilDate
    /// When the day starts in the device's zone.
    let startMs: Int64
    /// Blocks overlapping the day, by start.
    let blocks: [BlockGridRow]
    let rows: [UpcomingRow]

    var id: String { "day-\(date)" }

    /// Where a task dropped on this section goes.
    var target: UpcomingTarget { .day(date) }

    var isEmpty: Bool { rows.isEmpty && blocks.isEmpty }
}

/// One task row of Upcoming, with why it is on that day.
struct UpcomingRow: Equatable, Identifiable {
    enum Mark: Equatable {
        /// Planned for the day.
        case planned
        /// Its hard deadline falls that day.
        case due
        /// Its soft deadline falls that day.
        case target
    }

    let task: TaskItem
    let mark: Mark

    var id: EntityRef { task.id }
}

/// How Upcoming draws its span on a Mac or an iPad (#1387). A phone keeps the
/// agenda, a day per section, at every span.
enum UpcomingGrid: Equatable, Sendable {
    /// 7 days: a week time-grid, the calendar's hours down the side.
    case week
    /// 14 days: two rows of a day grid, without hours.
    case fortnight
    /// 30 days: a month grid, each day showing a few items and "+N more".
    case month

    init(span: UInt32) {
        switch span {
        case ...7: self = .week
        case ...14: self = .fortnight
        default: self = .month
        }
    }

    /// How many items a day cell shows before "+N more": every one, but in
    /// the month grid.
    var cellLimit: Int? { self == .month ? 3 : nil }
}

/// A time-blocked task on one day of Upcoming: drawn as an event at its time.
struct UpcomingEvent: Equatable, Identifiable {
    let task: TaskItem
    /// Epoch ms.
    let startMs: Int64
    let endMs: Int64

    var id: EntityRef { task.id }
}

/// One item of a day as a grid cell lists it: a block, a time-blocked task,
/// or a task with no time on that day (planned all day, due, or a target).
enum UpcomingCellItem: Equatable, Identifiable {
    case block(BlockGridRow, startMs: Int64, endMs: Int64)
    case event(UpcomingEvent)
    case task(UpcomingRow)

    var id: String {
        switch self {
        case let .block(row, _, _): "block/\(row.gridKey)"
        case let .event(event): "event/\(event.id)"
        case let .task(row): "task/\(row.id)"
        }
    }

    /// The task it draws, when it draws one.
    var task: TaskItem? {
        switch self {
        case .block: nil
        case let .event(event): event.task
        case let .task(row): row.task
        }
    }
}

/// What marks a task on a day of Upcoming, by a glyph and a word together and
/// never by colour alone: the time it is blocked for, or which deadline falls
/// that day. A task planned for the day with no time carries no mark.
enum UpcomingMark: Equatable {
    /// Time-blocked: the span, written out ("9:00–10:00").
    case time(String)
    case due
    case target

    /// The mark of `row` on its day, given its event there, if it has one.
    init?(row: UpcomingRow, time: String?) {
        switch row.mark {
        case .due: self = .due
        case .target: self = .target
        case .planned:
            guard let time else { return nil }
            self = .time(time)
        }
    }

    var symbol: String {
        switch self {
        case .time: "clock"
        case .due: "flag.fill"
        case .target: "scope"
        }
    }

    var label: String {
        switch self {
        case let .time(span): span
        case .due: L10n.Upcoming.due
        case .target: L10n.Upcoming.target
        }
    }
}

/// One day of Upcoming split the way the grids draw it.
struct UpcomingDayPlan: Equatable {
    /// Time-blocked tasks, by start.
    let events: [UpcomingEvent]
    /// Every other task on the day, in the report's order: the all-day strip.
    let allDay: [UpcomingRow]
}

/// Where a task dropped in Upcoming goes: onto a day, or into the Unplanned
/// section above the days, which takes its plan away.
enum UpcomingTarget: Hashable, Sendable {
    case day(CivilDate)
    case noDate
}

/// The report, as sections, and the arithmetic the keyboard needs over them.
enum UpcomingLayout {
    /// Every day, in order. A day with nothing on it is kept: it is
    /// somewhere a task can be dragged to. The report's no-date lane is not
    /// drawn: the Unplanned section above the days lists those tasks.
    static func sections(of report: UpcomingReport) -> [UpcomingSection] {
        report.days.map { day in
            UpcomingSection(
                date: day.date,
                startMs: day.start,
                blocks: day.blocks,
                rows: day.planned.map { UpcomingRow(task: $0, mark: .planned) }
                    + day.due.map { UpcomingRow(task: $0, mark: .due) }
                    + day.targets.map { UpcomingRow(task: $0, mark: .target) }
            )
        }
    }

    /// The tasks in screen order, each once: `first` (the Unplanned rows on
    /// screen), then the days'. A task planned on one day and due on another
    /// is drawn under both; the keyboard walks it where it is first drawn.
    static func tasks(in sections: [UpcomingSection], after first: [TaskItem] = []) -> [TaskItem] {
        var seen = Set<EntityRef>()
        return (first + sections.flatMap(\.rows).map(\.task)).compactMap { task in
            seen.insert(task.id).inserted ? task : nil
        }
    }

    /// The day `task` is drawn under as planned, or `nil` when no day in the
    /// span holds its plan. A row under its Due or Target day is not where it
    /// is planned, so it is not counted.
    static func plannedDay(of task: EntityRef, in sections: [UpcomingSection]) -> CivilDate? {
        sections.first { section in
            section.rows.contains { $0.id == task && $0.mark == .planned }
        }?.date
    }

    /// `date` moved by whole civil days. Computed on the Gregorian calendar
    /// in UTC, which has no DST, so the answer is the civil date and not an
    /// instant that a zone could shift onto the neighbouring day.
    static func adding(_ days: Int, to date: CivilDate) -> CivilDate {
        guard let start = utcDate(date),
              let moved = utc.date(byAdding: .day, value: days, to: start) else { return date }
        let parts = utc.dateComponents([.year, .month, .day], from: moved)
        return String(format: "%04d-%02d-%02d", parts.year ?? 0, parts.month ?? 0, parts.day ?? 0)
    }

    /// A day's heading: Today, Tomorrow, or the date written out.
    static func heading(for date: CivilDate, today: CivilDate) -> String {
        if date == today { return L10n.Upcoming.today }
        if date == adding(1, to: today) { return L10n.Upcoming.tomorrow }
        guard let day = utcDate(date) else { return date }
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: "UTC")
        formatter.setLocalizedDateFormatFromTemplate("EEEEdMMM")
        return formatter.string(from: day)
    }

    // MARK: - The grids (#1387)

    /// How long a timed task with no estimate is drawn: the planner's
    /// default slot, `planner.default_task_duration_s`'s own default, which
    /// the calendar also starts from (`CalendarModel.defaultTaskDurationS`).
    static let defaultTaskDurationS: UInt64 = 30 * 60

    /// Split a day into the tasks drawn as events and the all-day strip.
    ///
    /// A task is time-blocked on a day when it is planned there and either a
    /// block it is bound to (`TaskItem.blocks`) is on that day, which gives
    /// it the block's time, or its plan is a time of day, which gives it the
    /// planner's slot: from then, as long as its estimate. A task listed on
    /// its Due or Target day is a deadline, not a time, so it is in the strip.
    static func plan(of section: UpcomingSection, timeZone: String) -> UpcomingDayPlan {
        var events: [UpcomingEvent] = []
        var allDay: [UpcomingRow] = []
        for row in section.rows {
            if row.mark == .planned,
               let span = eventSpan(of: row.task, blocks: section.blocks, timeZone: timeZone) {
                events.append(UpcomingEvent(task: row.task, startMs: span.startMs, endMs: span.endMs))
            } else {
                allDay.append(row)
            }
        }
        events.sort { $0.startMs == $1.startMs ? $0.id < $1.id : $0.startMs < $1.startMs }
        return UpcomingDayPlan(events: events, allDay: allDay)
    }

    /// When `task` happens on a day holding `blocks`: the earliest of them it
    /// is bound to, else its timed plan; `nil` when it has neither.
    static func eventSpan(of task: TaskItem, blocks: [BlockGridRow], timeZone: String) -> GridSpan? {
        let bound = blocks
            .filter { task.blocks.contains($0.block.id) }
            .map {
                GridSpan(
                    startMs: timeValueMs(value: $0.block.startsAt, tz: timeZone),
                    endMs: timeValueMs(value: $0.block.endsAt, tz: timeZone)
                )
            }
            .min { $0.startMs < $1.startMs }
        if let bound { return bound }
        guard let start = BlockLayout.timedStartMs(of: task, timeZone: timeZone) else { return nil }
        let seconds = task.estimatedDurationS.flatMap { $0 > 0 ? $0 : nil } ?? defaultTaskDurationS
        let length = Int64(min(seconds, BlockLayout.maxTaskLengthS)) * 1000
        return GridSpan(startMs: start, endMs: start + length)
    }

    /// A day as a cell of the two-week or month grid lists it: blocks and
    /// time-blocked tasks by start, then the all-day strip.
    static func cellItems(of section: UpcomingSection, timeZone: String) -> [UpcomingCellItem] {
        let plan = plan(of: section, timeZone: timeZone)
        let blocks: [(Int64, UpcomingCellItem)] = section.blocks.map { row in
            let start = timeValueMs(value: row.block.startsAt, tz: timeZone)
            let end = timeValueMs(value: row.block.endsAt, tz: timeZone)
            return (start, .block(row, startMs: start, endMs: end))
        }
        let timed = (blocks + plan.events.map { ($0.startMs, .event($0)) })
            .enumerated()
            .sorted { lhs, rhs in
                lhs.element.0 == rhs.element.0 ? lhs.offset < rhs.offset : lhs.element.0 < rhs.element.0
            }
            .map(\.element.1)
        return timed + plan.allDay.map { .task($0) }
    }

    /// The items a cell shows when it holds at most `limit` of them, and how
    /// many it leaves to "+N more". The last line goes to the overflow
    /// marker, so a full cell shows `limit - 1` items and the marker. The
    /// keyboard's cursor is always shown: walked onto a hidden item, it takes
    /// the last shown place rather than becoming a cursor nobody can see.
    static func visible(
        _ items: [UpcomingCellItem],
        limit: Int?,
        keeping cursor: EntityRef?
    ) -> (shown: [UpcomingCellItem], more: Int) {
        guard let limit, items.count > limit else { return (items, 0) }
        let room = max(1, limit - 1)
        var shown = Array(items.prefix(room))
        if let cursor,
           !shown.contains(where: { $0.task?.id == cursor }),
           let hidden = items.dropFirst(room).first(where: { $0.task?.id == cursor }) {
            shown[room - 1] = hidden
        }
        return (shown, items.count - shown.count)
    }

    /// The days laid out in weeks for the day grids: seven to a row, each
    /// row starting on `firstWeekday` (1 is Sunday, as `Calendar` counts),
    /// with the places before the first day and after the last left empty.
    static func weeks(of sections: [UpcomingSection], firstWeekday: Int) -> [[UpcomingSection?]] {
        guard let first = sections.first, let weekday = weekday(of: first.date) else {
            return sections.isEmpty ? [] : [sections.map(Optional.some)]
        }
        let lead = (weekday - firstWeekday + 7) % 7
        var cells: [UpcomingSection?] = Array(repeating: nil, count: lead) + sections.map(Optional.some)
        cells += Array(repeating: nil, count: (7 - cells.count % 7) % 7)
        return stride(from: 0, to: cells.count, by: 7).map { Array(cells[$0..<$0 + 7]) }
    }

    /// The weekday of a civil date, 1 for Sunday through 7 for Saturday.
    static func weekday(of date: CivilDate) -> Int? {
        utcDate(date).map { utc.component(.weekday, from: $0) }
    }

    /// The weekday names over the day grids' columns, starting at
    /// `firstWeekday`.
    static func weekdaySymbols(firstWeekday: Int, symbols: [String]) -> [String] {
        guard symbols.count == 7 else { return symbols }
        let start = (firstWeekday - 1 + 7) % 7
        return Array(symbols[start...] + symbols[..<start])
    }

    /// When `date` starts in `timeZone`, epoch ms: the midnight the week
    /// grid's hours count from, as the calendar's do. The report's own day
    /// start is the planner's day, which a day schedule may start at another
    /// hour, so it is not used for the hours.
    static func midnightMs(of date: CivilDate, timeZone: String) -> Int64? {
        let parts = date.split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3, let zone = TimeZone(identifier: timeZone) else { return nil }
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = zone
        guard let noon = calendar.date(
            from: DateComponents(year: parts[0], month: parts[1], day: parts[2], hour: 12)
        ) else { return nil }
        return Int64((calendar.startOfDay(for: noon).timeIntervalSince1970 * 1000).rounded())
    }

    /// A date written as a grid draws it: `template` in the date's own day,
    /// whatever the device's zone.
    static func format(_ date: CivilDate, template: String) -> String {
        guard let day = utcDate(date) else { return date }
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: "UTC")
        formatter.setLocalizedDateFormatFromTemplate(template)
        return formatter.string(from: day)
    }

    private static let utc: Calendar = {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC") ?? .current
        return calendar
    }()

    private static func utcDate(_ date: CivilDate) -> Date? {
        let parts = date.split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3 else { return nil }
        return utc.date(from: DateComponents(year: parts[0], month: parts[1], day: parts[2], hour: 12))
    }
}

/// Rescheduling in Upcoming, planned by the core (`docs/08-features/planner.md`,
/// `docs/08-features/planning-views.md` §Upcoming).
///
/// A task dragged onto a day is a `BulkDefer` to that day; dragged into the
/// Unplanned section, an `Unschedule` that keeps nothing. While the drag hovers a
/// section the plan for dropping there is previewed and its consequence put
/// into words; the drop commits exactly that diff, as one undo step. ⌥← and
/// ⌥→ move the selection a day the same way, and Return commits it. Nothing
/// here decides where anything lands: the core answers every preview.
///
/// The calendar's ``CalendarPlanner`` is the same contract over blocks. This
/// one is apart from it because its gestures carry tasks and a day, not a
/// block and a time.
@MainActor
@Observable
final class UpcomingPlanner {
    /// The plan on screen, or `nil` when nothing is previewing.
    private(set) var plan: PlanDiffItem?
    /// Where the plan on screen moves its tasks, for the section to light up.
    private(set) var target: UpcomingTarget?
    /// Set after a drop that was refused or whose plan changed underneath it.
    private(set) var note: String?
    private(set) var errorMessage: String?
    /// A drop's plan changed underneath it and the new plan waits for Move or
    /// Cancel, which a phone has no keys for.
    private(set) var awaitingDecision = false
    /// The tasks the drag in progress carries. A drag's payload cannot be
    /// read until it is dropped, so the row records what it is lending when
    /// the drag starts, and a hover previews those.
    private(set) var dragging: [EntityRef] = []

    /// The line naming what the plan on screen would do.
    var summary: String? { plan.map(PlanGhosts.summary(of:)) }

    /// Which tasks the plan on screen moves, and where.
    var planned: (tasks: [EntityRef], target: UpcomingTarget)? {
        planRequest.map { ($0.tasks, $0.target) }
    }

    private var planRequest: UpcomingRequest?
    private var pump = PlanPreviewPump<UpcomingRequest>()
    private var generation = 0
    /// A drop is being committed: the hover that ends with it must not
    /// cancel the plan it is committing.
    private var dropping = false
    /// The keyboard move in progress: whose, from which day, and how far.
    private(set) var nudge: UpcomingNudge?

    private let bridge: CoreBridge
    /// Re-read the list after a write. Set by the list's model.
    @ObservationIgnored var afterWrite: (@MainActor () async -> Void)?

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    func dismissNote() { note = nil }

    func dismissError() { errorMessage = nil }

    /// The gesture for moving `tasks` to `target`.
    nonisolated static func intent(moving tasks: [EntityRef], to target: UpcomingTarget) -> PlanIntentItem {
        switch target {
        case let .day(date): .bulkDefer(tasks: tasks, to: date, place: false)
        case .noDate: .unschedule(items: tasks, keep: .nothing)
        }
    }

    // MARK: - A drag

    /// A row started a drag carrying `tasks`.
    func beginDrag(_ tasks: [EntityRef]) {
        dragging = tasks
    }

    /// The drag is over `target`, or over nothing when it is `nil`. Leaving
    /// the section whose plan is on screen drops that plan; leaving another
    /// is old news.
    func hover(_ target: UpcomingTarget?, leaving left: UpcomingTarget? = nil) async {
        guard let target else {
            guard !dropping, !awaitingDecision, left == nil || left == self.target else { return }
            end(cancelling: plan?.id)
            return
        }
        guard !dragging.isEmpty else { return }
        await preview(UpcomingRequest(tasks: dragging, target: target, generation: generation))
    }

    /// Mark the drop as begun, synchronously, before its commit is awaited:
    /// the drop target's "no longer targeted" may arrive first.
    func willDrop() {
        dropping = true
    }

    /// `tasks` were dropped on `target`: commit the plan for it.
    func drop(_ tasks: [EntityRef], on target: UpcomingTarget, label: String) async {
        dropping = true
        defer {
            dropping = false
            dragging = []
        }
        await commit(UpcomingRequest(tasks: tasks, target: target, generation: generation), label: label)
    }

    // MARK: - The keyboard

    /// ⌥← or ⌥→ on `tasks`, planned for `from`: move them a day and preview
    /// it. Undated tasks (`from` is `nil`) count from the day before `today`,
    /// so their first ⌥→ plans them for today. Moves add up until Return
    /// commits them (``commitPlan(label:)``) or Esc cancels (``cancel()``).
    func move(_ tasks: [EntityRef], days: Int, from: CivilDate?, today: CivilDate) async {
        guard !tasks.isEmpty else { return }
        var next = nudge.flatMap { $0.tasks == tasks ? $0 : nil }
            ?? UpcomingNudge(tasks: tasks, base: from ?? UpcomingLayout.adding(-1, to: today))
        next.days += days
        nudge = next
        let day = UpcomingLayout.adding(next.days, to: next.base)
        await preview(UpcomingRequest(tasks: tasks, target: .day(day), generation: generation))
    }

    /// Commit the plan on screen: Return after a keyboard move, or Move after
    /// a drop whose plan changed underneath it.
    func commitPlan(label: String) async {
        guard let planRequest else { return }
        await commit(planRequest, label: label)
    }

    /// Esc, or Cancel: forget the plan on screen and write nothing. A changed
    /// plan's note goes with it, as the answer it waited for.
    func cancel() {
        settleDecision()
        end(cancelling: plan?.id)
    }

    // MARK: - Previews and commits

    private func preview(_ request: UpcomingRequest) async {
        settleDecision()
        var next = pump.request(request)
        while let sent = next {
            let result: Result<PlanDiffItem, Error>
            do {
                result = try await .success(bridge.planPreview(sent.intent))
            } catch {
                result = .failure(error)
            }
            let (current, queued) = pump.finished()
            next = queued
            guard current, sent.generation == generation else { continue }
            switch result {
            case let .success(diff):
                plan = diff
                planRequest = sent
                target = sent.target
            case let .failure(error):
                errorMessage = error.localizedDescription
            }
        }
    }

    /// Commit the plan for `request`: the one on screen when it was solved
    /// for this very request, a fresh preview of it otherwise. A stale diff
    /// is previewed once more and committed only if it moves the same tasks
    /// to the same places; a changed one waits on screen for Move or Cancel.
    private func commit(_ request: UpcomingRequest, label: String, retry: Bool = true) async {
        settleDecision()
        let diff: PlanDiffItem
        if let plan, planRequest?.same(as: request) == true {
            diff = plan
        } else {
            do {
                diff = try await bridge.planPreview(request.intent)
            } catch {
                errorMessage = error.localizedDescription
                end()
                return
            }
        }
        guard !diff.moves.isEmpty || !diff.unscheduled.isEmpty else {
            end(cancelling: diff.id)
            return
        }
        guard diff.committable else {
            note = L10n.Upcoming.notePlanRefused
            end(cancelling: diff.id)
            return
        }
        do {
            _ = try await bridge.planCommit(diff.id, label: label)
            await afterWrite?()
            end()
        } catch BindingError.PlanStale(_), BindingError.PlanUnknown(_) {
            guard retry, let again = try? await bridge.planPreview(request.intent) else {
                await afterWrite?()
                end()
                return
            }
            if again.moves == diff.moves, again.unscheduled == diff.unscheduled {
                plan = again
                planRequest = request
                await commit(request, label: label, retry: false)
            } else {
                await afterWrite?()
                plan = again
                planRequest = request
                target = request.target
                note = L10n.Calendar.notePlanChanged
                awaitingDecision = true
            }
        } catch {
            errorMessage = error.localizedDescription
            end()
        }
    }

    /// The choice a changed plan waited for is being made, one way or the
    /// other: its note goes with it.
    private func settleDecision() {
        guard awaitingDecision else { return }
        awaitingDecision = false
        note = nil
    }

    private func end(cancelling id: String? = nil) {
        if let id { Task { [bridge] in await bridge.planCancel(id) } }
        generation += 1
        pump.reset()
        plan = nil
        planRequest = nil
        target = nil
        nudge = nil
        awaitingDecision = false
    }
}

/// Upcoming's half of the list model: what the screen says when it is empty,
/// and the gestures that reschedule its rows.
extension TaskListModel {
    /// Whether the list has nothing to draw. Upcoming always has its days,
    /// so it is empty when no day holds a task or a block and nothing is
    /// unplanned; Today, when it has no row and nothing is unplanned.
    var showsNothing: Bool {
        if showsUnplanned { return false }
        return kind.isUpcoming ? upcoming.allSatisfy(\.isEmpty) : tasks.isEmpty
    }

    /// The empty state's sentence, with the span the core actually used.
    func emptyDescription(hinted: Bool) -> String {
        guard kind.isUpcoming else { return kind.emptyDescription(hinted: hinted) }
        let message = L10n.Upcoming.empty(span: String(upcomingSpan))
        let hint = hinted ? kind.emptyHint : ""
        return hint.isEmpty ? message : "\(message) \(hint)"
    }

    /// The header's line when no day in the span holds anything but some
    /// tasks are unplanned (`docs/07-clients/shared-ui-system.md` §Empty
    /// states).
    var upcomingNotice: String? {
        guard kind.isUpcoming, showsUnplanned, upcoming.allSatisfy(\.isEmpty) else { return nil }
        return L10n.Upcoming.onlyUndated(span: String(upcomingSpan))
    }

    /// A day's heading.
    func upcomingHeading(_ date: CivilDate) -> String {
        UpcomingLayout.heading(for: date, today: upcomingToday)
    }

    /// **Drag to reschedule**: `ids` were dropped on `target`.
    func reschedule(_ ids: [EntityRef], to target: UpcomingTarget) async {
        guard !ids.isEmpty else { return }
        await upcomingPlanner.drop(ids, on: target, label: upcomingLabel(ids, to: target))
    }

    /// ⌥← / ⌥→ on the selection: preview moving it `days` from the day the
    /// first of it is planned for. A task drawn under a deadline's day counts
    /// from its plan, not from that day, so ⌥→ always moves a plan later.
    func moveUpcoming(_ ids: [EntityRef], days: Int) async {
        guard let first = ids.first else { return }
        let from = UpcomingLayout.plannedDay(of: first, in: upcoming)
            ?? tasks.first { $0.id == first }?.scheduledAt.map(plannedDate)
        await upcomingPlanner.move(ids, days: days, from: from, today: upcomingToday)
    }

    /// The civil day a plan outside the span falls on, in the zone the list
    /// was read in.
    private func plannedDate(_ value: TimeValue) -> CivilDate {
        if case let .allDay(date) = value { return date }
        return DayScheduleModel.civilDate(ms: timeValueMs(value: value, tz: timeZone), timeZone: timeZone)
    }

    /// Return after ⌥← / ⌥→, or Move after a drop whose plan changed.
    func commitUpcomingPlan() async {
        guard let planned = upcomingPlanner.planned else { return }
        await upcomingPlanner.commitPlan(label: upcomingLabel(planned.tasks, to: planned.target))
    }

    /// The undo step a reschedule becomes: "reschedule ‘Report’", or a count.
    func upcomingLabel(_ ids: [EntityRef], to target: UpcomingTarget) -> String {
        let title = ids.count == 1 ? tasks.first { $0.id == ids[0] }?.title : nil
        switch (target, title) {
        case let (.day, title?): return L10n.Upcoming.undoMove(title: title)
        case (.day, nil): return L10n.Upcoming.undoMoveMany(count: ids.count)
        case let (.noDate, title?): return L10n.Upcoming.undoUnschedule(title: title)
        case (.noDate, nil): return L10n.Upcoming.undoUnscheduleMany(count: ids.count)
        }
    }
}

/// One preview the pump sends: which tasks, where, and for which gesture.
struct UpcomingRequest: Sendable {
    let tasks: [EntityRef]
    let target: UpcomingTarget
    let generation: Int

    var intent: PlanIntentItem { UpcomingPlanner.intent(moving: tasks, to: target) }

    /// The same move, whichever gesture asked for it.
    func same(as other: UpcomingRequest) -> Bool {
        tasks == other.tasks && target == other.target
    }
}

/// A keyboard move in progress: which tasks, the day they started on, and how
/// many days the keys have moved them since.
struct UpcomingNudge: Equatable, Sendable {
    let tasks: [EntityRef]
    let base: CivilDate
    var days = 0
}
