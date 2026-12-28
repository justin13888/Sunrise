import Foundation
import Testing

@testable import Sunrise

/// The triage queue against a real vault: what `Query::Triage` puts in it, and
/// what each action writes. The queue's rule and order are the
/// core's (ADR-0047 §3, tested there); what is asserted here is that the model
/// renders that answer and that each action reaches the command it names.
@MainActor
struct TriageModelTests {
    private static let dayMs: Int64 = 24 * 60 * 60 * 1000

    private func draft(_ title: String, dueAt: TimeValue? = nil) -> TaskDraftIn {
        TaskDraftIn(
            title: title,
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: nil,
            scheduledAt: nil,
            dueAt: dueAt,
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: nil
        )
    }

    /// A task whose hard deadline passed yesterday, and one with no deadline.
    private func seed(_ vault: borrowing TestVault) async throws -> EntityRef {
        let now = Int64(await vault.bridge.nowMs())
        let late = try await vault.bridge.submit(
            .createTask(draft: draft("Renew the passport", dueAt: .instant(at: now - Self.dayMs)))
        )
        _ = try await vault.bridge.submit(.createTask(draft: draft("Someday, a boat")))
        return late.entity
    }

    private func task(_ id: EntityRef, in vault: borrowing TestVault) async throws -> TaskItem {
        guard case let .task(item) = try await vault.bridge.query(.entityById(id: id)) else {
            throw CancellationError()
        }
        return item
    }

    /// Already done opens on the moment it is when it opens, not the one the
    /// queue was last read at.
    @Test
    func alreadyDoneOpensOnTheMomentItIsNow() async throws {
        let vault = try await TestVault()
        let model = TriageModel(bridge: vault.bridge)
        #expect(model.nowMs == 0, "a queue that has not read the clock since")
        let before = await vault.bridge.nowMs()

        let opened = await model.openDatePicker()

        #expect(model.nowMs >= before)
        #expect(opened == model.now, "the default is also the latest offered")
        await vault.bridge.shutdown()
    }

