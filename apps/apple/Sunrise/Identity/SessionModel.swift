import Foundation

/// What the app is, at launch and after.
///
/// Three of these are routinely collapsed into one "not signed in" screen, and
/// collapsing them is how a client loses a vault: told there is no key when
/// the Keychain merely would not answer, the obvious repair — make a new one —
/// permanently orphans the encrypted data already on disk.
@MainActor
@Observable
final class SessionModel {
    enum Phase: Equatable {
        /// Reading the Keychain and the vault directory.
        case starting
        /// No vault and no key. Nothing is at risk; offer to create one.
        case firstRun
        /// A vault exists, or a key may, and it cannot be opened right now.
        /// **Never** a cue to generate a new key.
        case locked(LockReason)
        /// Open. `bridge` is live.
        case unlocked
        /// Something failed in a way retrying will not fix on its own.
        case failed(String)
    }

    enum LockReason: Equatable {
        /// The Keychain refused, was locked, or returned something unusable.
        case keychainUnavailable(String)
        /// The vault is on disk and its key is not in this Keychain — the
        /// state a restored-from-backup machine lands in. The way out is
        /// pairing, the recovery code, or starting fresh with the vault set
        /// aside (#1462); never a key made up for the data that is here.
        case keyMissingForExistingVault
        /// The user closed the vault. The key is where it was and the data is
        /// where it was; only this process let go. Reopening is one button.
        case lockedByUser

        var summary: String {
            switch self {
            case let .keychainUnavailable(detail):
                L10n.Locked.keychainUnavailable(detail: detail)
            case .keyMissingForExistingVault:
                L10n.Locked.keyMissing
            case .lockedByUser:
                L10n.Locked.lockedByUser
            }
        }

        /// What the button that resolves this reason should say.
        var repairTitle: String {
            self == .lockedByUser ? L10n.Locked.unlock : L10n.Action.tryAgain
        }
    }

    private(set) var phase: Phase = .starting
    private(set) var bridge: CoreBridge?

    /// Whether the open vault can add another device.
    ///
    /// Snapshotted rather than read on demand because `CoreBridge` is an actor
    /// and a SwiftUI body cannot await — and because it is a fact about the
    /// vault that does not change while it is open: a device either holds the
    /// account's signing key or it does not, and since #105 a device admitted
    /// by pairing never does. `false` with no vault open, which is what the
    /// button wants anyway.
    private(set) var canSponsorPairing = false

    /// The vaults this Mac knows about, or `nil` in the single-vault
    /// configuration the unit tests and the UI-test harness's default use.
    /// Non-`nil` is what puts the switcher on screen.
    let vaults: VaultRegistry?

    /// The process's one signed-in account (#276). The Account screen, the
    /// sync driver's bearer and the recovery ceremony all read this instance,
    /// so a sign-out the Keychain refused reaches all three.
    let account: AccountModel
    /// Where per-device settings live: ``AppSettings`` keeps them in the
    /// directory, and reads the defaults only for what an earlier build left
    /// there. The recovery ceremony and the renewal tick read them afresh
    /// (``currentSettings()``): a relay or email entered in Settings before
    /// the vault was created must reach the upload.
    let settingsDefaults: UserDefaults
    let settingsDirectory: URL
    /// The account's renewal tick, owned for as long as a vault is open (#307).
    @ObservationIgnored let renewal = SessionRenewal()
    /// The recovery-code restore on screen, if any (#349).
    let restoration = SessionRestoration()
    /// The ways out of a vault that would not open, if one did not (#1115).
    let openFailure = SessionOpenFailure()
    /// The vaults set aside beside this one (#1462).
    let setAside = SetAsideVaults()

