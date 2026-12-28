import Foundation
import Testing

@testable import Sunrise

/// What the scheduler tells the core before it plans, and what it keeps for
/// Settings → Notifications to say afterwards (#1484): against a real vault
/// and a fake notification service.
@MainActor
struct ReminderReportTests {
    private let center = FakeNotificationCenter()

    private func scheduler(for bridge: CoreBridge, _ defaults: UserDefaults) -> ReminderScheduler {
        ReminderScheduler(
            bridge: bridge,
            preferences: NotificationPreferences(defaults: defaults),
            center: center
        )
    }

    /// A vault opened with no window has nobody else to report the zone, and
    /// the core plans in the one it was last told (ADR-0066 §5).
    @Test
    func aPlanIsMadeInTheZoneTheDeviceIsIn() async throws {
        let vault = try await TestVault()
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        let here = TimeZone.current.identifier
        _ = try await vault.bridge.reportTimeZone(here == "Asia/Tokyo" ? "America/Vancouver" : "Asia/Tokyo")

        await scheduler(for: vault.bridge, defaults).reconcile()

        let change = try await vault.bridge.reportTimeZone(here)
        #expect(!change.changed, "the plan was made in another zone")
        await vault.bridge.shutdown()
    }

    /// The OS has already taken the notification down, so a button whose
    /// write failed is said until one works, however often the schedule is
    /// planned again in between.
    @Test
    func aButtonWhoseWriteFailedIsSaidUntilOneWorks() async throws {
        let vault = try await TestVault()
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        let scheduler = scheduler(for: vault.bridge, defaults)
        let soon = Int64(await vault.bridge.nowMs()) + 600_000
        let task = try await SystemSurfaceFixture.task("Pay rent", scheduledAtMs: soon, in: vault.bridge)
        #expect(scheduler.problems.isEmpty)

        await scheduler.perform(.complete, on: "tsk_00000000000000000000000000")
        #expect(scheduler.problems.count == 1)
        await scheduler.reconcile()
        #expect(scheduler.problems.count == 1, "a plan that worked hid the write that did not")

        await scheduler.perform(.complete, on: task)
        #expect(scheduler.problems.isEmpty)
        await vault.bridge.shutdown()
    }

    /// A reminder with no instant reaches what Settings reads, from the plan
    /// itself, and leaves it once the task has a time that has one.
    @Test
    func aReminderThatCannotBePlacedIsCounted() async throws {
        let vault = try await TestVault()
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        let scheduler = scheduler(for: vault.bridge, defaults)
        let task = try await SystemSurfaceFixture.task("The last evening", in: vault.bridge)
        _ = try await vault.bridge.submit(
            .deferTaskTo(id: task, to: .floating(civil: "9999-12-31T23:00:00"))
        )

        await scheduler.reconcile()
        #expect(scheduler.gaps.reasons.count == 1)
        #expect(scheduler.gaps.captions.count == 1)

        _ = try await vault.bridge.submit(.completeTask(id: task))
        await scheduler.reconcile()
        #expect(scheduler.gaps == ReminderGaps())
        await vault.bridge.shutdown()
    }

    /// A device the account removed shows no task's title again, an arrival's
    /// included. Only another device can remove this one, so the core's
    /// answer is given that one fact.
    @Test(arguments: [false, true])
    func aRemovedDevicePostsNoPlaceArrival(removed: Bool) async throws {
        let vault = try await TestVault()
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: defaults),
            center: center,
            plan: { bridge, request in
                var plan = try await bridge.scheduleNotifications(request)
                plan.deviceRemoved = removed
                return plan
            }
        )
        await scheduler.setKind(.placeArrival, enabled: true)
        #expect(scheduler.gaps.isDeviceRemoved == removed)
        let task = try await SystemSurfaceFixture.read(
            try await SystemSurfaceFixture.task("Stretch", in: vault.bridge), in: vault.bridge
        )

        await scheduler.postPlaceArrival(PlaceArrival(placeName: "Gym", tasks: [task]))

        let posted = await center.scheduled.filter { $0.identifier == PlaceArrival.identifier }
        #expect(posted.count == (removed ? 0 : 1))
        await vault.bridge.shutdown()
    }
}
