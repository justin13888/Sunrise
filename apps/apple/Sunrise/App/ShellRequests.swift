import SwiftUI

/// Something asked of the window from outside it: a menu item, a key command
/// or a link. ``AppSurfaces`` exists in scenes that have no window at all, so
/// it leaves the request here and a window that can grant it takes it.
enum ShellRequest: Equatable {
    /// A key or a menu item.
    case command(AppAction)
    /// A screen, and the thing to show on it. One request, because a task
    /// revealed on any other screen than its own is the wrong answer; see
    /// ``DeepLink/reveal``.
    case destination(Destination, reveal: EntityRef?)
    /// Settings, the triage queue or Here Now, over whatever is on screen.
    case sheet(DeepLink.Sheet)
}

/// What the shell has been asked and has not done yet, first in, first out.
///
/// Taken, not read: ``take()`` removes what it returns, so one window runs
/// each request however many are open, and the same request made again is a
/// new one.
struct ShellRequests: Equatable {
    /// Asked of the open vault, waiting for a window to take them.
    private(set) var waiting: [ShellRequest] = []
    /// Links that arrived with no vault open, waiting for one.
    private(set) var heldLinks: [DeepLink] = []
    /// Texts capture links brought, waiting for the open vault's capture field.
    private(set) var captureTexts: [String] = []
    /// How many were ever posted. Without it, taking a request and making the
    /// same one again before the window looks is no change to observe, and
    /// that key goes dead (#1536).
    private var posted = 0

    /// Ask for `request`. A command is run once per press; a screen or sheet
    /// already waiting is not asked for twice: showing it once is the answer.
    mutating func post(_ request: ShellRequest) {
        if case .command = request {} else if waiting.contains(request) { return }
        waiting.append(request)
        posted += 1
    }

    /// The oldest request, for the caller alone.
    mutating func take() -> ShellRequest? {
        waiting.isEmpty ? nil : waiting.removeFirst()
    }

    /// Keep `link` until a vault opens; one already held is enough.
    mutating func hold(_ link: DeepLink) {
        if !heldLinks.contains(link) { heldLinks.append(link) }
    }

    /// Every held link, oldest first, for the vault that just opened.
    mutating func takeHeldLinks() -> [DeepLink] {
        defer { heldLinks = [] }
        return heldLinks
    }

    /// Keep `text` until the capture field is free; one already waiting is
    /// enough.
    mutating func queue(captureText text: String) {
        if !captureTexts.contains(text) { captureTexts.append(text) }
    }

    /// The oldest text, for the field alone.
    mutating func takeCaptureText() -> String? {
        captureTexts.isEmpty ? nil : captureTexts.removeFirst()
    }

    /// The vault these were asked of has closed. Held links were asked of
    /// none, and stay. So does a link's text nobody has added or dismissed,
    /// which was for no vault in particular: `unsent` is the one in the field.
    mutating func vaultClosed(unsent: String? = nil) {
        waiting = []
        let texts = [unsent].compactMap(\.self).filter { !$0.trimmed.isEmpty } + captureTexts
        captureTexts = []
        texts.forEach { hold(.capture(text: $0)) }
    }
}

extension DeepLink {
    /// What this link asks of a window. `nil` for one that is only an
    /// operation, such as completing a task.
    var request: ShellRequest? {
        if let sheet { return .sheet(sheet) }
        return destination.map { .destination($0, reveal: reveal) }
    }
}

extension AppSurfaces {
    /// Ask the window to run a key's or a menu item's action.
    ///
    /// Dropped with no vault open, never held: a ⌘Z that ran by itself after
    /// an unlock would be a surprise. "No vault" is not "no window": a Mac
    /// keeps its vault with every window closed, and the request then waits
    /// for the one the menu item opens.
    func request(_ action: AppAction) {
        guard vault != nil else {
            Platform.refusalFeedback()
            return
        }
        requests.post(.command(action))
    }

    /// Follow `link` for a menu item. A command that happens to be written as
    /// a link, so it is dropped where ``open(_:raisingAWindow:)`` would hold.
    func request(_ link: DeepLink) {
        guard vault != nil else {
            Platform.refusalFeedback()
            return
        }
        open(link)
    }

    /// Follow a URL the system handed to a window.
    ///
    /// The window the system chose may not be the one in front: on a Mac that
    /// can be a snapshot's, which grants nothing, so a vault window comes
    /// forward. It never opens one, because the system already has.
    func follow(_ url: URL) {
        guard let link = DeepLink(url: url) else { return }
        open(link)
        #if os(macOS)
        if link.request != nil { windows.bringForward() }
        #endif
    }

    /// Run a link's own write, after every one asked for before it.
    ///
    /// One at a time, because each reads before it writes: two focus links in
    /// one breath would both see no session running and start two. Dropped if
    /// the vault it was asked of has closed by its turn.
    func write(_ run: @escaping @MainActor (AppSurfaces) async -> Void) {
        let (before, asked) = (linkWrites, vault)
        linkWrites = _Concurrency.Task { [weak self] in
            await before?.value
            guard let self, vault === asked else { return }
            await run(self)
        }
    }

    /// Act on every link that arrived before this vault opened. Called at the
    /// end of `attach(bridge:)`, once there is something to act on them.
    ///
    /// Nothing here checks which vault opened. The task a link completes,
    /// snoozes or focuses is named by an id only its own vault holds, and the
    /// core refuses the write in any other.
    func openHeldLinks() {
        for link in requests.takeHeldLinks() { open(link) }
    }
}

extension SessionModel {
    /// Whether the recovery-code or restore sheet is over the shell. Nothing
    /// asked of the shell may run behind it, where nobody would see it, and
    /// a second sheet cannot be put up over it.
    var coversTheShell: Bool {
        recoveryCeremony != nil || restoration.model != nil
    }
}

/// Runs the open vault's ``ShellRequests`` in this window, on both platforms.
///
/// It looks as it appears and not only when something changes: a request made
/// before the window existed is a change nobody was there to see.
struct RunsShellRequests: ViewModifier {
    let bridge: CoreBridge
    let session: SessionModel
    let surfaces: AppSurfaces
    let run: (ShellRequest) -> Void

    #if os(macOS)
    /// The window in front, which is the one the user is asking.
    @Environment(\.appearsActive) private var isInFront
    #else
    private let isInFront = true
    #endif

    private struct Turn: Equatable {
        let requests: ShellRequests
        let isReady: Bool
    }

    /// Not while the surfaces still hold another vault: between a switch and
    /// the new vault's `attach`, what waits was asked of the old one.
    private var isReady: Bool {
        isInFront && !session.coversTheShell && surfaces.vault === bridge
    }

    func body(content: Content) -> some View {
        content.onChange(of: Turn(requests: surfaces.requests, isReady: isReady), initial: true) { _, turn in
            guard turn.isReady else { return }
            while let request = surfaces.requests.take() { run(request) }
        }
        .onChange(of: session.coversTheShell) { _, isCovered in
            if !isCovered { surfaces.showCaptureField() }
        }
    }
}
