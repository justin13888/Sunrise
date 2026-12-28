import Foundation
import Testing

@testable import Sunrise

/// Grid layout, without a vault, a window or a clock.
///
/// Everything here is a decision about what the user sees when two
/// commitments collide, which is exactly the case a manual pass is worst at
/// reproducing on purpose.
struct BlockLayoutTests {
    private static let tz = "UTC"
    /// 2026-03-04T00:00:00Z.
    private static let dayStart: Int64 = 1_772_582_400_000

    private func at(_ hour: Int, _ minute: Int = 0) -> Int64 {
        Self.dayStart + Int64(hour) * 3_600_000 + Int64(minute) * 60_000
    }

    private func row(
        _ id: String,
        _ from: Int64,
        _ to: Int64,
        title: String? = nil,
        occurrence: String? = nil
    ) -> BlockGridRow {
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
            occurrenceKey: occurrence
        )
    }

    /// **A repeating block is drawn on every day it occurs.** The week query
    /// returns one row per occurrence, all with the block's id; keyed by the
    /// id alone, the grid's `ForEach` would hold seven chips with one
    /// identity and draw whichever it kept.
    @Test
    func everyEventOfARepeatingBlockIsItsOwnChip() {
        let day: Int64 = 86_400_000
        let week = (0..<7).map { offset in
            row(
                "daily",
                at(9) + Int64(offset) * day,
                at(10) + Int64(offset) * day,
                occurrence: "2026-03-0\(4 + offset)T09:00"
            )
        }
        let whole = BlockLayout.place(
            rows: week,
            fromMs: Self.dayStart,
            toMs: Self.dayStart + 7 * day,
            timeZone: Self.tz
        )
        #expect(whole.count == 7)
        #expect(Set(whole.map(\.id)).count == 7, "one identity per event")
        #expect(Set(whole.map(\.blockId)) == ["blk_daily"], "one block behind them")
        for offset in 0..<7 {
            let from = Self.dayStart + Int64(offset) * day
            let placed = BlockLayout.place(
                rows: week, fromMs: from, toMs: from + day, timeZone: Self.tz
            )
            #expect(placed.count == 1, "day \(offset) draws its own event")
            #expect(placed.first?.startMs == at(9) + Int64(offset) * day)
            #expect(placed.first?.row.occurrenceKey == "2026-03-0\(4 + offset)T09:00")
        }
    }

    /// A block that does not recur keeps its id as its key, so nothing that
    /// already keyed a chip by its block moves.
    @Test
    func aOneOffBlockIsKeyedByItsId() {
        #expect(row("a", at(9), at(10)).gridKey == "blk_a")
        #expect(row("a", at(9), at(10), occurrence: "2026-03-04T09:00").gridKey == "blk_a@2026-03-04T09:00")
    }

    private func place(_ rows: [BlockGridRow]) -> [PlacedBlock] {
        BlockLayout.place(
            rows: rows,
            fromMs: Self.dayStart,
            toMs: Self.dayStart + 86_400_000,
            timeZone: Self.tz
        )
    }

    @Test
    func aBlockInsideTheDayKeepsItsOwnTimes() {
        let placed = place([row("a", at(9), at(10))])
        #expect(placed.count == 1)
        #expect(placed[0].startMs == at(9))
        #expect(placed[0].endMs == at(10))
        #expect(placed[0].laneCount == 1)
    }

    /// `Query::DayBlocks` returns anything *overlapping* the day — the doc is
    /// explicit that a block running past midnight is on both days. Drawn
    /// unclamped it would start above the top of the view and be invisible.
    @Test
    func aBlockRunningInFromYesterdayIsDrawnFromTheTopOfTheDay() {
        let placed = place([row("a", at(-3), at(2))])
        #expect(placed.count == 1)
        #expect(placed[0].startMs == Self.dayStart)
        #expect(placed[0].endMs == at(2))
    }

    @Test
    func aBlockRunningPastMidnightIsClampedToTheBottom() {
        let placed = place([row("a", at(22), at(26))])
        #expect(placed[0].endMs == Self.dayStart + 86_400_000)
    }

    /// A block that ends exactly when the window opens shares no time with it.
    @Test
    func aBlockEndingAtTheStartOfTheDayIsNotOnIt() {
        #expect(place([row("a", at(-2), Self.dayStart)]).isEmpty)
    }

    @Test
    func overlappingBlocksShareTheWidthRatherThanHidingEachOther() {
        let placed = place([row("a", at(9), at(11)), row("b", at(10), at(12))])
        #expect(placed.count == 2)
        #expect(placed.allSatisfy { $0.laneCount == 2 })
        #expect(Set(placed.map(\.lane)) == [0, 1])
    }

    /// Back-to-back blocks are not a conflict, and they must not cost a column
    /// either — a day of hourly meetings would otherwise draw as a row of
    /// slivers.
    @Test
    func consecutiveBlocksReuseTheSameColumn() {
        let placed = place([row("a", at(9), at(10)), row("b", at(10), at(11))])
        #expect(placed.allSatisfy { $0.laneCount == 1 })
    }

    /// A overlaps B and B overlaps C, but A and C do not touch. Sizing pairs
    /// independently would give A and C the same column and draw them on top
    /// of one another.
    @Test
    func transitivelyOverlappingBlocksAllShareTheWidth() {
        let placed = place([
            row("a", at(9), at(11)),
            row("b", at(10), at(13)),
            row("c", at(12), at(14))
        ])
        #expect(placed.count == 3)
        #expect(placed.allSatisfy { $0.laneCount == 2 })
        let byId = Dictionary(uniqueKeysWithValues: placed.map { ($0.id, $0.lane) })
        #expect(byId["blk_a"] != byId["blk_b"])
        #expect(byId["blk_c"] == byId["blk_a"], "c reuses a's column; they do not overlap")
    }

    @Test
    func placementIsOrderedByStartAndStableForATie() {
        let placed = place([row("b", at(9), at(10)), row("a", at(9), at(10))])
        #expect(placed.map(\.id) == ["blk_a", "blk_b"])
    }

    /// The conflicts come from the domain; layout only decides which of them
    /// are on the day being drawn.
    @Test
    func onlyConflictsTouchingTheWindowAreShaded() {
        let onDay = BlockConflict(a: "blk_a", b: "blk_b", fromMs: at(10), toMs: at(11))
        let elsewhere = BlockConflict(
            a: "blk_c",
            b: "blk_d",
            fromMs: at(-10),
            toMs: at(-9)
        )
        let shaded = BlockLayout.shade(
            conflicts: [onDay, elsewhere],
            fromMs: Self.dayStart,
            toMs: Self.dayStart + 86_400_000
        )
        #expect(shaded.map(\.id) == ["blk_a|blk_b"])
    }

    // MARK: - Timed tasks

    private func task(_ id: String, at start: Int64?, estimateS: UInt64? = nil) -> TaskItem {
        Fixture.task(id: "tsk_\(id)", estimateS: estimateS, scheduledAt: start.map { .instant(at: $0) })
    }

    private func layOut(_ rows: [BlockGridRow] = [], tasks: [TaskItem] = []) -> DayLayout {
        BlockLayout.layOut(
            rows: rows,
            tasks: BlockLayout.timed(tasks, defaultDurationS: 30 * 60, timeZone: Self.tz),
            fromMs: Self.dayStart,
            toMs: Self.dayStart + 86_400_000,
            timeZone: Self.tz
        )
    }

    private func placeTasks(_ tasks: [TaskItem]) -> [PlacedTask] { layOut(tasks: tasks).tasks }

    /// A timed task is drawn as long as the planner's slot for it: its
    /// estimate, or the default duration when it has none.
    @Test
    func aTimedTaskSpansItsEstimateOrTheDefault() {
        let placed = placeTasks([
            task("a", at: at(9), estimateS: 90 * 60),
            task("b", at: at(14))
        ])
        #expect(placed.map(\.id) == ["tsk_a", "tsk_b"])
        #expect(placed.map(\.startMs) == [at(9), at(14)])
        #expect(placed.map(\.endMs) == [at(10, 30), at(14, 30)])
    }

    /// A task with no plan, or an all-day one, has no time to sit at on a
    /// time grid, and a task planned for another day is not on this one.
    @Test
    func onlyTasksTimedOnTheDayArePlaced() {
        let allDay = Fixture.task(id: "tsk_c", scheduledAt: .allDay(date: "2026-03-04"))
        let placed = placeTasks([
            task("a", at: nil),
            task("b", at: at(9) + 86_400_000),
            allDay,
            task("d", at: at(8))
        ])
        #expect(placed.map(\.id) == ["tsk_d"])
    }

    /// Two tasks that overlap share the column's width, as two blocks do; one running past midnight is clamped to the day.
    @Test
    func overlappingTasksShareTheWidthAndALateOneIsClamped() {
        let placed = placeTasks([
            task("a", at: at(9), estimateS: 3_600),
            task("b", at: at(9, 30)),
            task("c", at: at(23, 45), estimateS: 3_600)
        ])
        #expect(placed.map(\.lane) == [0, 1, 0])
        #expect(placed.map(\.laneCount) == [2, 2, 1])
        #expect(placed.last?.endMs == Self.dayStart + 86_400_000)
    }

    /// A task estimated past a week is drawn for seven days, the slot the
    /// planner gives it (`planner/world.rs`), so it ends seven days after it
    /// starts and is gone from the eighth day's column.
    @Test
    func aTaskIsDrawnNoLongerThanThePlannersSevenDaySlot() {
        let day: Int64 = 86_400_000
        let long = task("a", at: at(9) - 7 * day, estimateS: 30 * 86_400)
        #expect(placeTasks([long]).first?.endMs == at(9))
        #expect(placeTasks([task("b", at: at(9) - 8 * day, estimateS: 30 * 86_400)]).isEmpty)
    }

    // MARK: - Widths

    /// #1449: a task beside no block at its time is as wide as the column,
    /// however many blocks the rest of the day has, and one that overlaps a
    /// block shares the width with it alone.
    @Test
    func aTaskIsNarrowedOnlyByWhatItOverlaps() throws {
        let day = layOut(
            [row("standup", at(9), at(10)), row("review", at(13), at(14))],
            tasks: [
                task("dentist", at: at(17, 30), estimateS: 3_600),
                task("notes", at: at(13, 30), estimateS: 3_600)
            ]
        )
        func width(_ lane: Int, _ count: Int) -> CGFloat {
            LaneFrame(lane: lane, of: count, columnWidth: 160).width
        }
        let dentist = try #require(day.tasks.first { $0.id == "tsk_dentist" })
        #expect(width(dentist.lane, dentist.laneCount) == 158, "the column, less a point either side")
        let standup = try #require(day.blocks.first { $0.id == "blk_standup" })
        #expect(width(standup.lane, standup.laneCount) == 158, "a block no task overlaps keeps it too")
        let notes = try #require(day.tasks.first { $0.id == "tsk_notes" })
        let review = try #require(day.blocks.first { $0.id == "blk_review" })
        #expect(width(notes.lane, notes.laneCount) == 78)
        #expect(width(review.lane, review.laneCount) == 78)
        #expect(Set([notes.lane, review.lane]) == [0, 1], "side by side, not one over the other")
    }

    /// Lanes share the width evenly, and where a share would be too thin to
    /// read they overlap instead of running onto the next day's column.
    @Test
    func lanesNeverLeaveTheirColumn() {
        let halves = (0..<2).map { LaneFrame(lane: $0, of: 2, columnWidth: 100) }
        #expect(halves.map(\.x) == [1, 51])
        #expect(halves.map(\.width) == [48, 48])
        for column in [CGFloat(20), 40, 100] {
            for count in 1...8 {
                let last = LaneFrame(lane: count - 1, of: count, columnWidth: column)
                #expect(last.x + last.width <= column, "\(count) lanes in \(column) points")
            }
        }
    }

    // MARK: - A plan's preview

    private func preview(_ day: DayLayout, _ ghosts: [PlanGhost], moving: Set<String>) -> DayLayout {
        BlockLayout.preview(
            day,
            ghosts: ghosts,
            moving: moving,
            fromMs: Self.dayStart,
            toMs: Self.dayStart + 86_400_000,
            timeZone: Self.tz
        )
    }

    /// With a plan on screen, what it does not move makes room for where the
    /// item would land, the ghost takes the lane it would have there, and the
    /// dragged chip keeps the place it has.
    @Test
    func aPlansGhostTakesTheLaneTheDropWouldGiveIt() throws {
        let day = layOut([row("fixed", at(9), at(10))], tasks: [task("moved", at: at(14))])
        #expect(day.blocks.first?.laneCount == 1)
        let ghost = PlanGhost(
            item: "tsk_moved",
            role: .subject,
            before: GridSpan(startMs: at(14), endMs: at(14, 30)),
            after: GridSpan(startMs: at(9), endMs: at(9, 30)),
            severity: nil
        )
        let after = preview(day, [ghost], moving: ["tsk_moved"])
        let fixed = try #require(after.blocks.first)
        #expect(fixed.laneCount == 2, "it makes room")
        let moved = try #require(after.tasks.first)
        #expect(moved.startMs == at(14) && moved.laneCount == 1, "the chip has not moved")
        let placed = try #require(after.ghosts.first)
        #expect(placed.before == GridLane(lane: 0, count: 1))
        #expect(placed.after.count == 2)
        #expect(placed.after.lane != fixed.lane, "beside the block, not over it")
    }

    /// Moving the item away hands its lane back to what it overlapped.
    @Test
    func aPlanThatMovesAnItemAwayGivesItsWidthBack() throws {
        let day = layOut([row("fixed", at(9), at(10))], tasks: [task("moved", at: at(9))])
        #expect(day.blocks.first?.laneCount == 2)
        let ghost = PlanGhost(
            item: "tsk_moved",
            role: .subject,
            before: GridSpan(startMs: at(9), endMs: at(9, 30)),
            after: GridSpan(startMs: at(15), endMs: at(15, 30)),
            severity: nil
        )
        let after = preview(day, [ghost], moving: ["tsk_moved"])
        #expect(after.blocks.first?.laneCount == 1)
        #expect(after.ghosts.first?.before.count == 2)
        #expect(after.ghosts.first?.after == GridLane(lane: 0, count: 1))
        #expect(preview(day, [], moving: []) == day, "no plan, no change")
    }

    @Test
    func aGhostKnowsWhetherItIsATask() {
        let task = PlanGhost(item: "tsk_a", role: .subject, before: nil, after: nil, severity: nil)
        let block = PlanGhost(item: "blk_a", role: .rippled, before: nil, after: nil, severity: nil)
        #expect(task.isTask)
        #expect(!block.isTask)
    }
}

/// The line under a drag, which VoiceOver is told whenever it changes
/// (`PlanSummaryLine`, and Upcoming's own three).
struct PlanSummaryTests {
    private func diff(committable: Bool = true, truncated: Bool) -> PlanDiffItem {
        PlanDiffItem(
            id: "diff",
            moves: [],
            unscheduled: [
                PlanUnscheduledItem(
                    item: "tsk_1", before: .unplanned, day: "2026-03-04", reason: .noRoomInDay
                )
            ],
            unplaced: [],
            violations: [],
            committable: committable,
            truncated: truncated
        )
    }

    /// A search that ran out of budget may have missed an arrangement, and
    /// the line says so; one that finished says nothing of it (#1560).
    @Test
    func aSearchThatStoppedEarlySaysThereMayBeABetterWay() {
        #expect(PlanGhosts.summary(of: diff(truncated: false)) == "Moves 0 · 1 unscheduled")
        #expect(
            PlanGhosts.summary(of: diff(truncated: true))
                == "Moves 0 · 1 unscheduled. There may be a better way to fit everything in."
        )
        let refused = diff(committable: false, truncated: true)
        #expect(PlanGhosts.summary(of: refused) == L10n.Calendar.planRefused)
    }
}
