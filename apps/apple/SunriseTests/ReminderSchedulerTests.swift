import Foundation
import Testing

@testable import Sunrise

/// The scheduler, against a real vault and a fake notification service.
///
/// The vault is real because the plan is the core's and an FFI seam only fails
/// at the boundary; the service is fake because the
/// pending list belongs to the *machine*, and two tests sharing one would see
/// each other's alerts — and asking it for authorization would put a real
/// prompt on the developer's screen.
@MainActor
struct ReminderSchedulerTests {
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

    /// The base case, and the one every other test here is a variation of.
    @Test
    func aScheduledTaskReachesTheNotificationService() async throws {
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
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Call the dentist", at: Int64(now) + 600_000))

        await scheduler.start()

        #expect(scheduler.reminders.count == 1)
        #expect(scheduler.reminders.first?.title == "Call the dentist")
        await vault.bridge.shutdown()
    }

    /// **The one that matters.** A sync burst re-plans repeatedly, and the OS
    /// must end up holding one alert per intent rather than one per pass —
    /// `UNUserNotificationCenter.add` on an identifier it already has
    /// *replaces* the request, which re-arms the trigger rather than doing
    /// nothing.
    @Test
    func reschedulingTenTimesAddsNothingAfterTheFirst() async throws {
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
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Renew passport", at: Int64(now) + 900_000))

        await scheduler.start()
        for _ in 0..<9 { await scheduler.reconcile() }

        let added = await center.reminders.count
        let cancelled = await center.cancelledReminders
        #expect(added == 1, "one alert, not ten")
        #expect(cancelled.isEmpty)
        let changes = try #require(scheduler.lastChanges)
        #expect((changes.add + changes.replace).isEmpty, "an unchanged schedule is not rewritten")
        #expect(changes.cancel.isEmpty)
        await vault.bridge.shutdown()
    }

