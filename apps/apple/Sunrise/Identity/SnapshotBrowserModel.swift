import Foundation

/// Which snapshot a read-only window shows: what Settings → Data hands the
/// window it opens. Codable and Hashable because a macOS `WindowGroup` keys
/// its windows by it, so opening the same snapshot twice raises one window.
struct SnapshotWindowRequest: Codable, Hashable, Identifiable {
    /// The snapshot's id (`<UTC time>-v<storage_v>-<kind>`).
    let id: String
    /// When it was taken, for the window's title.
    let createdAtMs: Int64

    init(_ item: VaultSnapshotItem) {
        id = item.id
        createdAtMs = item.createdAtMs
    }

    init(id: String, createdAtMs: Int64) {
        self.id = id
        self.createdAtMs = createdAtMs
    }

    /// "Snapshot of 15 Dec 2026 at 10:30".
    var title: String {
        L10n.Snapshots.windowTitle(
            date: SnapshotsModel.date(createdAtMs).formatted(date: .abbreviated, time: .shortened)
        )
    }
}

/// A snapshot opened read-only: its Streams, and the tasks of the one picked.
///
/// The core it reads is a view of the snapshot (`SunriseCore.openSnapshot`),
/// opened beside the live vault: it takes no lock, never syncs, and refuses
/// every write. This model offers no write either; it only reads.
@MainActor
@Observable
final class SnapshotBrowserModel {
    enum Phase: Equatable {
        case opening
        case ready
        case failed(String)
    }

    private(set) var phase: Phase = .opening
    private(set) var streams: [StreamListRow] = []
    private(set) var tasks: [TaskItem] = []

    private let open: @MainActor () async throws -> CoreBridge
    private var bridge: CoreBridge?

    /// `open` opens the read-only core; ``load()`` calls it once.
    init(open: @escaping @MainActor () async throws -> CoreBridge) {
        self.open = open
    }

    func load() async {
        guard bridge == nil else { return }
        do {
            let opened = try await open()
            bridge = opened
            if case let .streams(rows) = try await opened.query(.streamList) {
                streams = rows
            }
            phase = .ready
        } catch {
            phase = .failed(error.localizedDescription)
        }
    }

    /// Read the tasks of `stream`, the Inbox for its synthetic row.
    func show(_ stream: EntityRef?) async {
        guard let bridge, let stream else {
            tasks = []
            return
        }
        let query: CoreQuery = stream == BrowseModel.inboxID ? .inbox : .streamTasks(stream: stream)
        do {
            if case let .tasks(rows) = try await bridge.query(query) {
                tasks = rows
            }
        } catch {
            phase = .failed(error.localizedDescription)
        }
    }

    /// Let go of the snapshot's core.
    func close() async {
        await bridge?.shutdown()
        bridge = nil
    }
}

extension SessionModel {
    /// Open the snapshot `id` of this session's vault read-only, under the
    /// vault's own root, beside the open vault.
    func openSnapshot(_ id: String) async throws -> CoreBridge {
        guard let root = try rootStore.load() else {
            throw BindingError.Core(message: "this vault has no key on this device")
        }
        return try await CoreBridge.openSnapshot(
            directory: location.directory,
            vaultRoot: root,
            appVersion: appVersion,
            id: id
        )
    }
}
