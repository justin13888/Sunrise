import Foundation

/// The vaults set aside beside this one, and what the last change to them
/// said (#1462).
///
/// Held by the session because putting a vault back closes the one that is
/// open, which replaces the screen it was asked from.
@MainActor
@Observable
final class SetAsideVaults {
    fileprivate(set) var items: [SetAsideVaultItem] = []
    /// A restore or a delete is running; another waits.
    fileprivate(set) var working = false
    fileprivate(set) var errorMessage: String?
}

/// Starting fresh, and undoing it.
///
/// Nothing here generates a key. Starting fresh moves the vault aside with
/// its root kept, and lands on `.firstRun`, where ``SessionModel/createVault()``
/// makes one as it does for any first run. The directories are the core's
/// (`crates/sunrise-core/src/core/vault_card.rs`), which takes each vault's
/// lock before it moves or deletes it; the roots are this type's.
extension SessionModel {
    /// Whether this phase may set the vault aside: its key is missing, or it
    /// would not open and the core offers it.
    ///
    /// Not while the Keychain refuses to answer. The root it holds may be
    /// this vault's, and what cannot be read cannot be kept.
    var canStartFresh: Bool {
        switch phase {
        case .locked(.keyMissingForExistingVault):
            true
        case .failed:
            openFailure.model?.remedies.contains(.startFresh) == true
        case .starting, .firstRun, .locked, .unlocked:
            false
        }
    }

    /// Set this vault aside, keeping its root, and go to a first run.
    /// Throws with the vault where it was.
    func startFresh() async throws {
        guard canStartFresh else { throw RestoreSetupError.notNow }
        _ = try moveAsideKeepingRoot()
        // The id names this vault's device at the relay, never the next one's.
        try? relayDeviceStore.clear()
        openFailure.model = nil
        await start()
    }

    /// Read the list again.
    func refreshSetAside() {
        setAside.items = CoreBridge.setAsideVaults(in: location.directory)
    }

    /// Put `item` back as this vault, setting aside the one that is here, and
    /// open it. On a failure the vault that was here is back and reopened,
    /// and ``SetAsideVaults/errorMessage`` says why.
    func restoreSetAside(_ item: SetAsideVaultItem) async {
        guard !setAside.working, phase != .starting else { return }
        setAside.working = true
        defer { setAside.working = false }
        setAside.errorMessage = nil
        let wasOpen = bridge != nil
        await lock()
        do {
            let displaced = wasOpen
                ? try await moveAsideOnceReleased()
                : try moveAsideKeepingRoot()
            do {
                try bringBack(URL(filePath: item.facts.path))
            } catch {
                if let displaced { try bringBack(displaced) }
                throw error
            }
            try? relayDeviceStore.clear()
        } catch {
            setAside.errorMessage = VaultRepairModel.reason(of: error)
        }
        openFailure.model = nil
        refreshSetAside()
        await start()
    }

    /// Delete `item` for good, and then the root kept for it. `typed` is what
    /// the user typed, which the core checks against the vault's own phrase.
    /// Returns whether it is gone.
    @discardableResult
    func deleteSetAside(_ item: SetAsideVaultItem, typed: String) async -> Bool {
        guard !setAside.working else { return false }
        setAside.working = true
        defer { setAside.working = false }
        setAside.errorMessage = nil
        defer { refreshSetAside() }
        do {
            // Found first: the name it is kept under may be recorded in the
            // directory. Deleted last: a delete that is refused must leave a
            // vault that still opens.
            let kept = keptRootStore(of: URL(filePath: item.facts.path))
            try CoreBridge.deleteSetAside(item.facts.path, in: location.directory, typed: typed)
            if try kept.load() == nil { try kept.adoptFormerRoot() }
            try kept.clear()
            return true
        } catch {
            setAside.errorMessage = VaultRepairModel.reason(of: error)
            return false
        }
    }

    /// ``moveAsideKeepingRoot()`` for a vault this process has just closed.
    ///
    /// The core gives up the vault's lock when the last reference to it goes,
    /// and the window's views hold theirs until SwiftUI has replaced them. So
    /// this waits for them, about three seconds at most, and a vault still
    /// held after that is refused as one another process has open.
    private func moveAsideOnceReleased() async throws -> URL? {
        for _ in 0 ..< 10 {
            try? await _Concurrency.Task.sleep(for: .milliseconds(100))
            do {
                return try moveAsideKeepingRoot()
            } catch BindingError.VaultBusy {
                continue
            }
        }
        return try moveAsideKeepingRoot()
    }

    /// Move the vault aside, keep its root under the directory's name, and
    /// only then forget it here. `nil` when there was no vault to move.
    private func moveAsideKeepingRoot() throws -> URL? {
        let root = try rootStore.load()
        guard let aside = try Self.setAside(location) else { return nil }
        do {
            let kept = try keepRoot(of: aside)
            if let root {
                guard try kept?.load() == root else { throw KeychainError.migrationUnverified }
                do {
                    try rootStore.clear()
                } catch {
                    // A delete refused half way may have taken one copy.
                    try? rootStore.store(root)
                    throw error
                }
            }
        } catch {
            try Self.putBack(aside, at: location.directory)
            throw error
        }
        return aside
    }

    /// Move the vault at `aside` into this session's empty place, and its
    /// root with it. A vault kept with no root comes back without one, and
    /// opens on the locked screen.
    private func bringBack(_ aside: URL) throws {
        let kept = keptRootStore(of: aside)
        let root = try kept.load() ?? kept.formerRoot()
        try CoreBridge.restoreSetAside(aside, in: location.directory)
        guard let root else { return }
        do {
            try rootStore.store(root)
            guard try rootStore.load() == root else { throw KeychainError.migrationUnverified }
        } catch {
            try? rootStore.clear()
            try Self.putBack(location.directory, at: aside)
            throw error
        }
        // The same key is in use again; a copy that will not go is spare.
        try? kept.clear()
        Self.recordKeptName(nil, in: location.directory)
    }

    // MARK: - Which kept root belongs to a directory

    /// Beside a set-aside vault whose root could not be kept under the
    /// directory's own name (``unoccupiedSetAsideStore(in:for:)``), the name
    /// it was kept under. A name, not a key.
    private static let keptNameFile = "kept-root-name"

    /// Record that the root of the vault in `directory` is kept under `name`,
    /// or with `nil` that it is under the directory's own.
    @discardableResult
    static func recordKeptName(_ name: String?, in directory: URL) -> Bool {
        let file = directory.appending(path: keptNameFile)
        guard let name else {
            try? FileManager.default.removeItem(at: file)
            return true
        }
        return (try? Data(name.utf8).write(to: file, options: .atomic)) != nil
    }

    /// Where the root of the vault set aside at `aside` is kept. A recorded
    /// name counts only when it extends the directory's own, so a file
    /// carried over from another directory never names another vault's key.
    func keptRootStore(of aside: URL) -> any VaultRootStore {
        let own = aside.lastPathComponent
        let recorded = try? String(
            contentsOf: aside.appending(path: Self.keptNameFile), encoding: .utf8
        )
        guard let recorded, recorded.hasPrefix("\(own)~") else { return rootStore.forSetAside(own) }
        return rootStore.forSetAside(recorded)
    }
}
