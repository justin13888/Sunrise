import Foundation
import Security

/// Where the 32-byte vault root key lives between launches.
///
/// A protocol so the session state machine can be tested without touching the
/// developer's login Keychain — and so the three answers it can give
/// (a key, no key, or "I cannot tell you") stay explicit.
protocol VaultRootStore: Sendable {
    /// The stored root, or `nil` when this machine has never had one.
    /// Throws when a root may exist but cannot be read.
    func load() throws -> Data?
    /// Store `root`, replacing any previous value.
    func store(_ root: Data) throws
    /// Forget the root. The vault on disk becomes unreadable.
    func clear() throws
    /// Where the root of the vault set aside as `directoryName` is kept: the
    /// leaf the core named it (`<vault>.set-aside-<n>`, `set_vault_aside`).
    ///
    /// A store of its own, so storing a new root here never touches the root
    /// the set-aside vault was written under (#1222). A recovery-code restore
    /// moves an unreadable vault aside whole and stores a new root; without
    /// this, the old root went with the store, and the directory it moved
    /// aside rather than delete could never be opened again.
    func forSetAside(_ directoryName: String) -> any VaultRootStore
    /// The root an older build stored under a name this one no longer uses,
    /// read and not moved, or `nil`. Asked only when ``load()`` answered
    /// `nil` for a vault that is on disk; see ``FormerKeychainNames``.
    func formerRoot() throws -> Data?
    /// Move ``formerRoot()`` to where ``load()`` finds it.
    func adoptFormerRoot() throws
}

/// The real one.
struct KeychainVaultRootStore: VaultRootStore {
    /// Shown as "Sunrise vault key" in Keychain Access, which is what a user
    /// deleting it by hand will be looking at.
    static let service = AppIdentity.current.scoped("vault-root")

    /// `ThisDeviceOnly`, because the whole product rests on this key not
    /// leaving the machine that minted it. Every Stream key and the SQLCipher
    /// key hang off the vault root, so a root that travels in a backup is the
    /// vault travelling in a backup — the guarantee
    /// `docs/03-crypto/recovery.md` already states ("in one machine's Keychain
    /// and in no backup") and onboarding already promises. `AfterFirstUnlock`
    /// rather than `WhenUnlocked` for the reason the earlier constant was
    /// chosen: the vault has to open before the user is asked for anything,
    /// which includes before they have unlocked the screen after a reboot on a
    /// machine that auto-launches the app.
    ///
    /// The cost is real and is the point: a device restored from a backup
    /// arrives without this key, and its vault is unreadable until a surviving
    /// paired device sends the root over. `docs/03-crypto/recovery.md`
    /// §Device backups do not carry the vault root is where that is written
    /// down for a user or a support reader.
    static let accessibility = KeychainAccessibility.afterFirstUnlockThisDeviceOnly

    /// Where ``forSetAside(_:)`` keeps the roots of vaults moved aside: a
    /// service of its own, so no vault's own account can ever name one, and
    /// so Keychain Access lists them apart from the roots in use.
    ///
    /// The same class and domain as the root in use, and nothing else: a
    /// kept root is the key to a vault exactly as much as the live one is.
    /// It lives as long as the directory it opens: until the vault is put
    /// back, or the user deletes it for good (`SessionModel.deleteSetAside`).
    static let setAsideService = AppIdentity.current.scoped("vault-root.set-aside")

    /// The item ``forSetAside(_:)`` builds from.
    private let vaultName: String
    private let item: KeychainItem
    private let migration: KeychainMigration
    /// The move from this item's name before #1359, for the one build that
    /// may make it.
    private let former: KeychainMigration?

    init(vaultName: String = "default") {
        self.init(
            service: Self.service,
            account: vaultName,
            formerService: FormerKeychainNames.service("vault-root")
        )
    }

    /// Internal so a test can name scratch services; the app passes the ones
    /// above and in ``forSetAside(_:)``.
    init(service: String, account: String, formerService: String?) {
        vaultName = account
        item = KeychainItem(
            service: service,
            account: account,
            accessibility: Self.accessibility,
            domain: KeychainDomain.current
        )
        migration = KeychainMigration(
            kind: .vaultRoot,
            source: KeychainItem(
                service: service,
                account: account,
                accessibility: Self.accessibility,
                domain: .login
            ),
            destination: item
        )
        former = FormerKeychainNames.migration(
            from: formerService,
            kind: .vaultRoot,
            to: item,
            account: account,
            accessibility: Self.accessibility
        )
    }

    func formerRoot() throws -> Data? {
        guard let data = try former?.source.read() else { return nil }
        guard data.count == VaultRoot.byteCount else {
            throw VaultRootError.wrongLength(data.count)
        }
        return data
    }

    /// Through the same copy, verify, delete as ``load()``'s own move, which
    /// refuses two roots that differ rather than choose between them.
    func adoptFormerRoot() throws { _ = try former?.run() }

