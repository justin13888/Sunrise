import SwiftUI
import Testing

@testable import Sunrise

/// What a key, a menu item or a link asks of the shell, and when it is run:
/// against real vaults and the platform's real shell, because every bug here
/// was in the hand-over between the two.
@MainActor
struct ShellRequestsTests {
    // MARK: - Before a vault is open

    /// The issue's own sequence (#1536): a key pressed while the vault is
    /// closed runs nothing when it opens, and the same key works afterwards.
    @Test
    func aKeyPressedBeforeTheVaultOpensIsDroppedAndStillWorksAfter() async throws {
        let vault = try await TestVault()
        try await capture(["One", "Two"], in: vault.bridge)
        let surfaces = AppSurfaces()

        surfaces.request(.undo)
        surfaces.attach(bridge: vault.bridge)
        let window = HostedShell(bridge: vault.bridge, surfaces: surfaces)
        try await settle()
        #expect(try await inbox(vault.bridge) == ["One", "Two"], "nothing undoes itself after an unlock")

        surfaces.request(.undo)
        #expect(try await eventually { try await inbox(vault.bridge) == ["One"] })

        window.close()
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    @Test
    func aCompleteLinkWaitsForTheVault() async throws {
        let vault = try await TestVault()
        let task = try await SystemSurfaceFixture.task("Renew passport", in: vault.bridge)
        let surfaces = AppSurfaces()

        surfaces.open(.task(task, .complete))
        surfaces.attach(bridge: vault.bridge)
        #expect(try await eventually {
            try await SystemSurfaceFixture.read(task, in: vault.bridge).state == .done
        })

