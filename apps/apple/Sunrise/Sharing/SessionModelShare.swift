import Foundation

// In its own file because `SessionModel.swift` is at the length this project
// lints for.
extension SessionModel {
    /// The relay a share's grant is claimed or withdrawn at, and as whom, or
    /// `nil` while there is none: no open vault, no relay, no account bearer,
    /// or no relay device id yet. Read when it is needed, as
    /// ``pushUploadTarget()`` reads its own, so a token renewed or a device
    /// registered since the sheet opened is the one used.
    func shareRelayTarget() -> ShareRelayTarget? {
        guard phase == .unlocked, bridge != nil else { return nil }
        let settings = currentSettings()
        guard settings.syncIsConfigured, let bearer = account.accessToken else { return nil }
        let relayURL = settings.relayURL.trimmed
        guard case let .success(id?) = relayDeviceID(relayURL: relayURL, bearer: bearer) else {
            return nil
        }
        return ShareRelayTarget(relayURL: relayURL, bearer: bearer, relayDeviceID: id)
    }

    /// The accept sheet's calls, against the vault open now; `nil` with none
    /// open.
    func shareCalls() -> ShareCalls? {
        guard phase == .unlocked, let bridge else { return nil }
        return ShareCalls(
            open: { token in try await bridge.openShareLink(token) },
            accept: { [weak self] token in
                guard let target = self?.shareRelayTarget() else { return nil }
                return try await bridge.acceptShareLink(token, at: target)
            }
        )
    }
}
