import Foundation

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

/// One day of the week grid: its civil day's hours and what is drawn in them
/// (``UpcomingLayout/weekColumns(of:plans:timeZone:)``).
struct UpcomingWeekColumn: Equatable {
    /// The column's midnight and the next, epoch ms.
    let fromMs: Int64
    let toMs: Int64
    /// Blocks overlapping the column's hours, whichever day lists them.
    let blocks: [BlockGridRow]
    /// Time-blocked tasks overlapping the column's hours, whichever day
    /// lists them.
    let events: [UpcomingEvent]
    /// This day's time-blocked tasks that no column's hours reach: drawn in
    /// its all-day strip with their time.
    let unreached: [UpcomingEvent]
    /// This day's blocks that no column's hours reach: drawn in its all-day
    /// strip with their time, each once, under the first day listing it.
    let unreachedBlocks: [BlockGridRow]

    /// How many lines its all-day strip takes besides the day's own all-day
    /// tasks.
    var unreachedCount: Int { unreached.count + unreachedBlocks.count }
}

/// The grids' arithmetic over the report (#1387): pure, so each layout is
/// tested without a vault or a window.
extension UpcomingLayout {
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

    /// The week grid's columns, one per section, each its civil day from
    /// midnight to midnight as the calendar draws a day.
    ///
    /// The report lists blocks and tasks under planner days, and a day
    /// schedule gives the hours after midnight to the day before until wake,
    /// so a planner day and the column of its date need not cover the same
    /// hours. Each column draws what overlaps its hours, whichever day lists
    /// it. A section's block or time-blocked task that no column's hours
    /// reach (after the last midnight, before the next wake) goes in its own
    /// day's all-day strip, with its time, so the grid still shows it.
    static func weekColumns(
        of sections: [UpcomingSection],
        plans: [UpcomingDayPlan],
        timeZone: String
    ) -> [UpcomingWeekColumn] {
        let windows = sections.map { section in
            let from = midnightMs(of: section.date, timeZone: timeZone) ?? section.startMs
            let to = midnightMs(of: adding(1, to: section.date), timeZone: timeZone) ?? from + 86_400_000
            return GridSpan(startMs: from, endMs: to)
        }
        func overlaps(_ start: Int64, _ end: Int64, _ window: GridSpan) -> Bool {
            end > window.startMs && start < window.endMs
        }
        func span(of row: BlockGridRow) -> GridSpan {
            GridSpan(
                startMs: timeValueMs(value: row.block.startsAt, tz: timeZone),
                endMs: timeValueMs(value: row.block.endsAt, tz: timeZone)
            )
        }
        func reached(_ span: GridSpan) -> Bool {
            windows.contains { overlaps(span.startMs, span.endMs, $0) }
        }
        var seenBlocks = Set<String>()
        let blocks = sections.flatMap(\.blocks).filter { seenBlocks.insert($0.gridKey).inserted }
        var seenEvents = Set<EntityRef>()
        let events = plans.flatMap(\.events).filter { seenEvents.insert($0.id).inserted }
        var strippedBlocks = Set<String>()
        return zip(sections.indices, windows).map { index, window in
            UpcomingWeekColumn(
                fromMs: window.startMs,
                toMs: window.endMs,
                blocks: blocks.filter { row in
                    let hours = span(of: row)
                    return overlaps(hours.startMs, hours.endMs, window)
                },
                events: events.filter { overlaps($0.startMs, $0.endMs, window) },
                unreached: index < plans.count
                    ? plans[index].events.filter { !reached(GridSpan(startMs: $0.startMs, endMs: $0.endMs)) }
                    : [],
                unreachedBlocks: sections[index].blocks
                    .filter { !reached(span(of: $0)) }
                    .enumerated()
                    .sorted { lhs, rhs in
                        let (left, right) = (span(of: lhs.element).startMs, span(of: rhs.element).startMs)
                        return left == right ? lhs.offset < rhs.offset : left < right
                    }
                    .map(\.element)
                    .filter { strippedBlocks.insert($0.gridKey).inserted }
            )
        }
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
}
