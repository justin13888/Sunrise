import Foundation

/// The replacements of the account identity that the person has to choose between
/// (ADR-0089).
///
/// Whoever holds the secret of the account identity can replace it, a device that was
/// removed among them. So this device stays with what it follows, and only a choice made
/// here moves it.
@MainActor
@Observable
final class IdentitySidesModel {
    /// What a finished choice did.
    struct Choice: Equatable {
        /// Who made the identity this device follows now.
        let maker: String
        /// That identity does not keep this device, which has to be paired again.
        let pairAgain: Bool
        /// A recovery code made for the identity that was left opens nothing now.
        let codeRetired: Bool

        nonisolated var lines: [String] {
            var out = [L10n.IdentitySides.chosen(name: maker)]
            if pairAgain { out.append(L10n.IdentitySides.chosenPairAgain) }
            if codeRetired { out.append(L10n.IdentitySides.chosenCode) }
            return out
        }
    }

    private(set) var rows: [IdentitySideRow] = []
    /// The last choice that changed something, until the person dismisses it.
    private(set) var lastChoice: Choice?
    private(set) var errorMessage: String?

    private let bridge: CoreBridge

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    func refresh() async {
        do {
            _ = try await read()
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Reads the choices, and returns whether this device speaks for the account.
    private func read() async throws -> Bool {
        guard case let .identity(_, _, _, current, _, _, sides) = try await bridge.query(.identityStatus)
        else { return true }
        rows = sides
        return current
    }

    /// Follow `side` on this device, or keep it where this device follows it already.
    func choose(_ side: IdentitySideRow) async {
        do {
            let outcome = try await bridge.submit(.followIdentity(identity: side.identityRef))
            let current = try await read()
            errorMessage = nil
            guard !side.followed else { return }
            lastChoice = Choice(
                maker: Self.name(of: side),
                pairAgain: !current,
                codeRetired: outcome.recoveryCodeRetired
            )
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func dismissChoice() {
        lastChoice = nil
    }

    nonisolated static func name(of side: IdentitySideRow) -> String {
        guard let name = side.makerName, !name.isEmpty else { return String(side.maker.prefix(16)) }
        return name
    }

    /// What a person compares two sides by, one line each.
    nonisolated static func lines(of side: IdentitySideRow, device: String) -> [String] {
        var out: [String] = []
        if side.followed { out.append(L10n.IdentitySides.followed(device: device)) }
        if side.makerRemoved { out.append(L10n.IdentitySides.makerRemoved) }
        if !side.namesThisDevice { out.append(L10n.IdentitySides.leavesOut(device: device)) }
        if !side.devices.isEmpty {
            let names = ListFormatter.localizedString(byJoining: side.devices)
            out.append(L10n.IdentitySides.keeps(devices: names))
        }
        if side.unknownDevices > 0 {
            out.append(L10n.IdentitySides.keepsUnknown(count: Int(side.unknownDevices)))
        }
        return out
    }

    /// The confirmation of `side`. It names the maker and when, and where the maker was
    /// removed it says first what that means.
    nonisolated static func confirmation(of side: IdentitySideRow, made: String, device: String) -> String {
        let name = name(of: side)
        var parts = [L10n.IdentitySides.confirmMessage(name: name, date: made, device: device)]
        if side.makerRemoved { parts.insert(L10n.IdentitySides.confirmRemoved(name: name), at: 0) }
        if !side.namesThisDevice { parts.append(L10n.IdentitySides.leavesOut(device: device)) }
        return parts.joined(separator: "\n\n")
    }
}
