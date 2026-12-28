import SwiftUI

/// The unlocked app.
struct VaultWindow: View {
    let bridge: CoreBridge
    /// Carried through to Settings, which is where a vault is switched and
    /// where a second Mac is handed this vault's key.
    let session: SessionModel
    let surfaces: AppSurfaces

    /// Every model this window draws, built once from the bridge.
    ///
    /// Shared with the iOS shell — see ``VaultModels``. The fifteen names
    /// below are unwrapped from it rather than declared here so that the two
    /// shells cannot drift: adding a model means adding it in one place, and
    /// both get it.
    @State private var models: VaultModels

    private var settings: AppSettings { models.settings }
    private var account: AccountModel { models.account }
    private var sync: SyncStatusModel { models.sync }
    private var browse: BrowseModel { models.browse }
    private var list: TaskListModel { models.list }
    private var capture: CaptureModel { models.capture }
    private var search: SearchModel { models.search }
    private var calendar: CalendarModel { models.calendar }
    private var daySchedule: DayScheduleModel { models.time.schedule }
    private var focus: FocusModel { models.focus }
    private var routines: RoutineModel { models.routines }
    private var review: ReviewModel { models.review }
    private var morning: MorningSummaryModel { models.morning }
    private var evening: EndOfDayPlanModel { models.evening }
    private var undo: UndoModel { models.undo }
    private var savedViews: SavedViewsModel { models.savedViews }

    @State private var savingView = false
    @State private var newViewName = ""
    @State private var selection: Destination? = .list(.todayAll)
    @State private var deviceID = ""
    @State private var showingSettings = false
    @State private var showingTriage = false
    @State private var showingPlaces = false
    @State private var showingPlan = false

    // The keyboard. One selection and one set of row sheets for the whole
    // window, shared by Today, a stream, Search and the command palette — so
    // "Schedule…" means the same thing however it was asked for, and the rows
    // it acts on are the rows the user can see highlighted.
    private var keys: KeyboardPreferences { surfaces.keyboard }
    @State private var rows = ListSelection()
    @State private var sheets = RowSheets()
    @State private var palette = CommandPaletteModel()
    @State private var showingCheatSheet = false
    @State private var creatingStream = false
    /// Off unless the first-run coachmark was ticked — see ``KeyboardTips``.
    @State private var tips = KeyboardTips()
    @FocusState private var pane: PaneFocus?
    @State private var keyboard = RowKeyboard()

    init(bridge: CoreBridge, session: SessionModel, surfaces: AppSurfaces) {
        self.bridge = bridge
        self.session = session
        self.surfaces = surfaces
        _models = State(initialValue: VaultModels(bridge: bridge, account: session.account))
    }

