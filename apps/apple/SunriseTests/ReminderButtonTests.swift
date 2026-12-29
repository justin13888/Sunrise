import Foundation
import Testing

@testable import Sunrise

/// A reminder's buttons, all the way to the vault and back to what the OS
/// holds: against a real vault and a fake notification service.
@MainActor
struct ReminderButtonTests {
    /// A scratch defaults suite, so a test cannot rewrite the developer's own
    /// quiet hours.
    private func scratchDefaults(_ name: String) -> UserDefaults {
        guard let defaults = UserDefaults(suiteName: name) else {
            fatalError("could not open a scratch defaults suite")
        }
        return defaults
    }

    private func discard(_ name: String) {
        UserDefaults.standard.removePersistentDomain(forName: name)
    }

    /// A task scheduled inside the horizon, which is what produces an intent.
    private func scheduledTask(_ title: String, at ms: Int64, leadS: UInt32? = nil) -> TaskDraftIn {
        TaskDraftIn(
            title: title,
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: nil,
            scheduledAt: .instant(at: ms),
            dueAt: nil,
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: leadS
        )
    }

    /// The "Mark Done" button, all the way to the vault — and the schedule
    /// re-derived afterwards, so a completed task's alert does not still fire.
    @Test
    func theDoneButtonCompletesTheTaskAndWithdrawsItsAlert() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: center
        )

        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .noStream)
        await list.create(scheduledTask("File the tax return", at: Int64(now) + 600_000))
        await scheduler.start()
        let rings = try #require(scheduler.reminders.first)

        await scheduler.press(NotificationPress(of: rings, .markDone))

        await list.refresh()
        let pending = await center.pendingReminders
        #expect(list.tasks.first?.state == .done)
        #expect(scheduler.reminders.isEmpty)
        #expect(pending.isEmpty)

        // One undo, named as the row's own, brings the task and its alert back.
        #expect(
            await vault.bridge.undoState().undoLabel
                == L10n.Undo.completeTask(title: "File the tax return")
        )
        _ = try await vault.bridge.undo()
        await list.refresh()
        await scheduler.reconcile()
        #expect(list.tasks.first?.state == .todo)
        #expect(await center.pendingReminders == [rings.identifier])
        await vault.bridge.shutdown()
    }

    /// "Snooze until tomorrow" is the domain's civil arithmetic, not a
    /// millisecond addition here — the reason commit `6be6044` exists. The
    /// assertion is deliberately loose about *where* it lands: the exact
    /// instant is the seam's answer, and re-deriving it here would be
    /// re-implementing the thing under test.
    @Test
    func snoozingMovesTheTaskADayOutAndWithdrawsTheOldAlert() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: center
        )

        // Not shortly before midnight, when a task ten minutes on is tomorrow's.
        await vault.bridge.fixClock(at: try SystemSurfaceFixture.moment(12, 0))
        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .noStream)
        let slot = Int64(now) + 600_000
        await list.create(scheduledTask("Ring the bank", at: slot))
        await scheduler.start()
        let armed = try #require(scheduler.reminders.first)

        await scheduler.press(NotificationPress(of: armed, .snoozeTomorrow))

        await list.refresh()
        let moved = try #require(list.tasks.first?.scheduledAt)
        let movedMs = timeValueMs(value: moved, tz: TimeZone.current.identifier)
        let moves = scheduler.reminders.first
        #expect(list.tasks.first?.deferredCount == 1)
        #expect(
            movedMs > Int64(now) + 20 * 60 * 60 * 1000,
            "tomorrow is a date, not an hour later"
        )
        // To the second, which is what a civil time is stored to.
        #expect(moves?.fireAtMs == movedMs / 1000 * 1000, "it rings when the task moved to")

        // The same press again is on a firing that is gone.
        await scheduler.press(NotificationPress(of: armed, .snoozeTomorrow))
        await list.refresh()
        #expect(list.tasks.first?.deferredCount == 1)

        #expect(
            await vault.bridge.undoState().undoLabel == L10n.Undo.deferTask(title: "Ring the bank")
        )
        _ = try await vault.bridge.undo()
        await list.refresh()
        #expect(list.tasks.first?.scheduledAt == .instant(at: slot))
        #expect(list.tasks.first?.deferredCount == 1, "a counter only grows (ADR-0047)")
        await vault.bridge.shutdown()
    }

    /// A reminder that rings the day before its task has no "Snooze until
    /// tomorrow" (#1623). A press from one that an older build put up with the
    /// button writes nothing, and the reminder comes back saying why.
    @Test
    func aSnoozeUntilTheTasksOwnDayIsAnsweredWhereItWasPressed() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: center
        )

        // 23:40, for a task at 00:05 that is reminded of 15 minutes before.
        await vault.bridge.fixClock(at: try SystemSurfaceFixture.moment(23, 40))
        let now = Int64(await vault.bridge.nowMs())
        let slot = now + 25 * 60_000
        let list = TaskListModel(bridge: vault.bridge, kind: .noStream)
        await list.create(scheduledTask("Ring the bank", at: slot, leadS: 900))
        await scheduler.start()
        let armed = try #require(scheduler.reminders.first)
        let offered = SystemNotificationCenter.category(armed.category).actions.map(\.identifier)
        #expect(offered == [NotificationAction.markDone, .snoozeOneHour].map(\.identifier))
        #expect(ReminderCategory.all.contains(armed.category))

        // It has rung, and it is 23:52.
        await center.fire(armed)
        await center.removeDelivered(identifiers: [armed.identifier])
        await vault.bridge.fixClock(at: try SystemSurfaceFixture.moment(23, 52))
        await scheduler.press(NotificationPress(of: armed, .snoozeTomorrow))

        await list.refresh()
        #expect(list.tasks.first?.scheduledAt == .instant(at: slot))
        #expect(list.tasks.first?.deferredCount == 0)
        let said = try #require(await center.scheduled.last)
        #expect(said.body == "Already planned for tomorrow")
        #expect(said.identifier == armed.identifier && said.occurrence == armed.occurrence)
        #expect(said.level == .passive && said.postsWhenDue)
        #expect(said.category == armed.category)
        #expect(await center.pendingReminders == [armed.identifier], "no pass took it down again")
        #expect(scheduler.problems.isEmpty)
        await vault.bridge.shutdown()
    }

    /// Skip is the Routines screen's: the occurrence and its alert go, and one
    /// undo brings both back.
    @Test
    func theSkipButtonTakesTheOccurrenceAndCanBeUndone() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: FakeNotificationCenter()
        )

        let now = await vault.bridge.nowMs()
        let routine = RoutineDraftIn(
            template: Template(
                title: "Stretch",
                streamId: inboxStreamId(),
                contexts: [],
                energy: nil,
                priority: nil,
                estimatedDurationS: nil,
                body: nil
            ),
            rrule: try #require(RecurrenceField(text: "every day").rule),
            timezone: "UTC",
            startsAt: Int64(now) + 600_000,
            endsAt: nil,
            schedulingConstraints: [],
            catchupPolicy: .skip
        )
        _ = try await vault.bridge.submit(.createRoutine(draft: routine))
        await scheduler.start()
        let due = ReminderCategory(.routineDue)
        let rings = try #require(scheduler.scheduled.first { $0.category == due })

        await scheduler.press(NotificationPress(of: rings, .skip))
        #expect(scheduler.problems.isEmpty)
        #expect(!scheduler.scheduled.contains { $0.identifier == rings.identifier })
        let label = await vault.bridge.undoState().undoLabel
        #expect(label?.contains("Stretch") == true)

        _ = try await vault.bridge.undo()
        await scheduler.reconcile()
        #expect(scheduler.scheduled.contains { $0.identifier == rings.identifier })
        await vault.bridge.shutdown()
    }
}
