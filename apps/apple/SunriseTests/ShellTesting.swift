import SwiftUI

@testable import Sunrise

/// What the suites over the hosted shell share.
@MainActor
protocol ShellTesting {}

extension ShellTesting {
    /// Capture `titles` as the app does, so each is one step ⌘Z takes back.
    func capture(_ titles: [String], in bridge: CoreBridge) async throws {
        for title in titles {
            _ = try await bridge.submitUndoable(.createTask(draft: draft(title)), label: title)
        }
    }

    func draft(_ title: String) -> TaskDraftIn {
        TaskDraftIn(
            title: title, body: nil, streamId: nil, contexts: [], priority: nil, energy: nil,
            estimatedDurationS: nil, scheduledAt: nil, dueAt: nil, schedulingConstraints: [],
            assignee: nil, reminderLeadS: nil
        )
    }

    /// Cancel, or Escape on the Mac.
    func dismissCapture(_ surfaces: AppSurfaces) {
        #if os(macOS)
        surfaces.panel?.dismiss()
        #else
        surfaces.captureDismissed()
        #endif
    }

    func inbox(_ bridge: CoreBridge) async throws -> [String] {
        let titles = try await SystemSurfaceFixture.inbox(bridge).map(\.title)
        return ["One", "Two", "Three"].filter(titles.contains)
    }

    func eventually(_ holds: () async throws -> Bool) async throws -> Bool {
        for _ in 0..<200 {
            if try await holds() { return true }
            try await Task.sleep(for: .milliseconds(50))
        }
        return false
    }

    /// Long enough for anything already asked for to have run.
    func settle() async throws { try await Task.sleep(for: .milliseconds(700)) }
}

/// The platform's own shell on screen, as ``RootView`` builds it.
@MainActor
struct HostedShell {
    let session: SessionModel
    private let surfaces: AppSurfaces
    #if os(macOS)
    private let window: NSWindow
    private let front: Front
    #else
    private let window: UIWindow
    #endif

    init(bridge: CoreBridge, surfaces: AppSurfaces, session: SessionModel? = nil, inFront: Bool = true) {
        self.session = session ?? SessionModel(
            location: VaultLocation(directory: URL.temporaryDirectory),
            rootStore: StubRootStore(),
            appVersion: "test",
            account: AccountModel(store: StubCredentialStore())
        )
        self.surfaces = surfaces
        let shell = VaultShell(bridge: bridge, session: self.session, surfaces: surfaces)
        #if os(macOS)
        let frame = CGRect(x: 0, y: 0, width: 900, height: 600)
        window = NSWindow(contentRect: frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        front = Front(isInFront: inFront)
        window.contentView = NSHostingView(rootView: FrontWindow(front: front, shell: shell))
        window.orderFront(nil)
        #else
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        guard let scene = scenes.first else { preconditionFailure("the test host has a scene") }
        window = UIWindow(windowScene: scene)
        window.rootViewController = UIHostingController(rootView: shell)
        window.isHidden = false
        #endif
    }

    /// The Mac's is a panel of its own; the phone's is the sheet over this
    /// shell, the only one these tests ask it for.
    var showsTheCaptureField: Bool {
        #if os(macOS)
        surfaces.panel?.isOnScreen == true
        #else
        window.rootViewController?.presentedViewController != nil
        #endif
    }

    #if os(macOS)
    func bringForward() { front.isInFront = true }
    var isEditingText: Bool { window.firstResponder is NSTextView }
    #endif

    func close() {
        #if os(macOS)
        window.contentView = nil
        window.close()
        #else
        window.isHidden = true
        window.rootViewController = nil
        #endif
    }
}

#if os(macOS)
/// Which window is in front, said by the test: its host app is not the one in
/// front, so no real window ever would be.
@MainActor
@Observable
private final class Front {
    var isInFront: Bool
    init(isInFront: Bool) { self.isInFront = isInFront }
}

private struct FrontWindow: View {
    let front: Front
    let shell: VaultShell
    var body: some View { shell.environment(\.appearsActive, front.isInFront) }
}
#endif
