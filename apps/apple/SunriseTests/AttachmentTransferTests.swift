import Foundation
import Testing

@testable import Sunrise

/// The answers a relay would give about one vault's bytes, set by the test.
private actor StubTransfers: AttachmentTransferSource {
    var running: [AttachmentTransferItem] = []
    var hold: UploadHold?
    var refusal: BindingError?

    func run(_ transfers: [AttachmentTransferItem]) { running = transfers }
    func hold(_ hold: UploadHold?) { self.hold = hold }
    func refuse(_ error: BindingError) { refusal = error }

    func attachmentTransfers() -> [AttachmentTransferItem] { running }
    func attachmentUploadHold(_: AttachmentItem) -> UploadHold? { hold }
    func fetchAttachment(_: EntityRef) throws {
        if let refusal { throw refusal }
    }
}

/// What a row draws while its bytes are on their way, or cannot be.
///
/// The rows are a real vault's; only what a relay would have said is made up.
@MainActor
struct AttachmentTransferTests {
    /// One attached file in a vault, and the pane's model over it.
    private struct Pane: ~Copyable {
        let vault: TestVault
        let model: AttachmentsModel
        let source: StubTransfers
        let row: AttachmentRow
    }

    private func aPane() async throws -> Pane {
        let vault = try await TestVault()
        let task = try await vault.bridge.submit(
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
        let folder = FileManager.default.temporaryDirectory
            .appending(path: "sunrise-transfer-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let file = folder.appending(path: "lease.pdf")
        try Data("%PDF-1.7 lease".utf8).write(to: file)
        let source = StubTransfers()
        let model = AttachmentsModel(
            bridge: vault.bridge, task: task, syncs: true, source: source
        )
        await model.attach(contentsOf: file)
        let row = try #require(model.rows.first)
        return Pane(vault: vault, model: model, source: source, row: row)
    }

    private func transfer(_ row: AttachmentRow, done: UInt64) -> AttachmentTransferItem {
        AttachmentTransferItem(
            attachment: row.id, direction: .upload, doneBytes: done, totalBytes: 200
        )
    }

    /// Wait for the model's own reading of the transfers to show `expected`.
    private func reaches(_ expected: Double?, _ pane: borrowing Pane) async throws -> Bool {
        for _ in 0..<200 {
            if pane.model.progress(pane.row) == expected { return true }
            try await _Concurrency.Task.sleep(for: .milliseconds(25))
        }
        return false
    }

    /// A running transfer is read again and again until it ends, and the row
    /// says how far it is. One that belongs to another task's file is left out.
    @Test
    func aRunningTransferIsFollowedToItsEnd() async throws {
        let pane = try await aPane()
        let elsewhere = AttachmentTransferItem(
            attachment: "att_elsewhere", direction: .download, doneBytes: 1, totalBytes: 2
        )
        await pane.source.run([transfer(pane.row, done: 50), elsewhere])
        await pane.model.refresh()
        #expect(try await reaches(0.25, pane))
        #expect(pane.model.transfers.count == 1)
        #expect(pane.model.subtitle(pane.row).hasSuffix(
            L10n.Attachments.statusUploadingPart(percent: "25")
        ))

        await pane.source.run([transfer(pane.row, done: 150)])
        #expect(try await reaches(0.75, pane))
        await pane.source.run([])
        #expect(try await reaches(nil, pane))
        #expect(pane.model.subtitle(pane.row).hasSuffix(L10n.Attachments.statusNotUploaded))

        // The next change starts the reading again.
        await pane.source.run([transfer(pane.row, done: 200)])
        await pane.model.refresh()
        #expect(try await reaches(1, pane))
        await pane.source.run([])
        await pane.vault.bridge.shutdown()
    }

    /// A file the relay holds up says why: a limit passes by itself, and a
    /// refusal does not.
    @Test
    func aHeldUploadSaysWhy() async throws {
        let pane = try await aPane()
        for (hold, text) in [
            (UploadHold.relayLimit, L10n.Attachments.statusUploadLimited),
            (UploadHold.refused, L10n.Attachments.statusUploadRefused)
        ] {
            await pane.source.hold(hold)
            await pane.model.refresh()
            let row = try #require(pane.model.rows.first)
            #expect(row.uploadHold == hold)
            #expect(pane.model.subtitle(row).hasSuffix(text))
        }
        #expect(L10n.Attachments.statusUploadLimited != L10n.Attachments.statusUploadRefused)
        await pane.vault.bridge.shutdown()
    }

    /// Download on a file that was erased before it was restored says that it is
    /// gone, and on one the sync server lacks how it comes back, in the app's
    /// words and not the error's.
    @Test(arguments: [
        (BindingError.AttachmentErased(message: "every copy was erased"), L10n.Attachments.erased),
        (BindingError.AttachmentAbsent(message: "no such blob"), L10n.Attachments.absent)
    ])
    func aDownloadOfAFileThatIsNowhereSaysWhy(error: BindingError, text: String) async throws {
        let pane = try await aPane()
        await pane.source.refuse(error)
        pane.model.download(pane.row)
        for _ in 0..<200 where pane.model.errorMessage == nil {
            try await _Concurrency.Task.sleep(for: .milliseconds(25))
        }
        #expect(pane.model.errorMessage == text)
        await pane.vault.bridge.shutdown()
    }
}
