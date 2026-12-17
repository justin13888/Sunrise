import AppKit
import SwiftUI

/// Help → Export Diagnostics…: save ``DiagnosticsBundle`` as a zip where the
/// user chooses, then show it in Finder.
///
/// Enabled with no vault open too: the logs and the build lines are what a
/// report about a vault that will not open needs most.
struct ExportDiagnosticsMenuItem: View {
    let surfaces: AppSurfaces

    var body: some View {
        Button(L10n.Commands.exportDiagnostics) {
            ExportDiagnostics.run(bridge: surfaces.vault)
        }
    }
}

@MainActor
enum ExportDiagnostics {
    /// Ask where, then write the archive off the main thread. A failure says
    /// so in an alert; a cancelled panel does nothing.
    static func run(bridge: CoreBridge?) {
        let bundle = DiagnosticsBundle.current(bridge: bridge)
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.zip]
        panel.canCreateDirectories = true
        panel.nameFieldStringValue = DiagnosticsBundle.suggestedFileName()
        panel.message = L10n.About.diagnosticsMessage
        panel.prompt = L10n.About.diagnosticsPrompt
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task {
            do {
                try await Task.detached { try bundle.writeZip(to: url) }.value
                NSWorkspace.shared.activateFileViewerSelecting([url])
            } catch {
                let alert = NSAlert()
                alert.messageText = L10n.About.diagnosticsFailed
                alert.informativeText = error.localizedDescription
                alert.runModal()
            }
        }
    }
}