    @Test
    func aMissedHardDeadlineIsInTheQueueAndAnUndatedTaskIsNot() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)

        await model.refresh()

        #expect(model.rows.map(\.task.id) == [late])
        #expect(model.rows.first?.lateness.state == .lateHard)
        #expect(model.rows.first?.lateness.since != nil, "the row says since when")
        #expect(model.rows.first?.hardViolation == false, "it has no hard window to break")
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// ↑ and ↓ start at the end they come from, stop at the last row, and
    /// leave one row selected.
    @Test
    func theArrowsWalkTheQueueAndStopAtItsEnds() async throws {
        let vault = try await TestVault()
        _ = try await seed(vault)
        _ = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        model.moveSelection(by: 1)
        #expect(model.selection.isEmpty, "an empty queue has no row to select")
        await model.refresh()
        let ids = model.rows.map(\.task.id)
        try #require(ids.count == 2)

        model.moveSelection(by: 1)
        #expect(model.selection == [ids[0]])
        model.moveSelection(by: 1)
        model.moveSelection(by: 1)
        #expect(model.selection == [ids[1]])
        model.selectAll()
        model.moveSelection(by: -1)
        #expect(model.selection == [ids[0]])
        model.selection = []
        model.moveSelection(by: -1)
        #expect(model.selection == [ids[1]])
        await vault.bridge.shutdown()
    }

    /// Keep is one undoable command: the task leaves the queue, and Undo
    /// brings it back.
    @Test
    func keepLeavesTheTaskAloneAndUndoReturnsIt() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()
        model.selectAll()

        await model.keep(model.selected)

        #expect(model.rows.isEmpty)
        #expect(model.selection.isEmpty)
        #expect(try await task(late, in: vault).lateAcknowledgedAt != nil)
        #expect(try await vault.bridge.undo()?.label == L10n.Triage.keep)
        await model.refresh()
        #expect(model.rows.map(\.task.id) == [late])
        await vault.bridge.shutdown()
    }

    /// Defer to a day of the user's own plans the task for that day.
    @Test
    func deferToADatePlansTheTaskForThatDay() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()
        let day = model.now.addingTimeInterval(3 * 24 * 60 * 60)

        await model.deferTo([late], date: day, hasTime: false)

        #expect(model.errorMessage == nil)
        let deferred = try await task(late, in: vault)
        #expect(deferred.scheduledAt == .allDay(date: ConstraintsModel.civilDate(day)))
        #expect(deferred.deferredCount == 1)
        await vault.bridge.shutdown()
    }

    /// A task with a deadline cannot be exempted from it, so the queue does
    /// not offer to.
    @Test
    func aTaskWithADeadlineCannotBeExempted() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()

        #expect(!model.canExempt([late]))
        await model.exempt([late])
        #expect(model.errorMessage != nil)
        #expect(try await task(late, in: vault).neverStale == false)
        await vault.bridge.shutdown()
    }

    @Test
    func dropCancelsTheTaskWithItsReason() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()

        await model.drop([late], reason: "  Not travelling after all ")

        let dropped = try await task(late, in: vault)
        #expect(dropped.state == .cancelled)
        #expect(dropped.cancelReason == "Not travelling after all")
        #expect(model.rows.isEmpty)
        await vault.bridge.shutdown()
    }

    /// A blank reason is no reason, not an empty one.
    @Test
    func dropWithABlankReasonRecordsNone() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()

        await model.drop([late], reason: "   ")

        let dropped = try await task(late, in: vault)
        #expect(dropped.state == .cancelled)
        #expect(dropped.cancelReason == nil)
        await vault.bridge.shutdown()
    }

    @Test
    func alreadyDoneCompletesTheTaskAtTheMomentGiven() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()
        let at = model.now

        await model.markDone([late], at: at)

        let done = try await task(late, in: vault)
        #expect(done.state == .done)
        #expect(done.completedAt == .instant(at: Int64((at.timeIntervalSince1970 * 1000).rounded())))
        #expect(model.rows.isEmpty)
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// The core refuses a completion in the future, and the refusal is shown
    /// rather than swallowed; nothing is written.
    @Test
    func alreadyDoneInTheFutureIsRefusedAndShown() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()

        await model.markDone([late], at: model.now.addingTimeInterval(86_400))

        #expect(model.errorMessage != nil)
        #expect(try await task(late, in: vault).state != .done)
        #expect(model.rows.map(\.task.id) == [late])
        await vault.bridge.shutdown()
    }

    @Test
    func deferMovesThePlanAndCountsIt() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()

        await model.deferToNextFreeSlot([late])

        let deferred = try await task(late, in: vault)
        #expect(deferred.deferredCount == 1)
        let plan = try #require(deferred.scheduledAt)
        #expect(model.errorMessage == nil)
        // It was written with no question, so what was chosen is said.
        let start = Date(
            timeIntervalSince1970: Double(timeValueMs(value: plan, tz: TimeZone.current.identifier)) / 1000
        )
        let time = start.formatted(date: .abbreviated, time: .shortened)
        #expect(model.note == L10n.Triage.movedTo(count: 1, time: time))
        await model.keep([late])
        #expect(model.note == nil)
        await vault.bridge.shutdown()
    }

    /// A ticked task that leaves the queue some other way — completed from a
    /// notification, say — leaves the selection too, so the next action does
    /// not name it and have the core refuse the whole command.
    @Test
    func theSelectionFollowsTheQueue() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()
        model.selectAll()
        #expect(model.selected == [late])

        _ = try await vault.bridge.submit(.completeTask(id: late))
        await model.refresh()

        #expect(model.selection.isEmpty)
        #expect(model.selected.isEmpty)
        await vault.bridge.shutdown()
    }

    /// An action on nothing writes nothing.
    @Test
    func anActionOnNoTasksIsANoOp() async throws {
        let vault = try await TestVault()
        let late = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()

        await model.keep([])

        #expect(model.rows.map(\.task.id) == [late])
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }
}

/// The queue's keys, from the press to what it writes: the keymap is asked
/// what the key means and the model is given the answer, as the view does.
extension TriageModelTests {
    private func press(_ key: Character, _ modifiers: KeyModifiers = [], on model: TriageModel) -> Bool {
        guard let command = Keymap.standard.action(for: KeyChord(key, modifiers), scope: .triage)
        else { return false }
        return model.run(command, canEdit: true)
    }

