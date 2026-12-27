import Foundation
import Testing

@testable import Sunrise

/// Attachments against a real vault, which is the only way to test them: the
/// sealing, the chunking and the content hash all live in the core, and the
/// claim being made is that the app can reach them.
@MainActor
struct AttachmentsModelTests {
    private func temporaryFile(named name: String, bytes: Data) throws -> URL {
        let url = FileManager.default.temporaryDirectory
            .appending(path: "sunrise-attach-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        let file = url.appending(path: name)
        try bytes.write(to: file)
        return file
    }

    private func aTask(_ vault: borrowing TestVault) async throws -> EntityRef {
        try await vault.bridge.submit(
            .createTask(
                draft: TaskDraftIn(
                    title: "File the tax return",
                    body: nil,
                    streamId: nil,
                    contexts: [],
                    priority: nil,
                    energy: nil,
                    estimatedDurationS: nil,
                    scheduledAt: nil,
                    dueAt: nil,
                    schedulingConstraints: [],
                    assignee: nil,
                    reminderLeadS: nil
                )
            )
        ).entity
    }

    @Test
    func afileAttachesAndComesBackByteForByte() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)
        await model.refresh()
        #expect(model.rows.isEmpty)

        let bytes = Data("%PDF-1.7 a small return".utf8)
        let file = try temporaryFile(named: "return.pdf", bytes: bytes)
        await model.attach(contentsOf: file)

        let row = try #require(model.rows.first)
        #expect(row.item.filename == "return.pdf")
        #expect(row.item.mimeType == "application/pdf")
        #expect(row.item.sizeBytes == UInt64(bytes.count))
        #expect(row.isLocal)
        #expect(row.previewKind == .quickLook)

