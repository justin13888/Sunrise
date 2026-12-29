import Foundation
import Testing

@testable import Sunrise

/// "Plan My Day" and a spread against a real vault. Which tasks and which
/// slots are the core's answers, tested there; what is asserted here is that
/// the plan is shown, edited and written as one step, and that nothing is
/// written before.
///
/// The bridge reads the real clock, so these assert nothing that needs room
/// left in today: a pinned task goes where it is put, whatever the hour.
@MainActor
struct PlanDayModelTests {
    private func create(
        _ vault: borrowing TestVault,
        _ title: String,
        at plan: TimeValue? = nil
    ) async throws -> EntityRef {
        try await vault.bridge.submit(.createTask(draft: TaskDraftIn(
            title: title,
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: 15 * 60,
            scheduledAt: plan,
            dueAt: nil,
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: nil
        ))).entity
    }

    private func today(_ vault: borrowing TestVault) async throws -> CivilDate {
        guard case let .dayToPlan(day) = try await vault.bridge.query(.dayToPlan(nowMs: vault.bridge.nowMs()))
        else { throw CancellationError() }
        return day.date
    }

    private func plan(of id: EntityRef, _ vault: borrowing TestVault) async throws -> TimeValue? {
        guard case let .task(item) = try await vault.bridge.query(.entityById(id: id)) else {
            throw CancellationError()
        }
        return item.scheduledAt
    }

    @Test
    func theDaysTasksAreListedAndAnUndatedOneOnlyWhenAdded() async throws {
        let vault = try await TestVault()
        let day = try await today(vault)
        let mine = try await create(vault, "Write the report", at: .allDay(date: day))
        let loose = try await create(vault, "Someday")
        let model = PlanDayModel(bridge: vault.bridge)

        await model.open()
        #expect(model.rows.map(\.id) == [mine])
        #expect(model.rows.first?.item.why == .planned)
        #expect(model.undated.map(\.task.id) == [loose])

        await model.add(loose)
        #expect(Set(model.rows.map(\.id)) == [mine, loose])
        #expect(model.undated.isEmpty)
        await model.remove(loose)
        await model.remove(mine)
        #expect(model.rows.isEmpty)
        #expect(!model.canApply)
        #expect(model.undated.map(\.task.id) == [loose])
        #expect(try await plan(of: mine, vault) == .allDay(date: day), "nothing is written")
        await vault.bridge.shutdown()
    }

    /// A time of the user's own is kept, Apply writes the plan on screen, and
    /// one Undo takes the whole of it back.
    @Test
    func aPinnedTimeIsWrittenAndOneUndoTakesItBack() async throws {
        let vault = try await TestVault()
        let day = try await today(vault)
        let mine = try await create(vault, "Write the report", at: .allDay(date: day))
        let loose = try await create(vault, "Someday")
        let model = PlanDayModel(bridge: vault.bridge)
        await model.open()
        await model.add(loose)
        // Now, which is today at any hour the tests run.
        await model.pin(mine, at: Date())
        #expect(model.rows.first { $0.id == mine }?.isPinned == true)
        await model.remove(loose)
        let shown = try #require(model.rows.first?.startMs)

        #expect(await model.apply())
        let written = try #require(try await plan(of: mine, vault))
        #expect(timeValueMs(value: written, tz: TimeZone.current.identifier) == shown)
        #expect(try await vault.bridge.undo()?.label == L10n.PlanDay.undo(count: 1))
        #expect(try await plan(of: mine, vault) == .allDay(date: day))
        await vault.bridge.shutdown()
    }

    /// A spread places a selection over the coming days, says what it could
    /// not, and has no undated panel to add from.
    @Test
    func aSpreadGivesEachTaskATimeAndNamesWhatDidNotFit() async throws {
        let vault = try await TestVault()
        let first = try await create(vault, "First")
        let second = try await create(vault, "Second")
        let gate = try await create(vault, "Sign it")
        let waits = try await create(vault, "Send it")
        _ = try await vault.bridge.submit(.setBlocker(id: waits, blocker: gate, waits: true))
        guard case let .unplanned(report) = try await vault.bridge.query(.unplanned(limit: nil, contexts: []))
        else { throw CancellationError() }
        let tasks = report.tasks.filter { [first, second, waits].contains($0.id) }
        let model = PlanDayModel(bridge: vault.bridge)

        await model.open(spreading: tasks)

        #expect(model.isSpread && model.undated.isEmpty)
        let placed = model.rows.filter { $0.startMs != nil }
        #expect(Set(placed.map(\.id)) == [first, second])
        #expect(placed.first?.startMs != placed.last?.startMs)
        let left = try #require(model.rows.first { $0.startMs == nil })
        #expect(left.id == waits)
        #expect(left.place == .none(L10n.PlanDay.waitsOn(title: "Sign it")))
        #expect(await model.apply())
        #expect(try await plan(of: first, vault) != nil)
        #expect(try await plan(of: waits, vault) == nil)
        await vault.bridge.shutdown()
    }