    /// Both `var`: switching vaults replaces them together, and replacing only
    /// one would file a vault's key under another vault's name. Readable from
    /// `SessionModelRestore.swift`, which writes a recovered vault here.
    private(set) var location: VaultLocation
    private(set) var rootStore: any VaultRootStore
    /// The relay's id for this vault's device. Re-pointed with the two above
    /// and for the same reason: an id from one vault names a device row the
    /// next vault's signing key does not open.
    private(set) var relayDeviceStore: any RelayDeviceIDStore
    let appVersion: String
    let openBridge: @Sendable (URL, Data, String, Data?) async throws -> CoreBridge
    private let resolve: @Sendable (VaultDescriptor) throws -> VaultBinding
    /// Set when the app could not even work out where its vault goes. Checked
    /// first by `start`, so retrying reports the real cause rather than
    /// falling through to a first-run screen against a nonsense path.
    private var configurationError: String?

    /// The single-vault configuration: the unit tests and the UI-test
    /// harness's default.
    ///
    /// `relayDeviceStore` defaults to the in-memory one because that is what
    /// both of its callers want — neither may write a device id into the
    /// developer's login Keychain. Production reaches ``standard()``'s other
    /// branch, which resolves a real store per vault through `resolve`.
    init(
        location: VaultLocation,
        rootStore: any VaultRootStore,
        appVersion: String,
        configurationError: String? = nil,
        relayDeviceStore: any RelayDeviceIDStore = InMemoryRelayDeviceIDStore(),
        settingsDefaults: UserDefaults = .standard,
        settingsDirectory: URL = AppSettings.standardDirectory,
        account: AccountModel? = nil,
        openBridge: @escaping @Sendable (URL, Data, String, Data?) async throws -> CoreBridge = {
            try await CoreBridge.open(
                directory: $0,
                vaultRoot: $1,
                appVersion: $2,
                pairedBundle: $3,
                deviceNickname: Platform.deviceNickname
            )
        }
    ) {
        vaults = nil
        self.settingsDefaults = settingsDefaults
        self.settingsDirectory = settingsDirectory
        self.account = account ?? AccountModel()
        resolve = { descriptor in throw VaultLocationError.unusableIdentifier(descriptor.id) }
        self.location = location
        self.rootStore = rootStore
        self.appVersion = appVersion
        self.configurationError = configurationError
        self.relayDeviceStore = relayDeviceStore
        self.openBridge = openBridge
    }

    /// The multi-vault configuration: a registry, and a way to turn any entry
    /// in it into a directory and a Keychain account.
    init(
        vaults: VaultRegistry,
        appVersion: String,
        resolve: @escaping @Sendable (VaultDescriptor) throws -> VaultBinding,
        openBridge: @escaping @Sendable (URL, Data, String, Data?) async throws -> CoreBridge = {
            try await CoreBridge.open(
                directory: $0,
                vaultRoot: $1,
                appVersion: $2,
                pairedBundle: $3,
                deviceNickname: Platform.deviceNickname
            )
        }
    ) {
        self.vaults = vaults
        settingsDefaults = .standard
        settingsDirectory = AppSettings.standardDirectory
        account = AccountModel()
        self.resolve = resolve
        self.appVersion = appVersion
        self.openBridge = openBridge

        // Resolved here rather than lazily, so a Mac with no usable
        // Application Support directory reports that instead of looking like a
        // first run against a path that does not exist.
        var resolved: VaultBinding?
        var failure: String?
        do {
            resolved = try resolve(vaults.selected)
        } catch {
            failure = error.localizedDescription
        }
        location = resolved?.location ?? VaultLocation(directory: URL(filePath: "/dev/null"))
        rootStore = resolved?.rootStore ?? KeychainVaultRootStore(vaultName: vaults.selectedID)
        relayDeviceStore = resolved?.relayDeviceStore
            ?? KeychainRelayDeviceIDStore(vaultName: vaults.selectedID)
        configurationError = failure
    }

