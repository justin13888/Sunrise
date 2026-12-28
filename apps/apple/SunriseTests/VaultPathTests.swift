import Foundation
import Testing

/// Whoever opens a vault, or closes one, re-plans this device's reminders
/// before letting go of it (ADR-0085 §8).
///
/// Read from source, the way `MotionLiteralTests` reads the animations: the
/// claim is about the paths nobody has written yet. What each path does is
/// tested where it lives; this holds that there is no other.
struct VaultPathTests {
    /// `apps/apple`, found relative to this file.
    private static let root = URL(filePath: #filePath)
        .deletingLastPathComponent()
        .deletingLastPathComponent()

    private static let folders = ["Sunrise", "macOS", "iOS", "Widgets", "Share"]

    /// The calls that open a vault or close one.
    private static let calls = [
        "CoreBridge.open", "SessionModel.standard(", "SessionModel(", "session.start(",
        "session?.start(", ".backgroundSync(", ".shutdown()"
    ]

    /// The session's own `start`, as its extensions call it. A view may have a
    /// `start` of its own.
    private static let ownStart = "await start()"

    /// Every file that may, and how its path re-plans or why it has nothing to.
    private static let paths = [
        "CoreBridge.swift": "is the calls",
        "SessionModel.swift": "the app's own vault: `AppSurfaces` attaches to it and withdraws at its close",
        "RootView.swift": "a window: starts the scheduler on the unlock",
        "SunriseiOSApp.swift": "builds the session its windows start",
        "SunriseMacApp.swift": "builds the session its windows start",
        "AppSurfaces+Notifications.swift": "a notification's button: ends on a reconcile",
        "SessionModelBackground.swift": "a background run: takes the re-plan, without a default, and runs it",
        "BackgroundHost.swift": "hands the background run its re-plan",
        "IntentVault.swift": "an App Intent or a Focus filter: every visit of `VaultVisits` re-plans",
        "SessionModelStartFresh.swift": "opens the app's own vault again, as the first start does",
        "SessionModelRestore.swift": "closes what a restore wrote, for the session to open",
        "SnapshotBrowserModel.swift": "a read-only copy of a past vault",
        "VaultRepairModel.swift": "opens a damaged vault to repair it, for the session to open",
        "UITestHarness.swift": "the UI tests' own vaults"
    ]

    @Test
    func everyPathThatOpensAVaultIsOneThatRePlans() throws {
        let found = try Self.filesThatOpenOrClose()
        for file in found.subtracting(Self.paths.keys).sorted() {
            Issue.record(
                """
                \(file) opens or closes a vault.

                A path that lets go of a vault without re-planning loses the \
                reminders of what it changed. Use `IntentVault.withVault`, which \
                re-plans, or re-plan before the vault closes and say how in \
                `VaultPathTests.paths`.
                """
            )
        }
        // A file that no longer does is taken off the list, or the list would
        // go on excusing whatever it does next.
        #expect(Set(Self.paths.keys).subtracting(found).isEmpty)
    }

    private static func filesThatOpenOrClose() throws -> Set<String> {
        var found: Set<String> = []
        for folder in folders {
            let directory = root.appending(path: folder)
            let files = FileManager.default.enumerator(at: directory, includingPropertiesForKeys: nil)
            for case let file as URL in files ?? .init() where file.pathExtension == "swift" {
                let code = try String(contentsOf: file, encoding: .utf8)
                    .components(separatedBy: .newlines)
                    .map { $0.components(separatedBy: "//").first ?? $0 }
                let isTheSession = code.contains { $0.contains("extension SessionModel") }
                let sought = isTheSession ? calls + [ownStart] : calls
                if code.contains(where: { line in sought.contains { line.contains($0) } }) {
                    found.insert(file.lastPathComponent)
                }
            }
        }
        return found
    }
}
