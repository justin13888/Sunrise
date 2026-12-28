import Foundation
import Testing

@testable import Sunrise

/// The calendar as the clock moves: over a day the clocks change, past
/// midnight with the app open, and into another zone.
@MainActor
struct CalendarClockTests {
    private static let toronto = "America/Toronto"
    private static let hour: Int64 = 3_600_000

    /// What a calendar reads for now, moved by a test.
    @MainActor
    private final class Clock {
        var ms: UInt64
        var zone: String
        init(_ iso: String, _ zone: String) {
            ms = Self.ms(iso)
            self.zone = zone
        }

        func move(to iso: String, zone: String? = nil) {
            ms = Self.ms(iso)
            self.zone = zone ?? self.zone
        }

        private static func ms(_ iso: String) -> UInt64 {
            UInt64((ISO8601DateFormatter().date(from: iso)?.timeIntervalSince1970 ?? 0) * 1000)
        }
    }

    private func model(_ vault: borrowing TestVault, _ clock: Clock) async -> CalendarModel {
        _ = try? await vault.bridge.reportTimeZone(clock.zone)
        let model = CalendarModel(bridge: vault.bridge) { (clock.ms, clock.zone) }
        await model.refresh()
        return model
    }

    private func civil(_ ms: Int64, _ zone: String = toronto) -> String {
        guard case let .floating(civil)? = try? scheduledTimeValue(ms: ms, kind: .floating, tz: zone) else {
            return ""
        }
        return civil
    }

    // MARK: - The days the clocks change

    /// Drawn, dragged and resized on 2030-03-10 and 2030-11-03, whose clocks
    /// go forward at 2:00 and back at 2:00: at every step the block is beside
    /// the label of the time it says, which is the line it was dropped on.
    @Test(arguments: [
        ("2030-03-10", "2030-03-10T16:00:00Z", 23, 8),
        ("2030-11-03", "2030-11-03T17:00:00Z", 25, 10)
    ])
    func aBlockIsWhereItsLabelIsOnADayTheClocksChange(
        date: String, noon: String, length: Int64, nineIsAfter: Int64
    ) async throws {
        let vault = try await TestVault()
        let model = await model(vault, Clock(noon, Self.toronto))
        let day = model.clock(dayOffset: 0)
        #expect(day.toMs - day.fromMs == length * Self.hour)

        let drawn = try #require(day.drawn(from: 9 * Self.hour, to: 10 * Self.hour, snapMinutes: 15))
        #expect(drawn.startMs == day.fromMs + nineIsAfter * Self.hour)
        await model.createBlock(
            fromMs: drawn.startMs, toMs: drawn.endMs, title: "Standup", kind: .zoned
        )
        var block = try #require(model.placed(dayOffset: 0).first)
        #expect(block.clock == ClockBounds(topMs: 9 * Self.hour, bottomMs: 10 * Self.hour))
        #expect(civil(block.startMs) == "\(date)T09:00:00")

        // Up over the change, to the 12 AM line.
        var item = GridSpan(startMs: block.startMs, endMs: block.endMs)
        let moved = day.dragged(.move, item, by: -9 * Self.hour, snapMinutes: 15)
        await model.planner.dropDrag(block.row, mode: .move, toMs: moved, timeZone: Self.toronto)
        block = try #require(model.placed(dayOffset: 0).first)
        #expect(civil(block.startMs) == "\(date)T00:00:00")
        #expect(block.clock == ClockBounds(topMs: 0, bottomMs: Self.hour))

        // Its end down over the change, to the 5 AM line.
        item = GridSpan(startMs: block.startMs, endMs: block.endMs)
        let end = day.dragged(.resizeEnd, item, by: 4 * Self.hour, snapMinutes: 15)
        await model.planner.dropDrag(block.row, mode: .resizeEnd, toMs: end, timeZone: Self.toronto)
        block = try #require(model.placed(dayOffset: 0).first)
        #expect(civil(block.endMs) == "\(date)T05:00:00")
        #expect(block.clock == ClockBounds(topMs: 0, bottomMs: 5 * Self.hour))
        await vault.bridge.shutdown()
    }