    /// Refusing the permission must cost nothing but the reminders.
    @Test
    func nothingIsScheduledWithoutPermission() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter(status: .denied)
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: center
        )

        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Water the plants", at: Int64(now) + 600_000))

        await scheduler.start()

        let added = await center.reminders
        let asked = await center.requestCount
        #expect(scheduler.reminders.isEmpty)
        #expect(added.isEmpty)
        #expect(scheduler.errorMessage == nil, "a refusal is not a failure")
        #expect(asked == 0, "an answered question is not asked again")
        await vault.bridge.shutdown()
    }

    /// The prompt happens once, on the first unlock, and only then.
    @Test
    func anUnaskedDeviceAsksExactlyOnce() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter(
            status: .notDetermined,
            answersRequestWith: .authorized
        )
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: center
        )

        await scheduler.start()
        await scheduler.reconcile()

        let asked = await center.requestCount
        #expect(asked == 1)
        #expect(scheduler.authorization == .authorized)
        await vault.bridge.shutdown()
    }

    /// A device told not to remind must not be asked for permission either:
    /// asking for something the app has been told not to use is how people
    /// learn to press Don't Allow without reading.
    @Test
    func aDeviceWithRemindersOffIsNeverPrompted() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let preferences = NotificationPreferences(defaults: scratchDefaults(name))
        await preferences.bind(to: vault.bridge)
        preferences.isOn = false
        let center = FakeNotificationCenter(
            status: .notDetermined,
            answersRequestWith: .authorized
        )
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: preferences,
            center: center
        )

        await scheduler.start()

        let asked = await center.requestCount
        #expect(asked == 0)
        await vault.bridge.shutdown()
    }

    /// A task renamed after its reminder was scheduled is announced under its
    /// new name: the request is replaced, not kept with the old title.
    @Test
    func aRenamedTaskIsAnnouncedByItsNewName() async throws {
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
        await list.create(scheduledTask("Call Bob", at: Int64(now) + 600_000))
        await scheduler.start()
        let task = try #require(list.tasks.first)

        var renamed = TaskEdit()
        renamed.title = "Call Alice"
        _ = try await vault.bridge.submit(.updateTask(id: task.id, edit: renamed))
        await scheduler.reconcile()

        #expect(await center.reminders.map(\.title) == ["Call Bob", "Call Alice"])
        #expect(await center.pendingReminders.count == 1)
        await vault.bridge.shutdown()
    }

    /// A reminder on screen leaves it once its task is done, wherever that
    /// was: the write is made behind the scheduler's back, as a sync's is.
    @Test
    func aReminderOnScreenGoesWhenItsTaskIsDoneElsewhere() async throws {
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
        await list.create(scheduledTask("Take the bins out", at: Int64(now) + 600_000))
        await scheduler.start()
        let rings = try #require(scheduler.reminders.first)
        await center.fire(rings)
        await scheduler.reconcile()
        #expect(await center.delivered.map(\.identifier) == [rings.identifier], "still true: it stays")

        _ = try await vault.bridge.submit(.completeTask(id: rings.entity))
        await scheduler.reconcile()

        #expect(await center.delivered.isEmpty)
        await vault.bridge.shutdown()
    }

    /// Each device's own switch, and nothing else, is what quiets it: a vault
    /// whose account once had a primary device reminds on this one too.
    @Test
    func aDeviceThatWasNotThePrimaryOneRemindsToo() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let defaults = scratchDefaults(name)
        defaults.set(false, forKey: "notify.isPrimaryDevice")
        let preferences = NotificationPreferences(defaults: defaults)
        await preferences.bind(to: vault.bridge)
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: preferences,
            center: FakeNotificationCenter()
        )
        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Standup", at: Int64(now) + 600_000))

        await scheduler.start()

        #expect(scheduler.reminders.map(\.title) == ["Standup"])
        await vault.bridge.shutdown()
    }

    /// A vault that closes takes its notifications with it, on screen and to
    /// come, and a pass still in flight puts none back.
    @Test
    func withdrawingTakesDownWhatIsHeldAndWhatIsOnScreen() async throws {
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
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Divorce lawyer", at: Int64(now) + 600_000))
        await scheduler.start()
        try await center.fire(#require(scheduler.reminders.first))
        await center.hold("com.example.other")

        async let late: Void = scheduler.reconcile()
        await scheduler.withdraw().value
        await late
        await scheduler.reconcile()

        #expect(await center.pending == ["com.example.other"])
        #expect(await center.delivered.isEmpty)
        await vault.bridge.shutdown()
    }

    /// This device's own switch.
    @Test
    func turningRemindersOffWithdrawsThemToo() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let preferences = NotificationPreferences(defaults: scratchDefaults(name))
        await preferences.bind(to: vault.bridge)
        let center = FakeNotificationCenter()
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: preferences,
            center: center
        )

        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Post the letter", at: Int64(now) + 600_000))

        await scheduler.start()
        let armed = await center.pendingReminders.count
        #expect(armed == 1)

        preferences.isOn = false
        await scheduler.reconcile()

        let pending = await center.pendingReminders
        #expect(pending.isEmpty)
        await vault.bridge.shutdown()
    }

    /// **The workaround this replaced.**
    ///
    /// The scheduler used to re-derive the schedule on a five-minute timer,
    /// because `CoreBridge.changes()` allowed exactly one subscriber and a
    /// scheduler that followed it would have stolen the feed from whatever
    /// screen the user was looking at. A reminder created on another device
    /// therefore took up to five minutes to reach this Mac. The bridge fans
    /// out now, so the scheduler follows — and the write below arrives without
    /// anything asking for it.
    @Test
    func aWriteFromAnywhereReachesTheScheduleWithoutAPoll() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { discard(name) }
        let center = FakeNotificationCenter()
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: scratchDefaults(name)),
            center: center
        )

        await scheduler.start()
        #expect(scheduler.reminders.isEmpty, "nothing is scheduled yet")

        let following = Task { await scheduler.follow(debounce: .milliseconds(10)) }
        defer { following.cancel() }
        // There used to be a 100 ms sleep here, to give `follow` time to reach
        // `changes()` before the write — otherwise there was no notification
        // to receive. That sleep was this race in a different costume, and it
        // is gone because `changes()` now opens with a prime: a subscription
        // that arrives after the write is told to re-read, so which of the two
        // wins no longer decides anything.

        // The write a sync would have delivered — made behind the scheduler's
        // back, exactly as another device's op arrives.
        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(scheduledTask("Collect the parcel", at: Int64(now) + 600_000))

        let deadline = ContinuousClock.now.advanced(by: .seconds(5))
        while scheduler.reminders.isEmpty, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(20))
        }
        #expect(
            scheduler.reminders.first?.title == "Collect the parcel",
            "the scheduler is not following the change feed"
        )
        await vault.bridge.shutdown()
    }

    /// The one timer left, asserted rather than assumed. It covers the
    /// authorization status and nothing else: that is the single fact the
    /// change feed cannot report, because revoking permission in System
    /// Settings is not a vault write.
    @Test
    func onlyTheAuthorizationStatusIsStillOnATimer() {
        #expect(ReminderScheduler.authorizationRefreshInterval == .seconds(300))
        #expect(ReminderScheduler.changeDebounce == .milliseconds(500))
    }
}

/// What Settings says about a reminder that will not ring.
@MainActor
struct ReminderGapTests {
    private func plan(
        unscheduled: [String] = [],
        zoneUnknown: Bool = false,
        deviceRemoved: Bool = false
    ) -> NotificationSchedule {
        NotificationSchedule(
            planned: [],
            changes: NotificationChanges(add: [], replace: [], cancel: [], kept: [], clear: []),
            alerts: [],
            policy: NotificationPolicyItem(enabled: true, toggles: [], taskLeadS: 0, quietHours: nil),
            ledgerJson: "",
            unscheduled: unscheduled.map {
                UnscheduledReminderItem(entity: "task", kind: .task, reason: $0)
            },
            zoneUnknown: zoneUnknown,
            deviceRemoved: deviceRemoved
        )
    }

    /// One line per reason, however many reminders share it, and none when
    /// everything was scheduled.
    @Test
    func everyReasonIsSaidOnce() {
        typealias Strings = L10n.Account.Notifications
        #expect(ReminderGaps(plan()).captions.isEmpty)
        let gaps = ReminderGaps(plan(unscheduled: ["b", "a", "b"]))
        #expect(gaps.reasons.count == 3)
        #expect(gaps.captions == [
            Strings.unplacedReason(count: 1, reason: "a"),
            Strings.unplacedReason(count: 2, reason: "b")
        ])
    }

    /// A zone nobody knows and a device the account removed are each said.
    @Test
    func anUnknownZoneAndARemovedDeviceAreSaid() {
        typealias Strings = L10n.Account.Notifications
        #expect(ReminderGaps(plan(zoneUnknown: true, deviceRemoved: true)).captions == [
            Strings.deviceRemoved(device: Platform.deviceName),
            Strings.zoneUnknown(device: Platform.deviceName)
        ])
    }
}
