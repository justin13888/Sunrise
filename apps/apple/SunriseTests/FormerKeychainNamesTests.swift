import Foundation
import Testing

@testable import Sunrise

/// The key an older build stored under `dev.sunrise.Sunrise.*` (#1462).
///
/// The Keychain cases use scratch services of their own, never the old names:
/// an item under those on this machine may be a real vault's only key.
struct FormerKeychainNamesTests {
    private static let old = Data(repeating: 7, count: 32)
    private static let other = Data(repeating: 9, count: 32)

    @Test
    func onlyAReleaseBuildOfTheReleaseAppMayLookUnderTheOldNames() throws {
        let dev = AppIdentity(infoDictionary: [
            AppIdentity.prefixKey: "net.justinchung.sunrise.dev",
            AppIdentity.dataDirectoryKey: "Sunrise Dev"
        ])
        #expect(FormerKeychainNames.service("vault-root", identity: .release, isDebugBuild: false)
            == "dev.sunrise.Sunrise.vault-root")
        #expect(FormerKeychainNames.service("vault-root", identity: dev, isDebugBuild: false) == nil)
        #expect(FormerKeychainNames.service("vault-root", identity: dev, isDebugBuild: true) == nil)
        // A Debug build whose Info.plist lost its keys reads as Release.
        #expect(FormerKeychainNames.service("vault-root", identity: .release, isDebugBuild: true) == nil)
        // And this process, which is a Debug build, never does.
        #expect(FormerKeychainNames.service("vault-root") == nil)
    }

    private struct Scratch {
        let service = "net.justinchung.sunrise.tests.\(UUID().uuidString)"
        var store: KeychainVaultRootStore {
            KeychainVaultRootStore(service: service, account: "a", formerService: "\(service).former")
        }
        var former: KeychainItem {
            KeychainItem(
                service: "\(service).former", account: "a",
                accessibility: KeychainVaultRootStore.accessibility, domain: .login
            )
        }
        func remove() {
            try? store.clear()
            try? former.delete()
        }
    }

    @Test
    func anOldRootIsReadWithoutMovingAndMovedWhenAdopted() throws {
        let scratch = Scratch()
        defer { scratch.remove() }
        #expect(try scratch.store.formerRoot() == nil)
        try scratch.store.adoptFormerRoot()
        #expect(try scratch.store.load() == nil, "nothing to adopt is not an error")

        try scratch.former.write(Self.old)
        #expect(try scratch.store.load() == nil, "a load never looks under the old name")
        #expect(try scratch.store.formerRoot() == Self.old)
        #expect(try scratch.former.read() == Self.old)

        try scratch.store.adoptFormerRoot()
        #expect(try scratch.store.load() == Self.old)
        #expect(try scratch.former.read() == nil)
    }

    @Test
    func twoRootsThatDifferAreRefusedAndBothKept() throws {
        let scratch = Scratch()
        defer { scratch.remove() }
        try scratch.store.store(Self.other)
        try scratch.former.write(Self.old)
        #expect(throws: KeychainError.self) { try scratch.store.adoptFormerRoot() }
        #expect(try scratch.store.load() == Self.other)
        #expect(try scratch.former.read() == Self.old)
    }
}

/// The relay device id and the sign-in, which move with the root (#1462).
struct FormerRelayDeviceAndSignInTests {
    fileprivate struct Scratch {
        let service = "net.justinchung.sunrise.tests.\(UUID().uuidString)"
        let binding = RelayDeviceBinding(
            id: "01OLD", scope: RelayDeviceScope(relayURL: "https://relay.example", bearer: nil)
        )
        let credentials = StoredCredentials(
            accessToken: "old", refreshToken: "r", expiresAtMs: 2, renewAtMs: 1
        )
        var relayDevice: KeychainRelayDeviceIDStore {
            KeychainRelayDeviceIDStore(
                service: "\(service).relay", account: "a", formerService: "\(service).relay.former"
            )
        }
        var signIn: KeychainCredentialStore {
            KeychainCredentialStore(
                service: "\(service).signin", account: "a", formerService: "\(service).signin.former"
            )
        }
        var formerRelayDevice: KeychainItem { former("relay") }
        var formerSignIn: KeychainItem { former("signin") }

        private func former(_ name: String) -> KeychainItem {
            KeychainItem(
                service: "\(service).\(name).former", account: "a",
                accessibility: .afterFirstUnlockThisDeviceOnly, domain: .login
            )
        }
        func writeFormer() throws {
            try formerRelayDevice.write(JSONEncoder().encode(binding))
            try formerSignIn.write(JSONEncoder().encode(credentials))
        }
        func remove() {
            try? relayDevice.clear()
            try? signIn.clear()
            try? formerRelayDevice.delete()
            try? formerSignIn.delete()
        }
    }

