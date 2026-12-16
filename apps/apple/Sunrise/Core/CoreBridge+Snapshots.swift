import Foundation

// Vault snapshots (`docs/04-storage/snapshots.md`), in a file of its own
// because `CoreBridge.swift` sits at the length this project lints for. Each
// is the binding of the same name in `crates/sunrise-core-bindings/src/
// vault_snapshots.rs`.
extension CoreBridge {
    /// This vault's snapshots, newest first (`snapshots`).
    func snapshots() -> [VaultSnapshotItem] { core.snapshots() }

    /// Take a snapshot now, one retention never prunes (`createSnapshot`).
    func createSnapshot() throws -> VaultSnapshotItem { try core.createSnapshot() }

    /// Check the snapshot `id`'s pages and SHA-256 (`verifySnapshot`). The
    /// file is read, never changed.
    func verifySnapshot(_ id: String) throws -> VaultSnapshotCheck {
        try core.verifySnapshot(id: id)
    }

    /// The snapshot this bridge is a read-only view of, if it is one.
    func viewedSnapshot() -> VaultSnapshotItem? { core.viewedSnapshot() }

    /// Open the snapshot `id` of the vault at `directory` as a read-only
    /// bridge beside the open one (`SunriseCore.openSnapshot`): queries answer
    /// from the snapshot, every write throws `BindingError.ReadOnlySnapshot`,
    /// and nothing is locked, synced or migrated.
    static func openSnapshot(
        directory: URL,
        vaultRoot: Data,
        appVersion: String,
        id: String
    ) async throws -> CoreBridge {
        let core = try await SunriseCore.openSnapshot(
            vaultDir: directory.path(percentEncoded: false),
            vaultRoot: vaultRoot,
            appVersion: appVersion,
            id: id
        )
        return await made(core)
    }
}
