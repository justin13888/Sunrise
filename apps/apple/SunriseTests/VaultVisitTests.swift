import Foundation
import Testing

@testable import Sunrise

/// What an App Intent or a Focus filter leaves behind (#1484): the vault
/// closed, and this device's reminders planned from what it changed. Against
/// real vaults and a fake notification service.
@MainActor
struct VaultVisitTests {
    private struct Refused: Error {}

    private let center = FakeNotificationCenter()

    /// Visits that open `bridge`, as if the app had its vault closed.
    private func visits(to bridge: CoreBridge, defaults: UserDefaults) -> VaultVisits {
        VaultVisits(
            open: { bridge },
            schedule: { [center] in
                ReminderScheduler(
                    bridge: $0,
                    preferences: NotificationPreferences(defaults: defaults),
                    center: center
                )
            }
        )
    }

    private static func capture(_ title: String, in bridge: CoreBridge) async throws {
        let soon = Int64(await bridge.nowMs()) + 600_000
        _ = try await SystemSurfaceFixture.task(title, scheduledAtMs: soon, in: bridge)
    }

    /// With the app closed, a captured task's reminder is with the OS before
    /// the vault is let go of, and so is one from work that then failed.
    @Test(arguments: [false, true])
    func aVisitPlansWhatItChangedBeforeItCloses(fails: Bool) async throws {
        let vault = try await TestVault()
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        let visits = visits(to: vault.bridge, defaults: defaults)

        let visit: () async throws -> Void = {
            try await visits.visit { bridge in
                try await Self.capture("Renew passport", in: bridge)
                if fails { throw Refused() }
            }
        }
        if fails {
            await #expect(throws: Refused.self) { try await visit() }
        } else {
            try await visit()
        }

        #expect(await center.pendingReminders.count == 1)
        #expect(visits.existing == nil)
        let bridge = vault.bridge
        await #expect(throws: (any Error).self, "the vault is closed") {
            _ = try await bridge.query(.inbox)
        }
    }

    /// Two at once share one open vault, which the last of them closes, and
    /// both their tasks are planned.
    @Test
    func overlappingVisitsShareOneVault() async throws {
        let vault = try await TestVault()
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        let visits = visits(to: vault.bridge, defaults: defaults)

        async let one: Void = visits.visit { try await Self.capture("One", in: $0) }
        async let two: Void = visits.visit { try await Self.capture("Two", in: $0) }
        _ = try await (one, two)

        #expect(await center.pendingReminders.count == 2)
        #expect(visits.existing == nil)
    }

    /// The app's own vault is used, planned by its own scheduler, and left
    /// open.
    @Test
    func aVisitToTheAppsVaultPlansAndLeavesItOpen() async throws {
        let vault = try await TestVault()
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        let visits = VaultVisits { throw Refused() }
        let reminders = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: defaults),
            center: center
        )
        visits.adopted = OpenVault(bridge: vault.bridge, reminders: reminders)

        try await visits.visit { try await Self.capture("Renew passport", in: $0) }

        #expect(await center.pendingReminders == reminders.reminders.map(\.identifier))
        #expect(reminders.reminders.count == 1)
        _ = try await vault.bridge.query(.inbox)
        await vault.bridge.shutdown()
    }

    /// Locking a vault took its titles off the Lock Screen, and a shortcut
    /// that reaches it does not put them back.
    @Test
    func aVaultTheUserLockedStaysOffTheLockScreen() async throws {
        let vault = try await TestVault()
        let (defaults, name) = SystemSurfaceFixture.scratchDefaults()
        defer { SystemSurfaceFixture.discard(name) }
        let session = SessionModel(
            location: VaultLocation(directory: SystemSurfaceFixture.scratchDirectory()),
            rootStore: StubRootStore(),
            appVersion: "test",
            account: AccountModel(store: StubCredentialStore())
        )
        await session.lock()
        let visits = visits(to: vault.bridge, defaults: defaults)
        visits.session = session

        try await visits.visit { try await Self.capture("Divorce lawyer", in: $0) }

        #expect(await center.pending.isEmpty)
    }
}