    /// The app's own configuration. Falls straight to `.failed` when the
    /// Application Support directory is unusable, rather than pretending it is
    /// a first run.
    ///
    /// There is no memoized `shared` behind this and no `active` in front of
    /// it: every view that once reached for one is handed the session, and a
    /// global nothing reads is a global that will eventually be misread.
    ///
    /// `crates/sunrise-core/src/vault_lock.rs` still admits one open vault per
    /// process, and that does not depend on memoizing: a `SessionModel` opens
    /// nothing until ``start()``, called only from the `@State` SwiftUI kept.
    static func standard() -> SessionModel {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString")
        let appVersion = (version as? String) ?? "0.0.0"
        #if DEBUG
        // A UI test drives the real window, and the real window must not open
        // the developer's vault or write to their login Keychain.
        if let session = UITestHarness.session(appVersion: appVersion) { return session }
        #endif
        return SessionModel(
            vaults: VaultRegistry(),
            appVersion: appVersion,
            resolve: { descriptor in
                VaultBinding(
                    location: try VaultLocation.forVault(descriptor.id),
                    // The `vaultName` parameter that has existed since this
                    // store was written and has never been passed anything.
                    rootStore: KeychainVaultRootStore(vaultName: descriptor.id),
                    relayDeviceStore: KeychainRelayDeviceIDStore(vaultName: descriptor.id)
                )
            }
        )
    }

    /// Decide the launch state and, where possible, open the vault.
    ///
    /// Single-flight: a second call waits for the first rather than opening
    /// the vault again. On iOS a background refresh can be opening the vault
    /// when the user brings the window up, and the vault lock refuses a
    /// second `Core::open` on the same directory.
    func start() async {
        if let starting {
            await starting.value
            return
        }
        let attempt = _Concurrency.Task { await startOnce() }
        starting = attempt
        await attempt.value
        starting = nil
    }

    /// The open in flight, which ``start()`` joins.
    @ObservationIgnored private var starting: _Concurrency.Task<Void, Never>?

    private func startOnce() async {
        guard phase != .unlocked else { return }
        if let configurationError {
            phase = .failed(configurationError)
            return
        }
        phase = .starting

        let stored: Data?
        do {
            stored = try rootStore.load()
        } catch {
            phase = .locked(.keychainUnavailable(error.localizedDescription))
            return
        }

        guard let root = stored else {
            if let resting = await startWithNoRoot() { phase = resting }
            return
        }
        await open(with: root)
    }

    /// Create the vault. Valid only from `.firstRun`.
    ///
    /// The guard is not defensive tidiness: this is the one operation that can
    /// make existing data unreadable, so it refuses to run from any state
    /// where existing data might be there.
    func createVault() async {
        guard phase == .firstRun else { return }
        phase = .starting
        do {
            let root = try VaultRoot.generate()
            // Stored *before* opening: a vault opened under a key that was
            // never persisted is unreadable on the next launch, which is the
            // same loss by a slower route.
            try rootStore.store(root)
            await open(with: root)
            // The vault this call just created founded an account, so it holds
            // the only copy of `ID_D_priv` — and until a recovery blob is
            // sealed, losing this device destroys that key permanently. That is
            // the state every Apple-created vault used to stay in for ever
            // (#181), and this is the one moment it can be left.
            if phase == .unlocked, Self.presentsRecoveryCeremony {
                recoveryCeremony = makeRecoveryCeremony()
            }
        } catch {
            phase = .failed(error.localizedDescription)
        }
    }

    /// The recovery ceremony a freshly created vault owes its user, or `nil`
    /// when there is nothing outstanding.
    ///
    /// Held here rather than in a shell because the two shells are a *layout*
    /// apart — see ``VaultModels`` — and a ceremony that existed on macOS and
    /// not on iOS would be the same defect #181 reports, one platform along.
    private(set) var recoveryCeremony: RecoveryCodeModel?

    /// The user has finished, deferred, or been told it is not their device's
    /// job. Either way the sheet goes away.
    func endRecoveryCeremony() {
        recoveryCeremony = nil
    }

