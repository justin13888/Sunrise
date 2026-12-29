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

    /// A reminder that rings before its task is put off alone: the task stays,
    /// no deferral is counted and nothing is there to undo (#1634).
    @Test(arguments: [NotificationAction.snoozeOneHour, .snoozeTomorrow])
    func snoozingADayAheadLeavesTheTask(_ action: NotificationAction) async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: center
        )

        await vault.bridge.fixClock(at: try SystemSurfaceFixture.moment(12, 0))
        let hour: Int64 = 3_600_000
        let now = Int64(await vault.bridge.nowMs())
        let slot = now + 48 * hour
        let list = TaskListModel(bridge: vault.bridge, kind: .noStream)
        await list.create(scheduledTask("Ring the bank", at: slot, leadS: 48 * 3600 - 60))
        await scheduler.start()
        let armed = try #require(scheduler.reminders.first)
        let offered = SystemNotificationCenter.category(armed.category).actions.map(\.identifier)
        #expect(offered.contains(action.identifier))
        let undo = await vault.bridge.undoState().undoLabel

        await center.fire(armed)
        await vault.bridge.fixClock(at: try SystemSurfaceFixture.moment(12, 5))
        await scheduler.press(NotificationPress(of: armed, action))

        await list.refresh()
        #expect(list.tasks.first?.scheduledAt == .instant(at: slot))
        #expect(list.tasks.first?.deferredCount == 0)
        #expect(await vault.bridge.undoState().undoLabel == undo)
        let again = try #require(scheduler.reminders.first)
        #expect(again.identifier == armed.identifier && again.occurrence != armed.occurrence)
        let wait = again.fireAtMs - now
        if action == .snoozeOneHour {
            #expect(wait == hour + 5 * 60_000)
        } else {
            #expect((22 * hour...26 * hour).contains(wait), "tomorrow, whatever the clocks do")
        }
        #expect(await center.pendingReminders == [armed.identifier])
        #expect(scheduler.problems.isEmpty)
        await vault.bridge.shutdown()
    }

    /// Where the task has to move with it, the reminder rings at the time
    /// picked, whatever its lead (#1634).
    @Test
    func anHourOnIsAnHourOnWhateverTheLead() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: FakeNotificationCenter()
        )

        await vault.bridge.fixClock(at: try SystemSurfaceFixture.moment(12, 0))
        let now = Int64(await vault.bridge.nowMs())
        let list = TaskListModel(bridge: vault.bridge, kind: .noStream)
        await list.create(scheduledTask("Ring the bank", at: now + 3_660_000, leadS: 3600))
        await scheduler.start()
        let armed = try #require(scheduler.reminders.first)

        await vault.bridge.fixClock(at: try SystemSurfaceFixture.moment(12, 5))
        await scheduler.press(NotificationPress(of: armed, .snoozeOneHour))

        await list.refresh()
        let picked = now + 65 * 60_000
        #expect(list.tasks.first?.scheduledAt == .instant(at: picked))
        #expect(list.tasks.first?.deferredCount == 1)
        #expect(scheduler.reminders.first?.fireAtMs == picked)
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