    var body: some View {
        NavigationSplitView {
            BrowseSidebar(model: browse, selection: $selection)
        } detail: {
            VStack(spacing: 0) {
                SyncWarningBanner(presentation: sync.presentation)
                ReadOnlyBanner(model: models.editGate)
                ShiftNotes(model: models.shifts)
                // The other half of the first-run coachmark. Dismissing turns
                // the preference off rather than hiding one instance: someone
                // who has read it once has read it.
                if tips.isEnabled {
                    NoteBanner(text: KeyboardTips.hint(keys.keymap)) { tips.isEnabled = false }
                }
                if let note = browse.undoNote {
                    NoteBanner(text: note) { browse.dismissUndoNote() }
                }
                if let note = savedViews.recallNote {
                    NoteBanner(text: note) { savedViews.dismissRecallNote() }
                }
                if let action = undo.errorMessage ?? undo.lastAction {
                    NoteBanner(text: action) { undo.dismissLastAction() }
                }
                if let report = models.attachReports.unseen {
                    NoteBanner(text: report) { models.attachReports.dismissUnseen() }
                }
                if let error = daySchedule.errorMessage {
                    NoteBanner(text: error) { daySchedule.dismissError() }
                }
                detail
            }
        }
        .toolbar {
            ToolbarItemGroup {
                UndoMenu(model: undo)
                SavedViewsMenu(
                    model: savedViews,
                    contexts: list.names,
                    recall: { selection = $0 },
                    saveCurrent: { savingView = true },
                    canSave: selection?.primary != nil
                )
            }
            ToolbarItem(placement: .status) { ShiftMark(model: models.shifts) }
            ToolbarItem(placement: .status) {
                SyncStatusView(presentation: sync.presentation)
            }
            ToolbarItem(placement: .primaryAction) {
                Button(L10n.Triage.title, systemImage: "tray.full") { showingTriage = true }
                    .help(keys.keymap.help(L10n.Triage.title, for: .triage))
                    .accessibilityIdentifier("triage.open")
            }
            ToolbarItem(placement: .primaryAction) {
                Button(L10n.Places.title, systemImage: "mappin.and.ellipse") { showingPlaces = true }
                    .help(keys.keymap.help(L10n.Places.title, for: .places))
            }
            ToolbarItem(placement: .primaryAction) {
                Button(L10n.Mac.settings, systemImage: "gearshape") { showingSettings = true }
                    .help(keys.keymap.help(L10n.Mac.settings, for: .settings))
            }
        }
        .sheet(isPresented: $showingTriage) { TriageSheet(model: models.triage, preferences: keys) }
        .sheet(isPresented: $showingPlan) { PlanDaySheet(model: models.planDay) }
        .sheet(isPresented: $showingPlaces) { HereNowSheet(bridge: bridge, monitor: surfaces.places) }
        .sheet(isPresented: $savingView) {
            SaveViewSheet(
                name: $newViewName,
                summary: selection?.title ?? L10n.Mac.todayFallback
            ) {
                guard let selection else { return }
                await savedViews.save(
                    name: newViewName,
                    destination: selection,
                    query: search.canonical,
                    contexts: currentContextNames
                )
                newViewName = ""
            }
        }
        .sheet(isPresented: $showingSettings) {
            VStack(alignment: .trailing, spacing: 0) {
                AccountView(
                    settings: settings,
                    account: account,
                    notifications: surfaces.notifications,
                    deviceID: deviceID,
                    hotkey: surfaces.hotkeyStatus,
                    authorization: surfaces.reminders?.authorization ?? .notDetermined,
                    scheduledCount: surfaces.reminders?.heldCount ?? 0,
                    signIn: signIn,
                    allowNotifications: { await surfaces.reminders?.requestAuthorization() },
                    keyboard: keys,
                    session: session,
                    devices: models.devices,
                    storage: models.storage,
                    time: models.time,
                    reminders: surfaces.reminders, snapshots: SnapshotSettings(model: models.snapshots)
                )
                Button(L10n.Action.done) { showingSettings = false }
                    .keyboardShortcut(.defaultAction)
                    .padding()
            }
        }
        // The File menu's import lands here: the report is a sheet on the
        // window, because the menu that started it lives in a scene that has
        // nowhere to put one.
        .modifier(IcalSurfaces(model: surfaces.ical))
        .modifier(ShiftSurfaces(models: models, surfaces: surfaces) { surfaces.open(.entity($0)) })
        .modifier(
            KeyboardSurfaces(
                models: models,
                sheets: sheets,
                palette: palette,
                preferences: keys,
                list: activeList,
                screen: screen,
                showingCheatSheet: $showingCheatSheet,
                creatingStream: $creatingStream,
                perform: perform,
                show: { selection = $0 },
                reveal: { surfaces.open(.entity($0)) },
                createStream: { name, edit in
                    await browse.createStream(
                        name: name,
                        color: edit.color,
                        cadence: edit.reviewCadence
                    )
                }
            )
        )
        // `?` from a view with no rows — Calendar, Focus, the two briefs. The
        // spec says "in any view", and a cheat sheet that only appeared where
        // the keys already worked would be the wrong way round.
        //
        // Refused while a field has the keyboard. A focused `TextField` should
        // consume the press before it reaches this far, but "should" is not a
        // good enough guarantee for a key that would otherwise interrupt
        // someone mid-sentence.
        .onKeyChord(
            scopes: [.window], in: keys.keymap, isLive: { pane != .capture && pane != .search },
            perform: { perform($0); return true }
        )
        .onChange(of: selection) { _, destination in
            guard case let .list(kind)? = destination else { return }
            Task { await list.show(kind) }
        }
        // Keep the File menu's two print items in step with what is on screen;
        // the menu lives in a scene that cannot see `selection`.
        .modifier(PrintMenuSync(surfaces: surfaces, destination: selection, reviewTab: review.tab))
        // A menu item, a link or a tapped notification asked for something only
        // the window can grant. The one in front takes it.
        .modifier(RunsShellRequests(bridge: bridge, session: session, surfaces: surfaces, run: run))
        // Settings that change what the OS is holding: a new quiet window, a
        // different lead time, or this Mac being turned off, which must take
        // down what is held and not merely stop adding.
        .onChange(of: surfaces.notifications.policy) {
            Task { await surfaces.reminders?.reconcile() }
        }
        .task {
            deviceID = await bridge.deviceId()
            // The session's one account: a second window or a vault switch
            // must not re-read a credential a sign-out left behind (#276).
            account.restoreIfUnread()
            await startSync()
            // After the first look, so the tick's first look sees the token.
            // The session owns the tick: closing this window, while the menu
            // bar keeps the vault and its sync open, leaves it running (#307).
            session.renewSessionWhileOpen()
        }
        .task { await sync.poll(from: bridge) }
        // A newer device can make this vault require a feature this build
        // lacks at any moment, by sync; the gate follows the change feed.
        .task { await models.editGate.follow(bridge) }
        .environment(\.editGate, models.editGate)
        .environment(\.attachReports, models.attachReports)
        .task { await undo.follow() }
        .task { await savedViews.load() }
        .following(models.time).modifier(RowKeyboardHost(keyboard: keyboard, keymap: keys.keymap))
        // "Not actionable here" follows presence, which no change batch announces (#1349).
        .modifier(PresenceRefresh(models: models, monitor: surfaces.places))
        .onChange(of: settings.relayURL) { Task { await startSync() } }
        .onChange(of: account.accessToken) { _, token in
            Task { await bridge.setSyncCredential(token) }
        }
    }

