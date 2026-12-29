import AppKit
import SwiftUI

/// The macOS client.
///
/// One main window, no document model: the vault is the document and there is
/// exactly one of it per machine. ADR-0019 records why this is a native
/// SwiftUI app rather than the Tauri desktop shell the docs used to specify.
///
/// The other two surfaces exist because a vault is a *daily* thing rather than
/// an app you open. Quick capture is a borderless panel on a system-wide
/// hotkey, and the menu bar item is the glance that says whether opening the
/// main window is worth it.
@main
struct SunriseApp: App {
    /// The session is owned here rather than by `RootView` so that all three
    /// surfaces share one open vault. The core holds the vault lock for as long
    /// as it runs and a second `Core::open` on the same directory is refused —
    /// so a menu bar item with a vault of its own would not merely be
    /// wasteful, it would fail to start.
    @State private var session: SessionModel
    /// Publishing into the App Group container, which is what the
    /// Notification Centre widget reads. `project.yml` names the group.
    @State private var surfaces: AppSurfaces
    /// File → Export Everything…'s state, here for the same reason as
    /// `surfaces`: the menu item exists with every window closed.
    @State private var exporter = ExportEverythingModel()

    /// Starts the log, then builds the session, then starts the updater.
    ///
    /// The log comes first so that everything after it, the session included,
    /// can write to it; that is why `session` and `surfaces` are built here
    /// rather than in their declarations, which would run before this body.
    ///
    /// The updater:
    /// ``SoftwareUpdate/controller`` is a lazy `static let`, so nothing exists
    /// until something reads it — and the only other reader is a menu item's
    /// action closure, which runs when a user clicks. Left at that,
    /// `SUEnableAutomaticChecks` would be a setting nothing acts on: no
    /// background check is ever scheduled for a user who never opens the menu,
    /// which is most of them. Touching it here starts Sparkle at launch, which
    /// is where Sparkle expects to be started.
    ///
    /// On a build with no `SUPublicEDKey` this is still the right call and
    /// still does nothing: the property evaluates to `nil` and no updater is
    /// created. See ADR-0038.
    init() {
        AppLogging.start()
        let session = SessionModel.standard()
        let surfaces = AppSurfaces(widgets: .appGroup())
        _session = State(initialValue: session)
        _surfaces = State(initialValue: surfaces)
        // Before launch finishes, which is when the press that launched the
        // app is delivered.
        surfaces.receiveNotifications(for: session)
        _ = SoftwareUpdate.controller
    }

    var body: some Scene {
        WindowGroup(L10n.Common.productName, id: SunriseWindow.main.rawValue) {
            RootView(session: session, surfaces: surfaces)
                .frame(minWidth: 720, minHeight: 480)
                .modifier(ExportEverythingSheetHost(exporter: exporter))
                #if DEBUG
                .modifier(UITestSecondWindow())
                #endif
        }
        .defaultSize(width: 1000, height: 700)

        // A snapshot opened read-only from Settings → Data, one window per
        // snapshot, over a core that locks, syncs and writes nothing.
        WindowGroup(for: SnapshotWindowRequest.self) { $request in
            if let request {
                SnapshotBrowserView(
                    request: request,
                    model: SnapshotBrowserModel { [session] in try await session.openSnapshot(request.id) }
                )
                .frame(minWidth: 640, minHeight: 420)
            }
        }
        .defaultSize(width: 820, height: 560)
        .commands {
            // The menu bar is where `docs/08-features/keyboard.md`'s
            // application-scope bindings live. Not decoration: the
            // accessibility spec forbids a shortcut with no visible
            // affordance, and a menu item is the affordance macOS already has
            // — it works with no window open, it is readable by VoiceOver, and
            // the system's own Keyboard settings can rebind it.
            CommandGroup(replacing: .newItem) {
                NewMenuItems(surfaces: surfaces)
            }
            // RFC 5545 interchange, in the place macOS puts interchange.
            // `docs/07-clients/parity-matrix.md` marks iCal import/export a
            // macOS MUST, and a seam with no menu item is a feature nobody
            // can reach.
            CommandGroup(replacing: .importExport) {
                IcalMenuItems(surfaces: surfaces)
                // The whole vault, decrypted, in the open format of
                // `docs/04-storage/export-format.md`.
                ExportEverythingMenuItem(surfaces: surfaces, exporter: exporter)
            }
            CommandGroup(after: .importExport) {
                Divider()
                PrintMenuItems(surfaces: surfaces)
            }
            CommandGroup(after: .appInfo) {
                // Directly under About, which is where every Mac user already
                // looks for it. ADR-0038; on a build with no update-signing
                // public key both items are disabled and say why.
                SoftwareUpdateMenuItems()
                Divider()
                AppMenuItems(surfaces: surfaces)
            }
            // Settings is a sheet on the window, which is what it is about,
            // so its menu item opens one as every other command does.
            CommandGroup(replacing: .appSettings) {
                ForEach(KeyMenu.settings.actions, id: \.self) { action in
                    CommandMenuItem(surfaces: surfaces, action: action)
                }
            }
            CommandGroup(after: .toolbar) {
                GoMenuItems(surfaces: surfaces)
            }
            CommandGroup(after: .help) {
                HelpMenuItems(surfaces: surfaces)
            }
        }

        MenuBarExtra {
            MenuBarScene(surfaces: surfaces)
        } label: {
            MenuBarLabel(surfaces: surfaces)
        }
        .menuBarExtraStyle(.window)
    }
}

