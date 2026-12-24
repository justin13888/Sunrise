import Foundation

/// The recovery-code restore on screen, if one is (#349).
///
/// Its own type, and its own file, for the reason ``SessionRenewal`` gives:
/// `SessionModel.swift` sits at SwiftLint's `file_length` limit. Held by the
/// session rather than by `OnboardingView` because a successful restore opens
/// the vault, which replaces the onboarding screen, and the aftercare of
/// `docs/03-crypto/recovery.md` §Recovery flow step 7 has to outlive it.
@MainActor
@Observable
final class SessionRestoration {
    var model: RestoreFromCodeModel?
}

extension SessionModel {
    /// Whether this process presents the recovery ceremony at all. Here
    /// rather than in `SessionModel.swift`, which sits at SwiftLint's
    /// `file_length` limit.
    ///
    /// `true` everywhere except a UI test that did not ask for it. The
    /// ceremony is a sheet over the whole window and every UI test in both
    /// suites begins by creating a vault, so leaving it on covered the app
    /// before the first assertion and failed twelve tests across five suites
    /// at once — the whole iOS suite, since macOS runs no `XCUITest` in CI and
    /// could not see it. `SunriseiOSUITests/RecoveryCeremonyUITests` is the one
    /// that opts back in, so the ceremony is covered rather than hidden.
    static var presentsRecoveryCeremony: Bool {
        #if DEBUG
        return UITestHarness.presentsRecoveryCeremony()
        #else
        return true
        #endif
    }

    /// Why a restore could not start.
    enum RestoreSetupError: LocalizedError, Equatable {
        case notNow
        case relayNotConfigured
        /// The relay could not supply the sign-in settings and none are
        /// typed. The associated text is ``AppSettings/signInProblem``.
        case signInNotConfigured(String)
        /// The restore wrote nothing, and the unreadable vault it moved aside
        /// could not be moved back. The associated path is where it is.
        case originalNotPutBack(String)
        /// Where the vault's key is kept could not be written beside it.
        case keptNameNotWritten

        var errorDescription: String? {
            switch self {
            case .notNow:
                L10n.Recovery.Restore.notNow
            case .relayNotConfigured:
                L10n.Recovery.Restore.relayNotConfigured
            case let .signInNotConfigured(reason):
                L10n.Recovery.Restore.signInNotConfigured(reason: reason)
            case let .originalNotPutBack(path):
                L10n.Recovery.Restore.originalNotPutBack(path: path)
            case .keptNameNotWritten:
                L10n.SetAside.keptNameNotWritten
            }
        }
    }

    /// Whether this phase may restore from a recovery code: a first run, a
    /// vault on disk whose key is not in this Keychain, or a vault that would
    /// not open and for which the core offers the code (#1115). Never an open
    /// vault.
    var canRestoreFromRecoveryCode: Bool {
        switch phase {
        case .firstRun, .locked(.keyMissingForExistingVault):
            true
        case .failed:
            openFailure.model?.remedies.contains(.recoverFromCode) == true
        case .starting, .locked, .unlocked:
            false
        }
    }

    /// Put the restore on screen, wired to this session.
    func beginRestore() {
        guard canRestoreFromRecoveryCode, restoration.model == nil else { return }
        let settings = currentSettings()
        restoration.model = RestoreFromCodeModel(
            signIn: { try await Self.restoreBearer(settings: settings) },
            restore: { [weak self] code, bearer, onStep in
                guard let self else { throw RecoverySetupError.vaultClosed }
                let request = RecoveryRequest(
                    relayURL: settings.relayURL.trimmed,
                    bearer: bearer,
                    code: code,
                    nickname: Platform.deviceNickname
                )
                try await restoreAccount(request, onStep: onStep)
            },
            rotateStreamKeys: { [weak self] in
                guard let bridge = self?.bridge else { throw RecoverySetupError.vaultClosed }
                return try await Self.rotateEveryStreamKey(bridge)
            }
        )
    }

    /// Take the restore off screen.
    func endRestore() {
        restoration.model = nil
    }

