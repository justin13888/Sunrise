import SwiftUI
import UniformTypeIdentifiers

// The long-lived modifiers ``VaultTabs`` hangs on its tab view.
//
// They live in a file of their own rather than beside the shell for one
// reason: `body` cannot be type-checked with any of them written inline, which
// is why they are modifiers at all, and with all four of them in it the shell
// was past the length this project lints for. Nested in ``VaultTabs`` rather
// than left at file scope, because names this general — `Routing`, `Lifecycle`
// — belong to the shell that uses them and not to a module the Mac's sources
// share.
extension VaultTabs {
    /// Every route into the app, delivered to the shell.
    ///
    /// A `sunrise://` link, a tapped reminder, an App Intent, the Control Center
    /// control and the widget all leave a ``ShellRequest`` on the shared
    /// ``AppSurfaces``; the macOS window takes the same ones into its sidebar
    /// selection. Split into a modifier because `body` could not be
    /// type-checked with it inline.
    struct Routing: ViewModifier {
        let bridge: CoreBridge
        let session: SessionModel
        let surfaces: AppSurfaces
        /// The queue a `sunrise://triage` link opens and the day's plan a
        /// `sunrise://plan` one does, presented here as the Mac presents them.
        let models: VaultModels
        let show: (Destination) -> Void
        let reveal: (EntityRef) -> Void
        let perform: (AppAction) -> Void
        let showSettings: () -> Void

        @Environment(RowKeyboard.self) private var keyboard: RowKeyboard?
        @State private var showingTriage = false
        @State private var showingPlaces = false
        @State private var showingPlan = false

        func body(content: Content) -> some View {
            content
                .modifier(RunsShellRequests(bridge: bridge, session: session, surfaces: surfaces, run: run))
                .sheet(isPresented: $showingTriage) {
                    TriageSheet(model: models.triage, preferences: surfaces.keyboard)
                }
                .sheet(isPresented: $showingPlan) { PlanDaySheet(model: models.planDay) }
                // "Here now" and the places, from `place_arrival` or the
                // overflow menu.
                .sheet(isPresented: $showingPlaces) {
                    if let vault = surfaces.vault {
                        HereNowSheet(bridge: vault, monitor: surfaces.places)
                    }
                }
                .onChange(of: surfaces.notifications.policy) {
                    Task { await surfaces.reminders?.reconcile() }
                }
        }

        private func run(_ request: ShellRequest) {
            switch request {
            case let .command(action):
                guard keyboard?.runs(action) != false else { return }
                perform(action)
            case let .destination(destination, entity):
                show(destination)
                if let entity { reveal(entity) }
            // A sync or security notification asks for Settings, where sync
            // status, the devices and the recovery code live.
            case .sheet(.settings): showSettings()
            case .sheet(.triage): showingTriage = true
            case .sheet(.places): showingPlaces = true
            case .sheet(.planMyDay): showingPlan = true
            }
        }
    }

    /// The long-lived work an open vault starts: sync, the undo feed and the
    /// saved-view list. The same set the macOS window starts,
    /// and for the same reasons.
    struct Lifecycle: ViewModifier {
        let bridge: CoreBridge
        let session: SessionModel
        let models: VaultModels
        let surfaces: AppSurfaces
        @Binding var deviceID: String
        let startSync: () async -> Void

        func body(content: Content) -> some View {
            content
                .task {
                    deviceID = await bridge.deviceId()
                    // The session's one account — see the macOS twin (#276).
                    models.account.restoreIfUnread()
                    await startSync()
                    // Renews the session for as long as the vault is open;
                    // after `restoreIfUnread()` so its first look sees the
                    // restored token. The session owns it, as on the Mac (#307).
                    session.renewSessionWhileOpen()
                }
                .task { await models.sync.poll(from: bridge) }
                // The sync warnings and the read-only state, as on the Mac
                // (ADR-0083 §4, ADR-0045 §8). The second is followed
                // from the change feed, shown above every tab, and handed to
                // the edit actions it disables.
                .task { await models.editGate.follow(bridge) }
                .modifier(BannersOver(models: models))
                .modifier(ShiftSurfaces(models: models, surfaces: surfaces) { surfaces.open(.entity($0)) })
                .environment(\.editGate, models.editGate)
                .environment(\.attachReports, models.attachReports)
                .following(models.time)
                .task { await models.undo.follow() }
                .task { await models.savedViews.load() }
                // "Not actionable here" follows presence, as on the Mac (#1349).
                .modifier(PresenceRefresh(models: models, monitor: surfaces.places))
                // The focus Live Activity follows the running session, and
                // whatever the share extension left waiting is filed into the
                // Inbox now that a vault is open (`mobile-ios.md` §Live
                // Activities, §Sharing extension).
                .task { await FocusLiveActivity.follow(bridge) }
                // This shell is replaced only when the session leaves
                // `.unlocked` — backgrounding does not — so this is the vault
                // closing, and its title comes off the Lock Screen with it.
                .onDisappear { Task { await FocusLiveActivity.endAll() } }
                .task { await ShareInbox.shared.file(into: bridge) }
                // A Focus turning on or off re-scopes Today at once, rather
                // than at its next change batch. The reminder schedule is the
                // filter intent's to re-plan (`BackgroundHost.focusFilterChanged`),
                // because it has to happen with no window open too.
                .onChange(of: FocusFilterStore.shared.streams) {
                    Task { await models.list.refresh() }
                }
                .onChange(of: models.settings.relayURL) { Task { await startSync() } }
                .onChange(of: models.account.accessToken) { _, token in
                    Task {
                        await bridge.setSyncCredential(token)
                        // A first sign-in is the first moment the push token
                        // has an account to be filed under.
                        await BackgroundHost.shared.uploadPushToken()
                    }
                }
        }
    }