        surfaces.detach()
        await vault.bridge.shutdown()
    }

    @Test
    func aSnoozeLinkWaitsForTheVaultAndCountsFromThen() async throws {
        let vault = try await TestVault()
        let task = try await SystemSurfaceFixture.task("Renew passport", in: vault.bridge)
        let surfaces = AppSurfaces()

        surfaces.open(.task(task, .snooze(.oneHour)))
        try await settle()
        let opened = await vault.bridge.nowMs()
        surfaces.attach(bridge: vault.bridge)

        #expect(try await eventually {
            try await SystemSurfaceFixture.read(task, in: vault.bridge).scheduledAt != nil
        })
        let planned = try #require(try await SystemSurfaceFixture.read(task, in: vault.bridge).scheduledAt)
        #expect(timeValueMs(value: planned, tz: TimeZone.current.identifier) >= Int64(opened) + 3_600_000)

        surfaces.detach()
        await vault.bridge.shutdown()
    }

    @Test
    func aFocusLinkWaitsForTheVault() async throws {
        let vault = try await TestVault()
        let task = try await SystemSurfaceFixture.task("Write the report", in: vault.bridge)
        let surfaces = AppSurfaces()

        surfaces.open(.focus(task))
        try await settle()
        surfaces.attach(bridge: vault.bridge)

        #expect(try await eventually {
            try await FocusSessions.running(in: vault.bridge)?.start.taskId == task
        })
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    @Test
    func aCaptureLinkWaitsForTheVault() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces()

        surfaces.open(.capture(text: "Buy milk"))
        surfaces.attach(bridge: vault.bridge)

        #expect(surfaces.capture?.text == "Buy milk")
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    // MARK: - An open vault, and windows

    /// A Mac with every window closed: the menu asks first and the window is
    /// built after.
    @Test
    func aCommandAskedForBeforeTheWindowExistsRunsInIt() async throws {
        let vault = try await TestVault()
        try await capture(["One", "Two"], in: vault.bridge)
        let surfaces = AppSurfaces()
        surfaces.attach(bridge: vault.bridge)

        surfaces.request(.undo)
        let window = HostedShell(bridge: vault.bridge, surfaces: surfaces)

        #expect(try await eventually { try await inbox(vault.bridge) == ["One"] })
        window.close()
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    #if os(macOS)
    /// Two windows, one ⌘Z: one undo.
    @Test
    func aCommandIsRunByOneWindowOnly() async throws {
        let vault = try await TestVault()
        try await capture(["One", "Two", "Three"], in: vault.bridge)
        let surfaces = AppSurfaces()
        surfaces.attach(bridge: vault.bridge)
        let windows = (0..<2).map { _ in HostedShell(bridge: vault.bridge, surfaces: surfaces) }
        try await settle()

        surfaces.request(.undo)
        _ = try await eventually { try await inbox(vault.bridge).count < 3 }
        try await settle()

        #expect(try await inbox(vault.bridge) == ["One", "Two"])
        windows.forEach { $0.close() }
        surfaces.detach()
        await vault.bridge.shutdown()
    }
    #endif

    #if os(macOS)
    /// The window behind leaves a request alone, and runs it once it is the
    /// one in front.
    @Test
    func aWindowBehindLeavesTheCommandForTheOneInFront() async throws {
        let vault = try await TestVault()
        try await capture(["One", "Two"], in: vault.bridge)
        let surfaces = AppSurfaces()
        surfaces.attach(bridge: vault.bridge)
        let behind = HostedShell(bridge: vault.bridge, surfaces: surfaces, inFront: false)

        surfaces.request(.undo)
        try await settle()
        #expect(surfaces.requests.waiting == [.command(.undo)])

        behind.bringForward()
        #expect(try await eventually { try await inbox(vault.bridge) == ["One"] })
        behind.close()
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    /// ⌘N with every window closed opens one with the keyboard in its field.
    @Test
    func aCaptureCommandPutsTheKeyboardInANewWindowsField() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces()
        surfaces.attach(bridge: vault.bridge)

        surfaces.request(.quickCapture)
        let window = HostedShell(bridge: vault.bridge, surfaces: surfaces)

        #expect(try await eventually { window.isEditingText })
        window.close()
        surfaces.detach()
        await vault.bridge.shutdown()
    }
    #endif

    /// Nothing runs behind the recovery-code sheet, which the first vault
    /// opens under; it runs when that sheet goes.
    @Test
    func aRequestWaitsForTheRecoveryCodeSheet() async throws {
        let directory = URL.temporaryDirectory.appending(path: "sunrise-tests-\(UUID())")
        let session = SessionModel(
            location: VaultLocation(directory: directory),
            rootStore: StubRootStore(),
            appVersion: "test",
            account: AccountModel(store: StubCredentialStore())
        )
        await session.start()
        await session.createVault()
        let bridge = try #require(session.bridge)
        #expect(session.coversTheShell, "a new vault shows its recovery code first")
        try await capture(["One", "Two"], in: bridge)
        let surfaces = AppSurfaces()
        surfaces.attach(bridge: bridge)
        let window = HostedShell(bridge: bridge, surfaces: surfaces, session: session)

        surfaces.request(.undo)
        try await settle()
        #expect(try await inbox(bridge) == ["One", "Two"])

        session.endRecoveryCeremony()
        #expect(try await eventually { try await inbox(bridge) == ["One"] })
        window.close()
        surfaces.detach()
        await session.lock()
        try? FileManager.default.removeItem(at: directory)
    }

    // MARK: - The queue

    /// Two vaults share no task id, so a link held for one does nothing in
    /// another, and is spent.
    @Test
    func aHeldLinkDoesNothingInAVaultThatIsNotItsOwn() async throws {
        let meant = try await TestVault()
        let task = try await SystemSurfaceFixture.task("Renew passport", in: meant.bridge)
        let other = try await TestVault()
        let bystander = try await SystemSurfaceFixture.task("Water the plants", in: other.bridge)
        let surfaces = AppSurfaces()

        surfaces.open(.task(task, .complete))
        surfaces.open(.task(task, .snooze(.tomorrow)))
        surfaces.open(.focus(task))
        surfaces.attach(bridge: other.bridge)
        try await settle()

        let untouched = try await SystemSurfaceFixture.read(bystander, in: other.bridge)
        #expect(untouched.state != .done)
        #expect(untouched.scheduledAt == nil)
        #expect(try await FocusSessions.running(in: other.bridge) == nil)
        #expect(surfaces.requests.heldLinks.isEmpty)

        surfaces.attach(bridge: meant.bridge)
        try await settle()
        #expect(try await SystemSurfaceFixture.read(task, in: meant.bridge).state != .done, "spent, not kept")
        surfaces.detach()
        await meant.bridge.shutdown()
        await other.bridge.shutdown()
    }

    /// A menu item is a command even where it is written as a link.
    @Test
    func nothingAMenuAsksForIsKeptWithNoVault() {
        let surfaces = AppSurfaces()

        surfaces.request(.today)
        surfaces.request(.morningSummary as DeepLink)

        #expect(surfaces.requests == ShellRequests())
    }

    /// Links wait in the order they came, once each, and are run in it.
    @Test
    func heldLinksAreRunOnceInOrder() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces()

        surfaces.open(.triage)
        surfaces.open(.morningSummary)
        surfaces.open(.triage)
        #expect(surfaces.requests.heldLinks == [.triage, .morningSummary])
        surfaces.releaseVault()
        #expect(surfaces.requests.heldLinks == [.triage, .morningSummary], "a failed unlock keeps them")

        surfaces.attach(bridge: vault.bridge)
        #expect(surfaces.requests.waiting == [.sheet(.triage), .destination(.morning, reveal: nil)])
        #expect(surfaces.requests.heldLinks.isEmpty)
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    /// A new window attaches the vault that is already open. What opened the
    /// window has to survive that; closing the vault has to end it.
    @Test
    func whatIsWaitingOutlivesANewWindowAndNotTheVault() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces()
        surfaces.attach(bridge: vault.bridge)

        surfaces.request(.undo)
        surfaces.open(.capture(text: "Buy milk"))
        surfaces.attach(bridge: vault.bridge)
        #expect(surfaces.requests.waiting == [.command(.undo)])
        #expect(surfaces.capture?.text == "Buy milk")
        #if !os(macOS)
        #expect(surfaces.isCapturing)
        #endif

        surfaces.releaseVault()
        #expect(surfaces.requests.waiting.isEmpty)
        #expect(surfaces.capture == nil)
        await vault.bridge.shutdown()
    }

    /// The same thing asked for again is something new to see, even when the
    /// first was taken in between: the key that went dead in #1536.
    @Test
    func theSameRequestAgainIsAChange() {
        var requests = ShellRequests()
        requests.post(.command(.inbox))
        let before = requests

        #expect(requests.take() == .command(.inbox))
        requests.post(.command(.inbox))

        #expect(requests != before)
        requests.post(.command(.inbox))
        #expect(requests.waiting.count == 2, "each press is run")
        requests.post(.sheet(.triage))
        requests.post(.sheet(.triage))
        #expect(requests.waiting.count == 3, "one screen delivered twice is one request")
    }

    // MARK: - Fixtures

    /// Capture `titles` as the app does, so each is one step ⌘Z takes back.
    private func capture(_ titles: [String], in bridge: CoreBridge) async throws {
        for title in titles {
            let draft = TaskDraftIn(
                title: title, body: nil, streamId: nil, contexts: [], priority: nil, energy: nil,
                estimatedDurationS: nil, scheduledAt: nil, dueAt: nil, schedulingConstraints: [],
                assignee: nil, reminderLeadS: nil
            )
            _ = try await bridge.submitUndoable(.createTask(draft: draft), label: title)
        }
    }

    private func inbox(_ bridge: CoreBridge) async throws -> [String] {
        let titles = try await SystemSurfaceFixture.inbox(bridge).map(\.title)
        return ["One", "Two", "Three"].filter(titles.contains)
    }

    private func eventually(_ holds: () async throws -> Bool) async throws -> Bool {
        for _ in 0..<200 {
            if try await holds() { return true }
            try await Task.sleep(for: .milliseconds(50))
        }
        return false
    }

    /// Long enough for anything already asked for to have run.
    private func settle() async throws { try await Task.sleep(for: .milliseconds(700)) }
}

/// The platform's own shell on screen, as ``RootView`` builds it.
@MainActor
private struct HostedShell {
    let session: SessionModel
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