    /// The account is `<vault name>/<directory name>`: the vault name
    /// because two vaults are two accounts, and the directory name because
    /// it is unique among that vault's set-aside directories.
    func forSetAside(_ directoryName: String) -> any VaultRootStore {
        Self(
            service: Self.setAsideService,
            account: "\(vaultName)/\(directoryName)",
            formerService: FormerKeychainNames.service("vault-root.set-aside")
        )
    }

    func load() throws -> Data? {
        // Migrate, raise, then read — and answer with what the migration
        // returned when the destination holds nothing. All three orderings are
        // load-bearing and all three are argued once, on
        // `KeychainMigration.loadMigratingIfNeeded`, rather than three times
        // here. `migration.destination` is `item`; they are built together
        // above.
        guard let data = try migration.loadMigratingIfNeeded() else { return nil }
        guard data.count == VaultRoot.byteCount else {
            throw VaultRootError.wrongLength(data.count)
        }
        return data
    }

    /// **Deliberately the plain `write`, not `writeAcrossDomains`** (#254),
    /// although `load` reads across both domains and the relay device id and
    /// the OIDC credential now write across both. The principle "whatever a
    /// read can reach, a write reconciles" is right for those two and wrong
    /// here, because the two ways of being wrong are not the same size.
    ///
    /// Left alone, a copy of a root in the other domain costs a refused load:
    /// `KeychainMigration` finds two different roots under one name and raises
    /// `.migrationUnverified`, and both keys are still on disk for whoever
    /// works out which one opens the vault. Deleted, it costs the vault, if
    /// that copy was the one the vault on disk was keyed under — there is no
    /// second copy of a root anywhere, by design (`accessibility` above). A
    /// stale token or relay binding is recovered by a sign-in or a
    /// re-registration; a stale root is not stale, it is a different vault.
    ///
    /// Nor would it buy anything on today's writers. `createVault` stores only
    /// after `load` answered `nil`, which means both domains answered
    /// not-found, so the delete would find nothing. `adoptPairing` also runs
    /// from `.locked(.keychainUnavailable)` — a `load` that *threw*, including
    /// `.migrationUnverified` and `.otherDomainUnreadable` — which is exactly
    /// where the other domain may hold a root nobody has read, and where a
    /// write that removed it would be deciding which vault survives without
    /// having looked.
    ///
    /// So a future second writer — a root rotation, a re-key — must not reach
    /// for `writeAcrossDomains` to inherit reconciliation. It has to decide,
    /// with both roots read, which one the vault on disk is keyed under.
    /// `KeychainMigration` keeps the plain `write` for its own reason: its
    /// source is this item in the other domain.
    func store(_ root: Data) throws {
        guard root.count == VaultRoot.byteCount else {
            throw VaultRootError.wrongLength(root.count)
        }
        try item.write(root)
    }

    /// Across both domains, because `load` reads across both: a root this
    /// store can still find is a root it has not forgotten.
    func clear() throws { try item.deleteAcrossDomains() }
}

enum VaultRootError: Error, Equatable {
    /// A root that is not 32 bytes cannot key a vault, and the seam would
    /// reject it anyway; catching it here says *which* root was wrong.
    case wrongLength(Int)
    /// The system refused to produce random bytes.
    case randomnessUnavailable(OSStatus)
}

extension VaultRootError: LocalizedError {
    var errorDescription: String? {
        switch self {
        case let .wrongLength(count):
            L10n.Identity.vaultKeyWrongLength(expected: VaultRoot.byteCount, actual: count)
        case .randomnessUnavailable:
            L10n.Identity.vaultKeyUnavailable
        }
    }
}

/// Unpredictable bytes, from the one source this app draws them from.
///
/// Two callers now: the vault root, and the `D_S`/`D_D` seeds a device mints
/// when it asks to be paired. Both are 32 bytes that decide what the device
/// *is*, and a second randomness source for the second caller would be a second
/// thing to get wrong.
enum SystemRandom {
    /// # Throws
    /// ``VaultRootError/randomnessUnavailable(_:)`` if the system declines.
    /// There is no fallback and must not be: a seeded-looking `D_S_priv` is a
    /// device anybody can impersonate.
    static func bytes(_ count: Int) throws -> Data {
        var bytes = [UInt8](repeating: 0, count: count)
        let status = SecRandomCopyBytes(kSecRandomDefault, count, &bytes)
        guard status == errSecSuccess else {
            throw VaultRootError.randomnessUnavailable(status)
        }
        return Data(bytes)
    }
}

/// The vault root key itself.
enum VaultRoot {
    /// Fixed by the crypto suite; the seam rejects anything else.
    static let byteCount = 32

    /// A fresh root from the system CSPRNG.
    ///
    /// Generated here and nowhere else. There is no passphrase derivation in
    /// today: the key is random, the Keychain holds it, and a second device gets
    /// it by pairing rather than by the user retyping anything.
    static func generate() throws -> Data {
        try SystemRandom.bytes(byteCount)
    }
}