    /// Build the ceremony against this session's open vault.
    ///
    /// Everything it needs beyond the vault is per-device configuration a user
    /// has already had to supply to sync at all: where the relay is, who they
    /// are on it, and a token. With any of those missing there is nothing to
    /// upload a blob to, and the ceremony says so rather than showing a code
    /// for a blob that was never stored — which would be the worst outcome
    /// available, because the user would believe they were covered.
    ///
    /// The bearer is the session's own ``account``, never a model built here:
    /// a fresh one would re-read a credential this process's sign-out could
    /// not delete and upload under it (#276). It is read only on a first look.
    /// The settings, by contrast, are read fresh here, so edits made in
    /// Settings since launch are the ones the ceremony uses. The relay id is
    /// recorded in the store read with the bridge, so both name one vault
    /// (#183); terms are accepted at the issuer's sign-up, per
    /// `docs/06-server/api.md` §Terms acceptance.
    private func makeRecoveryCeremony() -> RecoveryCodeModel {
        let settings = currentSettings()
        let account = self.account
        account.restoreIfUnread()
        return RecoveryCodeModel { [weak self] in
            guard let bridge = self?.bridge, let store = self?.relayDeviceStore else {
                throw RecoverySetupError.vaultClosed
            }
            guard settings.canBootstrapAccount else {
                throw RecoverySetupError.notConfigured
            }
            guard let bearer = account.accessToken else {
                throw RecoverySetupError.signedOut
            }
            let scope = RelayDeviceScope(relayURL: settings.relayURL, bearer: bearer)
            return try await RelayDeviceRegistration.publish(store: store, scope: scope) {
                try await bridge.bootstrapAccount(
                    relayURL: settings.relayURL.trimmed,
                    bearer: bearer,
                    email: settings.accountEmail.trimmed,
                    // The name the vault's certificate carries, so the
                    // relay's label and the device list agree (#1383).
                    nickname: await bridge.deviceNickname(),
                    termsAcceptedAtMs: await bridge.nowMs()
                )
            }
        }
    }

    /// Register this device with the relay if it holds no relay id valid for
    /// the configured relay and the signed-in account — the route a paired
    /// device never had, and the recovery for an id minted on another relay or
    /// for another account (#183). Each platform's sync start calls it before
    /// reading ``relayDeviceID(relayURL:bearer:)``. Skipped while a recovery
    /// ceremony, which registers the device itself, is outstanding. A failed
    /// registration leaves the driver unbound and the next start tries again;
    /// a refused Keychain read makes `bind` throw, and `SyncPlan` stays off (#284).
    func bindRelayDevice() async {
        guard recoveryCeremony == nil, !isBindingRelayDevice, let bridge else { return }
        let settings = currentSettings()
        guard settings.syncIsConfigured, let bearer = account.accessToken else { return }
        let store = relayDeviceStore
        let scope = RelayDeviceScope(relayURL: settings.relayURL, bearer: bearer)
        isBindingRelayDevice = true
        defer { isBindingRelayDevice = false }
        _ = try? await RelayDeviceRegistration.bind(store: store, scope: scope) {
            try await bridge.registerRelayDevice(
                relayURL: settings.relayURL.trimmed,
                bearer: bearer,
                nickname: await bridge.deviceNickname()
            )
        }
    }

    /// So two sync starts (two Mac windows) do not register twice.
    @ObservationIgnored private var isBindingRelayDevice = false

    /// Take what a completed pairing produced, and open with it.
    ///
    /// The counterpart to `createVault`, and the opposite of it in the way
    /// that matters: this root is not new, so it is the one thing that can
    /// legitimately be written over a vault that already exists on disk. That
    /// is the entire point of `LockReason.keyMissingForExistingVault` — the
    /// vault is here, the key is not, and pairing is how the key comes back.
    ///
    /// `bundle` is the rest of what the pairing carried: the account identity
    /// and every Stream key. It goes in on this open and only this one, because
    /// the identity a vault belongs to is decided when the vault is created —
    /// handing it over afterwards would have nothing left to join. Only the
    /// root is stored; the bundle is spent here.
    ///
    /// Refused from `.unlocked`, where there is a live core holding the lock
    /// and a root that is already working.
    func adoptPairing(root: Data, bundle: Data) async {
        guard phase != .unlocked else { return }
        guard root.count == VaultRoot.byteCount else {
            phase = .failed(VaultRootError.wrongLength(root.count).localizedDescription)
            return
        }
        phase = .starting
        do {
            // Stored before opening, for the same reason `createVault` does:
            // a vault opened under a key that was never persisted is
            // unreadable on the next launch.
            try rootStore.store(root)
        } catch {
            phase = .failed(error.localizedDescription)
            return
        }
        await open(with: root, bundle: bundle)
    }