    /// A week's columns are one height, so 9:00 is on one line across them
    /// all, and only the day that changes marks an hour.
    @Test
    func aWeekWithAClockChangeKeepsItsColumnsLevel() async throws {
        let vault = try await TestVault()
        let model = await model(vault, Clock("2030-03-10T16:00:00Z", Self.toronto))
        model.span = .week
        await model.refresh()
        let days = (0..<7).map { model.clock(dayOffset: $0) }
        for (day, bounds) in zip(days, model.days) {
            let nine = try #require(day.drawn(from: 9 * Self.hour, to: 10 * Self.hour, snapMinutes: 15))
            #expect(civil(nine.startMs) == "\(bounds.date)T09:00:00")
            #expect(day.place(startMs: nine.startMs, endMs: nine.endMs).topMs == 9 * Self.hour)
            #expect(day.place(startMs: day.fromMs, endMs: day.toMs).bottomMs == 24 * Self.hour)
        }
        #expect(days.map(\.changes.count).reduce(0, +) == 1, "Sunday alone")
        let skipped = try #require(days.first?.changes.first)
        #expect(!skipped.repeated)
        #expect(skipped.clock == ClockBounds(topMs: 2 * Self.hour, bottomMs: 3 * Self.hour))
        let change = days[0].fromMs + 2 * Self.hour
        #expect(days[0].dropped(at: 2 * Self.hour + Self.hour / 2, snapMinutes: 15) == change)
        await vault.bridge.shutdown()
    }

