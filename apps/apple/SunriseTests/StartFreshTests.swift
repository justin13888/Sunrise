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

    /// A vault with no key, set aside under a name an earlier vault's root is
    /// still kept under, never takes that root for its own: putting it back
    /// or deleting it leaves the earlier vault's only key where it is.
    @Test(arguments: [false, true])
    func aVaultWithNoKeyNeverTakesAnEarlierVaultsRoot(deletes: Bool) async throws {
        let directory = try await vault()
        defer { remove(directory) }
        let store = StubRootStore()
        let earlier = Data(repeating: 3, count: 32)
        let reused = store.forSetAside("vault.set-aside-1")
        try reused.store(earlier)
        let model = session(directory, store)
        await model.start()
        try await model.startFresh()
        #expect(model.phase == .firstRun)
        model.refreshSetAside()
        let aside = try #require(model.setAside.items.first)
        #expect(aside.facts.path.hasSuffix("vault.set-aside-1"), "the core reused the free name")
        #expect(try model.keptRootStore(of: URL(filePath: aside.facts.path)).load() == nil)

        if deletes {
            #expect(await model.deleteSetAside(aside, typed: aside.confirmPhrase))
        } else {
            await model.restoreSetAside(aside)
            #expect(model.setAside.errorMessage == nil)
            #expect(model.phase == .locked(.keyMissingForExistingVault))
            #expect(store.stored == nil)
        }
        #expect(try reused.load() == earlier)
    }

    /// Both screens that offer to set a vault aside draw these lines (#1462).
    @Test
    func theFactsNameTheVersionAndTheCommitThatLastOpenedTheVault() {
        func lines(_ commit: String?) -> [String] {
            VaultFactsView.lines(VaultFactsItem(
                path: "/v", fingerprint: "A1B2-C3D4", createdAtMs: nil, lastOpenedAtMs: nil,
                sizeBytes: 0, snapshotCount: 0, lastSnapshotAtMs: nil,
                appVersion: "0.1.2", buildCommit: commit, deviceName: "Desk"
            ))
        }
        let hash = "0123456789abcdef0123456789abcdef01234567"
        #expect(lines(hash).prefix(2) == [
            L10n.VaultFacts.openedBy(version: "0.1.2", device: "Desk"),
            L10n.VaultFacts.commit(commit: "0123456789ab")
        ])
        #expect(lines("\(hash)-dirty").contains(L10n.VaultFacts.commit(commit: "0123456789ab-dirty")))
        #expect(lines("unknown").count == 2, "a build that did not know its commit names none")
        #expect(lines(nil).count == 2)
    }

    /// The question names the vault it is about to set aside (ADR-0080 §4).
    @Test
    func theQuestionShowsTheVaultsCard() {
        let facts = VaultFactsItem(
            path: "/v", fingerprint: "A1B2-C3D4", createdAtMs: 0, lastOpenedAtMs: 0,
            sizeBytes: 0, snapshotCount: 0, lastSnapshotAtMs: nil,
            appVersion: "0.1.2", buildCommit: nil, deviceName: "Desk"
        )
        let shown = StartFreshButton.message(facts).split(separator: "\n").map(String.init)
        #expect(shown.first == L10n.VaultFacts.id(id: "A1B2-C3D4"))
        #expect(shown.dropFirst().dropLast() == VaultFactsView.lines(facts)[...])
        #expect(shown.last == L10n.StartFresh.confirmMessage)
        #expect(StartFreshButton.message(nil) == L10n.StartFresh.confirmMessage)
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