    /// Restore the account into this session's vault directory and open it.
    ///
    /// The order is what keeps the user's data:
    ///
    /// 1. A vault already here, whose key is missing or which would not open,
    ///    is moved aside, never deleted: a recovery writes a new vault and
    ///    cannot merge into one. The root it was written under, if one is
    ///    stored, is kept under the set-aside directory's name before anything
    ///    is written (``keepRoot(of:)``), so the vault moved aside still opens.
    /// 2. The new root is generated and handed over, and stored only once the
    ///    seam reports the vault written. A root stored for a restore that
    ///    wrote nothing would open as a fresh, empty account on the next
    ///    launch, and that looks exactly like success.
    /// 3. The relay device id is recorded as soon as the relay mints it, so a
    ///    replay that did not finish can still sync.
    ///
    /// Anything that wrote nothing puts the old directory back.
    ///
    /// `recover` is the seam call; a test passes its own.
    func restoreAccount(
        _ request: RecoveryRequest,
        onStep: @escaping @Sendable (RecoveryStep) -> Void,
        recover: (URL, Data, String, RecoveryRequest, @escaping @Sendable (RecoveryStep) -> Void)
            async throws -> CoreBridge = {
                try await CoreBridge.recover(
                    directory: $0, vaultRoot: $1, appVersion: $2, recovery: $3, onStep: $4
                )
            }
    ) async throws {
        guard canRestoreFromRecoveryCode else { throw RestoreSetupError.notNow }
        guard !request.relayURL.isEmpty else { throw RestoreSetupError.relayNotConfigured }
        let directory = location.directory
        let setAside = try Self.setAside(location)
        let kept: (any VaultRootStore)?
        do {
            kept = try keepRoot(of: setAside)
        } catch {
            try Self.putBack(setAside, at: directory)
            throw error
        }
        let root = try VaultRoot.generate()
        let store = relayDeviceStore
        let scope = RelayDeviceScope(relayURL: request.relayURL, bearer: request.bearer)
        let record: @Sendable (RecoveryStep) -> Void = { step in
            if case let .deviceRegistered(id) = step {
                try? store.store(RelayDeviceBinding(id: id, scope: scope))
            }
            onStep(step)
        }
        do {
            // The seam hands the vault back open. It is closed here and
            // reopened through `open(with:)`, the route every later launch
            // takes, so this session owns it the same way it owns any other.
            let opened = try await recover(directory, root, appVersion, request, record)
            await opened.shutdown()
        } catch {
            if case .RecoveryIncomplete? = error as? BindingError {
                try rootStore.store(root)
                await open(with: root)
            } else {
                // A failed put-back is the louder error: it says where the
                // original vault is, and its kept root stays with it.
                try Self.putBack(setAside, at: directory)
                // Back in place, the vault opens under the root in use,
                // which nothing replaced, so the copy names a directory
                // that no longer exists. A copy that will not go is the
                // same key on the same device, and the restore's own error
                // is the one to report.
                try? kept?.clear()
            }
            throw error
        }
        try rootStore.store(root)
        await open(with: root)
    }

    /// Move an unreadable vault out of the way, beside where it was, and
    /// return where it went. `nil` when there was nothing to move.
    ///
    /// The core's `set_vault_aside` (``CoreBridge/moveAside(_:)``), which
    /// takes the vault's lock first, so nothing moves a vault another process
    /// has open, and names the directory `<vault>.set-aside-<n>`.
    static func setAside(_ location: VaultLocation) throws -> URL? {
        guard location.exists() else { return nil }
        return try CoreBridge.moveAside(location.directory)
    }

    /// Keep the root in use under the name of the vault set aside at `aside`,
    /// before a restore stores a new one over it (#1222), and return where it
    /// was kept. `nil` when nothing was set aside, or when no root is stored:
    /// the key-missing route, where there is no root to lose. That vault still
    /// records a name of its own when the directory's is taken, or the root an
    /// earlier vault left there would pass for its key.
    ///
    /// The vault was written under that root, so once the new one is stored
    /// this copy is the only key that opens it. A root that cannot be read
    /// throws rather than answering `nil`: the restore cannot know whether it
    /// would replace one, and refuses rather than find out by losing it.
    func keepRoot(of aside: URL?) throws -> (any VaultRootStore)? {
        guard let aside else { return nil }
        // A vault that would not open under a root still filed under its old
        // name (``startWithNoRoot()``) was written under that one.
        var stored = try rootStore.load()
        if stored == nil, case .failed = phase { stored = try rootStore.formerRoot() }
        let own = aside.lastPathComponent
        let (kept, name) = try Self.unoccupiedSetAsideStore(in: rootStore, for: own)
        if let root = stored { try kept.store(root) }
        // Beside the vault, so putting it back finds the root that opens it.
        guard Self.recordKeptName(name == own ? nil : name, in: aside) else {
            if stored != nil { try? kept.clear() }
            throw RestoreSetupError.keptNameNotWritten
        }
        return stored == nil ? nil : kept
    }