        // QuickLook reads a plaintext copy under this launch's preview
        // directory, which closing the preview deletes (ADR-0053 §5).
        await model.preview(row)
        guard case let .file(_, url)? = model.previewing else {
            Issue.record("a PDF previews through QuickLook")
            return
        }
        #expect(try Data(contentsOf: url) == bytes)
        #expect(url.path().hasPrefix(PreviewFiles.launch.path()))
        #expect(model.errorMessage == nil)
        model.closePreview()
        #expect(model.previewing == nil)
        #expect(!FileManager.default.fileExists(atPath: url.path()))
        await vault.bridge.shutdown()
    }

    /// The multi-chunk path, which is where an off-by-one in the reassembly
    /// would hide. 256 KiB is the chunk size.
    @Test
    func aFileLargerThanOneChunkRoundTrips() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)

        var bytes = Data(count: 0)
        bytes.reserveCapacity(600 * 1024)
        for index in 0..<(600 * 1024) { bytes.append(UInt8(index % 251)) }
        let file = try temporaryFile(named: "scan.png", bytes: bytes)
        await model.attach(contentsOf: file)

        let row = try #require(model.rows.first)
        #expect(row.item.chunkCount == 3)
        #expect(row.previewKind == .image)
        await model.preview(row)
        #expect(model.previewing == .image(id: row.id, data: bytes))
        await vault.bridge.shutdown()
    }

    /// A file the relay does not have yet says so on a device that syncs, and
    /// says nothing on one that never will.
    @Test
    func aFileNotYetOnTheRelaySaysSoOnlyWhereThereIsOne() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let syncing = AttachmentsModel(bridge: vault.bridge, task: task, syncs: true)
        let file = try temporaryFile(named: "lease.pdf", bytes: Data("%PDF-1.7 lease".utf8))
        await syncing.attach(contentsOf: file)

        let waiting = try #require(syncing.rows.first)
        #expect(waiting.isLocal)
        #expect(waiting.isAwaitingUpload)

        let local = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)
        await local.refresh()
        #expect(local.rows.first?.isAwaitingUpload == false)
        await vault.bridge.shutdown()
    }

    /// Any file still attaches and still opens in whatever owns it: **Open
    /// in…** writes the plaintext under this launch's preview directory.
    @Test
    func anyTypeStillAttachesAndExports() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)

        let bytes = Data("id,name\n1,ada\n".utf8)
        let file = try temporaryFile(named: "people.csv", bytes: bytes)
        await model.attach(contentsOf: file)

        let row = try #require(model.rows.first)
        #expect(row.previewKind == .quickLook)
        let exported = try #require(await model.exportToTemporary(row))
        #expect(exported.path().hasPrefix(PreviewFiles.launch.path()))
        #expect(try Data(contentsOf: exported) == bytes)
        #expect(exported.lastPathComponent == "people.csv")
        await vault.bridge.shutdown()
    }

    /// A file that is gone by the time it is attached, as one on a card that
    /// was pulled out is, is reported and leaves no row.
    @Test
    func aFileThatCannotBeReadIsReported() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)
        let file = try temporaryFile(named: "gone.pdf", bytes: Data("%PDF".utf8))
        try FileManager.default.removeItem(at: file)
        await model.attach(contentsOf: file)
        #expect(model.rows.isEmpty)
        #expect(model.attachReport?.failed.map(\.name) == ["gone.pdf"])
        #expect(!model.isBusy)
        await vault.bridge.shutdown()
    }

    /// Nothing moves in a vault with no session, so there is no progress to
    /// draw and nothing for a row to say the relay held up.
    @Test
    func aRowWithNoTransferDrawsNoProgress() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: true)
        let file = try temporaryFile(named: "lease.pdf", bytes: Data("%PDF-1.7 lease".utf8))
        await model.attach(contentsOf: file)
        let row = try #require(model.rows.first)
        #expect(model.transfers.isEmpty)
        #expect(model.progress(row) == nil)
        #expect(row.uploadHold == nil)
        await vault.bridge.shutdown()
    }

    @Test
    func removingAnAttachmentTakesItOffTheList() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)
        let file = try temporaryFile(named: "notes.txt", bytes: Data("hello".utf8))
        await model.attach(contentsOf: file)
        let row = try #require(model.rows.first)
        await model.preview(row)

        await model.detach(row)

        #expect(model.rows.isEmpty)
        #expect(model.previewing == nil, "the preview does not outlive its row")
        await vault.bridge.shutdown()
    }

    /// An empty file is refused by the core rather than recorded as an
    /// attachment with nothing behind it, and the app reports it rather than
    /// showing an empty row.
    @Test
    func anEmptyFileIsRefusedAndReported() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)

        let file = try temporaryFile(named: "empty.txt", bytes: Data())
        await model.attach(contentsOf: file)

        #expect(model.rows.isEmpty)
        #expect(model.attachReport?.failed.map(\.name) == ["empty.txt"])
        await vault.bridge.shutdown()
    }

    /// The row state the pane had no way out of, and now does.
    ///
    /// Nothing covered `isLocal == false` before this: the pane drew a greyed
    /// row and offered no affordance, so there was no branch to test. There is
    /// now, and the three states it can be in are the three
    /// `docs/02-domain/attachments.md` §Lazy fetch names.
    ///
    /// The vault here has no sync session — `TestVault` opens offline — which
    /// makes this the honest test of the pane's worst case rather than a
    /// limitation of the harness. A download that could never be serviced has
    /// to *report*, because `fetchAttachment` has no deadline by design; a pane
    /// that inherited that would spin for the life of the window.
    @Test
    func anAttachmentWhoseBytesAreElsewhereOffersADownload() async throws {
        let vault = try await TestVault()
        let task = try await aTask(vault)
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)
        let file = try temporaryFile(named: "survey.pdf", bytes: Data("%PDF-1.7 survey".utf8))
        await model.attach(contentsOf: file)

        let here = try #require(model.rows.first)
        #expect(model.transfer(here) == .here)

        // Exactly what a replica that synced the metadata and not the chunks
        // looks like. The blob store is a directory of files beside the
        // database rather than in it, so this is done on the open vault — the
        // same fixture the core's own tests use for this state.
        try FileManager.default.removeItem(at: vault.directory.appending(path: "blobs"))
        let after = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)
        await after.refresh()

        let absent = try #require(after.rows.first)
        #expect(!absent.isLocal)
        #expect(after.transfer(absent) == .absent, "the placeholder with its Download button")

        // Tapping the row is not the download: over the threshold the document
        // asks for a button, and the tap says where the button is.
        await after.preview(absent)
        #expect(after.previewing == nil)
        #expect(after.errorMessage?.contains("Download") == true)

        // And the button itself, against a vault that can never service it.
        after.download(absent)
        while after.transfer(absent) == .running {
            try await _Concurrency.Task.sleep(for: .milliseconds(10))
        }
        let reported = after.errorMessage ?? "nothing was reported"
        #expect(
            reported.contains("no sync session"),
            "a download with no driver must be reported, not awaited"
        )
        #expect(
            after.transfer(absent) == .absent,
            "a refused request leaves no row claiming one is outstanding"
        )
        await vault.bridge.shutdown()
    }

    /// The types come from `UTType`, which is the platform's table and not one
    /// worth copying into Rust.
    @Test
    func theMimeTypeComesFromTheSystemsOwnTable() {
        #expect(AttachmentsModel.mimeType(of: URL(filePath: "/tmp/a.pdf")) == "application/pdf")
        #expect(AttachmentsModel.mimeType(of: URL(filePath: "/tmp/a.png")) == "image/png")
        #expect(
            AttachmentsModel.mimeType(of: URL(filePath: "/tmp/a.unknownzz"))
                == "application/octet-stream"
        )
    }
}

