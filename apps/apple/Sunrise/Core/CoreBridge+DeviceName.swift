import Foundation

// This device's name (#1383) — what its certificate carries, and the rename
// that re-issues it — beside the pairing check that asks the same question, in
// a file of its own because `CoreBridge.swift` sits at the length this project
// lints for.
extension CoreBridge {
    /// Whether this vault can add a device at all.
    ///
    /// False on a vault that was itself added by pairing: since #105 it holds
    /// the account's public identity and no signing key, so it cannot issue the
    /// certificate a joining device needs. Ask before offering the button — a
    /// user who walks eight legs to a failure at the last one has been told the
    /// wrong thing for seven of them.
    func canSponsorPairing() -> Bool { core.canSponsorPairing() }

    /// This device's name as its certificate carries it — what every device
    /// list on the account shows, and what the relay is told on registration.
    func deviceNickname() -> String { core.deviceNickname() }

    /// Whether this device can rename itself: it holds the account identity's
    /// signing key, as ``canSponsorPairing()`` does. False on a device added by
    /// pairing, whose certificate only its sponsor could issue.
    func canRenameDevice() -> Bool { core.canRenameDevice() }

    /// Rename this device; the account's other devices learn it on sync.
    func renameDevice(_ nickname: String) async throws {
        try await core.renameDevice(nickname: nickname)
    }
}