    /// Close the vault that is open and open another one.
    ///
    /// **The order here is the whole method.** `vault_lock.rs` admits one open
    /// vault per process — a process-local registry of canonicalized paths,
    /// checked before the OS lock — and `CoreBridge.shutdown()` is what drops
    /// the Rust `Core` that holds it. Opening the new vault before closing the
    /// old one does not fail to compile and does not fail on the second vault
    /// either: it fails on whichever `Core::open` loses the race, thirteen
    /// retries later, with a message naming this very process as the holder.
    ///
    /// Resolving comes first because it can fail and costs nothing — a URL and
    /// a Keychain query descriptor — so a bad descriptor leaves the vault that
    /// is currently open exactly where it was.
    func switchTo(_ descriptor: VaultDescriptor) async {
        guard let vaults else { return }
        guard descriptor.id != vaults.selectedID || phase != .unlocked else { return }

        let binding: VaultBinding
        do {
            binding = try resolve(descriptor)
        } catch {
            openFailure.model = nil
            phase = .failed(error.localizedDescription)
            return
        }

        // 1. Let go. Nothing below can succeed until this returns.
        renewal.stop()
        await bridge?.shutdown()
        bridge = nil
        canSponsorPairing = false
        phase = .starting

        // 2. Re-point. Both halves together: a directory from one vault and a
        //    Keychain account from another is an unreadable vault.
        location = binding.location
        rootStore = binding.rootStore
        relayDeviceStore = binding.relayDeviceStore
        configurationError = nil
        vaults.select(descriptor.id)

        // 3. Open, through the same launch decision as a cold start — so a
        //    vault that has a directory and no key lands on the locked screen
        //    rather than being handed a new key.
        await start()
    }

    /// Register a vault and switch to it. The new one has no key and no
    /// directory, so it arrives at `.firstRun`: create, or pair.
    func addVault(named name: String) async {
        guard let vaults else { return }
        await switchTo(vaults.add(name: name))
    }

    /// Open ``location`` under `root`. Internal for `SessionModelRestore.swift`.
    /// A vault that will not open lands on `.failed` with its remedies.
    func open(with root: Data, bundle: Data? = nil) async {
        do {
            try await reopen { try await openBridge(location.directory, root, appVersion, bundle) }
        } catch {
            phase = .failed(error.localizedDescription)
            openFailure.model = makeRepairModel(for: error, root: root, bundle: bundle)
        }
    }

    /// Open through `opening` and take the vault it opened, or throw what it
    /// threw with the phase as it was. Internal for `VaultRepairModel.swift`,
    /// whose remedies report their own failure on the screen they ran from.
    func reopen(_ opening: () async throws -> CoreBridge) async throws {
        let opened = try await opening()
        // Asked once, here, because it cannot be asked from a view body:
        // `CoreBridge` is an actor and `canSponsorPairing` is a fact about
        // the vault that does not move while it is open.
        canSponsorPairing = await opened.canSponsorPairing()
        bridge = opened
        openFailure.model = nil
        phase = .unlocked
    }

    /// Close the vault, releasing the core's lock on it.
    ///
    /// Lands on ``LockReason/lockedByUser`` rather than `.starting`, and the
    /// difference is the whole method. `.starting` is a *transient* phase —
    /// every other route into it (``start()``, ``switchTo(_:)``,
    /// ``adoptPairing(root:bundle:)``) drives itself out again on the same call — and
    /// `RootView` renders it as a bare `ProgressView` whose
    /// `.task { await session.start() }` will not re-fire, because it is
    /// attached above the phase switch and fires once for the life of the
    /// window. A `lock()` that stopped at `.starting` would therefore leave a
    /// spinner nothing would ever replace.
    ///
    /// Not resolved by calling ``start()`` from here either: that would reopen
    /// the vault it was just asked to close, which is not a lock and would also
    /// make this useless as the release path the tests use for cleanup.
    func lock() async {
        renewal.stop()
        await bridge?.shutdown()
        bridge = nil
        canSponsorPairing = false
        phase = .locked(.lockedByUser)
    }
}