    @ViewBuilder
    private var detail: some View {
        switch selection {
        case .list:
            TaskListView(
                model: list,
                capture: capture,
                selection: rows,
                sheets: sheets,
                preferences: keys,
                escapes: escapes,
                focus: $pane
            )
        case .search:
            SearchView(
                model: search,
                savedViews: savedViews,
                selection: rows,
                sheets: sheets,
                preferences: keys,
                escapes: escapes,
                focus: $pane,
                open: openSearchHit
            )
        case .calendar:
            calendarDetail
        case .focus:
            FocusView(model: focus)
        case .routines:
            RoutinesView(model: routines)
        case .review:
            ReviewView(model: review)
        case .morning:
            MorningSummaryView(model: morning) { showingPlan = true }
        case .evening:
            EndOfDayPlanView(model: evening)
        case .none:
            ContentUnavailableView(
                L10n.Common.productName,
                systemImage: "sun.max",
                description: Text(L10n.Mac.pickSomething)
            )
        }
    }

    // MARK: - The keyboard

    /// The list the row keys act on.
    ///
    /// Search draws the same rows through the same model, so it is a task list
    /// as far as the keyboard is concerned — and `X` on a search result has to
    /// complete it, not do nothing.
    private var activeList: TaskListModel {
        if case .search = selection { return search.results }
        return list
    }

    /// What is on screen, as the keyboard sees it. Decides what the `?` sheet
    /// prints and whether the palette offers the row commands.
    private var screen: KeyScreen { KeyScreen(selection) }

    private var escapes: ListEscapes {
        ListEscapes(
            showFocus: { selection = .focus },
            openSearch: { perform(.searchInView) },
            openPalette: { perform(.commandPalette) },
            openCheatSheet: showCheatSheet
        )
    }

    /// Run an application-scope action.
    ///
    /// The one place a menu item, a `sunrise://` link and the command palette
    /// all end up, so a command cannot behave differently depending on how it
    /// was asked for. Row-scoped actions are `ListCommand`'s, not this
    /// method's — they need a list and a selection, and this has neither.
    private func perform(_ action: AppAction) {
        if navigate(action) { return }
        if present(action) { return }
        // What is left is a row action arriving from the command palette. It
        // needs the list and the selection, which `ListCommand` has and this
        // does not — and running it through the same function the key handler
        // uses is why `X` and "Mark Done" cannot mean different things.
        _ = ListCommand.perform(
            action,
            list: activeList,
            selection: rows,
            sheets: sheets,
            escapes: escapes
        )
    }

    /// The commands that put something *over* the window, plus the two that go
    /// straight to the undo stack.
    private func present(_ action: AppAction) -> Bool {
        switch action {
        case .quickCaptureGlobal: surfaces.openQuickCapture()
        case .quickCapture: openCapture()
        case .commandPalette:
            palette.present(on: screen, rows: rows, list: activeList, shifts: models.shifts)
        case .newStream: creatingStream = true
        case .cheatSheet: showCheatSheet()
        case .undo: Task { await undo.undo() }
        case .redo: Task { await undo.redo() }
        case .printView, .exportPDF: PrintCommand.run(action, document: printable)
        case .importCalendar: Task { await surfaces.importIcal() }
        default: return false
        }
        return true
    }

    /// What ⌘P and "Export as PDF…" would produce here.
    private var printable: PrintDocument? {
        PrintDocument.forDestination(
            selection,
            list: activeList,
            search: search,
            calendar: calendar,
            review: review
        )
    }

    /// ⌘N. In-app capture is the bar at the top of a list; where there is no
    /// bar — Search, a context list, the Calendar — the panel is the honest
    /// fallback rather than a shortcut that quietly does nothing.
    private func openCapture() {
        if case let .list(kind)? = selection, kind.acceptsCapture {
            pane = .capture
        } else {
            surfaces.openQuickCapture()
        }
    }

