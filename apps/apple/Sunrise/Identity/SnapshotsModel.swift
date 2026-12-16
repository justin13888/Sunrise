import Foundation

/// Settings → Data: when the vault was last snapshotted, **Snapshot now**,
/// and each snapshot with **Verify** and **Open read-only…**
/// (`docs/04-storage/snapshots.md`).
///
/// The snapshots are the core's: it takes the daily one by itself, prunes by
/// retention, and checks a file's pages and SHA-256. This model only lists
/// them and runs what the user asks for, through ``Actions`` a test stands in
/// for.
@MainActor
@Observable
final class SnapshotsModel {
    /// What the model runs, as closures so a test can stand in for the core.
    struct Actions {
        var list: @MainActor () async -> [VaultSnapshotItem]
        var create: @MainActor () async throws -> VaultSnapshotItem
        var verify: @MainActor (String) async throws -> VaultSnapshotCheck
    }

    /// What checking one snapshot found, or that it is being checked.
    enum Verdict: Equatable {
        case checking
        case sound(sha256: String)
        case damaged(problems: [String])
        case failed(String)
    }

    /// Newest first.
    private(set) var snapshots: [VaultSnapshotItem] = []
    private(set) var verdicts: [String: Verdict] = [:]
    private(set) var taking = false
    private(set) var errorMessage: String?

    private let actions: Actions

    init(actions: Actions) {
        self.actions = actions
    }

    convenience init(bridge: CoreBridge) {
        self.init(actions: Actions(
            list: { await bridge.snapshots() },
            create: { try await bridge.createSnapshot() },
            verify: { try await bridge.verifySnapshot($0) }
        ))
    }

    /// When the newest snapshot of any kind was taken, or `nil` for none.
    var lastSnapshot: Date? {
        snapshots.map(\.createdAtMs).max().map(Self.date)
    }

    /// `ms` since the epoch as a date.
    nonisolated static func date(_ ms: Int64) -> Date {
        Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
    }

    /// The row's second line: why it was taken, and its size.
    static func detail(_ item: VaultSnapshotItem) -> String {
        let kind = switch item.kind {
        case .daily: L10n.Snapshots.kindDaily
        case .manual: L10n.Snapshots.kindManual
        case .preMigration: L10n.Snapshots.kindPreMigration
        }
        let size = ByteCountFormatStyle(style: .file).format(Int64(clamping: item.size))
        return L10n.Snapshots.rowDetail(kind: kind, size: size)
    }

    func refresh() async {
        snapshots = await actions.list()
    }

    /// Take a snapshot now. One at a time: a second tap while one is being
    /// written does nothing.
    func snapshotNow() async {
        guard !taking else { return }
        taking = true
        defer { taking = false }
        do {
            _ = try await actions.create()
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
        await refresh()
    }

    /// Check the snapshot `id`, and keep what it found against its row.
    func verify(_ id: String) async {
        guard verdicts[id] != .checking else { return }
        verdicts[id] = .checking
        do {
            let check = try await actions.verify(id)
            verdicts[id] = check.sound
                ? .sound(sha256: check.sha256)
                : .damaged(problems: check.problems)
        } catch {
            verdicts[id] = .failed(error.localizedDescription)
        }
    }
}
