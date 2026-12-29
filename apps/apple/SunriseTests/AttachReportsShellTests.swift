import SwiftUI
import Testing

@testable import Sunrise

/// Each platform's own shell says which files could not be added once no
/// editor does, and hands its editors the vault's reports (#1606).
@MainActor
@Suite(.serialized)
struct AttachReportsShellTests {
    private struct NotDownloaded: LocalizedError {
        var errorDescription: String? { "iCloud is out of reach" }
    }

    private let session = SessionModel(
        location: VaultLocation(directory: URL.temporaryDirectory),
        rootStore: StubRootStore(),
        appVersion: "test",
        account: AccountModel(store: StubCredentialStore())
    )

    private func shell(_ bridge: CoreBridge, _ surfaces: AppSurfaces) -> Stage {
        Stage(width: 1100, height: 700) {
            VaultShell(bridge: bridge, session: session, surfaces: surfaces)
        }
    }

    private func rename(_ task: EntityRef, to title: String, in bridge: CoreBridge) async throws {
        var edit = TaskEdit()
        edit.title = title
        _ = try await bridge.submit(.updateTask(id: task, edit: edit))
    }

    /// The panes of the editor on screen, wherever the shell puts it: beside
    /// the list, or in a sheet over a phone's tabs.
    private func show(_ pane: TaskEditorPane, in stage: Stage) -> Bool {
        guard let index = TaskEditorPane.allCases.firstIndex(of: pane) else { return false }
        #if os(macOS)
        // A menu, where the inspector is too narrow for the segments.
        let count = TaskEditorPane.allCases.count
        if let menu = stage.all(NSPopUpButton.self).first(where: { $0.numberOfItems == count })?.menu {
            menu.performActionForItem(at: index)
            return true
        }
        guard let control = stage.all(NSSegmentedControl.self)
            .first(where: { $0.segmentCount == count }) else { return false }
        control.selectedSegment = index
        return control.sendAction(control.action, to: control.target)
        #else
        guard let control = Self.all(in: stage.window)
            .first(where: { $0.numberOfSegments == TaskEditorPane.allCases.count }) else { return false }
        control.selectedSegmentIndex = index
        control.sendActions(for: .valueChanged)
        return true
        #endif
    }

    #if os(iOS)
    private static func all(in view: UIView) -> [UISegmentedControl] {
        ((view as? UISegmentedControl).map { [$0] } ?? []) + view.subviews.flatMap { all(in: $0) }
    }
    #endif

    /// The file fails with no editor open. Every window of the vault says so,
    /// one opened after it too, until the task's own pane does; and by the
    /// title the task has by then.
    @Test
    func aFileThatFailedIsToldInEveryWindowOfTheVault() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        surfaces.attach(bridge: vault.bridge, session: session)
        let old = "Lease \(UUID().uuidString)"
        let task = try await SystemSurfaceFixture.task(old, in: vault.bridge)
        var stage = shell(vault.bridge, surfaces)

        let model = AttachmentsModel(
            bridge: vault.bridge, task: task, title: old, syncs: false, reports: surfaces.attachReports
        )
        await model.attach([IncomingFile(name: "Photo 1") { throw NotDownloaded() }])
        let failure = "Photo 1 was not added: iCloud is out of reach"
        #expect(await Stage.eventually { SpokenElements.say(failure) }, "the window that was open")

        // The menu bar keeps the vault with no window open.
        stage.close()
        #expect(await Stage.eventually { !SpokenElements.say(failure) })
        let new = "Tenancy \(UUID().uuidString)"
        try await rename(task, to: new, in: vault.bridge)
        stage = shell(vault.bridge, surfaces)
        #expect(await Stage.eventually { SpokenElements.say(failure) }, "one opened afterwards")
        #expect(await Stage.eventually { surfaces.attachReports.unseen?.contains(new) == true })
        #expect(await Stage.eventually { SpokenElements.say(new) }, "under the title it has now")
        #expect(surfaces.attachReports.unseen?.contains(old) == false)

        // The editor the shell opens reports to the same place: while its pane
        // is up the shell is quiet, and what it shows is the shell's again
        // once it closes.
        surfaces.open(.entity(task))
        // Chosen again until it holds: the editor goes to its first pane once it
        // has read the task.
        #expect(await Stage.eventually {
            show(.attachments, in: stage) && surfaces.attachReports.unseen == nil
        }, "its pane has it")
        #expect(await Stage.eventually {
            show(.details, in: stage) && surfaces.attachReports.unseen != nil
        })

        stage.close()
        surfaces.detach()
        #expect(surfaces.attachReports.unseen == nil, "a vault that closed takes its reports with it")
        await vault.bridge.shutdown()
    }
}