    @Test
    func bothMoveOnlyWhenAdopted() throws {
        let scratch = Scratch()
        defer { scratch.remove() }
        try scratch.relayDevice.adoptFormerName()
        try scratch.signIn.adoptFormerName()
        try scratch.writeFormer()
        #expect(try scratch.relayDevice.load() == nil, "a load never looks under the old name")
        #expect(try scratch.signIn.load() == nil)

        try scratch.relayDevice.adoptFormerName()
        try scratch.signIn.adoptFormerName()
        #expect(try scratch.relayDevice.load() == scratch.binding)
        #expect(try scratch.signIn.load() == scratch.credentials)
        #expect(try scratch.formerRelayDevice.read() == nil)
        #expect(try scratch.formerSignIn.read() == nil)
    }

    /// What this build stored itself is newer than anything under the old
    /// name.
    @Test
    func neitherReplacesOneAlreadyHere() throws {
        let scratch = Scratch()
        defer { scratch.remove() }
        let binding = RelayDeviceBinding(id: "01NEW", scope: scratch.binding.scope)
        let credentials = StoredCredentials(
            accessToken: "new", refreshToken: nil, expiresAtMs: 1, renewAtMs: 1
        )
        try scratch.relayDevice.store(binding)
        try scratch.signIn.save(credentials)
        try scratch.writeFormer()
        try scratch.relayDevice.adoptFormerName()
        try scratch.signIn.adoptFormerName()
        #expect(try scratch.relayDevice.load() == binding)
        #expect(try scratch.signIn.load() == credentials)
    }
}

/// A root store with a root under an old name.
private final class FormerRootStore: VaultRootStore, @unchecked Sendable {
    private let lock = NSLock()
    private let current = StubRootStore()
    private var former: Data?
    private let refusal: Error?

    init(former: Data?, refusal: Error? = nil) {
        self.former = former
        self.refusal = refusal
    }

    var stored: Data? { current.stored }
    func load() throws -> Data? { try current.load() }
    func store(_ root: Data) throws { try current.store(root) }
    func clear() throws { try current.clear() }
    func forSetAside(_ directoryName: String) -> any VaultRootStore { current.forSetAside(directoryName) }
    func formerRoot() throws -> Data? {
        if let refusal { throw refusal }
        return lock.withLock { former }
    }
    func adoptFormerRoot() throws {
        guard let root = lock.withLock({ former }) else { return }
        try current.store(root)
        lock.withLock { former = nil }
    }
}

/// What a launch does with one.
@MainActor
struct FormerRootLaunchTests {
    private static let root = Data(repeating: 7, count: 32)
    private struct Refused: Error {}

