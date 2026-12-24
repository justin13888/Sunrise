import Foundation

// Which vault this is with no key, and the vaults set aside beside it: the
// bindings of `crates/sunrise-core-bindings/src/vault_card.rs`. None needs an
// open vault, and the core refuses to move or delete one that is open.
extension CoreBridge {
    /// What the vault in `directory` says about itself without its key.
    static func facts(in directory: URL) -> VaultFactsItem {
        vaultFacts(vaultDir: directory.path(percentEncoded: false))
    }

    /// The vaults set aside beside the one in `directory`, the latest first.
    static func setAsideVaults(in directory: URL) -> [SetAsideVaultItem] {
        Sunrise.setAsideVaults(vaultDir: directory.path(percentEncoded: false))
    }

    /// Put the vault set aside at `aside` back in `directory`.
    static func restoreSetAside(_ aside: URL, in directory: URL) throws {
        _ = try restoreSetAsideVault(
            vaultDir: directory.path(percentEncoded: false),
            aside: aside.path(percentEncoded: false)
        )
    }

    /// Whether `typed` is what deletes the vault set aside at `aside`.
    static func confirmsDelete(_ aside: String, in directory: URL, typed: String) -> Bool {
        setAsideDeleteConfirmed(
            vaultDir: directory.path(percentEncoded: false), aside: aside, typed: typed
        )
    }

    /// Delete the vault set aside at `aside` for good.
    static func deleteSetAside(_ aside: String, in directory: URL, typed: String) throws {
        try deleteSetAsideVault(
            vaultDir: directory.path(percentEncoded: false), aside: aside, typed: typed
        )
    }
}
