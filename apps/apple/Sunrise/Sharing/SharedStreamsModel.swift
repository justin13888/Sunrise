import Foundation

/// Settings → Shared with you: the Streams other accounts shared with this
/// one and it accepted, and the decline that ends one
/// (`docs/03-crypto/sharing-with-others.md` §Granting access step 6).
///
/// Where an accepted share appears on this device, so a link the accept
/// sheet took goes somewhere the person can see and undo. A snapshot, read
/// when the section appears and after each decline.
@MainActor
@Observable
final class SharedStreamsModel {
    /// `nil` before the first answer, so the section says nothing about a
    /// list it has not read.
    private(set) var rows: [SharedStream]?
    private(set) var errorMessage: String?
    /// The Stream being declined, while the relay is asked.
    private(set) var declining: EntityRef?

    func refresh(from bridge: CoreBridge) async {
        do {
            rows = try await bridge.sharedStreams()
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Decline `row` at `target`'s relay, then read the list again. With no
    /// relay, nothing is sent and the section says what is missing.
    func decline(_ row: SharedStream, from bridge: CoreBridge, at target: ShareRelayTarget?) async {
        guard let target else {
            errorMessage = L10n.Sharing.declineNoRelay
            return
        }
        declining = row.stream
        defer { declining = nil }
        do {
            _ = try await bridge.declineSharedStream(row.stream, from: row.granterIdentityId, at: target)
            errorMessage = nil
        } catch {
            errorMessage = L10n.Sharing.declineFailed(detail: error.localizedDescription)
            return
        }
        await refresh(from: bridge)
    }

    /// What a row says of its share at `now`: why it stopped being read, or
    /// until when it reads.
    nonisolated static func state(of row: SharedStream, now: Date) -> String {
        let at = { (ms: UInt64) in
            Date(timeIntervalSince1970: Double(ms) / 1000).formatted(date: .abbreviated, time: .shortened)
        }
        if !row.readable { return L10n.Sharing.stateUnreadable }
        if let revoked = row.grantRevokedAtMs { return L10n.Sharing.stateRevoked(date: at(revoked)) }
        guard let end = row.expiresAtMs else { return L10n.Sharing.stateOpen }
        let nowMs = UInt64(max(0, now.timeIntervalSince1970 * 1000))
        return nowMs >= end
            ? L10n.Sharing.stateExpired(date: at(end))
            : L10n.Sharing.stateUntil(date: at(end))
    }
}
