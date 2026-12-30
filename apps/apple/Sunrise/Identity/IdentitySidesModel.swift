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
        /// The device whose list this one goes with now.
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

    /// The replacements there are, and whether this device speaks for the account.
    struct Standing {
        let sides: [IdentitySideRow]
        /// How many more there are.
        var more = 0
        let current: Bool
    }

    /// Where the choices come from and go to: the core, or a UI test's own
    /// (`UITestHarness.identitySides`), since two devices have to replace the identity
    /// without hearing of each other before a vault has any.
    struct Source {
        let read: () async throws -> Standing
        /// Follow the first, where the others were on screen. `true` where that ended a
        /// recovery code.
        let follow: (EntityRef, [EntityRef]) async throws -> Bool
        /// Whether this device has sent and heard everything, after a short wait.
        let caughtUp: () async -> Bool
    }

    /// A side the person is asked to confirm, and what was on screen then.
    struct Question {
        let side: IdentitySideRow
        let shown: [EntityRef]
        /// Whether this device was up to date, where it would have to be paired again.
        let caughtUp: Bool
    }

    private(set) var rows: [IdentitySideRow] = []
    /// How many there are that `rows` does not list.
    private(set) var more = 0
    /// The last choice that changed something, until the person dismisses it.
    private(set) var lastChoice: Choice?
    private(set) var errorMessage: String?

    private let source: Source

    /// Whether the person has something to answer. Else the rows are the way back.
    var isOpen: Bool { rows.contains { !$0.answered } }

    /// How long a choice waits for the relay first, where unsent changes can be lost.
    private static let syncMs: UInt64 = 2000

    init(source: Source) {
        self.source = source
    }

    convenience init(bridge: CoreBridge) {
        #if DEBUG
        if let source = UITestHarness.identitySides() {
            self.init(source: source)
            return
        }
        #endif
        self.init(source: Source(
            read: {
                guard case let .identity(_, _, _, current, _, _, sides, more) =
                    try await bridge.query(.identityStatus)
                else { return Standing(sides: [], current: true) }
                return Standing(sides: sides, more: Int(more), current: current)
            },
            follow: {
                try await bridge.submit(.followIdentity(identity: $0, shown: $1)).recoveryCodeRetired
            },
            caughtUp: { await bridge.caughtUp(budgetMs: Self.syncMs) }
        ))
    }

    func refresh() async {
        do {
            take(try await source.read())
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func take(_ standing: Standing) {
        rows = standing.sides
        more = standing.more
        errorMessage = nil
    }

    /// What to ask before `side` is followed or kept. Where this device would have to be
    /// paired again it sends what it has first.
    func question(of side: IdentitySideRow) async -> Question {
        let shown = rows.map(\.identityRef)
        let leaves = !side.followed && !side.namesThisDevice
        let caughtUp = leaves ? await source.caughtUp() : true
        return Question(side: side, shown: shown, caughtUp: caughtUp)
    }

    /// Follow the side on this device, or keep it where this device follows it already.
    /// The person is asked again only about one that was not on screen.
    func choose(_ question: Question) async {
        let side = question.side
        do {
            let codeRetired = try await source.follow(side.identityRef, question.shown)
            let standing = try await source.read()
            take(standing)
            guard !side.followed else { return }
            lastChoice = Choice(
                maker: Self.name(of: side),
                pairAgain: !standing.current,
                codeRetired: codeRetired
            )
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func dismissChoice() {
        lastChoice = nil
    }

    /// The device behind `side`: its name with the start of its id, since it writes the
    /// name itself.
    nonisolated static func name(of side: IdentitySideRow) -> String {
        guard let name = side.makerName, !name.isEmpty else { return side.makerShortId }
        return "\(name) (\(side.makerShortId))"
    }

    /// The reasons there are to doubt that the device is the person's.
    nonisolated static func doubts(of side: IdentitySideRow, device: String) -> [String] {
        typealias Words = L10n.IdentitySides
        var out: [String] = []
        if side.makerRemoved {
            if side.makerRemovedHere {
                out.append(Words.removedHere(device: device))
            } else if let remover = side.makerRemovedBy {
                out.append(Words.removedBy(remover: remover))
                if side.removerRemoved { out.append(Words.removerRemoved(remover: remover, device: device)) }
            } else {
                out.append(Words.removed)
            }
        } else if !side.makerInAccount {
            out.append(Words.notMember(device: device))
        }
        if side.makerNewAfterRemoval { out.append(Words.newAfterRemoval(device: device)) }
        return out
    }

    /// What a person compares two sides by, one line each.
    nonisolated static func lines(of side: IdentitySideRow, device: String) -> [String] {
        typealias Words = L10n.IdentitySides
        var out = side.followed ? [Words.followed(device: device)] : []
        out += doubts(of: side, device: device)
        if !side.namesThisDevice { out.append(Words.leavesOut(device: device)) }
        if !side.devices.isEmpty {
            out.append(Words.keeps(devices: ListFormatter.localizedString(byJoining: side.devices)))
        }
        if side.unknownDevices > 0 { out.append(Words.keepsUnknown(count: Int(side.unknownDevices))) }
        return out
    }

    /// The confirmation. The reasons to doubt the device come first, and last what is lost
    /// where this one has to be paired again.
    nonisolated static func confirmation(of question: Question, made: String, device: String) -> String {
        typealias Words = L10n.IdentitySides
        let side = question.side
        var parts: [String] = []
        if side.needsCare {
            parts.append(Words.confirmDoubted(name: name(of: side)))
            parts.append(doubts(of: side, device: device).joined(separator: " "))
        }
        parts.append(Words.confirmMessage(date: made, device: device, name: name(of: side)))
        if !side.followed, !side.namesThisDevice {
            parts.append(Words.leavesOut(device: device))
            parts.append(Words.confirmUnsent(device: device))
            if !question.caughtUp { parts.append(Words.confirmUnsentOffline(device: device)) }
        }
        return parts.joined(separator: "\n\n")
    }
}