    private func item(_ id: EntityRef, _ vault: borrowing TestVault) async throws -> TaskItem {
        guard case let .task(item) = try await vault.bridge.query(.entityById(id: id)) else {
            throw CancellationError()
        }
        return item
    }

    /// The window evaluates a sheet's content again on every change around it,
    /// which on the Mac is every change of the sync status. The plan on screen
    /// is the same one after that, and not an empty one nobody opened.
    @Test
    func theSpreadSheetKeepsItsPlanWhenItsContentIsEvaluatedAgain() async throws {
        let vault = try await TestVault()
        let first = try await create(vault, "First")
        let request = try #require(try await SpreadRequest([item(first, vault)], bridge: vault.bridge))

        let shown = KeyboardSurfaces.spreadSheet(request)
        await shown.model.open(spreading: shown.spreading)
        let again = KeyboardSurfaces.spreadSheet(request)

        #expect(again.model === shown.model)
        #expect(again.model.rows.map(\.id) == [first])
        #expect(again.model.canApply)
        #expect(SpreadRequest([], bridge: vault.bridge) == nil)
        await vault.bridge.shutdown()
    }

    /// Something the planner reads changed and the plan did not: Apply writes
    /// it, since it is what the user agreed to.
    @Test
    func applyWritesTheSamePlanAfterAnUnrelatedChange() async throws {
        let vault = try await TestVault()
        let day = try await today(vault)
        let mine = try await create(vault, "Write the report", at: .allDay(date: day))
        let model = PlanDayModel(bridge: vault.bridge)
        await model.open()
        // Ahead still when it is applied, and today but for the last minute.
        await model.pin(mine, at: Date().addingTimeInterval(60))
        let shown = try #require(model.diff)
        let start = try #require(model.rows.first?.startMs)

        var elsewhere = TaskEdit()
        elsewhere.setDueAt = .instant(at: start + 30 * 24 * 60 * 60 * 1000)
        _ = try await vault.bridge.submit(.updateTask(id: mine, edit: elsewhere))
        await #expect(throws: BindingError.self, "the plan on screen is stale") {
            try await vault.bridge.planCommit(shown.id, label: "")
        }

