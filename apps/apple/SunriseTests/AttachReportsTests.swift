import Foundation
import Testing

@testable import Sunrise

/// A batch outlives the editor it was started in, and so does what it came to
/// (#1489).
@MainActor
struct AttachReportsTests {
    private struct NotDownloaded: LocalizedError {
        var errorDescription: String? { "iCloud is out of reach" }
    }

    private func model(
        _ vault: borrowing TestVault, _ reports: AttachReports
    ) async throws -> AttachmentsModel {
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(try await vault.bridge.previewCapture(
            "Scan the lease", timeZone: Fixture.zone
        ).draft)
        let task = try #require(list.tasks.first)
        return AttachmentsModel(
            bridge: vault.bridge, task: task.id, title: task.title, syncs: false, reports: reports
        )
    }

    /// The editor closes while a photo is still on its way from iCloud, and
    /// the photo then fails.
    @Test
    func aFailureAfterTheEditorClosedIsTold() async throws {
        let vault = try await TestVault()
        let reports = AttachReports()
        let model = try await model(vault, reports)
        model.paneOpened()
        await model.attach([IncomingFile(name: "Photo 1") {
            model.paneClosed()
            throw NotDownloaded()
        }])
        let told = try #require(reports.unseen)
        #expect(told.contains("Scan the lease"))
        #expect(told.contains("Photo 1 was not added: iCloud is out of reach"))
        #expect(!model.isBusy)

        // Back in the editor the pane has it, and the shell no longer does.
        model.paneOpened()
        #expect(reports.unseen == nil)
        #expect(model.attachReport?.failed.map(\.name) == ["Photo 1"])
        // Unread or not, it is dismissed only by hand.
        model.paneClosed()
        #expect(reports.unseen != nil)
        reports.dismissUnseen()
        #expect(reports.unseen == nil)
        #expect(model.attachReport == nil)
        await vault.bridge.shutdown()
    }

    /// While the pane is open it is the one place that says it, and a batch
    /// that went well says nothing anywhere.
    @Test
    func theShellIsQuietWhileThePaneSaysIt() async throws {
        let vault = try await TestVault()
        let reports = AttachReports()
        let model = try await model(vault, reports)
        model.paneOpened()
        await model.attach([IncomingFile(name: "Photo 1") { throw NotDownloaded() }])
        #expect(model.attachReport?.text != nil)
        #expect(reports.unseen == nil)
        model.dismissReport()
        model.paneClosed()
        #expect(reports.unseen == nil)

        let file = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).txt")
        try Data("a".utf8).write(to: file)
        await model.attach([.file(file)])
        #expect(reports.unseen == nil)
        await vault.bridge.shutdown()
    }
}