/// The app's windows, by id.
enum SunriseWindow: String {
    case main
}

/// The windows that show a vault, which are the ones a command or a link can
/// be granted in.
///
/// They say so themselves (``IsVaultWindow``). A window that can merely become
/// main may be a snapshot's, or the About panel, and none of those takes what
/// ``AppSurfaces/requests`` holds.
@MainActor
final class VaultWindows {
    private let all = NSHashTable<NSWindow>.weakObjects()
    /// The ones that have closed. Any other that is not visible is minimized,
    /// or was made as the app launched and is not on screen yet: a
    /// notification tapped at launch must not open a second beside it.
    private let closed = NSHashTable<NSWindow>.weakObjects()
    /// Opens another, for a caller outside every view. Set by each window as
    /// it appears, and it outlives them.
    var openAnother: (() -> Void)?

    func add(_ window: NSWindow) {
        all.add(window)
        closed.remove(window)
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(windowWillClose),
            name: NSWindow.willCloseNotification,
            object: window
        )
    }

    @objc private func windowWillClose(_ notification: Notification) {
        if let window = notification.object as? NSWindow { closed.add(window) }
    }

    /// Bring the one nearest the front forward, or return `false` when every
    /// one is closed.
    @discardableResult
    func bringForward() -> Bool {
        let frontFirst = NSApplication.shared.windowsFrontFirst.filter(all.contains) + all.allObjects
        guard let window = frontFirst.first(where: \.isVisible)
            ?? frontFirst.first(where: { !closed.contains($0) }) else { return false }
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
        return true
    }
}

extension NSApplication {
    /// The windows on screen, from the front to the back, on every Space.
    /// While another app is full screen, `orderedWindows` does not follow them.
    var windowsFrontFirst: [NSWindow] {
        let numbers = NSWindow.windowNumbers(options: .allSpaces) ?? []
        return numbers.compactMap { window(withWindowNumber: $0.intValue) }
    }
}

/// Counts the window this is in among the ``VaultWindows``.
struct IsVaultWindow: ViewModifier {
    let windows: VaultWindows
    @Environment(\.openWindow) private var openWindow

    func body(content: Content) -> some View {
        content
            .background(Finder(windows: windows))
            .onAppear { windows.openAnother = { openWindow(id: SunriseWindow.main.rawValue) } }
    }

    private struct Finder: NSViewRepresentable {
        let windows: VaultWindows

        func makeNSView(context _: Context) -> FinderView { FinderView(windows: windows) }
        func updateNSView(_: FinderView, context _: Context) {}
    }

    private final class FinderView: NSView {
        private let windows: VaultWindows

        init(windows: VaultWindows) {
            self.windows = windows
            super.init(frame: .zero)
        }

        @available(*, unavailable)
        required init?(coder _: NSCoder) { nil }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if let window { windows.add(window) }
        }
    }
}

extension OpenWindowAction {
    /// Bring a vault window forward, opening one only when there is none.
    ///
    /// What every menu command that needs a window means by "open a window if
    /// there is none". Not `openWindow(id:)` on its own: on a `WindowGroup`
    /// that opens a *new* window on every call, so each such command opened
    /// another window beside the one already there. File → Export
    /// Everything… left two, both showing its sheet (#1353).
    @MainActor
    func showMainWindow(among windows: VaultWindows) {
        NSApplication.shared.activate()
        if !windows.bringForward() { callAsFunction(id: SunriseWindow.main.rawValue) }
    }
}

#if DEBUG
/// Under `-sunrise-ui-test-second-window`, beside a scratch vault, the first
/// window opens a second as it appears, so a test can check what shows in one
/// window and not the other (#1353). The app has no New Window command for a
/// test to choose instead.
private struct UITestSecondWindow: ViewModifier {
    @Environment(\.openWindow) private var openWindow
    @MainActor private static var opened = false

    private static var requested: Bool {
        let arguments = ProcessInfo.processInfo.arguments
        return UITestHarness.scratchVault(arguments: arguments) != nil
            && arguments.contains("-sunrise-ui-test-second-window")
    }

    func body(content: Content) -> some View {
        content.task {
            guard Self.requested, !Self.opened else { return }
            Self.opened = true
            openWindow(id: SunriseWindow.main.rawValue)
        }
    }
}
#endif
