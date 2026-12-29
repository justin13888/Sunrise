import Foundation
import Testing

@testable import Sunrise

/// A notification tapped or answered before a vault is open, and what becomes
/// of this device's notifications when one closes or its account signs out
/// (#1484): against real vaults and a fake notification service.
@MainActor
struct NotificationHoldTests: ShellTesting {
    private let center = FakeNotificationCenter()

    private func surfaces() -> (AppSurfaces, String) {
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        let surfaces = AppSurfaces(
            notificationCenter: center,
            notifications: NotificationPreferences(defaults: defaults)
        )
        return (surfaces, name)
    }

    /// Whether everything that held an object has let go of it.
    private final class Released {
        weak var object: AnyObject?
        init(_ object: AnyObject?) { self.object = object }
    }

    private struct ClosedVault {
        let session: SessionModel
        let task: EntityRef
        /// Another task with a reminder ahead, which no press here is about.
        let other: EntityRef
        let directory: URL
    }

    /// A session over a vault that exists on disk and is not open: what a
    /// notification's button finds when it launches the app. `now` is when.
    private func closedSession(with title: String, now: UInt64? = nil) async throws -> ClosedVault {
        let directory = SystemSurfaceFixture.scratchDirectory()
        let store = StubRootStore()
        let make = {
            SessionModel(
                location: VaultLocation(directory: directory),
                rootStore: store,
                appVersion: "test",
                account: AccountModel(store: StubCredentialStore())
            )
        }
        let first = make()
        await first.start()
        await first.createVault()
        let bridge = try #require(first.bridge)
        if let now { await bridge.fixClock(at: now) }
        let soon = Int64(await bridge.nowMs()) + 600_000
        let task = try await SystemSurfaceFixture.task(title, scheduledAtMs: soon, in: bridge)
        let other = try await SystemSurfaceFixture.task(
            "Water the plants", scheduledAtMs: soon + 60_000, in: bridge
        )
        await first.lock()
        return ClosedVault(session: make(), task: task, other: other, directory: directory)
    }

    /// The scheduled reminder of `task`, planned as the last run of the app
    /// left it with the OS, which still holds every one of that run.
    private func leftBehind(
        _ task: EntityRef, in session: SessionModel, now: UInt64? = nil
    ) async throws -> PlannedNotification {
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        await session.start()
        let bridge = try #require(session.bridge)
        if let now { await bridge.fixClock(at: now) }
        let scheduler = ReminderScheduler(
            bridge: bridge,
            preferences: NotificationPreferences(defaults: defaults),
            center: center
        )
        await scheduler.start()
        scheduler.stopObservingTimeChanges()
        return try #require(scheduler.reminders.first { $0.entity == task })
    }

    /// The delegate is there before any vault is, or the press that launched
    /// the app reaches nobody.
    @Test
    func theAppListensBeforeAVaultIsOpen() async throws {
        let (surfaces, name) = surfaces()
        defer { SystemSurfaceFixture.discard(name) }
        let closed = try await closedSession(with: "Renew passport")
        let (session, directory) = (closed.session, closed.directory)
        defer { try? FileManager.default.removeItem(at: directory) }

        surfaces.receiveNotifications(for: session)

        #expect(center.installed.delegate != nil)
        #expect(center.installed.categoryRegistrations == 1)
        #expect(surfaces.vault == nil)
    }

