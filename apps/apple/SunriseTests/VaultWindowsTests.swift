#if os(macOS)
import SwiftUI
import Testing

@testable import Sunrise

/// Which of the Mac's windows a request is brought to.
@MainActor
struct VaultWindowsTests: ShellTesting {
    /// A snapshot's window can be the main one and grants nothing, so what
    /// needs a window brings the vault's forward over it.
    @Test
    func aSnapshotWindowInFrontIsNotAVaultWindow() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        surfaces.attach(bridge: vault.bridge)
        let session = SessionModel(
            location: VaultLocation(directory: URL.temporaryDirectory.appending(path: "none-\(UUID())")),
            rootStore: StubRootStore(),
            appVersion: "test",
            account: AccountModel(store: StubCredentialStore())
        )
        let root = window(showing: RootView(session: session, surfaces: surfaces))
        #expect(try await eventually { surfaces.windows.openAnother != nil })
        let snapshot = window(showing: Text(verbatim: "A snapshot"))
        #expect(snapshot.canBecomeMain)
        #expect(await OwnWindows.comesInFront(snapshot, of: root))

        surfaces.follow(try #require(URL(string: "sunrise://triage")))
        #expect(await OwnWindows.comesInFront(root, of: snapshot), "a link")

        snapshot.makeKeyAndOrderFront(nil)
        #expect(await OwnWindows.comesInFront(snapshot, of: root))
        #expect(surfaces.windows.bringForward(), "a menu item")
        #expect(await OwnWindows.comesInFront(root, of: snapshot))

        root.contentView = nil
        root.close()
        snapshot.close()
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    /// Of two vault windows the one used last comes forward, whichever was made
    /// first. While a full-screen app is in front, `orderedWindows` does not
    /// tell which that is (#1626): here it keeps the order they were made in.
    @Test
    func theVaultWindowUsedLastComesForward() async throws {
        let windows = VaultWindows()
        let both = ["First", "Second"].map { window(showing: Text(verbatim: $0)) }
        both.forEach(windows.add)
        let stale: @convention(block) (NSApplication) -> [NSWindow] = { _ in both }
        let method = try #require(
            class_getInstanceMethod(NSApplication.self, #selector(getter: NSApplication.orderedWindows))
        )
        let real = method_setImplementation(method, imp_implementationWithBlock(stale))
        defer { method_setImplementation(method, real) }
        let snapshot = window(showing: Text(verbatim: "A snapshot"))
        for (used, other) in [(both[0], both[1]), (both[1], both[0])] {
            used.makeKeyAndOrderFront(nil)
            snapshot.makeKeyAndOrderFront(nil)
            #expect(await OwnWindows.comesInFront(used, of: other))
            #expect(await OwnWindows.comesInFront(snapshot, of: used))
            #expect(windows.bringForward())
            #expect(await OwnWindows.comesInFront(used, of: snapshot), "\(used.windowNumber)")
            #expect(await OwnWindows.comesInFront(snapshot, of: other), "\(other.windowNumber)")
        }
        (both + [snapshot]).forEach { $0.close() }
    }

    /// With only a snapshot's window open a tap opens a vault window, and what
    /// it asked for is asked once.
    @Test
    func aTapWithNoVaultWindowOpensOneAndRunsOnce() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        surfaces.attach(bridge: vault.bridge)
        var opened = 0
        surfaces.windows.openAnother = { opened += 1 }
        let snapshot = window(showing: Text(verbatim: "A snapshot"))

        #expect(!surfaces.windows.bringForward())
        surfaces.open(.triage, raisingAWindow: true)

        #expect(opened == 1)
        #expect(surfaces.requests.waiting == [.sheet(.triage)])
        snapshot.close()
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    private func window(showing content: some View) -> NSWindow {
        let frame = CGRect(x: 0, y: 0, width: 400, height: 300)
        let window = NSWindow(contentRect: frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: content)
        window.makeKeyAndOrderFront(nil)
        return window
    }
}
#endif
