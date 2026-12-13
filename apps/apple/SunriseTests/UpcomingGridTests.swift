import Foundation
import Testing

@testable import Sunrise

/// Upcoming's grids (#1387), with no vault: which layout a span takes, which
/// tasks are events, and how days fill weeks and cells.
struct UpcomingGridTests {
    private static let tz = "UTC"
    /// 2026-03-04, a Wednesday, 00:00 UTC.
    private static let day: CivilDate = "2026-03-04"
    private static let dayStart: Int64 = 1_772_582_400_000

    private func at(_ hour: Int, _ minute: Int = 0) -> Int64 {
        Self.dayStart + Int64(hour) * 3_600_000 + Int64(minute) * 60_000
    }

    private func block(_ id: String, _ from: Int64, _ to: Int64, title: String? = nil) -> BlockGridRow {
        BlockGridRow(
            block: BlockItem(
                id: "blk_\(id)",
                createdAt: 0,
                updatedAt: 0,
                streamId: inboxStreamId(),
                startsAt: .instant(at: from),
                endsAt: .instant(at: to),
                title: title,
                titleTrackTask: false,
                tasks: [],
                deleted: false
            ),
            title: title,
            taskTitles: [],
            occurrenceKey: nil
        )
    }

    private func task(
        _ id: String,
        at start: Int64? = nil,
        estimateS: UInt64? = nil,
        blocks: [EntityRef] = []
    ) -> TaskItem {
        var task = Fixture.task(
            id: "tsk_\(id)",
            title: id,
            estimateS: estimateS,
            scheduledAt: start.map { .instant(at: $0) } ?? .allDay(date: Self.day)
        )
        task.blocks = blocks
        return task
    }

    private func section(
        _ rows: [UpcomingRow],
        blocks: [BlockGridRow] = [],
        date: CivilDate = day
    ) -> UpcomingSection {
        UpcomingSection(date: date, startMs: Self.dayStart, blocks: blocks, rows: rows)
    }

    private func dated(_ date: CivilDate) -> UpcomingSection {
        UpcomingSection(date: date, startMs: 0, blocks: [], rows: [])
    }

    @Test
    func eachSpanHasItsGridAndOnlyTheMonthCutsADayShort() {
        #expect(UpcomingGrid(span: 7) == .week)
        #expect(UpcomingGrid(span: 14) == .fortnight)
        #expect(UpcomingGrid(span: 30) == .month)
        #expect(UpcomingGrid.week.cellLimit == nil)
        #expect(UpcomingGrid.fortnight.cellLimit == nil)
        #expect(UpcomingGrid.month.cellLimit == 3)
    }

    /// A task bound to a block on the day takes the block's time; one planned
    /// for a time takes the planner's slot from then; one planned for the day
    /// alone, or listed under a deadline, goes in the all-day strip.
    @Test
    func timeBlockedTasksAreEventsAndTheRestAreAllDay() {
        let standup = block("standup", at(9), at(10))
        let bound = task("bound", blocks: ["blk_standup"])
        let timed = task("timed", at: at(14), estimateS: 45 * 60)
        let untimed = task("untimed")
        let due = task("due", at: at(8))
        let plan = UpcomingLayout.plan(
            of: section(
                [
                    UpcomingRow(task: timed, mark: .planned),
                    UpcomingRow(task: bound, mark: .planned),
                    UpcomingRow(task: untimed, mark: .planned),
                    UpcomingRow(task: due, mark: .due)
                ],
                blocks: [standup]
            ),
            timeZone: Self.tz
        )
        #expect(plan.events.map(\.id) == ["tsk_bound", "tsk_timed"], "by start")
        #expect(plan.events.map(\.startMs) == [at(9), at(14)])
        #expect(plan.events.map(\.endMs) == [at(10), at(14, 45)])
        #expect(plan.allDay.map(\.id) == ["tsk_untimed", "tsk_due"], "a deadline is not a time")
    }

