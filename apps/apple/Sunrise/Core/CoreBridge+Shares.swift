import Foundation

/// A Stream another account shared with this one: open its link, accept it
/// through its relay viewer grant, list what is held, decline it
/// (`crates/sunrise-core-bindings/src/shares.rs`). Pass-throughs, like the
/// rest of the bridge; the order the accept takes is the core's.
extension CoreBridge {
    /// What a `sunrise://share/<token>` link offers this account. Writes and
    /// sends nothing.
    func openShareLink(_ token: String) throws -> ShareOpening {
        try core.openShareLink(token: token)
    }

    /// Accept the share `token` carries, claiming its relay grant at
    /// `target`.
    func acceptShareLink(_ token: String, at target: ShareRelayTarget) async throws -> ShareAcceptance {
        try await core.acceptShareLink(
            token: token,
            relayUrl: target.relayURL,
            bearer: target.bearer,
            relayDeviceId: target.relayDeviceID
        )
    }

    /// Every Stream shared with this account that it still holds.
    func sharedStreams() throws -> [SharedStream] {
        try core.sharedStreams()
    }

    /// Decline `stream`, shared by `granter`: the relay's grants are
    /// withdrawn at `target` first, and the key dropped only once each is.
    /// Returns whether anything was held.
    func declineSharedStream(
        _ stream: EntityRef,
        from granter: String,
        at target: ShareRelayTarget
    ) async throws -> Bool {
        try await core.declineSharedStream(
            granterIdentityId: granter,
            stream: stream,
            relayUrl: target.relayURL,
            bearer: target.bearer,
            relayDeviceId: target.relayDeviceID
        )
    }
}