/// The activity timeline, which had no reader at all until now: every
/// completion, deferral and move was recorded in the op log and unreachable
/// from the app.
@MainActor
struct ActivityModelTests {
    @Test
    func aTasksHistoryIsReadBackInTheDomainsOwnWords() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .noStream)
        await list.create(
            TaskDraftIn(
                title: "Renew the passport",
                body: nil,
                streamId: nil,
                contexts: [],
                priority: nil,
                energy: nil,
                estimatedDurationS: nil,
                scheduledAt: nil,
                dueAt: nil,
                schedulingConstraints: [],
                assignee: nil,
                reminderLeadS: nil
            )
        )
        let task = try #require(list.tasks.first)
        await list.defer_(task, byDays: 1)
        await list.complete(try #require(list.tasks.first))

        let model = ActivityModel(bridge: vault.bridge, entity: task.id)
        await model.refresh()

        #expect(model.rows.count >= 3)
        // Newest first.
        #expect(model.rows.first?.detail == .taskCompleted)
        #expect(model.rows.last?.detail == .taskCreated)
        // Every row is worded by the seam, not here.
        #expect(model.rows.allSatisfy { !$0.phrase.isEmpty })
        #expect(model.rows.allSatisfy { $0.entity == task.id })

        let device = await model.deviceIdentifier()
        #expect(model.rows.allSatisfy { model.isThisDevice($0, deviceID: device) })
        #expect(model.day(of: try #require(model.rows.first)).text == "today")
        await vault.bridge.shutdown()
    }

    /// An empty id is not "this device": a feed that had not yet learned its
    /// own id would otherwise claim every row.
    @Test
    func anUnknownDeviceIdMatchesNothing() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(
            TaskDraftIn(
                title: "Book the ferry",
                body: nil,
                streamId: nil,
                contexts: [],
                priority: nil,
                energy: nil,
                estimatedDurationS: nil,
                scheduledAt: nil,
                dueAt: nil,
                schedulingConstraints: [],
                assignee: nil,
                reminderLeadS: nil
            )
        )
        let task = try #require(list.tasks.first)
        let model = ActivityModel(bridge: vault.bridge, entity: task.id)
        await model.refresh()

        #expect(model.rows.allSatisfy { !model.isThisDevice($0, deviceID: "") })
        await vault.bridge.shutdown()
    }
}