    /// Saved views and iCalendar.
    ///
    /// Both are shared, both compile into this product, and until this modifier
    /// neither had an iOS caller: `SavedViewsMenu` was instantiated only at
    /// `macOS/VaultWindow.swift:89` and `IcalSurfaces` applied only at `:141`, so
    /// a saved view made on the Mac synced to the phone and was unreachable there.
    /// `docs/07-clients/parity-matrix.md` graded both **unmet** for that reason.
    ///
    /// A modifier rather than four things inline for the same reason ``Routing``
    /// is one: `body` stops type-checking.
    struct LibrarySurfaces: ViewModifier {
        let surfaces: AppSurfaces
        @Binding var savingView: Destination?
        @Binding var newViewName: String
        @Binding var importingIcal: Bool
        @Binding var exportingIcal: IcalDocument?
        let save: (String, Destination) async -> Void

        func body(content: Content) -> some View {
            content
                .modifier(IcalSurfaces(model: surfaces.ical))
                .sheet(item: $savingView) { destination in
                    SaveViewSheet(name: $newViewName, summary: destination.title) {
                        await save(newViewName, destination)
                        newViewName = ""
                    }
                    // Top, not centre, for the reason ``QuickCaptureView``
                    // gives: a `VStack` handed more height than it needs
                    // centres itself in the detent.
                    .frame(maxHeight: .infinity, alignment: .top)
                    // A name and two buttons, so the sheet asks for the height a
                    // name and two buttons need. The Mac's counterpart is a 360
                    // point panel; the phone's equivalent of that number is a
                    // detent, not a width.
                    .presentationDetents([.height(300), .medium])
                }
                .fileImporter(
                    isPresented: $importingIcal,
                    allowedContentTypes: IcalFiles.documentTypes
                ) { result in
                    guard case let .success(url) = result else { return }
                    Task {
                        // A picked document is security-scoped on iOS and the
                        // scope has to be open across the read. `IcalFiles.read`
                        // opens the file itself, and it runs before the first
                        // suspension inside `importIcal(from:)`, but the scope is
                        // held for the whole call rather than resting on that.
                        let scoped = url.startAccessingSecurityScopedResource()
                        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                        await surfaces.importIcal(from: url)
                    }
                }
                .fileExporter(
                    isPresented: Binding(
                        get: { exportingIcal != nil },
                        set: { if !$0 { exportingIcal = nil } }
                    ),
                    document: exportingIcal,
                    contentType: IcalDocument.contentType,
                    defaultFilename: exportingIcal?.filename
                ) { _ in exportingIcal = nil }
        }
    }

    /// The capture sheet.
    ///
    /// iOS's answer to the Mac's borderless panel: `AppSurfaces.openQuickCapture`
    /// sets a flag here rather than presenting a window, because a sheet can only
    /// be presented by a view that is already on screen. `.presentationDetents`
    /// keeps it to the height a single field needs — a full-screen sheet for one
    /// line of text is the thing that makes quick capture stop feeling quick.
    ///
    /// It waits for the recovery-code and restore sheets, which are over the
    /// whole window: a capture link held until the first vault was made asks
    /// for this sheet at the moment that vault's recovery code goes up.
    struct CaptureSheet: ViewModifier {
        let session: SessionModel
        let surfaces: AppSurfaces

        func body(content: Content) -> some View {
            content.sheet(
                isPresented: Binding(
                    get: { surfaces.isCapturing && !session.coversTheShell },
                    set: { if !$0 { surfaces.captureDismissed() } }
                ),
                onDismiss: surfaces.openNextCapture
            ) {
                if let capture = surfaces.capture {
                    QuickCaptureView(
                        model: capture,
                        commit: { try await surfaces.commitCapture($0) },
                        dismiss: { surfaces.captureDismissed() }
                    )
                    // `.medium` beside the fixed height, not instead of it. The
                    // small detent is the point — a full-screen sheet for one line
                    // of text is what makes quick capture stop feeling quick — but
                    // the content grows: one label per token the parser could not
                    // place, and enough of those would push Add, the sheet's only
                    // commit control, past a height nothing can scroll.
                    .presentationDetents([.height(280), .medium])
                    .presentationDragIndicator(.visible)
                }
            }
        }
    }
}

extension View {
    /// The calendar's per-date hours, as on the Mac's toolbar. Beside the
    /// title rather than with Capture, which stays the one primary action.
    func dateHoursMenu(_ models: VaultModels) -> some View {
        toolbar {
            ToolbarItem(placement: .topBarLeading) {
                DateOverrideMenu(schedule: models.time.schedule, calendar: models.calendar)
            }
        }
    }
}

/// What the vault has to say, over every tab.
///
/// In a stack with the tabs and not an inset of them: a tab view hands an
/// inset to what its screens scroll and not to their navigation bars, which
/// the banners then cover with every button in them (#1603).
private struct BannersOver: ViewModifier {
    let models: VaultModels

    func body(content: Content) -> some View {
        VStack(spacing: 0) {
            SyncWarningBanner(presentation: models.sync.presentation)
            ReadOnlyBanner(model: models.editGate)
            ShiftMark(model: models.shifts)
            ShiftNotes(model: models.shifts)
            if let shortfall = models.undo.shortfall {
                NoteBanner(text: shortfall) { models.undo.dismissLastAction() }
                    .background(.bar)
            }
            if let report = models.attachReports.unseen {
                NoteBanner(text: report) { models.attachReports.dismissUnseen() }
                    .background(.bar)
            }
            if let error = models.time.schedule.errorMessage {
                NoteBanner(text: error) { models.time.schedule.dismissError() }
            }
            content
        }
    }
}