    /// The context names a saved view of the current screen should carry.
    ///
    /// Only a filtered Today or a context list has any; everything else saves
    /// no filter rather than one it could not honour on recall.
    private var currentContextNames: [String] {
        selection?.contextNames(in: list.names) ?? []
    }
}

// The account's sign-in and sync start, the calendar with its day-schedule
// menu, and the navigation commands, in an extension so the window's own body stays inside the length this
// project lints for. The sign-in's renewal is the session's — see
// ``SessionModel/renewSessionWhileOpen(every:sleep:)``.
extension VaultWindow {
    /// The calendar, with the menu that gives one of its dates its own hours,
    /// which each shell puts in its own toolbar.
    private var calendarDetail: some View {
        CalendarView(model: calendar)
            .toolbar {
                ToolbarItem { DateOverrideMenu(schedule: daySchedule, calendar: calendar) }
            }
    }

    /// Do what was asked of the window from outside it.
    private func run(_ request: ShellRequest) {
        switch request {
        case let .command(action):
            guard keyboard.runs(action) else { return }
            perform(action)
        case let .destination(destination, entity):
            selection = destination
            if let entity { reveal(entity) }
        case let .sheet(sheet): present(sheet)
        }
    }

    private func present(_ sheet: DeepLink.Sheet) {
        switch sheet {
        // A sync or security notification asks for Settings, where sync
        // status, the devices and the recovery code live.
        case .settings: showingSettings = true
        case .triage: showingTriage = true
        case .places: showingPlaces = true
        case .planMyDay: showingPlan = true
        }
    }

    /// The `?` sheet, over the window or over the triage queue in front of it:
    /// a window cannot show two sheets side by side.
    private func showCheatSheet() {
        if models.triage.isPresented { models.triage.showsKeys = true } else { showingCheatSheet = true }
    }

    /// Show the thing a link named on the screen it lives on. A read: the
    /// sidebar has moved already, and the task shows in the inspector when the
    /// vault has answered, whether or not the list holds it. A block needs no
    /// second surface — by then `reveal` has moved the grid onto its day.
    private func reveal(_ entity: EntityRef) {
        Task {
            guard case let .task(item)? = await models.reveal(entity) else { return }
            sheets.reveal(item, selection: rows)
        }
    }

    /// The commands that change what the window is showing.
    private func navigate(_ action: AppAction) -> Bool {
        switch action {
        case .searchInView:
            // This client has one search surface. ⌘F carries the query over —
            // "keep looking" — or, from a stream's or a context's list,
            // starts from that list's scope token; ⌘K starts a fresh one.
            search.open(from: selection)
            selection = .search
            pane = .search
        case .searchGlobal:
            search.clear()
            selection = .search
            pane = .search
        // ⌘⌥I: the panel beside the list, which stays on the same screen.
        case .toggleInspector: sheets.toggleInspector()
        default:
            return ScreenCommands(
                calendar: calendar,
                shifts: models.shifts,
                show: { selection = $0 },
                toRows: { pane = .rows },
                present: present
            ).run(action)
        }
        return true
    }

    /// A search hit other than a task: a stream, a context, a place or a saved
    /// view opens its list, anything else is shown where it lives, through the reveal a
    /// `sunrise://entity/` link takes.
    private func openSearchHit(_ opening: SearchOpening) {
        opening.route(show: { selection = $0 }, reveal: { surfaces.open(.entity($0)) })
    }

    /// Start (or re-point) the sync driver. Safe to call again: the driver
    /// picks a new credential up on its next connect, and a repeated start
    /// against the same URL is refused by the core rather than doubled.
    private func startSync() async {
        // Registered first, so the plan below reads the id it produced (#183).
        await session.bindRelayDevice()
        let (relayURL, token) = (settings.relayURL, account.accessToken)
        guard case let .connect(url, bearer, relayDeviceID) = SyncPlan(
            relayURL: relayURL,
            accessToken: token,
            relayDeviceID: session.relayDeviceID(relayURL: relayURL, bearer: token)
        ) else { return }
        try? await bridge.startSync(url: url, bearer: bearer, relayDeviceID: relayDeviceID)
    }

    private func signIn() async {
        await account.signIn(
            issuer: settings.oidcIssuer,
            clientID: settings.oidcClientID,
            deviceID: deviceID,
            nowMs: await bridge.nowMs()
        )
    }
}

/// What ``RootView`` builds once the vault is open.
///
/// The one name the shared root knows. macOS resolves it to the split-view
/// window above; iOS resolves it to the tab shell in `iOS/VaultTabs.swift`.
/// Both take the same three collaborators and own the same models — the
/// difference is entirely navigation, which is the one thing
/// `docs/07-clients/shared-ui-system.md` says each platform owns outright.
typealias VaultShell = VaultWindow