    /// The set-aside store ``keepRoot(of:)`` writes to: the one named for
    /// `directoryName` while it holds nothing, under its current name or the
    /// one it had before #1359, otherwise one named `<directoryName>~<UUID>`.
    ///
    /// The core reuses the first `<vault>.set-aside-<n>` no longer on disk,
    /// so a user who renamed or moved an earlier set-aside directory frees
    /// its name while the root that opens it is still kept under that name.
    /// Storing over it would lose the only key to that directory; a fresh
    /// account keeps both. A name whose item cannot be read throws, for the
    /// reason ``keepRoot(of:)`` gives.
    static func unoccupiedSetAsideStore(
        in store: any VaultRootStore,
        for directoryName: String
    ) throws -> (store: any VaultRootStore, name: String) {
        let named = store.forSetAside(directoryName)
        if try named.load() == nil, try named.formerRoot() == nil { return (named, directoryName) }
        let fresh = "\(directoryName)~\(UUID().uuidString)"
        return (store.forSetAside(fresh), fresh)
    }

    /// Undo ``setAside(_:)`` after a restore that wrote nothing.
    ///
    /// Whatever is at `directory` now is the refused restore's own output:
    /// ``setAside(_:)`` moved everything that was there before, and a
    /// directory it left alone was empty. A vault that would not open can
    /// leave files behind, and they are unreadable, because the root they
    /// were written under was never stored. They are removed so the original
    /// can move back.
    /// With nothing set aside they are removed all the same, so the next
    /// restore does not find the directory taken.
    static func putBack(_ aside: URL?, at directory: URL) throws {
        let fileManager = FileManager.default
        let occupied = fileManager.fileExists(atPath: directory.path(percentEncoded: false))
        guard let aside else {
            if occupied { try fileManager.removeItem(at: directory) }
            return
        }
        do {
            if occupied { try fileManager.removeItem(at: directory) }
            try fileManager.moveItem(at: aside, to: directory)
        } catch {
            throw RestoreSetupError.originalNotPutBack(aside.path(percentEncoded: false))
        }
    }

    /// The bearer a restore presents: ``stepUpBearer(settings:)``, except
    /// under the UI-test harness's self-host relay (#458), where no browser
    /// can be driven and the relay asks for no step-up.
    static func restoreBearer(settings: AppSettings) async throws -> String {
        #if DEBUG
        if let bearer = UITestHarness.stepUpBearer() { return bearer }
        #endif
        return try await stepUpBearer(settings: settings)
    }

    /// Sign in again, now, whatever session the browser holds, and return the
    /// bearer. The relay releases a recovery blob only to a token minted
    /// minutes ago.
    ///
    /// The device id claim is empty: the device the token would name does not
    /// exist until the blob has been opened.
    static func stepUpBearer(settings: AppSettings) async throws -> String {
        let (issuer, clientID) = try await restoreSignIn(settings: settings)
        let login = SunriseLogin(issuer: issuer, clientId: clientID)
        let url = try await login.beginStepUp(deviceId: "")
        guard let parsed = URL(string: url) else { throw AccountError.badAuthorizeURL(url) }
        Platform.openExternal(parsed)
        let nowMs = UInt64(Date.now.timeIntervalSince1970 * 1000)
        return try await login.complete(timeoutMs: 5 * 60 * 1000, nowMs: nowMs).accessToken
    }

    /// The issuer and client id a restore signs in with, read from the relay
    /// the way the account screen reads them (#1378).
    ///
    /// A restore runs on a device that has never signed in, so with only the
    /// relay URL entered the stored issuer and client id are empty, and the
    /// relay's `GET /api/v1/meta` is what supplies them. A typed value still
    /// wins, field by field. A missing relay is reported as one, because the
    /// restore needs it for the recovery blob whatever signs in.
    ///
    /// `fetch` is the core's `serverSignIn(relayUrl:)`; a test passes its own.
    static func restoreSignIn(
        settings: AppSettings,
        fetch: (String) async throws -> ServerSignIn = { try await serverSignIn(relayUrl: $0) }
    ) async throws -> (issuer: String, clientID: String) {
        guard settings.syncIsConfigured else { throw RestoreSetupError.relayNotConfigured }
        guard await settings.discoverSignIn(fetch: fetch) else {
            throw RestoreSetupError.signInNotConfigured(settings.signInProblem ?? "")
        }
        return (settings.oidcIssuer.trimmed, settings.oidcClientID.trimmed)
    }

    /// Rotate every Stream's key, and return how many were rotated.
    ///
    /// The aftercare's second action. A recovery means an unknown-state
    /// environment, and rotation is what bounds what a lost device keeps
    /// reading (`docs/03-crypto/key-rotation.md`).
    static func rotateEveryStreamKey(_ bridge: CoreBridge) async throws -> Int {
        guard case let .streams(rows) = try await bridge.query(.streamList) else { return 0 }
        for row in rows {
            _ = try await bridge.submit(.rotateStreamKey(stream: row.id))
        }
        return rows.count
    }
}
