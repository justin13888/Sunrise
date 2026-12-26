import Foundation
import Testing

@testable import Sunrise

/// The calendar against a real vault: draw a block, drop a task on it, collide
/// two of them and resolve it.
@MainActor
struct CalendarModelTests {
    private func model(_ vault: borrowing TestVault) async -> CalendarModel {
        let model = CalendarModel(bridge: vault.bridge)
        await model.refresh()
        return model
    }

    private func hour(_ model: CalendarModel, _ offset: Int) -> Int64 {
        model.windowStartMs + Int64(offset) * 3_600_000
    }

    private func draft(_ title: String) -> TaskDraftIn {
        TaskDraftIn(
            title: title,
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: nil,
            scheduledAt: nil,
            dueAt: nil,
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: nil
        )
    }

    @Test
    func aBlockDrawnOnTheGridComesBackOnIt() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        await model.createBlock(
            fromMs: hour(model, 9),
            toMs: hour(model, 10),
            title: "Deep work",
            kind: .zoned
        )

        #expect(model.rows.count == 1)
        // `#require`, not a subscript: an empty result is a failed expectation
        // to report, and indexing one takes the whole runner down with it —
        // which loses every test after this one as well as this one's reason.
        let placed = model.placed(dayOffset: 0)
        #expect(placed.count == 1)
        let first = try #require(placed.first)
        #expect(first.row.title == "Deep work")
        #expect(first.startMs == hour(model, 9))
        await vault.bridge.shutdown()
    }

    /// **What a block reminder's link needs.** `ReminderPlan` gives every
    /// block notification a `sunrise://entity/<blk_…>` link, and the calendar
    /// it opens is anchored on today — so an alert for Thursday's block
    /// landed on a grid the block was not drawn on, with nothing on screen to
    /// say the link had gone anywhere but where it meant to.
    @Test
    func revealingABlockMovesTheGridOntoItsDay() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        await model.createBlock(
            fromMs: hour(model, 9),
            toMs: hour(model, 10),
            title: "Quarterly review",
            kind: .zoned
        )
        let id = try #require(model.rows.first?.block.id)

        await model.step(3)
        #expect(model.row(id) == nil, "three days on, the block is off the grid")

        let revealed = await model.reveal(id)

        #expect(revealed?.block.id == id)
        #expect(model.placed(dayOffset: 0).map(\.id) == [id])
        await vault.bridge.shutdown()
    }

    /// A block deleted on another device between the alert and the tap. The
    /// grid stays where it is rather than jumping to 1970, which is where an
    /// unresolved start would put it.
    @Test
    func revealingABlockThatIsNotThereLeavesTheGridAlone() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let anchor = model.anchorMs

        #expect(await model.reveal("blk_01ARZ3NDEKTSV4RRFFQ69G5FAV") == nil)

        #expect(model.anchorMs == anchor)
        await vault.bridge.shutdown()
    }

    /// **The regression test for a core and a client that disagreed about
    /// which day it is.**
    ///
    /// `Query::DayBlocks` folds the civil day in the *core's* device zone,
    /// while the grid draws it in the zone the OS gives the app. A core that
    /// could not name the OS zone fell back to UTC, and the two then covered
    /// windows offset by hours — so blocks plainly on the grid came back from
    /// the query as nothing at all.
    ///
    /// Both ends of the day are what pins it, at any offset and any time of
    /// day: whenever the device is not on UTC, one of these two falls on a
    /// different UTC date to the other, so a UTC window can never hold both.
    @Test
    func bothEndsOfTheCivilDayAreOnTheGrid() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        await model.createBlock(
            fromMs: hour(model, 0), toMs: hour(model, 1), title: "First thing", kind: .zoned
        )
        await model.createBlock(
            fromMs: hour(model, 22), toMs: hour(model, 23), title: "Last thing", kind: .zoned
        )

        #expect(
            Set(model.rows.compactMap(\.title)) == ["First thing", "Last thing"],
            "the day the grid draws must be the day the core queried"
        )
        await vault.bridge.shutdown()
    }

    /// A block made with a task bound and **no** title takes the task's own
    /// title, on purpose: the core shadow-copies the bound task's title. A
    /// title composed here would be a second copy that could disagree with it.
    @Test
    func aBlockMadeForATaskTakesTheTasksOwnTitle() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(draft("Draft the proposal"))
        let task = try #require(list.tasks.first)
        let model = await model(vault)

        await model.createBlock(
            fromMs: hour(model, 14), toMs: hour(model, 15), title: nil, kind: .zoned, tasks: [task.id]
        )

        let row = try #require(model.rows.first)
        #expect(row.title == "Draft the proposal")
        #expect(row.block.tasks == [task.id])
        #expect(row.taskTitles == ["Draft the proposal"])
        await vault.bridge.shutdown()
    }

    /// The grid draws the open tasks planned for a time on the days it
    /// shows, apart from blocks, and leaves out one planned for a day with
    /// no time, one planned for another day and one that is done.
    @Test
    func theGridDrawsTheOpenTimedTasksOnItsDays() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        func plan(_ title: String, _ at: TimeValue?) async throws -> EntityRef {
            var new = draft(title)
            new.scheduledAt = at
            return try await vault.bridge.submit(.createTask(draft: new)).entity
        }
        func zoned(_ hours: Int) throws -> TimeValue {
            try scheduledTimeValue(ms: hour(model, hours), kind: .zoned, tz: model.timeZone)
        }
        _ = try await plan("Timed", zoned(10))
        _ = try await plan("Tomorrow", zoned(34))
        let date = DayScheduleModel.civilDate(ms: hour(model, 12), timeZone: model.timeZone)
        _ = try await plan("All day", .allDay(date: date))
        let done = try await plan("Done", zoned(11))
        _ = try await vault.bridge.submit(.completeTask(id: done))

        await model.refresh()

        #expect(model.placedTasks(dayOffset: 0).map(\.task.title) == ["Timed"])
        #expect(model.rows.isEmpty)
        await vault.bridge.shutdown()
    }
}