    /// Mark Done pressed on a phone that has to launch Sunrise to hear it: no
    /// window, no open vault. The task is done when the press is answered, and
    /// every other reminder is still to ring.
    @Test
    func aButtonAtAColdLaunchOpensTheVaultAndRunsOnce() async throws {
        let (surfaces, name) = surfaces()
        defer { SystemSurfaceFixture.discard(name) }
        let closed = try await closedSession(with: "Renew passport")
        let (session, task, directory) = (closed.session, closed.task, closed.directory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let rings = try await leftBehind(task, in: session)
        await session.lock()
        let relaunched = SessionModel(
            location: session.location, rootStore: session.rootStore, appVersion: "test",
            account: AccountModel(store: StubCredentialStore())
        )
        surfaces.receiveNotifications(for: relaunched)

        await surfaces.followNotification(.press(NotificationPress(of: rings, .markDone)), in: relaunched)

        let bridge = try #require(relaunched.bridge)
        #expect(try await SystemSurfaceFixture.read(task, in: bridge).state == .done)
        #expect(surfaces.requests.heldLinks.isEmpty)
        let left = "sunrise.notify.task_reminder.\(closed.other)"
        #expect(await center.pendingReminders == [left], "the other task's reminder stays")
        surfaces.detach()
        await relaunched.lock()
    }

    /// A vault the user locked stays locked. The snooze waits for the unlock,
    /// however often it was pressed, and moves the task once.
    ///
    /// The task is ten minutes on. Shortly before midnight that is tomorrow
    /// already, so there is nothing to move, and no press counts (#1612).
    @Test(arguments: [(12, 0, 1), (23, 55, 0)])
    func aButtonOnALockedVaultWaitsForTheUnlock(hour: Int, minute: Int, moves: UInt32) async throws {
        let now = try SystemSurfaceFixture.moment(hour, minute)
        let (surfaces, name) = surfaces()
        defer { SystemSurfaceFixture.discard(name) }
        let closed = try await closedSession(with: "Renew passport", now: now)
        let (session, task, directory) = (closed.session, closed.task, closed.directory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let rings = try await leftBehind(task, in: session, now: now)
        await session.lock()
        let press = DeepLink.press(NotificationPress(of: rings, .snoozeTomorrow))

        await surfaces.followNotification(press, in: session)
        await surfaces.followNotification(press, in: session)
        #expect(session.phase == .locked(.lockedByUser))
        #expect(surfaces.requests.heldLinks == [press])

        await session.start()
        let bridge = try #require(session.bridge)
        await bridge.fixClock(at: now)
        surfaces.attach(bridge: bridge, session: session)
        await surfaces.linkWrites?.value
        #expect(try await SystemSurfaceFixture.read(task, in: bridge).deferredCount == moves)

        await surfaces.followNotification(press, in: session)
        let again = try await SystemSurfaceFixture.read(task, in: bridge).deferredCount
        #expect(again == moves, "that firing is gone")
        surfaces.detach()
        await session.lock()
    }

    /// A brief's snooze has no link to be written as, and waits all the same.
    @Test
    func aCatalogSnoozeWaitsForTheVault() async throws {
        let vault = try await TestVault()
        let (surfaces, name) = surfaces()
        defer { SystemSurfaceFixture.discard(name) }
        let (defaults, other) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(other) }
        let days = DayScheduleModel(bridge: vault.bridge)
        let window = DayWindowItem(wake: "07:00:00", sleep: "23:00:00")
        for day: Weekday in [.su, .mo, .tu, .we, .th, .fr, .sa] {
            await days.set(.weekday(day: day), window: window)
        }
        let earlier = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: defaults),
            center: center
        )
        await earlier.start()
        earlier.stopObservingTimeChanges()
        let windDown = try #require(earlier.scheduled.first { $0.category == ReminderCategory(.windDown) })
        let now = Int64(await vault.bridge.nowMs())

        surfaces.open(.press(NotificationPress(of: windDown, .snoozeFifteenMinutes)))
        surfaces.attach(bridge: vault.bridge)
        await surfaces.reminders?.start()
        await surfaces.linkWrites?.value