        #expect(await model.apply())
        #expect(model.note == nil)
        let written = try #require(try await plan(of: mine, vault))
        #expect(timeValueMs(value: written, tz: TimeZone.current.identifier) == start)
        await vault.bridge.shutdown()
    }

    /// A time the user chose passed while the plan was open: the same plan is
    /// asked about again, not written into the past, and the next Apply is
    /// the answer (#1627).
    @Test
    func applyAsksAgainAboutATimeThatHasPassed() async throws {
        let vault = try await TestVault()
        let day = try await today(vault)
        let mine = try await create(vault, "Write the report", at: .allDay(date: day))
        let model = PlanDayModel(bridge: vault.bridge)
        await model.open()
        await model.pin(mine, at: Date())
        let moves = try #require(model.diff).moves
        var elsewhere = TaskEdit()
        let nextMonth = await Int64(vault.bridge.nowMs()) + 2_592_000_000
        elsewhere.setDueAt = .instant(at: nextMonth)
        _ = try await vault.bridge.submit(.updateTask(id: mine, edit: elsewhere))

        #expect(await model.apply() == false)
        #expect(model.note == L10n.PlanDay.passed)
        #expect(model.diff?.moves == moves, "the same plan")
        #expect(try await plan(of: mine, vault) == .allDay(date: day), "and none of it written")

        #expect(await model.apply())
        #expect(model.note == nil)
        #expect(try await plan(of: mine, vault) != .allDay(date: day))
        await vault.bridge.shutdown()
    }

    /// What Today folds for time away is out of the plan, counted, and one
    /// step from being in it.
    @Test
    func whatTimeAwaySetsAsideIsLeftOutUntilTakenIn() async throws {
        let vault = try await TestVault()
        let day = try await today(vault)
        let trip = try await SystemSurfaceFixture.stream("Trip", in: vault.bridge)
        let mine = try await create(vault, "Slides", at: .allDay(date: day))
        let model = PlanDayModel(bridge: vault.bridge)
        await model.open()
        #expect(model.paused.isEmpty && model.rows.map(\.id) == [mine])

        let shifts = ShiftModel(bridge: vault.bridge)
        var form = ShiftForm(now: Date())
        form.name = "Tokyo"
        form.streams = [trip]
        #expect(await shifts.start(form) == nil)
        await model.refresh()
        #expect(model.rows.isEmpty && !model.canApply)
        #expect(model.paused.map(\.task.id) == [mine])
        #expect(model.pausedHeading == L10n.TimeAway.pausedFor(name: "Tokyo"))

        await model.takePaused(true)
        #expect(model.rows.map(\.id) == [mine])
        await model.takePaused(false)
        #expect(model.rows.isEmpty)
        await vault.bridge.shutdown()
    }

    /// A task of the plan was finished under it: Apply shows the plan without
    /// it and writes nothing, and only the next Apply writes.
    @Test
    func applyShowsAnotherPlanAndWritesNothing() async throws {
        let vault = try await TestVault()
        let day = try await today(vault)
        let mine = try await create(vault, "Write the report", at: .allDay(date: day))
        let other = try await create(vault, "Call the bank", at: .allDay(date: day))
        let model = PlanDayModel(bridge: vault.bridge)
        await model.open()
        await model.pin(mine, at: Date())
        await model.pin(other, at: Date())
        #expect(Set(model.rows.map(\.id)) == [mine, other])
        _ = try await vault.bridge.submit(.completeTask(id: other))

        #expect(await model.apply() == false)
        #expect(model.note == L10n.PlanDay.changed)
        #expect(model.rows.map(\.id) == [mine])
        #expect(try await plan(of: mine, vault) == .allDay(date: day))
        #expect(try await plan(of: other, vault) == .allDay(date: day))

        #expect(await model.apply())
        #expect(model.note == nil)
        #expect(try await plan(of: mine, vault) != .allDay(date: day))
        await vault.bridge.shutdown()
    }

    /// A task deleted or finished elsewhere leaves the selection being spread,
    /// and the rest is still planned.
    @Test
    func aSpreadLosesATaskDeletedOrFinishedElsewhere() async throws {
        let vault = try await TestVault()
        var ids: [EntityRef] = []
        for title in ["First", "Second", "Third"] { try await ids.append(create(vault, title)) }
        var tasks: [TaskItem] = []
        for id in ids { try await tasks.append(item(id, vault)) }
        let model = PlanDayModel(bridge: vault.bridge)
        await model.open(spreading: tasks)
        #expect(Set(model.rows.map(\.id)) == Set(ids))

        _ = try await vault.bridge.submit(.deleteTask(id: ids[0]))
        #expect(await model.apply() == false)
        #expect(model.note == L10n.PlanDay.changed)
        #expect(model.errorMessage == nil)
        #expect(Set(model.rows.map(\.id)) == [ids[1], ids[2]])

        _ = try await vault.bridge.submit(.completeTask(id: ids[1]))
        #expect(await model.apply() == false)
        #expect(model.rows.map(\.id) == [ids[2]])
        #expect(try await item(ids[1], vault).deferredCount == 0)

        _ = try await vault.bridge.submit(.completeTask(id: ids[2]))
        await model.refresh()
        #expect(model.rows.isEmpty && !model.canApply)
        #expect(model.isSpread, "an emptied spread is not the day's plan")
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// ⌥⌘P and the palette's row present the preview, over the screen that is
    /// there: they go nowhere and leave the calendar's tray alone.
    @Test
    func theCommandPresentsThePreviewAndGoesNowhere() async throws {
        let vault = try await TestVault()
        let calendar = CalendarModel(bridge: vault.bridge)
        let trayWasOpen = calendar.tray.isOpen
        var presented: [DeepLink.Sheet] = []
        var shown: [Destination] = []
        let commands = ScreenCommands(
            calendar: calendar, shifts: ShiftModel(bridge: vault.bridge),
            show: { shown.append($0) }, toRows: {}, present: { presented.append($0) }
        )
        #expect(commands.run(.planMyDay))
        #expect(presented == [.planMyDay])
        #expect(shown.isEmpty)
        #expect(calendar.tray.isOpen == trayWasOpen)
        await vault.bridge.shutdown()
    }
}