/// The rest of the suite, in an extension so neither body passes
/// swiftlint's type-length limit.
extension CalendarModelTests {
    /// A week grid stepped back into a past week draws a task on its last
    /// column: the week's read reaches every day it shows, not only the
    /// days after "now".
    @Test
    func aPastWeekGridDrawsATaskOnItsLastDay() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        model.span = .week
        await model.step(-2)
        let at = model.dayStartMs(offset: 6) + 10 * 3_600_000
        _ = try await plannedTask(
            "Late in the week", at: scheduledTimeValue(ms: at, kind: .zoned, tz: model.timeZone), in: vault
        )

        await model.refresh()

        #expect(model.placedTasks(dayOffset: 6).map(\.task.title) == ["Late in the week"])
        #expect((0..<6).allSatisfy { model.placedTasks(dayOffset: $0).isEmpty })
        await vault.bridge.shutdown()
    }

    /// A task planned two days before the window with a three-day estimate
    /// still covers the window's first day, so it is drawn from its top.
    @Test
    func aLongTaskThatStartedBeforeTheWindowIsDrawnOnIt() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        await model.step(-3)
        let at = hour(model, -40)
        _ = try await plannedTask(
            "Long haul",
            at: scheduledTimeValue(ms: at, kind: .zoned, tz: model.timeZone),
            estimateS: 3 * 86_400,
            in: vault
        )

        await model.refresh()

        let placed = try #require(model.placedTasks(dayOffset: 0).first)
        #expect(placed.task.title == "Long haul")
        #expect(placed.startMs == model.windowStartMs)
        #expect(placed.endMs == model.dayStartMs(offset: 1))
        await vault.bridge.shutdown()
    }

    /// A task with no estimate is drawn as long as the vault's
    /// `planner.default_task_duration_s`, not the 30-minute fallback.
    @Test
    func aTaskWithNoEstimateTakesTheDefaultDurationPreference() async throws {
        let vault = try await TestVault()
        _ = try await vault.bridge.submit(
            .setPreference(key: "planner.default_task_duration_s", value: .uint(value: 5400), target: .vault)
        )
        let model = await model(vault)
        let at = hour(model, 10)
        _ = try await plannedTask(
            "Unestimated", at: scheduledTimeValue(ms: at, kind: .zoned, tz: model.timeZone), in: vault
        )

        await model.refresh()

        #expect(model.time.settings.defaultTaskDurationS == 5400)
        let placed = try #require(model.placedTasks(dayOffset: 0).first)
        #expect(placed.endMs - placed.startMs == 5_400_000)
        await vault.bridge.shutdown()
    }

    private func plannedTask(
        _ title: String, at: TimeValue?, estimateS: UInt64? = nil, in vault: borrowing TestVault
    ) async throws -> EntityRef {
        var new = draft(title)
        new.scheduledAt = at
        new.estimatedDurationS = estimateS
        return try await vault.bridge.submit(.createTask(draft: new)).entity
    }

    /// The whole Resolve flow, and the one thing that must survive it: the
    /// union's time range.
    @Test
    func twoOverlappingBlocksAreShadedAndMergeIntoTheirUnion() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        await model.createBlock(
            fromMs: hour(model, 9), toMs: hour(model, 11), title: "Deep work", kind: .zoned
        )
        await model.createBlock(
            fromMs: hour(model, 10), toMs: hour(model, 13), title: "Design review", kind: .zoned
        )

        #expect(model.conflicts.count == 1)
        let conflict = try #require(model.conflicts.first)
        #expect(conflict.fromMs == hour(model, 10))
        #expect(conflict.toMs == hour(model, 11))
        #expect(model.shading(dayOffset: 0).count == 1)

        await model.merge(conflict)

        #expect(model.rows.count == 1, "both originals are tombstoned")
        #expect(model.conflicts.isEmpty)
        let placed = try #require(model.placed(dayOffset: 0).first)
        #expect(placed.startMs == hour(model, 9))
        #expect(placed.endMs == hour(model, 13))
        #expect(placed.row.title == "Deep work + Design review")
        await vault.bridge.shutdown()
    }

    /// Back-to-back is not a conflict — the rule that lives in the domain
    /// precisely so a client cannot decide otherwise.
    @Test
    func backToBackBlocksAreNotAConflict() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        await model.createBlock(
            fromMs: hour(model, 9), toMs: hour(model, 10), title: "Standup", kind: .zoned
        )
        await model.createBlock(
            fromMs: hour(model, 10), toMs: hour(model, 11), title: "Focus", kind: .zoned
        )

        #expect(model.rows.count == 2)
        #expect(model.conflicts.isEmpty)
        await vault.bridge.shutdown()
    }

    /// Dragging a block must not change what *kind* of commitment it is. A
    /// floating block moved an hour later is still floating; pinning it to a
    /// zone would silently decide that it no longer travels with the user.
    @Test
    func movingABlockPreservesItsTimeKind() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        await model.createBlock(
            fromMs: hour(model, 9), toMs: hour(model, 10), title: "Reading", kind: .floating
        )
        let before = try #require(model.rows.first)
        guard case .floating = before.block.startsAt else {
            Issue.record("the block was not created as floating")
            return
        }

        await model.moveBlock(before, toStartMs: hour(model, 15), toEndMs: hour(model, 16))

        let after = try #require(model.rows.first)
        guard case .floating = after.block.startsAt else {
            Issue.record("moving a floating block pinned it to a zone")
            return
        }
        #expect(model.placed(dayOffset: 0).first?.startMs == hour(model, 15))
        await vault.bridge.shutdown()
    }

    /// The three kinds are distinguishable after a round trip. If they were
    /// not, the picker would be decoration.
    @Test
    func eachTimeKindSurvivesTheRoundTrip() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        for (index, kind) in [BlockTimeKind.zoned, .floating, .instant].enumerated() {
            await model.createBlock(
                fromMs: hour(model, 8 + index * 2),
                toMs: hour(model, 9 + index * 2),
                title: kind.rawValue,
                kind: kind
            )
        }

        let byTitle = Dictionary(
            uniqueKeysWithValues: model.rows.map { ($0.title ?? "", $0.block.startsAt) }
        )
        #expect(BlockTimeKind(try #require(byTitle["zoned"])) == .zoned)
        #expect(BlockTimeKind(try #require(byTitle["floating"])) == .floating)
        #expect(BlockTimeKind(try #require(byTitle["instant"])) == .instant)
        await vault.bridge.shutdown()
    }

    @Test
    func unbindingATaskLeavesTheBlockStanding() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(draft("Write the report"))
        let task = try #require(list.tasks.first)
        let model = await model(vault)
        await model.createBlock(
            fromMs: hour(model, 9), toMs: hour(model, 10), title: nil, kind: .zoned, tasks: [task.id]
        )
        let block = try #require(model.rows.first).block.id

        await model.unbind(task: task.id, from: block)

        let row = try #require(model.rows.first)
        #expect(row.block.tasks.isEmpty)
        #expect(row.title == "Write the report", "the shadow copy survives the unbind")
        await vault.bridge.shutdown()
    }

    /// A week grid draws seven columns starting on the `week_start`
    /// preference, Sunday by default, which is the day `Query::WeekBlocks`
    /// starts on too. A mismatch would put the right blocks in the wrong
    /// column, which reads as a sync failure.
    @Test
    func aWeekGridStartsOnTheWeekStartPreference() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        model.span = .week
        await model.refresh()

        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: model.timeZone) ?? .current
        let first = Date(timeIntervalSince1970: Double(model.windowStartMs) / 1000)
        let last = Date(timeIntervalSince1970: Double(model.windowEndMs) / 1000)
        #expect(calendar.dateComponents([.day], from: first, to: last).day == 7)
        #expect(calendar.component(.weekday, from: first) == 1, "Sunday")

        // Chosen in Settings, on the model the calendar shares with it.
        await model.time.setWeekStart(.mo)
        await model.refresh()
        let moved = Date(timeIntervalSince1970: Double(model.windowStartMs) / 1000)
        #expect(calendar.component(.weekday, from: moved) == 2, "Monday")
        await vault.bridge.shutdown()
    }

    /// Every preference day maps to the weekday `Calendar` counts it as.
    @Test
    func everyWeekStartMapsToItsCalendarWeekday() {
        let days: [Weekday] = [.su, .mo, .tu, .we, .th, .fr, .sa]
        #expect(days.map(\.calendarWeekday) == Array(1...7))
    }

    /// Keep both is a documented no-op. It writes nothing and says so.
    @Test
    func keepingBothWritesNothing() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        await model.createBlock(
            fromMs: hour(model, 9), toMs: hour(model, 11), title: "One", kind: .zoned
        )
        await model.createBlock(
            fromMs: hour(model, 10), toMs: hour(model, 12), title: "Two", kind: .zoned
        )

        model.keepBoth()

        #expect(model.note != nil)
        #expect(model.rows.count == 2)
        #expect(model.conflicts.count == 1)
        await vault.bridge.shutdown()
    }

    /// The note banner's Dismiss closes it, and nothing else has to happen
    /// first.
    @Test
    func dismissingTheNoteClearsIt() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        model.keepBoth()
        #expect(model.note != nil)

        model.dismissNote()

        #expect(model.note == nil)
        await vault.bridge.shutdown()
    }

    /// **The regression test for a Dismiss button wired to nothing.**
    ///
    /// The error banner is drawn from `errorMessage`, which the model
    /// otherwise clears only on the next successful write — so without a
    /// dismissal of its own the visible ✕ does nothing and the banner reads as
    /// permanent until some unrelated calendar action happens to succeed.
    @Test
    func dismissingTheErrorClearsIt() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        // Refused by the domain: a block must end strictly after it starts.
        await model.createBlock(
            fromMs: hour(model, 9), toMs: hour(model, 9), title: "Nothing at all", kind: .zoned
        )
        #expect(model.rows.isEmpty)
        #expect(model.errorMessage != nil)

        model.dismissError()

        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }
}
