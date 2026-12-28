import Foundation

/// What Settings › Sync says about the data, whatever the connection says: one
/// sentence per thing the vault knows is missing, forked or skipped (ADR-0086).
///
/// The badge (``SyncPresentation``) is about the connection, and can be healthy
/// over data that is not. The core decides what there is to say and in which
/// order; the words are here.
struct SyncHealthLine: Identifiable, Equatable {
    enum Tone: Equatable {
        /// Something is missing or forked.
        case alert
        /// It is being put right.
        case working
        /// Nothing is wrong.
        case fine
    }

    let text: String
    let tone: Tone

    var id: String { text }

    var symbol: String {
        switch tone {
        case .alert: "exclamationmark.triangle"
        case .working: "arrow.up.circle"
        case .fine: "checkmark.circle"
        }
    }

    /// Never empty, so that no news is not read as good news.
    static func lines(_ snapshot: SyncSnapshot?) -> [SyncHealthLine] {
        guard let snapshot else {
            return [SyncHealthLine(text: L10n.SyncHealth.checking, tone: .working)]
        }
        var lines = snapshot.findings.map(line)
        if let update = SyncPresentation(snapshot).updateDetail {
            lines.insert(SyncHealthLine(text: update, tone: .alert), at: 0)
        }
        if snapshot.nothingKnownMissing {
            lines.insert(SyncHealthLine(text: L10n.SyncHealth.nothingMissing, tone: .fine), at: 0)
        } else if snapshot.state == .catchingUp {
            lines.append(SyncHealthLine(text: L10n.SyncHealth.catchingUp, tone: .working))
        }
        // Two streams with no name here give one sentence, which is said once.
        var said: Set<String> = []
        return lines.filter { said.insert($0.id).inserted }
    }

    private static func line(_ finding: SyncFindingItem) -> SyncHealthLine {
        switch finding {
        case .unfillable:
            SyncHealthLine(text: L10n.SyncHealth.unfillable, tone: .alert)
        case let .missingOps(count):
            SyncHealthLine(text: L10n.SyncHealth.missing(count: Int(clamping: count)), tone: .alert)
        case let .forked(stream):
            SyncHealthLine(text: L10n.SyncHealth.forked(stream: name(of: stream)), tone: .alert)
        case let .relayBehind(stream, repair):
            behind(name(of: stream), repair)
        case let .skipped(count):
            SyncHealthLine(text: L10n.SyncHealth.skipped(count: Int(clamping: count)), tone: .fine)
        }
    }

    private static func behind(_ stream: String, _ repair: RelayRepairState) -> SyncHealthLine {
        switch repair {
        case .sending:
            SyncHealthLine(text: L10n.SyncHealth.relayBehindSending(stream: stream), tone: .working)
        case .restored:
            SyncHealthLine(text: L10n.SyncHealth.relayBehindRestored(stream: stream), tone: .fine)
        case .stuck:
            SyncHealthLine(text: L10n.SyncHealth.relayBehindStuck(stream: stream), tone: .alert)
        }
    }

    private static func name(of stream: FindingStream) -> String {
        if let name = stream.name { return name }
        return stream.isAccountRecords ? L10n.Sync.accountRecords : L10n.Sync.unnamedStream
    }
}
