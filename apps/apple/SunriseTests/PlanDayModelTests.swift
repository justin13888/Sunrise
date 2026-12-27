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
}