    private func until(_ condition: () -> Bool) async throws {
        for _ in 0..<250 where !condition() { try await Task.sleep(for: .milliseconds(20)) }
        #expect(condition())
    }

    /// Two late tasks, the first of them ticked with ↓.
    private func queue(_ vault: borrowing TestVault) async throws -> (TriageModel, EntityRef) {
        _ = try await seed(vault)
        _ = try await seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()
        #expect(press(.downArrow, on: model))
        return (model, try #require(model.selected.first))
    }

    /// D, X and ⇧K act at once, on the ticked row and no other. A task put off
    /// is still past its deadline, so D leaves it in the queue.
    @Test(arguments: [("d", false), ("x", false), ("k", true)] as [(Character, Bool)])
    func aKeyActsOnTheTickedRow(key: Character, shift: Bool) async throws {
        let vault = try await TestVault()
        let (model, ticked) = try await queue(vault)
        let before = try await task(ticked, in: vault)
        #expect(press(key, shift ? [.shift] : [], on: model))
        for _ in 0..<250 where try await task(ticked, in: vault) == before {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(model.prompt == nil)
        let task = try await task(ticked, in: vault)
        #expect((task.state == .done) == (key == "x"))
        #expect((task.deferredCount == 1) == (key == "d"))
        if key != "d" { try await until { model.rows.count == 1 && model.rows[0].task.id != ticked } }
        for row in model.rows where row.task.id != ticked { #expect(row.task.deferredCount == 0) }
        await vault.bridge.shutdown()
    }

    /// ⇧D, ⇧X and ⌫ ask first, about the ticked row, and write nothing.
    @Test(arguments: [("d", true), ("x", true), (Character.deleteKey, false)] as [(Character, Bool)])
    func aKeyThatNeedsAnAnswerAsksForIt(key: Character, shift: Bool) async throws {
        let vault = try await TestVault()
        let (model, ticked) = try await queue(vault)
        #expect(press(key, shift ? [.shift] : [], on: model))
        try await until { model.prompt != nil }
        let asked: String = switch key {
        case "d": "defer:"
        case "x": "done:"
        default: "drop:"
        }
        #expect(model.prompt?.id == asked + ticked)
        if key == "d" { #expect(model.deferDate > model.now) }
        #expect(model.rows.count == 2)
        await vault.bridge.shutdown()
    }

    /// A question goes with the queue it was about: one on screen, and one the
    /// key asked for a moment before the queue closed.
    @Test(arguments: [Character("d"), "x"])
    func closingTheQueueLeavesNoQuestion(key: Character) async throws {
        let vault = try await TestVault()
        let (model, _) = try await queue(vault)
        model.isPresented = true
        #expect(press(key, [.shift], on: model))
        let asking = try #require(model.asking)
        await asking.value
        #expect(model.prompt != nil)
        model.close()
        #expect(model.prompt == nil)
        #expect(!model.isPresented)

        #expect(press(key, [.shift], on: model))
        let late = try #require(model.asking)
        model.close()
        model.isPresented = true // opened again before the clock was read
        await late.value
        #expect(model.prompt == nil)
        await vault.bridge.shutdown()
    }

    /// With nothing ticked, or tasks locked, an action's key does nothing;
    /// Never Ask Again, given a key, is not taken on a task with a deadline.
    @Test
    func aKeyWithNothingToActOnIsNotTaken() async throws {
        let vault = try await TestVault()
        let (model, _) = try await queue(vault)
        #expect(!model.run(.triageNever, canEdit: true))
        #expect(!model.run(.triageKeep, canEdit: false))
        model.selection = []
        #expect(!press("d", on: model))
        #expect(!press(.deleteKey, on: model))
        #expect(press("?", on: model) == false, "the window's key, in its own scope")
        #expect(model.run(.cheatSheet, canEdit: false) && model.showsKeys)
        #expect(model.rows.count == 2)
        await vault.bridge.shutdown()
    }
}
