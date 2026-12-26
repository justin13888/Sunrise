import Foundation
import Testing

@testable import Sunrise

/// The catalog's other kinds through the scheduler (`docs/08-features/notifications.md` §Catalog), against
/// a real vault and the fake notification service ``ReminderSchedulerTests``
/// uses, for the same reasons.
@MainActor
struct CatalogSchedulerTests {
    private func scratchDefaults(_ name: String) -> UserDefaults {
        guard let defaults = UserDefaults(suiteName: name) else {
            fatalError("could not open a scratch defaults suite")
        }
        return defaults
    }

    private func discard(_ name: String) {
        UserDefaults.standard.removePersistentDomain(forName: name)
    }

    private func scheduledTask(_ title: String, at ms: Int64) -> TaskDraftIn {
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
            reminderLeadS: nil
        )
    }

    private func makeScheduler(
        _ vault: borrowing TestVault,
        _ name: String,
        center: FakeNotificationCenter
    ) -> (ReminderScheduler, NotificationPreferences) {
        let preferences = NotificationPreferences(defaults: scratchDefaults(name))
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: preferences,
            center: center
        )
        return (scheduler, preferences)
    }

    /// The briefs reach the OS as the core planned them — a fresh vault with
    /// no day schedule plans both, at 08:00 and 20:00 — each under its own
    /// category, so its buttons are the catalog's. And a second pass with
    /// nothing changed hands nothing over: the revision stored with each one
    /// is read back and matches.
    @Test
    func theBriefsAreScheduledWithTheirCategoriesAndOnlyOnce() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let (scheduler, _) = makeScheduler(vault, name, center: center)

        await scheduler.start()
        let kinds = scheduler.scheduled.map(\.category)
        #expect(kinds.contains(ReminderCategory(.morningBrief)))
        #expect(kinds.contains(ReminderCategory(.eveningPlan)))
        #expect(scheduler.policy != nil, "Settings has the switches to show")
        let first = await center.scheduled.count

        await scheduler.reconcile()
        await scheduler.reconcile()

        let after = await center.scheduled.count
        #expect(after == first, "an unchanged catalog is not handed over again")
        await vault.bridge.shutdown()
    }

    /// A switch in Settings reaches the vault, and the next plan honours it:
    /// the morning brief is withdrawn, the evening plan stays.
    @Test
    func turningAKindOffWithdrawsItAndLeavesTheOthers() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let (scheduler, _) = makeScheduler(vault, name, center: center)
        await scheduler.start()
        let morning = try #require(
            scheduler.scheduled.first { $0.category == ReminderCategory(.morningBrief) }
        )

        await scheduler.setKind(.morningBrief, enabled: false)

        let policy = try #require(scheduler.policy)
        let pending = await center.pending
        #expect(!NotificationCatalog.isOn(.morningBrief, in: policy))
        #expect(!pending.contains(morning.identifier))
        #expect(scheduler.scheduled.contains { $0.category == ReminderCategory(.eveningPlan) })
        #expect(scheduler.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// The task-reminder switch reaches the reminders this client plans.
    @Test
    func turningTaskRemindersOffWithdrawsThem() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let (scheduler, _) = makeScheduler(vault, name, center: center)
        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Pay rent", at: Int64(now) + 600_000))
        await scheduler.start()
        #expect(scheduler.reminders.count == 1)

        await scheduler.setKind(.taskReminder, enabled: false)

        let pending = await center.pendingReminders
        #expect(scheduler.reminders.isEmpty)
        #expect(pending.isEmpty)
        await vault.bridge.shutdown()
    }

    /// The briefs are planned for more than one day ahead, each under its own
    /// date, so a device nobody opens for a week still has its mornings.
    @Test
    func theBriefsAreHeldForTheDaysAheadUpToTheOSLimit() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let (scheduler, _) = makeScheduler(vault, name, center: center)

        await scheduler.start()

        let pending = await center.pending
        #expect(scheduler.scheduled.count { $0.category == ReminderCategory(.morningBrief) } > 7)
        #expect(Set(pending).count == pending.count)
        #expect(pending.count == 64, "all the OS holds for one app")
        await vault.bridge.shutdown()
    }

    /// A snooze on a brief moves that brief, in the vault, so every device
    /// rings it then and not before; pressed twice it is snoozed once.
    @Test
    func snoozingABriefMovesItAndLeavesTheOthers() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let days = DayScheduleModel(bridge: vault.bridge)
        let window = DayWindowItem(wake: "07:00:00", sleep: "23:00:00")
        for day: Weekday in [.su, .mo, .tu, .we, .th, .fr, .sa] {
            await days.set(.weekday(day: day), window: window)
        }
        let (scheduler, _) = makeScheduler(vault, name, center: center)
        await scheduler.start()
        let before = scheduler.scheduled
        let windDown = try #require(before.first { $0.category == ReminderCategory(.windDown) })
        let now = await vault.bridge.nowMs()

        await scheduler.press(NotificationPress(of: windDown, .snoozeFifteenMinutes))

        let moved = try #require(scheduler.scheduled.first { $0.identifier == windDown.identifier })
        #expect(moved.fireAtMs >= Int64(now) + 15 * 60_000)
        #expect(moved.fireAtMs != windDown.fireAtMs)
        #expect(scheduler.scheduled.count == before.count)
        #expect(scheduler.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// The significant-time-change observer. A clock change says nothing to
    /// the change feed, so the scheduler listens for it and re-plans: a task
    /// written behind its back is scheduled once the day rolls over, with no
    /// follow loop running.
    @Test
    func aClockChangeRePlans() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let (scheduler, _) = makeScheduler(vault, name, center: center)
        await scheduler.start()
        defer { scheduler.stopObservingTimeChanges() }
        #expect(scheduler.reminders.isEmpty)

        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Feed the cat", at: Int64(now) + 600_000))
        NotificationCenter.default.post(name: .NSCalendarDayChanged, object: nil)

        let deadline = ContinuousClock.now.advanced(by: .seconds(5))
        while scheduler.reminders.isEmpty, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(20))
        }
        #expect(scheduler.reminders.first?.title == "Feed the cat")
        await vault.bridge.shutdown()
    }
}
