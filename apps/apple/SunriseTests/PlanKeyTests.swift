import Foundation
import Testing

@testable import Sunrise

/// The planning keys as the calendar hears them: a chord, the planning key it
/// is bound to, and what ``CalendarModel`` does with it on a block or on a row
/// of the task tray. On tomorrow, so nothing planned is in the past.
///
/// That a key pressed on a focused block gets this far is
/// `PadCommandUITests.testAPlanningKeyMovesABlock`: only a real key press
/// reaches the grid's own handler.
@MainActor
struct PlanKeyTests {
    /// ⌘J is *Move later*, so what is pressed is looked up and not assumed.
    private func keymap() throws -> Keymap {
        let later = try #require(KeySlot.byID["block.planLater"])
        return Keymap(overrides: [later: [Self.later]])
    }
    private static let later = KeyChord("j", [.command])
    private static let commit = KeyChord(.returnKey)

    private func model(_ vault: borrowing TestVault) async throws -> CalendarModel {
        let model = CalendarModel(bridge: vault.bridge)
        await model.refresh()
        await model.step(1)
        model.snapMinutes = 30
        for (title, at) in [("Standup", 9.0), ("Focus", 14)] {
            await model.createBlock(
                fromMs: hour(model, at), toMs: hour(model, at + 1), title: title, kind: .zoned
            )
        }
        return model
    }

    private func hour(_ model: CalendarModel, _ hours: Double) -> Int64 {
        model.windowStartMs + Int64(hours * 3_600_000)
    }

    private func row(_ model: CalendarModel, _ title: String) throws -> BlockGridRow {
        try #require(model.rows.first { $0.title == title })
    }

    private func start(_ model: CalendarModel, _ title: String) -> Int64? {
        let row = model.rows.first { $0.title == title }
        return row.map { timeValueMs(value: $0.block.startsAt, tz: model.timeZone) }
    }

    private func press(_ chord: KeyChord, _ model: CalendarModel, on row: BlockGridRow) throws -> Bool {
        guard let key = try keymap().planKey(for: chord) else { return false }
        return model.press(key, on: row) { _, _ in Issue.record("one event asks nothing") }
    }

    /// Two keys and Return, all handled before any preview is even asked for:
    /// both steps are saved.
    @Test
    func keysPressedQuicklyBeforeReturnAllCount() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        let standup = try row(model, "Standup")

        #expect(try press(Self.later, model, on: standup))
        #expect(try press(Self.later, model, on: standup))
        #expect(try press(Self.commit, model, on: standup), "Return has a nudge to save")

        #expect(await Stage.eventually { start(model, "Standup") == hour(model, 10) })
        #expect(await Stage.eventually { model.planner.plan == nil && model.planner.nudge == nil })
        await vault.bridge.shutdown()
    }

    /// Return on another block is not that nudge's.
    @Test
    func returnOnAnotherBlockIsLeftAlone() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        #expect(try press(Self.later, model, on: row(model, "Standup")))
        #expect(await Stage.eventually { model.planner.plan != nil })
        #expect(try !press(Self.commit, model, on: row(model, "Focus")))
        #expect(model.planner.plan != nil, "the plan still waits")
        await vault.bridge.shutdown()
    }

    /// A task placed from the tray takes over from a nudge nobody answered:
    /// the plan on screen is the task's, and Return commits that.
    @Test
    func placingATaskTakesOverFromANudge() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        model.tray.isOpen = true
        _ = try await vault.bridge.submit(.createTask(draft: draft("Loose")))
        await model.refresh()
        let task = try #require(model.tray.undated.first)
        let standup = try row(model, "Standup")

        #expect(try press(Self.later, model, on: standup))
        await model.place(task)
        #expect(model.planner.nudge == nil)
        await Stage.settle()
        #expect(model.aim(of: task.id) != nil, "the nudge's preview did not come back over it")

        #expect(try press(Self.commit, model, on: standup))
        #expect(await Stage.eventually { model.tasks.contains { $0.id == task.id } })
        #expect(start(model, "Standup") == hour(model, 9), "the block was not moved")
        model.tray.isOpen = false
        await vault.bridge.shutdown()
    }

    /// A key pressed while a changed plan waits for an answer is the answer:
    /// Return right after it takes the nudge, not the plan that waited.
    @Test
    func aKeyPressedWhileAChangedPlanWaitsIsWhatReturnTakes() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        let (standup, zone) = (try row(model, "Standup"), model.timeZone)
        // Dropped on Focus, which moves away behind the planner's back.
        await model.planner.previewDrag(standup, mode: .move, toMs: hour(model, 14), timeZone: zone)
        let focus = try row(model, "Focus")
        let edit = try movedBlockEdit(
            block: focus.block, startMs: hour(model, 17), endMs: hour(model, 18), tz: zone
        )
        _ = try await vault.bridge.submit(.updateBlock(id: focus.block.id, edit: edit))
        await model.planner.dropDrag(standup, mode: .move, toMs: hour(model, 14), timeZone: zone)
        try #require(model.planner.awaitingDecision)

        let moved = try row(model, "Focus")
        #expect(try press(Self.later, model, on: moved))
        #expect(!model.planner.awaitingDecision && model.planner.note == nil)
        #expect(try press(Self.commit, model, on: moved))
        #expect(await Stage.eventually { start(model, "Focus") == hour(model, 17.5) })
        #expect(start(model, "Standup") == hour(model, 9), "the plan that waited was not written")
        await vault.bridge.shutdown()
    }

    private func draft(_ title: String) -> TaskDraftIn {
        TaskDraftIn(
            title: title, body: nil, streamId: nil, contexts: [], priority: nil, energy: nil,
            estimatedDurationS: nil, scheduledAt: nil, dueAt: nil, schedulingConstraints: [],
            assignee: nil, reminderLeadS: nil
        )
    }
}
