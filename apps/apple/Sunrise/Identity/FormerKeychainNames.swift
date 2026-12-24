import Foundation

/// The Keychain services this app used before #1359 renamed them from
/// `dev.sunrise.Sunrise.*` to `net.justinchung.sunrise.*` and moved nothing
/// (#1462). A vault made before the rename is still on disk with its key
/// under the old name, which looks exactly like a lost key.
///
/// Only the Release app may read them. Debug builds shared these names until
/// Sunrise Dev got its own identity, so an item here may be the Release
/// app's key, and a Dev build that migrated it would delete the only copy
/// the Release app can find. A Debug build is refused by its configuration
/// as well as its identity, because ``AppIdentity`` falls back to Release
/// when its Info.plist keys are missing.
enum FormerKeychainNames {
    static let prefix = "dev.sunrise.Sunrise"

    /// The old service for `name`, or `nil` for a build that may not adopt
    /// one.
    static func service(
        _ name: String,
        identity: AppIdentity = .current,
        isDebugBuild: Bool = Self.isDebugBuild
    ) -> String? {
        guard !isDebugBuild, identity.prefix == AppIdentity.release.prefix else { return nil }
        return "\(prefix).\(name)"
    }

    static var isDebugBuild: Bool {
        #if DEBUG
        true
        #else
        false
        #endif
    }

    /// The move from `service` into `destination`, or `nil` with no service.
    ///
    /// The source is the login keychain: the builds that wrote these names
    /// had no access to the data-protection one. Copy, verify, then delete,
    /// like every other move; see ``KeychainMigration``.
    static func migration(
        from service: String?,
        kind: SecretKind,
        to destination: KeychainItem,
        account: String,
        accessibility: KeychainAccessibility,
        expiresAtMs: @escaping @Sendable (Data) -> UInt64? = { _ in nil }
    ) -> KeychainMigration? {
        guard let service else { return nil }
        return KeychainMigration(
            kind: kind,
            source: KeychainItem(
                service: service, account: account, accessibility: accessibility, domain: .login
            ),
            destination: destination,
            expiresAtMs: expiresAtMs
        )
    }
}

// Defaults, so a store that never had another name says nothing about one.

extension VaultRootStore {
    func formerRoot() throws -> Data? { nil }
    func adoptFormerRoot() throws {}
}

extension RelayDeviceIDStore {
    func adoptFormerName() throws {}
}

extension CredentialStore {
    func adoptFormerName() throws {}
}

extension SessionModel {
    /// Decide what a launch with no stored root shows, or open the vault
    /// under the root an older build stored. `nil` when it opened.
    ///
    /// The old root is tried before it is moved: one that does not open this
    /// vault is not its key, and filing it under the current name would only
    /// hide that. It is adopted, with the relay device id and the sign-in
    /// kept beside it, once the vault has opened and before anything reads
    /// them. An adoption that fails leaves the old copies, and the next
    /// launch does this again.
    func startWithNoRoot() async -> Phase? {
        guard location.exists() else { return .firstRun }
        let former: Data?
        do {
            former = try rootStore.formerRoot()
        } catch {
            return .locked(.keychainUnavailable(error.localizedDescription))
        }
        guard let former else { return .locked(.keyMissingForExistingVault) }
        do {
            try await reopen {
                let opened = try await openBridge(location.directory, former, appVersion, nil)
                try? rootStore.adoptFormerRoot()
                try? relayDeviceStore.adoptFormerName()
                account.adoptFormerCredentials()
                return opened
            }
            return nil
        } catch {
            // Only a failure the core names is about the vault. Anything
            // else is what a key that is not this vault's looks like.
            guard VaultRepairModel.problem(of: error) != nil else {
                return .locked(.keyMissingForExistingVault)
            }
            openFailure.model = makeRepairModel(for: error, root: former, bundle: nil)
            return .failed(error.localizedDescription)
        }
    }
}