    /// A timed task with no estimate is drawn for the planner's default slot,
    /// and a task bound to a block on another day is not an event here.
    @Test
    func anUnestimatedTaskTakesTheDefaultSlotAndAnAbsentBlockIsNoTime() {
        let timed = task("timed", at: at(11))
        let slotMs = Int64(UpcomingLayout.defaultTaskDurationS) * 1000
        #expect(
            UpcomingLayout.eventSpan(of: timed, blocks: [], timeZone: Self.tz)
                == GridSpan(startMs: at(11), endMs: at(11) + slotMs)
        )
        let elsewhere = task("elsewhere", blocks: ["blk_other"])
        let standup = block("standup", at(9), at(10))
        #expect(UpcomingLayout.eventSpan(of: elsewhere, blocks: [standup], timeZone: Self.tz) == nil)
    }

    /// A cell lists blocks and events by time, then the all-day tasks.
    @Test
    func aCellListsItsTimesInOrderThenItsAllDayTasks() {
        let items = UpcomingLayout.cellItems(
            of: section(
                [
                    UpcomingRow(task: task("untimed"), mark: .planned),
                    UpcomingRow(task: task("timed", at: at(8)), mark: .planned)
                ],
                blocks: [block("late", at(15), at(16))]
            ),
            timeZone: Self.tz
        )
        #expect(items.map(\.id) == ["event/tsk_timed", "block/blk_late", "task/tsk_untimed"])
    }

    /// A full month cell shows two items and "+N more" in the third line,
    /// and the keyboard's cursor is never among the hidden ones.
    @Test
    func aFullCellOverflowsAndKeepsTheCursorInSight() {
        let items = (1...5).map { UpcomingCellItem.task(UpcomingRow(task: task("t\($0)"), mark: .planned)) }
        let three = Array(items.prefix(3))
        #expect(UpcomingLayout.visible(three, limit: 3, keeping: nil).more == 0, "three fit")
        let cell = UpcomingLayout.visible(items, limit: 3, keeping: nil)
        #expect(cell.shown.map(\.id) == ["task/tsk_t1", "task/tsk_t2"])
        #expect(cell.more == 3)
        let kept = UpcomingLayout.visible(items, limit: 3, keeping: "tsk_t5")
        #expect(kept.shown.map(\.id) == ["task/tsk_t1", "task/tsk_t5"])
        #expect(kept.more == 3)
        #expect(UpcomingLayout.visible(items, limit: nil, keeping: nil).shown.count == 5, "no limit")
    }

    /// The day grids are weeks of seven from the locale's first weekday, the
    /// places before today and after the last day left empty.
    @Test
    func theDayGridsFillWeeksFromTheFirstWeekday() {
        let days = (0..<14).map { dated(UpcomingLayout.adding($0, to: Self.day)) }
        let fromSunday = UpcomingLayout.weeks(of: days, firstWeekday: 1)
        #expect(fromSunday.count == 3)
        #expect(fromSunday.allSatisfy { $0.count == 7 })
        #expect(fromSunday[0].prefix(3).allSatisfy { $0 == nil }, "Sunday to Tuesday are before today")
        #expect(fromSunday[0][3]?.date == Self.day, "Wednesday is today")
        #expect(fromSunday[2].compactMap(\.self).last?.date == "2026-03-17")
        #expect(fromSunday.flatMap(\.self).compactMap(\.self).count == 14, "every day once")
        let fromMonday = UpcomingLayout.weeks(of: days, firstWeekday: 2)
        #expect(fromMonday[0][2]?.date == Self.day)
        #expect(UpcomingLayout.weekday(of: Self.day) == 4)
        #expect(UpcomingLayout.weeks(of: [], firstWeekday: 1).isEmpty)
    }

    @Test
    func theWeekdayNamesStartOnTheFirstWeekday() {
        let names = ["S", "M", "T", "W", "Th", "F", "Sa"]
        #expect(UpcomingLayout.weekdaySymbols(firstWeekday: 1, symbols: names) == names)
        #expect(UpcomingLayout.weekdaySymbols(firstWeekday: 2, symbols: names).first == "M")
        #expect(UpcomingLayout.weekdaySymbols(firstWeekday: 2, symbols: names).last == "S")
    }

    /// The week grid's hours count from the civil midnight, in the zone the
    /// list was read in, whatever hour the planner's day starts at.
    @Test
    func theHoursCountFromMidnightInTheListsZone() {
        #expect(UpcomingLayout.midnightMs(of: Self.day, timeZone: "UTC") == Self.dayStart)
        #expect(
            UpcomingLayout.midnightMs(of: Self.day, timeZone: "Asia/Kolkata")
                == Self.dayStart - (5 * 3_600_000 + 30 * 60_000)
        )
        #expect(UpcomingLayout.midnightMs(of: "not a date", timeZone: "UTC") == nil)
    }

    /// Events share the task track as the calendar's timed tasks do, and one
    /// running past midnight is clamped to its day.
    @Test
    func eventsArePackedAndClampedToTheirDay() {
        let events = [
            UpcomingEvent(task: task("a"), startMs: at(9), endMs: at(10)),
            UpcomingEvent(task: task("b"), startMs: at(9, 30), endMs: at(11)),
            UpcomingEvent(task: task("c"), startMs: at(23), endMs: at(25))
        ]
        let placed = BlockLayout.placeEvents(events, fromMs: Self.dayStart, toMs: Self.dayStart + 86_400_000)
        #expect(placed.map(\.lane) == [0, 1, 0])
        #expect(placed.map(\.laneCount) == [2, 2, 1])
        #expect(placed.last?.endMs == Self.dayStart + 86_400_000)
    }

    /// With a day schedule waking at 07:00, the report lists 06:00 on the 5th
    /// under the 4th's planner day. The week grid's columns are civil days,
    /// so that task and block are drawn in the 5th's hours, not dropped from
    /// the 4th's; a block listed under both days is drawn once a column; and
    /// a task or block past the last column's midnight goes in its day's
    /// strip.
    @Test
    func theWeekGridDrawsAPlannerDaysSmallHoursInTheNextColumn() {
        let early = task("early", at: at(30))
        let evening = task("evening", at: at(20))
        let late = task("late", at: at(50))
        let night = block("night", at(30), at(30, 30))
        let straddle = block("straddle", at(30, 30), at(31, 30))
        let dawn = block("dawn", at(49), at(49, 30))
        let fourth = UpcomingSection(
            date: "2026-03-04",
            startMs: at(7),
            blocks: [night, straddle],
            rows: [UpcomingRow(task: evening, mark: .planned), UpcomingRow(task: early, mark: .planned)]
        )
        let fifth = UpcomingSection(
            date: "2026-03-05",
            startMs: at(31),
            blocks: [dawn, straddle],
            rows: [UpcomingRow(task: late, mark: .planned)]
        )
        let days = [fourth, fifth]
        let plans = days.map { UpcomingLayout.plan(of: $0, timeZone: Self.tz) }
        let columns = UpcomingLayout.weekColumns(of: days, plans: plans, timeZone: Self.tz)
        #expect(columns.map(\.fromMs) == [at(0), at(24)], "civil midnights, not wake")
        #expect(columns.map(\.toMs) == [at(24), at(48)])
        #expect(columns[0].events.map(\.id) == ["tsk_evening"])
        #expect(columns[0].blocks.isEmpty)
        #expect(columns[1].events.map(\.id) == ["tsk_early"], "06:00 on the 5th is in the 5th's hours")
        #expect(columns[1].blocks.map(\.block.id) == ["blk_night", "blk_straddle"], "each block once")
        #expect(columns[0].unreached.isEmpty)
        #expect(columns[1].unreached.map(\.id) == ["tsk_late"], "past the grid's hours, kept in the strip")
        #expect(columns[0].unreachedBlocks.isEmpty)
        #expect(
            columns[1].unreachedBlocks.map(\.block.id) == ["blk_dawn"],
            "a block past the grid's hours is kept in its day's strip"
        )
        #expect(columns[1].unreachedCount == 2, "the strip is sized for both")
        let hours = columns[1]
        let drawn = BlockLayout.placeEvents(hours.events, fromMs: hours.fromMs, toMs: hours.toMs)
        #expect(drawn.map(\.task.id) == ["tsk_early"], "the column's clamp keeps it")
    }

    /// Due and Target are marked by a glyph and a word, and a time-blocked
    /// task by its time; a task merely planned for the day has no mark.
    @Test
    func marksAreAGlyphAndAWord() {
        let row = { (mark: UpcomingRow.Mark) in UpcomingRow(task: self.task("x"), mark: mark) }
        #expect(UpcomingMark(row: row(.due), time: nil) == .due)
        #expect(UpcomingMark.due.label == L10n.Upcoming.due)
        #expect(UpcomingMark(row: row(.target), time: nil)?.label == L10n.Upcoming.target)
        #expect(UpcomingMark(row: row(.planned), time: nil) == nil)
        #expect(UpcomingMark(row: row(.planned), time: "9:00–10:00") == .time("9:00–10:00"))
        let symbols = [UpcomingMark.due, .target, .time("")].map(\.symbol)
        #expect(Set(symbols).count == 3, "each mark has a glyph of its own")
    }
}
