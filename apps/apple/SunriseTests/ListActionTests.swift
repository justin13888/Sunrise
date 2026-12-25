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

/// Where a list's own actions put a task in time, and what ⌘Z does with them.
@MainActor
struct ListActionTests {
    private nonisolated static let newYork = "America/New_York"

    /// The device's zone, which a test moves.
    private final class Device {
        var zone = ListActionTests.newYork
    }

    /// A no-stream list on a device in New York, holding one task per plan.
    private func list(
        _ plans: [(String, TimeValue?)],
        in vault: borrowing TestVault,
        on device: Device
    ) async -> TaskListModel {
        let model = TaskListModel(bridge: vault.bridge, kind: .noStream, currentZone: { device.zone })
        for (title, plan) in plans {
            var task = draft(title)
            task.scheduledAt = plan
            await model.create(task)
        }
        return model
    }

    private func task(_ title: String, in model: TaskListModel) throws -> TaskItem {
        try #require(model.tasks.first { $0.title == title })
    }

    /// How many days from `ms` until New York's clocks are first on the other
    /// side of a change. Asked of the zone, because the core's clock is real.
    private func daysToAClockChange(from ms: UInt64) throws -> Int {
        let zone = try #require(TimeZone(identifier: Self.newYork))
        let start = Date(timeIntervalSince1970: Double(ms) / 1000)
        let offset = zone.secondsFromGMT(for: start)
        return try #require((2...366).first {
            zone.secondsFromGMT(for: start.addingTimeInterval(Double($0) * 86_400)) != offset
        })
    }

    private func at(_ clock: String, _ date: String) throws -> Date {
        let parser = ISO8601DateFormatter()
        parser.formatOptions = [.withFullDate, .withTime, .withColonSeparatorInTime]
        parser.timeZone = TimeZone(identifier: Self.newYork)
        return try #require(parser.date(from: "\(date)T\(clock)"))
    }

    /// The clock an instant shows in `zone`.
    private func clock(_ value: TimeValue?, in zone: String) throws -> String {
        let ms = timeValueMs(value: try #require(value), tz: zone)
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(identifier: zone)
        formatter.dateFormat = "HH:mm"
        return formatter.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
    }

    // MARK: - Defer

    /// A defer across a clock change moves the date alone: nine o'clock stays
    /// nine o'clock, and an all-day plan stays all day.
    @Test
    func deferringAcrossAClockChangeKeepsTheTimeAndTheKind() async throws {
        let vault = try await TestVault()
        let now = await vault.bridge.nowMs()
        let nine = try at("09:00:00", "2026-01-15")
        let ms = Int64(nine.timeIntervalSince1970 * 1000)
        let device = Device()
        let model = await list([
            ("floating", try scheduledTimeValue(ms: ms, kind: nil, tz: device.zone)),
            ("instant", .instant(at: ms)),
            ("all day", try todayCaptureScheduledAt(nowMs: now, tz: device.zone))
        ], in: vault, on: device)

        let days = try daysToAClockChange(from: now)
        await model.defer_(model.tasks, byDays: days)

        #expect(model.errorMessage == nil)
        let floating = try task("floating", in: model).scheduledAt
        #expect(try clock(floating, in: device.zone) == "09:00")
        guard case .floating = floating else {
            Issue.record("a floating plan became \(String(describing: floating))")
            return
        }
        #expect(try clock(try task("instant", in: model).scheduledAt, in: device.zone) == "09:00")
        guard case .allDay = try task("all day", in: model).scheduledAt else {
            Issue.record("an all-day plan did not stay one")
            return
        }
        #expect(model.tasks.allSatisfy { $0.deferredCount == 1 })
        await vault.bridge.shutdown()
    }

    /// After a flight, "nine o'clock" is nine o'clock where the user is, both
    /// before and after they put the task off.
    @Test
    func aPlanFollowsTheUserToAnotherZone() async throws {
        let vault = try await TestVault()
        let device = Device()
        let model = await list([("Call home", nil)], in: vault, on: device)
        await model.schedule(model.tasks, at: try at("09:00:00", "2026-07-01"), hasTime: true)
        #expect(try clock(model.tasks.first?.scheduledAt, in: Self.newYork) == "09:00")

        device.zone = "Asia/Tokyo"
        await model.refresh()
        #expect(try clock(model.tasks.first?.scheduledAt, in: device.zone) == "09:00")

        await model.defer_(model.tasks, byDays: 1)
        #expect(try clock(model.tasks.first?.scheduledAt, in: device.zone) == "09:00")
        #expect(
            model.tasks.first?.scheduledAt == (try deferTimeValue(
                scheduledAt: try scheduledTimeValue(
                    ms: Int64(try at("09:00:00", "2026-07-01").timeIntervalSince1970 * 1000),
                    kind: nil, tz: Self.newYork
                ),
                days: 1, nowMs: await vault.bridge.nowMs(), tz: device.zone
            )),
            "tomorrow is tomorrow in Tokyo"
        )
        await vault.bridge.shutdown()
    }

    // MARK: - Schedule

    /// With no time picked the plan is the day.
    @Test
    func schedulingWithoutATimePlansTheDay() async throws {
        let vault = try await TestVault()
        let device = Device()
        let model = await list([("Renew passport", nil)], in: vault, on: device)

        await model.schedule(model.tasks, at: try at("23:30:00", "2026-07-01"), hasTime: false)

        #expect(model.tasks.first?.scheduledAt == .allDay(date: "2026-07-01"))
        #expect(model.tasks.first?.deferredCount == 0)
        await vault.bridge.shutdown()
    }

    /// The sheet opens on the day it is when it opens. A list that has not
    /// read the clock since stands in for one left open overnight.
    @Test
    func theScheduleSheetOpensOnTheDayItIsNow() async throws {
        let vault = try await TestVault()
        let device = Device()
        let filled = await list([("Renew passport", nil)], in: vault, on: device)
        let stale = TaskListModel(bridge: vault.bridge, kind: .noStream, currentZone: { device.zone })
        #expect(stale.nowMs == 0)

        let before = Int64(await vault.bridge.nowMs())
        let pick = await stale.schedulePick(for: filled.tasks)

        #expect(pick.atMs >= before)
        #expect(!pick.hasTime)
        await vault.bridge.shutdown()
    }

    // MARK: - Undo

    /// ⌘Z takes back the row action just made, by name, and not the capture
    /// before it. Reopen starts from a task that has ended, so its case is
    /// ``undoOfAReopenPutsBackHowTheTaskEnded(dropped:)``.
    @Test
    func aRowActionIsTheStepUndoTakesBack() async throws {
        let vault = try await TestVault()
        let device = Device()
        let model = await list([("Renew passport", nil)], in: vault, on: device)
        let stream = try await SystemSurfaceFixture.stream("Errands", in: vault.bridge)
        let before = try #require(model.tasks.first)
        let steps: [(String, () async -> Void)] = [
            ("complete", { await model.complete(before) }),
            ("defer", { await model.defer_(before, byDays: 1) }),
            ("schedule", { await model.schedule([before], at: Date(), hasTime: true) }),
            ("move", { await model.move([before], toStream: stream) }),
            ("delete", { await model.delete(before) })
        ]
        for (verb, act) in steps {
            await act()
            #expect(model.errorMessage == nil, "\(verb)")
            let changed = try await vault.bridge.query(.entityById(id: before.id))
            guard case let .task(after) = changed else { return }
            #expect(
                after.state != before.state || after.scheduledAt != nil
                    || after.streamId != before.streamId || after.deleted,
                "\(verb) changed the task"
            )
            #expect(await vault.bridge.undoState().undoLabel == "\(verb) “Renew passport”")

            _ = try await vault.bridge.undo()

            await model.refresh()
            let restored = try #require(model.tasks.first, "\(verb) came back")
            #expect(restored.state == .todo, "\(verb)")
            #expect(restored.scheduledAt == nil, "\(verb)")
            #expect(restored.streamId == before.streamId, "\(verb)")
        }
        await vault.bridge.shutdown()
    }

    /// Reopening is a step like the others, and ⌘Z puts back the ending the
    /// task had: when it was done, or why it was dropped.
    @Test(arguments: [true, false])
    func undoOfAReopenPutsBackHowTheTaskEnded(dropped: Bool) async throws {
        let vault = try await TestVault()
        let model = await list([("Renew passport", nil)], in: vault, on: Device())
        let task = try #require(model.tasks.first)
        let now = Int64(await vault.bridge.nowMs())
        let ending: TriageActionIn = dropped
            ? .drop(reason: "No longer needed")
            : .alreadyDone(completedAt: .instant(at: now))
        _ = try await vault.bridge.submit(.triage(ids: [task.id], action: ending))
        let bridge = vault.bridge
        func stored() async throws -> TaskItem? {
            guard case let .task(item) = try await bridge.query(.entityById(id: task.id)) else { return nil }
            return item
        }
        let ended = try #require(try await stored())

        await model.reopen(ended)
        #expect(model.errorMessage == nil)
        #expect(try await stored()?.state == .todo)
        #expect(await vault.bridge.undoState().undoLabel == "reopen “Renew passport”")

        _ = try await vault.bridge.undo()
        let restored = try #require(try await stored())
        #expect(restored.state == ended.state)
        #expect(restored.completedAt == ended.completedAt)
        #expect(restored.cancelReason == ended.cancelReason)
        await vault.bridge.shutdown()
    }

    /// An action every row already has is no error and no step: ⌘Z still
    /// takes back the one before it, in the order the steps were made.
    @Test
    func anActionThatChangesNothingIsNoErrorAndNoStep() async throws {
        let vault = try await TestVault()
        let model = await list([("One", nil), ("Two", nil)], in: vault, on: Device())
        let day = try at("23:30:00", "2026-07-01")
        await model.schedule(model.tasks, at: day, hasTime: false)
        let scheduled = await vault.bridge.undoState()
        #expect(scheduled.undoLabel == "schedule 2 tasks")

        await model.schedule(model.tasks, at: day, hasTime: false)
        await model.reopen(model.tasks[0])
        #expect(model.errorMessage == nil)
        #expect(await vault.bridge.undoState() == scheduled)
        #expect(await vault.bridge.journal.undoSteps.count == 3, "two captures and one schedule")

        _ = try await vault.bridge.undo()
        await model.refresh()
        #expect(model.tasks.allSatisfy { $0.scheduledAt == nil })
        await vault.bridge.shutdown()
    }

    /// An action on a selection is one step, and one undo takes all of it back.
    @Test
    func anActionOnASelectionIsOneStep() async throws {
        let vault = try await TestVault()
        let model = await list([("One", nil), ("Two", nil), ("Three", nil)], in: vault, on: Device())

        await model.complete(model.tasks)
        #expect(model.tasks.allSatisfy { $0.state == .done })
        #expect(await vault.bridge.undoState().undoLabel == "complete 3 tasks")

        _ = try await vault.bridge.undo()
        await model.refresh()
        #expect(model.tasks.count == 3)
        #expect(model.tasks.allSatisfy { $0.state == .todo })
        await vault.bridge.shutdown()
    }

    /// When one row cannot be changed, none is: a selection half moved is
    /// worse than one not moved.
    @Test
    func anActionOnASelectionIsAllOrNothing() async throws {
        let vault = try await TestVault()
        let elsewhere = try await TestVault()
        let model = await list([("One", nil), ("Two", nil)], in: vault, on: Device())
        let stranger = await list([("Not here", nil)], in: elsewhere, on: Device())
        let selection = model.tasks + stranger.tasks

        await model.complete(selection)
        #expect(model.errorMessage != nil)
        #expect(model.tasks.count == 2)
        #expect(model.tasks.allSatisfy { $0.state == .todo })

        await model.defer_(selection, byDays: 1)
        #expect(model.tasks.allSatisfy { $0.scheduledAt == nil })
        await vault.bridge.shutdown()
        await elsewhere.bridge.shutdown()
    }

    // MARK: - Capture

    private struct Captured {
        let task: TaskItem
        let note: String?
        let onToday: Bool
    }

    /// Capture into Today, by what the line says about when.
    private func capturedIntoToday(_ line: String) async throws -> Captured {
        let vault = try await TestVault()
        let model = TaskListModel(bridge: vault.bridge, kind: .todayAll)
        let capture = CaptureModel(bridge: vault.bridge)
        await capture.send(line) { await model.create($0) }
        #expect(capture.failure == nil)
        let all = TaskListModel(bridge: vault.bridge, kind: .noStream)
        await all.refresh()
        let task = try #require(all.tasks.first)
        await vault.bridge.shutdown()
        let onToday = model.tasks.contains { $0.id == task.id }
        return Captured(task: task, note: model.captureNote, onToday: onToday)
    }

    @Test
    func aBareLineCapturedIntoTodayIsPlannedForTheDay() async throws {
        let result = try await capturedIntoToday("Renew passport")
        guard case .allDay = result.task.scheduledAt else {
            Issue.record("planned \(String(describing: result.task.scheduledAt)) and not for the day")
            return
        }
        #expect(result.onToday)
        #expect(result.note == nil, "it is on the screen, so nothing needs saying")
    }

    /// A target is an answer to "when", so Today adds no plan of its own.
    @Test
    func aTargetOnlyLineCapturedIntoTodayGetsNoPlan() async throws {
        let result = try await capturedIntoToday("Write the report *target:2099-05-04*")
        #expect(result.task.targetAt != nil)
        #expect(result.task.scheduledAt == nil)
        let note = try #require(result.note, "a line that left the screen says where it went")
        #expect(note.contains("Write the report"))
    }

    /// As is a deadline.
    @Test
    func aDueOnlyLineCapturedIntoTodayGetsNoPlan() async throws {
        let result = try await capturedIntoToday("File the taxes *due:2099-05-04*")
        #expect(result.task.dueAt != nil)
        #expect(result.task.scheduledAt == nil)
        let note = try #require(result.note)
        #expect(note.contains("File the taxes"))
    }

    /// A line typed into one stream that names another says so.
    @Test
    func aLineFiledInAnotherStreamSaysWhichOne() async throws {
        let vault = try await TestVault()
        let errands = try await SystemSurfaceFixture.stream("Errands", in: vault.bridge)
        _ = try await SystemSurfaceFixture.stream("Work", in: vault.bridge)
        let model = TaskListModel(bridge: vault.bridge, kind: .stream(id: errands, name: "Errands"))
        await model.refresh()
        let capture = CaptureModel(bridge: vault.bridge)

        await capture.send("Send the invoice #work") { await model.create($0) }
        #expect(model.captureNote == "“Send the invoice” is saved in Work.")

        await capture.send("Buy stamps") { await model.create($0) }
        #expect(model.captureNote == nil)
        #expect(model.tasks.map(\.title) == ["Buy stamps"])
        await vault.bridge.shutdown()
    }
}