        let moved = try #require(surfaces.reminders?.scheduled.first { $0.identifier == windDown.identifier })
        #expect(moved.fireAtMs != windDown.fireAtMs)
        #expect(moved.fireAtMs >= now + 15 * 60_000)
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    /// Plan My Day on the morning brief the core planned, pressed with no
    /// window and no vault open: the preview is asked for, a window is raised
    /// to show it in, and it waits for the vault. The brief itself opens the
    /// morning summary.
    @Test
    func planMyDayOnTheMorningBriefOpensThePreview() async throws {
        let vault = try await TestVault()
        let (defaults, other) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(other) }
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: defaults),
            center: center
        )
        await scheduler.start()
        scheduler.stopObservingTimeChanges()
        let brief = try #require(scheduler.scheduled.first { $0.link == .morningSummary })
        let request = SystemNotificationCenter.request(for: brief, now: Date())
        let pressed = try #require(ReminderResponse.link(
            actionIdentifier: NotificationAction.planMyDay.identifier,
            identifier: request.identifier,
            payload: request.content.userInfo
        ))
        #expect(pressed == .planMyDay)

        let (surfaces, name) = surfaces()
        defer { SystemSurfaceFixture.discard(name) }
        #if os(macOS)
        var raised = 0
        surfaces.windows.openAnother = { raised += 1 }
        #endif
        await surfaces.followNotification(pressed, in: nil)
        #if os(macOS)
        #expect(raised == 1)
        #endif
        #expect(surfaces.requests.heldLinks == [.planMyDay])

        surfaces.attach(bridge: vault.bridge)
        #expect(surfaces.requests.heldLinks.isEmpty)
        #expect(surfaces.requests.waiting == [.sheet(.planMyDay)])
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    /// Closing a vault takes its titles off the Lock Screen, and the vault
    /// opened next schedules only its own.
    @Test
    func anotherVaultsNotificationsGoWhenAVaultCloses() async throws {
        let first = try await TestVault()
        let next = try await TestVault()
        let (surfaces, name) = surfaces()
        defer { SystemSurfaceFixture.discard(name) }
        let soon = Int64(await first.bridge.nowMs()) + 600_000
        _ = try await SystemSurfaceFixture.task("From the first", scheduledAtMs: soon, in: first.bridge)
        _ = try await SystemSurfaceFixture.task("From the next", scheduledAtMs: soon, in: next.bridge)
        surfaces.attach(bridge: first.bridge)
        await surfaces.reminders?.start()
        let rings = try #require(surfaces.reminders?.reminders.first)
        await center.fire(rings)

        surfaces.attach(bridge: next.bridge)
        await surfaces.reminders?.start()
        #expect(await center.delivered.isEmpty)
        #expect(await center.pendingReminders == surfaces.reminders?.reminders.map(\.identifier))
        #expect(surfaces.reminders?.reminders.map(\.title) == ["From the next"])

        surfaces.releaseVault()
        await surfaces.reminderWithdrawal?.value
        #expect(await center.pending.isEmpty)
        #expect(await center.delivered.isEmpty)
        await first.bridge.shutdown()
        await next.bridge.shutdown()
    }

    /// The schedule follows the vault for as long as it is attached, with no
    /// window to ask it to (#1582): what the capture hotkey or a sync brings
    /// in rings, and what is done elsewhere does not. It stops with the vault.
    @Test
    func theScheduleFollowsTheVaultWithNoWindowOpen() async throws {
        let vault = try await TestVault()
        let (surfaces, name) = surfaces()
        defer { SystemSurfaceFixture.discard(name) }
        surfaces.attach(bridge: vault.bridge)
        let soon = Int64(await vault.bridge.nowMs()) + 600_000

        let task = try await SystemSurfaceFixture.task("Call back", scheduledAtMs: soon, in: vault.bridge)
        #expect(try await eventually { await center.pendingReminders.count == 1 })
        _ = try await vault.bridge.submit(.completeTask(id: task))
        #expect(try await eventually { await center.pendingReminders.isEmpty })

        let following = Released(surfaces.reminders)
        surfaces.releaseVault()
        await surfaces.reminderWithdrawal?.value
        #expect(try await eventually { following.object == nil }, "something still follows a vault let go of")
        _ = try await SystemSurfaceFixture.task("Afterwards", scheduledAtMs: soon, in: vault.bridge)
        try await settle()
        #expect(await center.pending.isEmpty)
        await vault.bridge.shutdown()
    }

    /// Signing out quiets the device, and what a later change re-plans stays
    /// quiet; signing in undoes it. A session that lapses is not a sign-out.
    @Test
    func signingOutTakesTheNotificationsDownUntilTheNextSignIn() async throws {
        let vault = try await TestVault()
        let (surfaces, name) = surfaces()
        defer { SystemSurfaceFixture.discard(name) }
        let directory = SystemSurfaceFixture.scratchDirectory()
        let session = SessionModel(
            location: VaultLocation(directory: directory),
            rootStore: StubRootStore(),
            appVersion: "test",
            account: AccountModel(store: StubCredentialStore())
        )
        let soon = Int64(await vault.bridge.nowMs()) + 600_000
        _ = try await SystemSurfaceFixture.task("Divorce lawyer", scheduledAtMs: soon, in: vault.bridge)
        surfaces.attach(bridge: vault.bridge, session: session)
        await surfaces.reminders?.start()
        #expect(await center.pendingReminders.count == 1)

        session.account.signOut()
        #expect(try await eventually { await center.pending.isEmpty })
        await surfaces.reminders?.reconcile()
        #expect(await center.pending.isEmpty)
        #expect(!surfaces.notifications.isOn)

        session.account.onSignInChange?(true)
        #expect(try await eventually { await center.pendingReminders.count == 1 })
        surfaces.detach()
        await vault.bridge.shutdown()
    }
}
