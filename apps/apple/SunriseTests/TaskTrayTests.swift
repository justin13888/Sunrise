import Foundation
import Testing

@testable import Sunrise

private func draft(_ title: String) -> TaskDraftIn {
    TaskDraftIn(
        title: title, body: nil, streamId: nil, contexts: [], priority: nil, energy: nil,
        estimatedDurationS: nil, scheduledAt: nil, dueAt: nil, schedulingConstraints: [],
        assignee: nil, reminderLeadS: nil
    )
}

/// The calendar's task tray and its own commands, against a real vault.
///
/// On tomorrow, so no slot is in the past, which the planner refuses.
@MainActor
struct TaskTrayTests {
    private func model(_ vault: borrowing TestVault) async -> CalendarModel {
        let model = CalendarModel(bridge: vault.bridge)
        await model.refresh()
        await model.step(1)
        model.tray.isOpen = true
        return model
    }

    /// `isOpen` is this device's, so a test puts it back.
    private func finish(_ model: CalendarModel, _ vault: borrowing TestVault) async {
        model.tray.isOpen = false
        await vault.bridge.shutdown()
    }

    /// The tray lists what has no time: planned for the day on screen, or not
    /// planned. A task with a time is on the grid instead.
    @Test
    func theTrayListsTheTasksWithNoTime() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let day = try #require(model.days.first)
        var dated = draft("Dated")
        dated.scheduledAt = .allDay(date: day.date)
        var timed = draft("Timed")
        timed.scheduledAt = .instant(at: day.startMs + 10 * 3_600_000)
        for task in [dated, timed, draft("Loose")] {
            _ = try await vault.bridge.submit(.createTask(draft: task))
        }
        await model.refresh()
        #expect(model.tray.dated.map(\.title) == ["Dated"])
        #expect(model.tray.undated.map(\.title) == ["Loose"])
        await finish(model, vault)
    }

    /// Return plans the first free slot, the planning keys move it, and
    /// nothing is written until Return again.
    @Test
    func aTaskIsPlacedWithoutADrag() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        _ = try await vault.bridge.submit(.createTask(draft: draft("Loose")))
        await model.refresh()
        let task = try #require(model.tray.undated.first)

        #expect(!model.press(.commit, placing: task), "no plan yet, so Return begins one")
        await model.place(task)
        let first = try #require(model.aim(of: task.id))
        #expect(first >= model.windowStartMs && first < model.windowEndMs)
        #expect(!model.planner.ghosts(
            fromMs: model.dayStartMs(offset: 0), toMs: model.dayStartMs(offset: 1), timeZone: model.timeZone
        ).isEmpty, "the grid draws where it would go")

        #expect(model.press(.later, placing: task))
        #expect(model.aim(of: task.id) == first + Int64(model.snapMinutes) * 60_000)
        #expect(!model.press(.longer, placing: task), "a task has no end to move")
        #expect(model.tasks.isEmpty, "nothing is written yet")

        // Not waiting for the later slot's preview: what is written is the
        // time the row showed.
        #expect(model.press(.commit, placing: task))
        try await until { model.tasks.contains { $0.id == task.id } }
        let placed = try #require(model.tasks.first { $0.id == task.id }?.scheduledAt)
        #expect(timeValueMs(value: placed, tz: model.timeZone) == first + 900_000)
        #expect(model.aim(of: task.id) == nil)
        #expect(model.tray.tasks.isEmpty, "it has a time now")

        _ = try await vault.bridge.undo()
        await model.refresh()
        #expect(model.tray.undated.map(\.id) == [task.id], "one undo takes the whole placement back")
        #expect(model.tasks.isEmpty)
        await finish(model, vault)
    }

    @Test
    func escapeTakesThePlanAwayAndWritesNothing() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        _ = try await vault.bridge.submit(.createTask(draft: draft("Loose")))
        await model.refresh()
        let task = try #require(model.tray.undated.first)
        await model.place(task)
        #expect(model.press(.cancel, placing: task))
        #expect(model.planner.plan == nil)
        #expect(!model.press(.cancel, placing: task), "and Esc is the tray's again")
        await model.place(task)
        model.stopPlacing()
        #expect(model.planner.plan == nil, "closing the tray leaves no plan on the grid")
        await model.refresh()
        #expect(model.tray.undated.map(\.id) == [task.id])
        await finish(model, vault)
    }

    /// Place while another preview is on its way, as after a nudge: it waits for
    /// its own answer, which has room, rather than reading one that is not its.
    /// A second Place meanwhile is ignored.
    @Test
    func placeWaitsForItsOwnAnswer() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        for title in ["First", "Second"] {
            _ = try await vault.bridge.submit(.createTask(draft: draft(title)))
        }
        await model.refresh()
        let (first, second) = (model.tray.undated[0], model.tray.undated[1])
        let day = try #require(model.placingDay)

        // In order, on the main actor: each runs until it waits for the core.
        let nudge = Task {
            await model.planner.preview(
                .moveTaskTo(task: second.id, at: .instant(at: day.startMs + 36_000_000)),
                gesture: PlanGesture(task: second)
            )
        }
        let place = Task {
            #expect(model.planner.isPreviewing)
            await model.place(first)
        }
        let again = Task { await model.place(second) }
        for task in [nudge, place, again] { await task.value }
        #expect(model.tray.note == nil)
        #expect(model.aim(of: first.id) != nil, "the plan on screen is the first Place's")
        #expect(model.aim(of: second.id) == nil)
        #expect(!model.tray.isPlacing)

        // Closing the tray before the answer leaves no plan behind.
        model.stopPlacing()
        let late = Task { await model.place(first) }
        let close = Task {
            #expect(model.tray.isPlacing)
            model.stopPlacing()
        }
        for task in [late, close] { await task.value }
        #expect(model.planner.plan == nil && model.tray.aim == nil && model.tray.note == nil)
        await finish(model, vault)
    }

    /// Plan My Day is today, one day wide, with the tray open.
    @Test
    func planMyDayShowsTodayWithTheTray() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        model.tray.isOpen = false
        model.span = .week
        model.planToday()
        #expect(model.span == .day)
        #expect(model.tray.isOpen)
        #expect(model.tray.wantsKeyboard, "also when it was open already")
        try await until {
            (model.windowStartMs..<model.windowEndMs).contains(Int64(model.nowMs))
        }
        await finish(model, vault)
    }

    /// ⌘↓ and ⌘↑ walk the blocks in time order and stop at the ends.
    @Test
    func theBlockWalkStopsAtTheEnds() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let hour: Int64 = 3_600_000
        for (title, at) in [("Late", Int64(14)), ("Early", 9)] {
            await model.createBlock(
                fromMs: model.windowStartMs + at * hour, toMs: model.windowStartMs + (at + 1) * hour,
                title: title, kind: .zoned
            )
        }
        #expect(model.blocksInOrder.map(\.row.title) == ["Early", "Late"])
        let first = try #require(model.block(from: nil, by: 1))
        #expect(first.row.title == "Early")
        #expect(model.block(from: first.id, by: 1)?.row.title == "Late")
        #expect(model.block(from: first.id, by: -1)?.id == first.id)
        #expect(model.block(from: nil, by: -1)?.row.title == "Late")
        await finish(model, vault)
    }

    private func until(_ condition: () -> Bool) async throws {
        for _ in 0..<250 where !condition() { try await Task.sleep(for: .milliseconds(20)) }
        #expect(condition())
    }
}