    private func vault() async throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appending(path: "sunrise-tests-\(UUID().uuidString)/vault")
        let made = try await CoreBridge.open(directory: dir, vaultRoot: Self.root, appVersion: "test")
        await made.shutdown()
        return dir
    }

    /// The launch that opens the vault under its old root takes the relay
    /// device id and the sign-in from their old names too; one that does not
    /// leaves them.
    @Test(arguments: [true, false])
    func theRelayDeviceAndTheSignInMoveWithARootThatOpens(opens: Bool) async throws {
        let directory = try await vault()
        defer { try? FileManager.default.removeItem(at: directory.deletingLastPathComponent()) }
        let scratch = FormerRelayDeviceAndSignInTests.Scratch()
        defer { scratch.remove() }
        try scratch.writeFormer()
        let model = SessionModel(
            location: VaultLocation(directory: directory),
            rootStore: FormerRootStore(former: opens ? Self.root : Data(repeating: 9, count: 32)),
            appVersion: "test",
            relayDeviceStore: scratch.relayDevice,
            account: AccountModel(store: scratch.signIn)
        )
        await model.start()
        #expect(model.phase == (opens ? .unlocked : .locked(.keyMissingForExistingVault)))
        #expect(try scratch.relayDevice.load() == (opens ? scratch.binding : nil))
        #expect(try scratch.signIn.load() == (opens ? scratch.credentials : nil))
        #expect(try (scratch.formerRelayDevice.read() == nil) == opens)
        #expect(try (scratch.formerSignIn.read() == nil) == opens)
        await model.lock()
    }

    /// A vault that fails to open under its old root lands on the remedies,
    /// and setting it aside keeps that root, so it still opens later.
    @Test
    func aVaultThatFailsUnderItsOldRootIsSetAsideWithThatRoot() async throws {
        let directory = try await vault()
        defer { try? FileManager.default.removeItem(at: directory.deletingLastPathComponent()) }
        let store = FormerRootStore(former: Self.root)
        let model = SessionModel(
            location: VaultLocation(directory: directory),
            rootStore: store,
            appVersion: "test",
            openBridge: { _, _, _, _ in throw BindingError.VaultMigrationFailed(message: "0061") }
        )
        await model.start()
        guard case .failed = model.phase else {
            Issue.record("expected failed, got \(model.phase)")
            return
        }
        #expect(model.openFailure.model?.problem == .migrationFailed)
        #expect(model.canStartFresh)
        #expect(store.stored == nil, "a root that opened nothing is not adopted")

        try await model.startFresh()
        #expect(model.phase == .firstRun)
        model.refreshSetAside()
        let aside = URL(filePath: try #require(model.setAside.items.first).facts.path)
        let kept = try #require(try model.keptRootStore(of: aside).load())
        #expect(kept == Self.root)
        #expect(try store.formerRoot() == Self.root)
        let opened = try await CoreBridge.open(directory: aside, vaultRoot: kept, appVersion: "test")
        await opened.shutdown()
    }

    /// A set-aside name whose earlier root is still under the old service is
    /// taken as well.
    @Test
    func aSetAsideNameHeldUnderTheOldServiceIsNotReused() throws {
        let (_, free) = try SessionModel.unoccupiedSetAsideStore(
            in: SetAsideNamed(kept: FormerRootStore(former: nil)), for: "vault.set-aside-1"
        )
        #expect(free == "vault.set-aside-1")
        let (_, taken) = try SessionModel.unoccupiedSetAsideStore(
            in: SetAsideNamed(kept: FormerRootStore(former: Self.root)), for: "vault.set-aside-1"
        )
        #expect(taken.hasPrefix("vault.set-aside-1~"))
    }

    /// Hands out `kept` for every set-aside name.
    private struct SetAsideNamed: VaultRootStore {
        let kept: FormerRootStore
        func load() throws -> Data? { nil }
        func store(_ root: Data) throws {}
        func clear() throws {}
        func forSetAside(_ directoryName: String) -> any VaultRootStore { kept }
    }

    private func started(_ directory: URL, _ store: FormerRootStore) async -> SessionModel {
        let model = SessionModel(
            location: VaultLocation(directory: directory), rootStore: store, appVersion: "test"
        )
        await model.start()
        return model
    }

    @Test
    func theOldRootOpensTheVaultAndIsAdopted() async throws {
        let directory = try await vault()
        defer { try? FileManager.default.removeItem(at: directory.deletingLastPathComponent()) }
        let store = FormerRootStore(former: Self.root)
        let model = await started(directory, store)
        #expect(model.phase == .unlocked)
        #expect(store.stored == Self.root)
        #expect(try store.formerRoot() == nil)
        await model.lock()
    }

    @Test
    func anOldRootThatDoesNotOpenTheVaultIsLeftWhereItIs() async throws {
        let directory = try await vault()
        defer { try? FileManager.default.removeItem(at: directory.deletingLastPathComponent()) }
        let wrong = Data(repeating: 9, count: 32)
        let store = FormerRootStore(former: wrong)
        let model = await started(directory, store)
        #expect(model.phase == .locked(.keyMissingForExistingVault))
        #expect(store.stored == nil)
        #expect(try store.formerRoot() == wrong)
    }

    @Test
    func anOldNameThatWillNotAnswerLocksRatherThanSayingTheKeyIsGone() async throws {
        let directory = try await vault()
        defer { try? FileManager.default.removeItem(at: directory.deletingLastPathComponent()) }
        let model = await started(directory, FormerRootStore(former: nil, refusal: Refused()))
        guard case .locked(.keychainUnavailable) = model.phase else {
            Issue.record("expected keychainUnavailable, got \(model.phase)")
            return
        }
    }

    /// With no vault on disk an old root opens nothing, so a first run stays
    /// one.
    @Test
    func anOldRootWithNoVaultIsNotLookedFor() async {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "sunrise-tests-\(UUID().uuidString)")
        let model = await started(directory, FormerRootStore(former: Self.root, refusal: Refused()))
        #expect(model.phase == .firstRun)
    }
}
