import Foundation
import UniformTypeIdentifiers

/// One attachment row, with the one fact the metadata does not carry.
struct AttachmentRow: Identifiable, Equatable {
    let item: AttachmentItem
    /// Whether this device holds the chunks, not just the metadata.
    ///
    /// Metadata syncs and blob chunks do not, so an attachment made on another
    /// device arrives describable and unopenable. That is a state to render,
    /// not an error to report, which is why it is a field rather than a
    /// failure at open time.
    let isLocal: Bool
    /// This device's cache state for the bytes, read back from the vault.
    ///
    /// Read rather than remembered, because it outlives the view: a download
    /// interrupted yesterday is still `.partial` when the app reopens, and a
    /// row that forgot would draw a plain Download button over a cache entry
    /// the core knows is half a story.
    let fetchState: AttachmentFetchState
    /// Whether the bytes are here and have not reached the relay, so no other
    /// device can open them. Always `false` in a vault that does not sync,
    /// where there is nothing to wait for.
    var isAwaitingUpload = false
    /// Why it has not, when the relay said.
    var uploadHold: UploadHold?

    var id: EntityRef { item.id }

    /// What the row shows for its size.
    var sizeText: String {
        ByteCountFormatStyle(style: .file).format(Int64(item.sizeBytes))
    }

    /// How the pane previews the bytes (ADR-0053 §4): an image the platform
    /// decodes is drawn inline, and everything else goes to QuickLook, which
    /// previews PDFs and dozens of other types out of process. A type
    /// QuickLook cannot preview gets **Open in…**.
    var previewKind: AttachmentPreview {
        let type = UTType(mimeType: item.mimeType)
        if type?.conforms(to: .image) == true { return .image }
        return .quickLook
    }

    /// Whether this attachment is over the size the sync driver fetches
    /// unasked, which is when a download on cellular asks first.
    var isOverAutoFetchThreshold: Bool {
        item.sizeBytes > autoFetchMaxBytes()
    }
}

/// What the pane is showing for the selected row.
enum AttachmentPreviewing: Equatable {
    /// An image's bytes, drawn inline.
    case image(id: EntityRef, data: Data)
    /// A file under ``PreviewFiles``, handed to QuickLook.
    case file(id: EntityRef, url: URL)

    var id: EntityRef {
        switch self {
        case let .image(id, _), let .file(id, _): id
        }
    }
}

/// Where one attachment's bytes stand, from the row's point of view.
enum AttachmentTransfer: Equatable {
    /// Every chunk is on this device. The row opens.
    case here
    /// A download is running. The row shows progress and a Cancel button.
    case running
    /// A download was started and abandoned — the document's `partial: true`.
    /// Pressing Download again goes on from where it was.
    case interrupted
    /// Nothing has been asked for. The placeholder and its Download button.
    case absent
}

/// How the detail pane renders one attachment.
enum AttachmentPreview {
    case image
    case quickLook
}

/// One task's attachments: list, add, open, remove.
///
/// Every byte-handling step is the core's — reading, sealing, chunking, the
/// content hash, reassembly. This model holds the security scope of a file the
/// user picked while the core reads it, and names its MIME type from `UTType`,
/// which is the platform's job and not a table worth copying into Rust.
@MainActor
@Observable
final class AttachmentsModel {
    private(set) var rows: [AttachmentRow] = []
    private(set) var errorMessage: String?
    /// What is being previewed, keyed by id so a stale load cannot paint over
    /// a newer selection.
    private(set) var previewing: AttachmentPreviewing?
    /// Decoded thumbnails, by attachment. Filled as the sync driver fetches
    /// them; a row without one draws its type's symbol.
    private(set) var thumbnails: [EntityRef: Data] = [:]
    /// What the files last added came to, when there is anything to say. Kept
    /// apart from ``errorMessage``, which every ``refresh()`` clears, and the
    /// upload of the files that were added brings several.
    private(set) var attachReport: AttachReport?
    /// How many ``attach(_:)`` calls are running.
    private var attaching = 0
    var isBusy: Bool { attaching > 0 }
    /// The transfers running now, uploads and downloads, read from the core
    /// while there are any.
    private(set) var transfers: [EntityRef: AttachmentTransferItem] = [:]
    /// The task reading ``transfers``, while there are any.
    @ObservationIgnored private var watch: _Concurrency.Task<Void, Never>?
    /// How often a running transfer's progress is read.
    static let progressInterval: Duration = .milliseconds(250)
    /// Bumped by every ``preview(_:)`` and ``closePreview()``. A preview load
    /// that resumes from an await to find it moved was superseded: it
    /// releases what it took instead of overwriting the newer selection.
    @ObservationIgnored private var previewGeneration = 0

