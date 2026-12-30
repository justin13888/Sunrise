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
        /// Every side as it was on screen.
        let shown: [IdentitySideRow]
        /// Whether this device was up to date, where it would have to be paired again.
        let caughtUp: Bool
        /// Whether this is put again, since `side` changed while the person read the last one.
        var again = false
    }

    private(set) var rows: [IdentitySideRow] = []
    /// How many there are that `rows` does not list.
    private(set) var more = 0
    /// The last choice that changed something, until the person dismisses it.
    private(set) var lastChoice: Choice?
    private(set) var errorMessage: String?
    /// The side that was confirmed, where it had changed since the question. Nothing was
    /// done, and the person is to choose again.
    private(set) var changed: EntityRef?
    /// What to say of the side that was last asked about, where it is not there any more.
    private(set) var gone: String?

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

    /// What to ask before `side` is followed or kept, as it is known now. Where this device
    /// would have to be paired again it sends what it has first. `nil` where that finds the
    /// side gone, which `gone` then says.
    func question(of side: IdentitySideRow) async -> Question? {
        let shown = rows
        let staysPaired = side.followed || side.namesThisDevice
        let caughtUp = staysPaired ? true : await source.caughtUp()
        await refresh()
        gone = nil
        guard let now = rows.first(where: { $0.identityRef == side.identityRef }) else {
            gone = L10n.IdentitySides.gone(name: Self.name(of: side))
            return nil
        }
        return Question(
            side: now,
            shown: shown.map { $0.identityRef == now.identityRef ? now : $0 },
            caughtUp: caughtUp,
            again: changed == now.identityRef
        )
    }

    /// Follow the side on this device, or keep it where this device follows it already.
    /// `false` where nothing was done, and the side is in `changed`.
    ///
    /// What arrived while the person read does not count as shown. Where it changed the side
    /// itself, the question is put again, and once: a removed device could go on changing it,
    /// and no choice could be made. Any side that changed and is not asked about here is left
    /// out of what was shown, so the person is told of it later.
    func choose(_ question: Question) async -> Bool {
        let side = question.side
        do {
            let now = try await source.read()
            let marks = Dictionary(now.sides.map { ($0.identityRef, $0.mark) }) { first, _ in first }
            if !question.again, let mark = marks[side.identityRef], mark != side.mark {
                take(now)
                changed = side.identityRef
                return false
            }
            let asShown = question.shown.filter { marks[$0.identityRef] == $0.mark }
            let codeRetired = try await source.follow(side.identityRef, asShown.map(\.identityRef))
            changed = nil
            let standing = try await source.read()
            take(standing)
            guard !side.followed else { return true }
            lastChoice = Choice(
                maker: Self.name(of: side),
                pairAgain: !standing.current,
                codeRetired: codeRetired
            )
        } catch {
            errorMessage = error.localizedDescription
        }
        return true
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

    /// A date and a time as a person reads them.
    nonisolated static func date(_ atMs: Int64) -> String {
        Date(timeIntervalSince1970: Double(atMs) / 1000)
            .formatted(date: .abbreviated, time: .shortened)
    }

    /// What this device knows of the one behind `side`. When it first heard of it is said
    /// of each, because no other date is this device's own.
    nonisolated static func known(of side: IdentitySideRow, device: String) -> [String] {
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
        }
        guard side.needsCare else { return out }
        if let at = side.makerFirstHeardMs.map(date) {
            out.append(side.makerNewAfterRemoval
                ? Words.firstHeardAfterRemoval(device: device, date: at)
                : Words.firstHeard(device: device, date: at))
        } else {
            out.append(side.makerName == nil
                ? Words.neverHeard(device: device)
                : Words.knownBeforeUpdate(device: device))
        }
        return out
    }

    /// The removals its list made that do not count here, and who made each.
    nonisolated static func removals(of side: IdentitySideRow, device: String) -> [String] {
        typealias Words = L10n.IdentitySides
        guard !side.removals.isEmpty else { return [] }
        var out = side.removals.map { removed in
            let named = ListFormatter.localizedString(byJoining: removed.devices)
            return removed.byMaker
                ? Words.removalsByMaker(devices: named)
                : Words.removalsBy(remover: removed.by, devices: named)
        }
        if side.removalsNotShown > 0 {
            out.append(Words.removalsMore(count: Int(side.removalsNotShown)))
        }
        return out + [Words.removalsNotCounted(device: device)]
    }

    /// What a person compares two sides by, one line each.
    nonisolated static func lines(of side: IdentitySideRow, device: String) -> [String] {
        typealias Words = L10n.IdentitySides
        var out = side.followed ? [Words.followed(device: device)] : []
        out += known(of: side, device: device)
        out += removals(of: side, device: device)
        if !side.namesThisDevice { out.append(Words.leavesOut(device: device)) }
        if !side.devices.isEmpty {
            out.append(Words.keeps(devices: ListFormatter.localizedString(byJoining: side.devices)))
        }
        if side.unknownDevices > 0 { out.append(Words.keepsUnknown(count: Int(side.unknownDevices))) }
        return out
    }

    /// The confirmation. What is known of the device comes first, and last what is lost
    /// where this one has to be paired again.
    nonisolated static func confirmation(of question: Question, device: String) -> String {
        typealias Words = L10n.IdentitySides
        let side = question.side
        var parts: [String] = []
        if question.again { parts.append(Words.confirmChanged(device: device, name: name(of: side))) }
        if side.needsCare {
            parts.append(Words.confirmCare(name: name(of: side)))
            let reasons = known(of: side, device: device) + removals(of: side, device: device)
            parts.append(reasons.joined(separator: " "))
        }
        let made = date(side.madeAtMs)
        parts.append(side.followed
            ? Words.confirmKeepMessage(date: made, device: device, name: name(of: side))
            : Words.confirmMessage(date: made, device: device, name: name(of: side)))
        if !side.followed, !side.namesThisDevice {
            parts.append(Words.leavesOut(device: device))
            parts.append(Words.confirmUnsent(device: device))
            if !question.caughtUp { parts.append(Words.confirmUnsentOffline(device: device)) }
        }
        return parts.joined(separator: "\n\n")
    }
}
