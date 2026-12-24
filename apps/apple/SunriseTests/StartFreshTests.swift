import Foundation
import Testing

@testable import Sunrise

/// Setting a vault aside to start fresh, putting it back, and deleting it for
/// good (#1462). Against the real core and in-memory key stores: what matters
/// is that each directory still opens under the root kept for it.
@MainActor
struct StartFreshTests {
    private static let oldRoot = Data(repeating: 7, count: 32)
    private struct Refused: Error {}

    private func vault(root: Data = oldRoot) async throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appending(path: "sunrise-tests-\(UUID().uuidString)/vault")
        let made = try await CoreBridge.open(directory: dir, vaultRoot: root, appVersion: "test")
        await made.shutdown()
        return dir
    }

    private func session(_ directory: URL, _ store: StubRootStore) -> SessionModel {
        SessionModel(location: VaultLocation(directory: directory), rootStore: store, appVersion: "test")
    }

    private func remove(_ directory: URL) {
        try? FileManager.default.removeItem(at: directory.deletingLastPathComponent())
    }

    @Test
    func aVaultWithNoKeyIsSetAsideAndComesBackStillLocked() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let old = CoreBridge.facts(in: directory).fingerprint
        let store = StubRootStore()
        let model = session(directory, store)
        await model.start()
        #expect(model.phase == .locked(.keyMissingForExistingVault))

        try await model.startFresh()
        #expect(model.phase == .firstRun)
        #expect(store.stored == nil, "starting fresh makes no key of its own")
        model.refreshSetAside()
        let aside = try #require(model.setAside.items.first)
        #expect(aside.facts.fingerprint == old)

        await model.createVault()
        #expect(model.phase == .unlocked)
        let newRoot = try #require(store.stored)
        let new = CoreBridge.facts(in: directory).fingerprint
        #expect(new != old)

        await model.restoreSetAside(aside)
        #expect(model.setAside.errorMessage == nil)
        #expect(model.phase == .locked(.keyMissingForExistingVault), "it had no key, and still has none")
        #expect(CoreBridge.facts(in: directory).fingerprint == old)
        #expect(store.stored == nil)

        // And the vault made in between kept its own root.
        let displaced = try #require(model.setAside.items.first)
        #expect(displaced.facts.fingerprint == new)
        #expect(try model.keptRootStore(of: URL(filePath: displaced.facts.path)).load() == newRoot)
        await model.restoreSetAside(displaced)
        #expect(model.phase == .unlocked)
        #expect(store.stored == newRoot)
        await model.lock()
    }

    /// A root that is not this vault's fails with an error that names no
    /// problem, which used to be a dead end.
    @Test
    func aVaultItsStoredKeyDoesNotOpenCanBeSetAsideWithThatKey() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let wrong = Data(repeating: 9, count: 32)
        let store = StubRootStore(root: wrong)
        let model = session(directory, store)
        await model.start()
        let failure = try #require(model.openFailure.model)
        #expect(failure.problem == .other)
        #expect(failure.remedies == [.startFresh, .sendDiagnostics])
        #expect(failure.facts?.fingerprint != nil)

        await failure.perform(.startFresh)
        #expect(model.phase == .firstRun)
        #expect(store.stored == nil)
        model.refreshSetAside()
        let aside = try #require(model.setAside.items.first)
        #expect(try model.keptRootStore(of: URL(filePath: aside.facts.path)).load() == wrong)
    }

    @Test
    func aVaultAnotherProcessHasOpenIsNotSetAside() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let model = session(directory, StubRootStore())
        await model.start()
        let holder = try await CoreBridge.open(
            directory: directory, vaultRoot: Self.oldRoot, appVersion: "test"
        )
        await #expect(throws: BindingError.self) { try await model.startFresh() }
        #expect(model.phase == .locked(.keyMissingForExistingVault))
        #expect(CoreBridge.setAsideVaults(in: directory).isEmpty)
        await holder.shutdown()
    }

    @Test
    func aRootThatCannotBeReadIsNotRisked() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let store = StubRootStore(loadError: Refused())
        let model = session(directory, store)
        await model.start()
        #expect(!model.canStartFresh)
        await #expect(throws: SessionModel.RestoreSetupError.notNow) { try await model.startFresh() }

        // One that goes unreadable after the screen is up changes nothing.
        let later = StubRootStore()
        let second = session(directory, later)
        await second.start()
        later.refuseLoads(Refused())
        await #expect(throws: Refused.self) { try await second.startFresh() }
        #expect(VaultLocation(directory: directory).exists())
        #expect(CoreBridge.setAsideVaults(in: directory).isEmpty)
    }

    @Test
    func anOpenVaultAndAFirstRunHaveNothingToStartFreshFrom() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let model = session(directory, StubRootStore(root: Self.oldRoot))
        await model.start()
        #expect(model.phase == .unlocked)
        #expect(!model.canStartFresh)
        await model.lock()
        #expect(!model.canStartFresh, "the user closed it; its key is here")
    }

    /// The core reuses a set-aside name once its directory is gone, while an
    /// earlier root may still be kept under it. The vault still comes back
    /// under its own root, and the earlier one is left alone.
    @Test
    func aRootKeptUnderAnotherNameIsFoundAgain() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let store = StubRootStore(root: Self.oldRoot)
        let earlier = Data(repeating: 3, count: 32)
        try store.forSetAside("vault.set-aside-2").store(earlier)
        let aside = try CoreBridge.moveAside(directory)
        #expect(aside.lastPathComponent == "vault.set-aside-1")

        let model = session(directory, store)
        // Opens an empty vault under the stored root, then trades it for the
        // one set aside: the trade needs the name the earlier root holds.
        await model.start()
        #expect(model.phase == .unlocked)
        try store.forSetAside("vault.set-aside-1").store(Self.oldRoot)
        model.refreshSetAside()
        await model.restoreSetAside(try #require(model.setAside.items.first))
        #expect(model.phase == .unlocked)

        let displaced = try #require(model.setAside.items.first)
        #expect(displaced.facts.path.hasSuffix("vault.set-aside-2"))
        #expect(try store.forSetAside("vault.set-aside-2").load() == earlier)
        let kept = model.keptRootStore(of: URL(filePath: displaced.facts.path))
        #expect(try kept.load() == Self.oldRoot)

        // Deleting it takes the root it was kept with, and not the other.
        #expect(await model.deleteSetAside(displaced, typed: displaced.confirmPhrase))
        #expect(try kept.load() == nil)
        #expect(try store.forSetAside("vault.set-aside-2").load() == earlier)
        await model.lock()
    }

    @Test
    func aDeleteNeedsTheVaultsOwnPhraseAndTakesItsKeptRoot() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let store = StubRootStore(root: Self.oldRoot)
        let aside = try CoreBridge.moveAside(directory)
        let kept = store.forSetAside(aside.lastPathComponent)
        try kept.store(Self.oldRoot)
        let model = session(directory, store)
        model.refreshSetAside()
        let item = try #require(model.setAside.items.first)

        #expect(await !model.deleteSetAside(item, typed: "delete"))
        #expect(model.setAside.errorMessage != nil)
        #expect(VaultLocation(directory: aside).exists())
        #expect(try kept.load() == Self.oldRoot)

        #expect(await model.deleteSetAside(item, typed: item.confirmPhrase.lowercased()))
        #expect(!VaultLocation(directory: aside).exists())
        #expect(try kept.load() == nil)
        #expect(model.setAside.items.isEmpty)
        #expect(store.stored == Self.oldRoot, "the root in use is not the one deleted")
    }

    /// The window's views let go of a closed vault only once SwiftUI has
    /// replaced them, and the core holds its lock until they do.
    @Test
    func aRestoreWaitsForTheClosedVaultToBeLetGo() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let store = StubRootStore(root: Self.oldRoot)
        let aside = try CoreBridge.moveAside(directory)
        try store.forSetAside(aside.lastPathComponent).store(Self.oldRoot)
        let model = session(directory, store)
        await model.start()
        model.refreshSetAside()
        let item = try #require(model.setAside.items.first)

        let view = _Concurrency.Task { @MainActor [held = model.bridge] in
            try? await _Concurrency.Task.sleep(for: .milliseconds(500))
            withExtendedLifetime(held) {}
        }
        await model.restoreSetAside(item)
        await view.value
        #expect(model.setAside.errorMessage == nil)
        #expect(model.phase == .unlocked)
        #expect(CoreBridge.facts(in: directory).fingerprint == item.facts.fingerprint)
        await model.lock()
    }

    /// A vault that will not come back leaves the one in use in use.
    @Test
    func aRestoreThatFailsPutsTheVaultInUseBack() async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let store = StubRootStore(root: Self.oldRoot)
        let model = session(directory, store)
        await model.start()
        let before = CoreBridge.facts(in: directory).fingerprint
        let gone = SetAsideVaultItem(
            facts: CoreBridge.facts(in: directory.deletingLastPathComponent()
                .appending(path: "vault.set-aside-8")),
            confirmPhrase: ""
        )
        await model.restoreSetAside(gone)
        #expect(model.setAside.errorMessage != nil)
        #expect(model.phase == .unlocked)
        #expect(CoreBridge.facts(in: directory).fingerprint == before)
        #expect(store.stored == Self.oldRoot)
        #expect(model.setAside.items.isEmpty)
        await model.lock()
    }
}