    private let bridge: CoreBridge
    private let source: any AttachmentTransferSource
    private let task: EntityRef
    /// Whether this device syncs, which is when "not uploaded yet" is news.
    private let syncs: Bool
    /// The `fetchAttachment` calls in flight, one per row.
    ///
    /// Kept outside `rows` because `refresh` rebuilds that array wholesale on
    /// every change batch, and a download is not a fact about the row it is
    /// downloading — it is a fact about this window. Keyed so a second press
    /// on a row already downloading is a no-op rather than a second transfer.
    private var downloads: [EntityRef: _Concurrency.Task<Void, Never>] = [:]

    init(
        bridge: CoreBridge,
        task: EntityRef,
        syncs: Bool,
        source: (any AttachmentTransferSource)? = nil
    ) {
        self.bridge = bridge
        self.source = source ?? bridge
        self.task = task
        self.syncs = syncs
    }

    func refresh() async {
        do {
            guard case let .attachments(items) = try await bridge.query(
                .taskAttachments(task: task)
            ) else {
                rows = []
                return
            }
            // One locality check per row. Each is a handful of file-exists
            // calls inside the actor, not a read of the bytes — the whole
            // point of `attachmentIsLocal` existing rather than the list
            // finding out by reassembling every attachment it draws.
            var built: [AttachmentRow] = []
            built.reserveCapacity(items.count)
            for item in items {
                let isLocal = (try? await bridge.attachmentIsLocal(item)) ?? false
                let state = (try? await bridge.attachmentFetchState(item.id)) ?? .idle
                let isQueued = (try? await bridge.attachmentUploadPending(item)) ?? false
                built.append(AttachmentRow(
                    item: item,
                    isLocal: isLocal,
                    fetchState: state,
                    isAwaitingUpload: syncs && isLocal && isQueued,
                    uploadHold: isQueued ? (try? await source.attachmentUploadHold(item)) : nil
                ))
                // A thumbnail is one chunk and never evicted, so once read it
                // stays read for as long as the pane is open.
                if item.thumbnailMime != nil, thumbnails[item.id] == nil,
                   let thumb = try? await bridge.thumbnailBytes(item.id) {
                    thumbnails[item.id] = thumb.bytes
                }
            }
            rows = built
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
        watchTransfers()
    }

    /// Read ``transfers`` until none is running. The change feed says when one
    /// starts, which is a ``refresh()``, and when it ends, and nothing between.
    private func watchTransfers() {
        guard watch == nil else { return }
        let source = self.source
        watch = _Concurrency.Task { [weak self] in
            while true {
                let running = await source.attachmentTransfers()
                guard let self else { return }
                let here = Set(self.rows.map(\.id))
                self.transfers = Dictionary(
                    running.filter { here.contains($0.attachment) }.map { ($0.attachment, $0) },
                    uniquingKeysWith: { _, last in last }
                )
                guard !self.transfers.isEmpty else {
                    self.watch = nil
                    return
                }
                try? await _Concurrency.Task.sleep(for: Self.progressInterval)
            }
        }
    }

    /// How far `row`'s running transfer is, from 0 to 1, or `nil` when it has
    /// none or the core has not started it.
    func progress(_ row: AttachmentRow) -> Double? {
        guard let transfer = transfers[row.id], transfer.totalBytes > 0 else { return nil }
        return min(1, Double(transfer.doneBytes) / Double(transfer.totalBytes))
    }

    /// The second line of `row`: the size, always, and then what the row is
    /// waiting for.
    ///
    /// "Interrupted" is worth its own wording rather than folding into "not on
    /// this device". It is the one state where pressing the button again is
    /// the whole remedy, and a user who cannot tell it from an ordinary
    /// un-downloaded row has no reason to press anything.
    func subtitle(_ row: AttachmentRow) -> String {
        let percent = progress(row).map { String(Int($0 * 100)) }
        switch transfer(row) {
        case .here:
            let facts = "\(row.sizeText) · \(row.item.mimeType)"
            guard row.isAwaitingUpload else { return facts }
            return "\(facts) · \(uploadStatus(row, percent))"
        case .running:
            let status = percent.map { L10n.Attachments.statusDownloadingPart(percent: $0) }
            return "\(row.sizeText) · \(status ?? L10n.Attachments.statusDownloading)"
        case .interrupted: return "\(row.sizeText) · \(L10n.Attachments.statusInterrupted)"
        case .absent: return "\(row.sizeText) · \(L10n.Attachments.statusAbsent)"
        }
    }

    /// What a file not yet on the relay is waiting for.
    private func uploadStatus(_ row: AttachmentRow, _ percent: String?) -> String {
        if let percent { return L10n.Attachments.statusUploadingPart(percent: percent) }
        switch row.uploadHold {
        case .relayLimit: return L10n.Attachments.statusUploadLimited
        case .refused: return L10n.Attachments.statusUploadRefused
        case nil: return L10n.Attachments.statusNotUploaded
        }
    }

    func follow() async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    /// Attach a file the user picked or dropped, whole or not at all.
    func attach(contentsOf url: URL) async { await attach([.file(url)]) }

    /// Attach `files`, one after another, each whole or not at all. One that
    /// cannot be added stops none of the others, and ``attachReport`` names
    /// it, and those that were.
    func attach(_ files: [IncomingFile]) async {
        guard !files.isEmpty else { return }
        // A second batch started while one runs adds to its report.
        if attaching == 0 { attachReport = nil }
        attaching += 1
        defer { attaching -= 1 }
        for file in files {
            var report = AttachReport()
            do {
                let (name, note) = try await attach(file)
                report.added = [name]
                if let note { report.notes = [note] }
            } catch {
                report.failed = [.init(name: file.name, reason: error.localizedDescription)]
            }
            attachReport = (attachReport ?? AttachReport()) + report
            await refresh()
        }
    }

    /// Attach one, and return its name and what it left behind.
    private func attach(_ file: IncomingFile) async throws -> (name: String, note: String?) {
        let opened = try await file.open()
        let url = opened.url
        defer { if opened.isCopy { PreviewFiles.remove(url) } }
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        // Rendered while the security scope is held: QuickLook Thumbnailing
        // reads the file itself (ADR-0053 §1).
        let preview = await ThumbnailRenderer.preview(of: url)
        let added = try await bridge.attachFile(
            at: url,
            to: task,
            mimeType: Self.mimeType(of: url),
            preview: preview
        )
        return (added.filename, opened.note)
    }

    /// The system's file picker could not say what was picked.
    func pickingFailed(_ error: any Error) { errorMessage = error.localizedDescription }

    func dismissReport() { attachReport = nil }

    /// Download one attachment's bytes, whatever its size.
    ///
    /// `docs/02-domain/attachments.md` §Lazy fetch: anything over the 10 MiB
    /// auto-fetch threshold "shows an inline placeholder with file name, size,
    /// and a 'Download' button". This is behind that button. Under the
    /// threshold the sync driver fetches it unasked, except on cellular with
    /// the toggle off, on a constrained network, and after the cache evicted
    /// it; those three are the other times the button is drawn.
    ///
    /// Fire-and-forget: the call outlives any one frame, and the row redraws
    /// from `downloads` while it runs.
    func download(_ row: AttachmentRow) {
        guard downloads[row.id] == nil else { return }
        let id = row.id
        downloads[id] = _Concurrency.Task { [weak self] in
            await self?.runDownload(id)
        }
    }

    /// Whether pressing Download on `row` should first confirm its size:
    /// ADR-0053 §6, an explicit download over the auto-fetch threshold on
    /// cellular.
    func downloadNeedsConfirmation(_ row: AttachmentRow) -> Bool {
        NetworkClassMonitor.shared.current == .cellular && row.isOverAutoFetchThreshold
    }

    /// What `row` offers to do about its bytes.
    ///
    /// On the model rather than on the row because it is not a fact about the
    /// attachment: a press of Download is known here a frame before the vault
    /// has a row to read it from, and `refresh` rebuilds `rows` only when the
    /// change feed says something happened — which pressing a button does not.
    /// Reading `downloads` here is also what makes the press redraw at all,
    /// since that is the observation the view registers.
    ///
    /// The durable state still has the last word on the two cases this window
    /// cannot know: a request left standing by a previous launch is still
    /// running, and `.partial` is the interrupted transfer a second press goes
    /// on with.
    func transfer(_ row: AttachmentRow) -> AttachmentTransfer {
        if row.isLocal { return .here }
        if downloads[row.id] != nil { return .running }
        switch row.fetchState {
        case .requested: return .running
        case .partial: return .interrupted
        case .idle: return .absent
        }
    }

    /// Stop a running download.
    ///
    /// Goes through the core rather than cancelling the Swift `Task`: a UniFFI
    /// async call carries no cancellation across the seam, so cancelling the
    /// task here would abandon the caller and leave the transfer running. The
    /// core's cancel is what actually ends it, and it does not need the relay
    /// to agree — which matters, because a stalled transfer is the one people
    /// press this on.
    ///
    /// Spawned rather than awaited, because the caller is a button. The core's
    /// half is synchronous — it takes no network and no lock a download holds —
    /// so this is one hop across the bridge actor and not a wait on anything.
    func cancelDownload(_ row: AttachmentRow) {
        let bridge = self.bridge
        let id = row.id
        _Concurrency.Task { [weak self] in
            do {
                try await bridge.cancelAttachmentFetch(id)
            } catch {
                self?.errorMessage = error.localizedDescription
            }
        }
    }

    private func runDownload(_ id: EntityRef) async {
        var failure: String?
        do {
            try await source.fetchAttachment(id)
        } catch let error as BindingError {
            // The user pressed Cancel. Showing that back to them in an error
            // banner is the failure this variant exists to prevent, which is
            // why the seam keeps it apart from every other attachment error.
            switch error {
            case .AttachmentDownloadCancelled: failure = nil
            case .AttachmentErased: failure = L10n.Attachments.erased
            default: failure = error.localizedDescription
            }
        } catch {
            failure = error.localizedDescription
        }
        // Cleared before the refresh, so the row that redraws is the row as it
        // now is rather than one still claiming to be downloading.
        downloads[id] = nil
        await refresh()
        // *After* the refresh, and that order is the whole of it: `refresh`
        // clears `errorMessage` when it succeeds, so reporting first would let
        // the redraw erase the reason for the redraw. Assigned rather than
        // conditionally set, so a download that worked also clears a stale
        // banner from the one before it.
        errorMessage = failure
    }

    /// Preview one attachment: an image inline, anything else in QuickLook.
    ///
    /// The previewed attachment is pinned in the core's cache until the
    /// preview closes, so eviction cannot take the bytes out from under it
    /// (ADR-0053 §5). A QuickLook preview reads a plaintext copy under
    /// ``PreviewFiles``, deleted when it closes.
    func preview(_ row: AttachmentRow) async {
        guard row.isLocal else {
            closePreview()
            errorMessage = L10n.Attachments.notLocal(filename: row.item.filename)
            return
        }
        guard previewing?.id != row.id else { return }
        closePreview()
        // Two taps can both pass the guard above before either load returns.
        // Each load checks after every await that it is still the latest, so
        // the later tap wins and the earlier one leaves no pin behind.
        let generation = previewGeneration
        var pinned = false
        do {
            // Pinned before it is read: a large file takes a while to write
            // out, and eviction must not take it meanwhile.
            pinned = (try? await bridge.pinAttachment(row.id)) != nil
            let shown = try await load(row, generation: generation)
            guard generation == previewGeneration else {
                if case let .file(_, url) = shown { PreviewFiles.remove(url) }
                if pinned { await bridge.unpinAttachment(row.id) }
                return
            }
            previewing = shown
            errorMessage = nil
        } catch {
            if pinned { await bridge.unpinAttachment(row.id) }
            guard generation == previewGeneration else { return }
            previewing = nil
            errorMessage = error.localizedDescription
        }
    }

    /// What previewing `row` shows: an image's bytes, or a file QuickLook
    /// reads.
    private func load(_ row: AttachmentRow, generation: Int) async throws -> AttachmentPreviewing {
        if case .image = row.previewKind {
            return .image(id: row.id, data: try await bridge.attachmentBytes(row.id))
        }
        // A folder per load, so a load that was superseded deletes its own
        // copy and not the one that replaced it.
        let url = try PreviewFiles.place(id: "\(row.id)-\(generation)", filename: row.item.filename)
        do {
            try await bridge.saveAttachment(row.id, to: url)
        } catch {
            PreviewFiles.remove(url)
            throw error
        }
        return .file(id: row.id, url: url)
    }

    /// End the current preview: delete its plaintext copy and release its pin.
    /// Also supersedes a preview still loading, which then releases its own.
    func closePreview() {
        previewGeneration += 1
        guard let current = previewing else { return }
        previewing = nil
        if case let .file(_, url) = current { PreviewFiles.remove(url) }
        let bridge = self.bridge
        _Concurrency.Task { await bridge.unpinAttachment(current.id) }
    }

    /// Write an attachment to this launch's preview directory and hand it to
    /// the system: **Open in…**.
    ///
    /// The copy is how anything but this app can open it: the bytes live
    /// sealed in the vault and there is no path to hand over. It is deleted at
    /// the next launch, since the app it went to may still be reading it.
    func exportToTemporary(_ row: AttachmentRow) async -> URL? {
        do {
            let url = try PreviewFiles.place(id: "\(row.id)-open", filename: row.item.filename)
            try await bridge.saveAttachment(row.id, to: url)
            return url
        } catch {
            errorMessage = error.localizedDescription
            return nil
        }
    }

    /// Remove one attachment.
    ///
    /// Its bytes stay for as long as the removal can be undone. The core
    /// erases them 30 days later, here and on the relay
    /// (`docs/02-domain/attachments.md` §Deletion).
    func detach(_ row: AttachmentRow) async {
        do {
            // A download of something being removed is work nobody wants
            // finished, and its `fetchAttachment` would otherwise outlive the
            // row and report against an id the pane no longer draws.
            if downloads[row.id] != nil { cancelDownload(row) }
            if previewing?.id == row.id { closePreview() }
            _ = try await bridge.submit(.detachFile(id: row.id))
            await refresh()
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func dismissError() { errorMessage = nil }

    /// The platform's answer for a file's type, `application/octet-stream`
    /// when it has none.
    static func mimeType(of url: URL) -> String {
        (try? url.resourceValues(forKeys: [.contentTypeKey]).contentType)?
            .preferredMIMEType
            ?? UTType(filenameExtension: url.pathExtension)?.preferredMIMEType
            ?? "application/octet-stream"
    }
}