    /// The hour that comes twice is one row, holding both.
    @Test
    func theRepeatedHourDrawsBothPassesSideBySide() async throws {
        let vault = try await TestVault()
        let model = await model(vault, Clock("2030-11-03T17:00:00Z", Self.toronto))
        let day = model.clock(dayOffset: 0)
        let first = day.fromMs + Self.hour
        for start in [first, first + Self.hour] {
            await model.createBlock(
                fromMs: start, toMs: start + Self.hour / 2, title: "Watch", kind: .instant
            )
        }
        let placed = model.placed(dayOffset: 0)
        #expect(placed.map(\.startMs).sorted() == [first, first + Self.hour])
        #expect(placed.allSatisfy { $0.clock.topMs == Self.hour && $0.laneCount == 2 })
        #expect(Set(placed.map(\.lane)) == [0, 1])
        #expect(day.changes == [
            ClockChangeItem(
                repeated: true, clock: ClockBounds(topMs: Self.hour, bottomMs: 2 * Self.hour)
            )
        ])
        #expect(day.dropped(at: Self.hour, snapMinutes: 15) == first)
        await vault.bridge.shutdown()
    }

    /// 12:30 to 1:45 before the clocks go back, made fifteen minutes longer:
    /// it ends at 1:00 for the second time, which no stored clock time reads
    /// as, so it is stored to 2:00 and never back to the first 1:00.
    @Test
    func anEndMovedIntoTheRepeatedHourNeverShortensItsBlock() async throws {
        let vault = try await TestVault()
        let model = await model(vault, Clock("2030-11-03T17:00:00Z", Self.toronto))
        let start = model.clock(dayOffset: 0).fromMs + Self.hour / 2
        let end = start + 5 * Self.hour / 4
        await model.createBlock(fromMs: start, toMs: end, title: "Watch", kind: .zoned)
        let row = try #require(model.placed(dayOffset: 0).first).row
        await model.planner.press(.longer, on: row, snapMinutes: 15, timeZone: Self.toronto)
        await model.planner.press(.commit, on: row, snapMinutes: 15, timeZone: Self.toronto)
        let block = try #require(model.placed(dayOffset: 0).first)
        #expect(civil(block.startMs) == "2030-11-03T00:30:00")
        #expect(civil(block.endMs) == "2030-11-03T02:00:00")
        #expect(block.endMs - block.startMs >= end + Self.hour / 4 - start)
        await vault.bridge.shutdown()
    }

    /// A night a wall clock repeats, and a start before it does.
    struct Night {
        let zone: String
        let date: String
        let noon: String
        let from: String
        let start: String
    }

    /// Added on the grid, then edited, to end in the second pass of the hour
    /// that repeats: stored to where that hour finishes, never to its first
    /// pass, which would cut the block short or refuse it (#1544). Lord
    /// Howe's repeats half an hour.
    @Test(arguments: [
        Night(
            zone: "America/New_York", date: "2026-11-01", noon: "2026-11-01T17:00:00Z",
            from: "2026-11-01T05:30:00Z", start: "01:30:00"
        ),
        Night(
            zone: "Australia/Lord_Howe", date: "2026-04-05", noon: "2026-04-05T01:30:00Z",
            from: "2026-04-04T14:45:00Z", start: "01:45:00"
        )
    ], [BlockTimeKind.zoned, .floating])
    func aBlockAddedOrEditedIntoTheRepeatedHourIsNeverCutShort(
        night: Night, kind: BlockTimeKind
    ) async throws {
        let vault = try await TestVault()
        let model = await model(vault, Clock(night.noon, night.zone))
        let from = Int64(Clock(night.from, night.zone).ms)
        // Shorter than what repeats, so the clock says it ends as early as
        // it starts or earlier.
        let toMs = from + Self.hour / 2

        await model.createBlock(fromMs: from, toMs: toMs, title: "Watch", kind: kind)
        #expect(model.errorMessage == nil)
        var block = try #require(model.placed(dayOffset: 0).first)
        #expect(civil(block.startMs, night.zone) == "\(night.date)T\(night.start)")
        #expect(civil(block.endMs, night.zone) == "\(night.date)T02:00:00")
        #expect(block.endMs >= toMs)

        // To the morning, from the adjuster, and back from the editor.
        await model.moveBlock(block.row, toStartMs: from + 8 * Self.hour, toEndMs: from + 9 * Self.hour)
        block = try #require(model.placed(dayOffset: 0).first)
        var form = try blockEditorForm(block: block.row.block, tz: night.zone)
        form.startsAtMs = from
        form.endsAtMs = toMs
        await model.apply(form, to: block.row, timeZone: night.zone)
        #expect(model.errorMessage == nil)
        block = try #require(model.placed(dayOffset: 0).first)
        #expect(block.startMs == from)
        #expect(civil(block.endMs, night.zone) == "\(night.date)T02:00:00")
        #expect(BlockTimeKind(block.row.block.endsAt) == kind)
        await vault.bridge.shutdown()
    }

    /// A new name typed with an end that cannot be kept (#1601): the editor stays
    /// open and says why, nothing is written, and with an end that can be kept
    /// the name is saved and the editor closes. Adjusting the times says the same.
    @Test
    func aRefusedSaveKeepsTheEditorOpenWithWhatWasTyped() async throws {
        let vault = try await TestVault()
        let model = await model(vault, Clock("2026-11-01T17:00:00Z", Self.toronto))
        // 1:15 to 2:00, and its end picked at the second 1:15.
        let from = Int64(Clock("2026-11-01T05:15:00Z", Self.toronto).ms)
        let second = from + Self.hour
        await model.createBlock(
            fromMs: from, toMs: from + 7 * Self.hour / 4, title: "Watch", kind: .floating
        )
        let row = try #require(model.placed(dayOffset: 0).first).row
        var form = try blockEditorForm(block: row.block, tz: Self.toronto)
        form.title = "Night watch"
        form.endsAtMs = second

        let saving = SheetSave()
        var closed = false
        await saving.run({
            await model.apply(form, to: row, timeZone: Self.toronto)
        }, close: { closed = true })
        #expect(!closed)
        let reason = try #require(saving.refusal)
        #expect(reason.contains("nothing was saved"))
        #expect(try #require(model.placed(dayOffset: 0).first).row == row, "and nothing was")

        // The editor as drawn makes room under its form for the reason.
        let stage = Stage { BlockEditorView(model: model, row: row, saving: saving) }
        #expect(await Stage.eventually { stage.roomUnderList > 20 })
        saving.dismissRefusal()
        #expect(await Stage.eventually { stage.roomUnderList < 20 })
        stage.close()

        let adjusting = SheetSave()
        await adjusting.run({ await model.moveBlock(row, toStartMs: from, toEndMs: second) }, close: nil)
        #expect(adjusting.refusal == reason)

        form.endsAtMs = from + 3 * Self.hour
        await saving.run({
            await model.apply(form, to: row, timeZone: Self.toronto)
        }, close: { closed = true })
        #expect(closed)
        #expect(saving.refusal == nil && model.errorMessage == nil)
        #expect(try #require(model.placed(dayOffset: 0).first).row.title == "Night watch")
        await vault.bridge.shutdown()
    }

    @Test
    func aHeightOnTheColumnIsATimeOnTheClock() {
        let metrics = CalendarMetrics(hourHeight: 50)
        #expect(metrics.offset(clockMs: 9 * Self.hour) == 450)
        #expect(metrics.clock(at: 450) == 9 * Self.hour)
        #expect(metrics.clock(at: -10) == 0)
        #expect(metrics.clock(at: 9_999) == 24 * Self.hour)
        #expect(metrics.clock(across: -25) == -Self.hour / 2)
    }

    // MARK: - An open calendar

    /// Left on today overnight, the calendar is on the new today; turned to
    /// another date, it stays there.
    @Test
    func anOpenCalendarFollowsTodayAndKeepsAnyOtherDate() async throws {
        let vault = try await TestVault()
        let clock = Clock("2030-05-14T16:00:00Z", Self.toronto)
        let model = await model(vault, clock)
        #expect(model.days.map(\.date) == ["2030-05-14"])

        clock.move(to: "2030-05-15T13:00:00Z")
        await model.refresh()
        #expect(model.days.map(\.date) == ["2030-05-15"], "today moved, and the calendar with it")

        await model.step(3)
        clock.move(to: "2030-05-16T13:00:00Z")
        await model.refresh()
        #expect(model.days.map(\.date) == ["2030-05-18"], "the date the user turned to")
        await vault.bridge.shutdown()
    }

    /// A flight to Tokyo leaves the calendar on the date it was on, drawn from
    /// Tokyo's midnight.
    @Test
    func anOpenCalendarKeepsItsDateInANewZone() async throws {
        let vault = try await TestVault()
        let clock = Clock("2030-05-14T16:00:00Z", Self.toronto)
        let model = await model(vault, clock)
        await model.step(3)
        #expect(model.days.map(\.date) == ["2030-05-17"])

        clock.move(to: "2030-05-15T01:00:00Z", zone: "Asia/Tokyo")
        await model.refresh()
        #expect(model.days.map(\.date) == ["2030-05-17"])
        #expect(civil(model.windowStartMs, "Asia/Tokyo") == "2030-05-17T00:00:00")
        await vault.bridge.shutdown()
    }

    // MARK: - Home

    /// A block cut at midnight says one length on both clocks.
    @Test
    func theTimeAtHomeIsTheSpanTheChipDraws() throws {
        let start: Int64 = 1_904_860_800_000 // 2030-05-13T00:00:00Z
        let (from, to) = (start + 22 * Self.hour, start + 26 * Self.hour)
        let row = BlockGridRow(
            block: BlockItem(
                id: "blk_night",
                createdAt: 0,
                updatedAt: 0,
                streamId: inboxStreamId(),
                startsAt: .zoned(civil: civil(from, "UTC"), tz: "UTC"),
                endsAt: .zoned(civil: civil(to, "UTC"), tz: "UTC"),
                title: nil,
                titleTrackTask: false,
                tasks: [],
                deleted: false
            ),
            title: nil,
            taskTitles: [],
            occurrenceKey: nil
        )
        let placed = try #require(BlockLayout.place(
            rows: [row], fromMs: start, toMs: start + 24 * Self.hour, timeZone: "UTC"
        ).first)
        let kolkata = "Asia/Kolkata"
        let span = UpcomingClock.span(fromMs: from, toMs: start + 24 * Self.hour, timeZone: kolkata)
        #expect(placed.homeSpan(home: kolkata, timeZone: "UTC") == L10n.Time.atHome(time: span))
        #expect(placed.homeSpan(home: nil, timeZone: "UTC") == nil)
    }
}