/// A line keeps every word, whenever Return is pressed and whatever happens
/// to the save.
@MainActor
struct CaptureSendTests {
    /// Return inside the debounce saves the line in the field, not the last
    /// one that was parsed.
    @Test
    func returnBeforeThePreviewSavesTheWholeLine() async throws {
        let vault = try await TestVault()
        let model = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let capture = CaptureModel(bridge: vault.bridge, debounce: .milliseconds(1))
        capture.text = "Call"
        for _ in 0..<300 where capture.preview == nil { try await Task.sleep(for: .milliseconds(10)) }
        #expect(capture.preview?.draft.title == "Call")

        capture.text = "Call the bank !1"
        #expect(capture.canCommit)
        let line = try #require(capture.takeLine())
        #expect(line == "Call the bank !1")
        await capture.send(line) { await model.create($0) }

        #expect(model.tasks.map(\.title) == ["Call the bank"])
        #expect(model.tasks.first?.priority == 1)
        await vault.bridge.shutdown()
    }

    /// The field is given back a line that was not saved, in front of what was
    /// typed meanwhile, and says why.
    @Test
    func aLineThatWasNotSavedGoesBackInTheField() async throws {
        let vault = try await TestVault()
        let capture = CaptureModel(bridge: vault.bridge, debounce: .milliseconds(1))

        capture.text = "Renew passport ^friday"
        let line = try #require(capture.takeLine())
        await capture.send(line) { _ in false }
        #expect(capture.text == "Renew passport ^friday")

        let again = try #require(capture.takeLine())
        capture.text = "Buy"
        await capture.send(again) { _ in
            capture.fail(IntentError.taskNotFound("tsk_1"))
            return false
        }
        #expect(capture.text == "Renew passport ^friday Buy")
        #expect(capture.failure?.hasPrefix("Not saved: ") == true)

        _ = capture.takeLine()
        #expect(capture.failure == nil, "the next line starts clean")
        await vault.bridge.shutdown()
    }

    /// The list's own save reports a refusal, which is what puts the line back.
    @Test
    func aListThatCannotSaveSaysSo() async throws {
        let vault = try await TestVault()
        let model = TaskListModel(bridge: vault.bridge, kind: .stream(id: "not an id", name: "Gone"))
        #expect(await !model.create(draft("Renew passport")))
        #expect(model.errorMessage != nil)
        await vault.bridge.shutdown()
    }
}
