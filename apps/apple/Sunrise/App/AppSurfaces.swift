#if os(macOS)
import AppKit
#endif
import SwiftUI

/// Cross-surface state: the vault every surface writes to, the menu bar's
/// snapshot, the reminder schedule, and whatever this platform uses to put a
/// capture field in front of someone.
///
/// One object rather than a model per surface. On macOS `MenuBarExtra` and the
/// main window are separate scenes with separate view hierarchies, and two
/// `MenuBarModel`s would mean two change subscriptions and two sets of counts
/// that could disagree on screen at the same time. The same argument holds on
/// iOS between the app, the widget snapshot and a background refresh.
///
/// **Shared, with the platform differences named inline rather than split into
/// two classes.** Almost everything here — the vault, the snapshot, reminders,
/// iCal, the routine timer, deep-link routing, `commitCapture` — is identical
/// on both platforms, and a second class would have meant re-declaring all of
/// it to vary the four things that actually differ. Those four are marked
/// `#if os(macOS)` below, and each says what the other platform does instead. The surfaces with
/// no counterpart at all (the menu bar scene, the hotkey, the borderless panel) are whole files under `macOS/`.
@MainActor
@Observable
final class AppSurfaces {
    /// How often the core re-materializes routines.
    ///
    /// Fifteen minutes, not a minute and not an hour. Materialization is a
    /// horizon check over the live routines — cheap, but not free — and the
    /// thing it has to beat is a reminder's lead time, which
    /// `docs/08-features/notifications.md` defaults to zero and lets a user
    /// set in minutes. An occurrence that appears a quarter of an hour late is
    /// the worst this can do; `Core::open` covers the gap at unlock, and the
    /// Routines screen's "Generate now" covers the impatient.
    static let routineIntervalMs: UInt64 = 15 * 60 * 1000

    private(set) var menuBar: MenuBarModel?
    let widgets: WidgetFeed?
    init(
        widgets: WidgetFeed? = nil,
        notificationCenter: any NotificationCenterClient = SystemNotificationCenter(),
        notifications: NotificationPreferences = NotificationPreferences()
    ) {
        self.widgets = widgets
        self.notifications = notifications
        self.notificationCenter = notificationCenter
        installCaptureRequestPresenter()
    }

    #if os(macOS)
    /// Whether ⌘⇧N is registered with the window server. iOS has no global
    /// hotkey — the capture surfaces that replace it are the Control Center
    /// control, the widget and the App Shortcut, none of which can fail to
    /// register the way a contested hotkey can.
    private(set) var hotkeyStatus: HotkeyStatus = .idle
    #endif

    /// The vault these surfaces are bound to, or `nil` between one being
    /// closed and the next being opened.
    ///
    /// Held rather than only closed over, because a capture has to be written
    /// to whichever core is open *at the moment return is pressed*. A closure
    /// that captured the bridge `attach` was called with would keep writing
    /// into a `Core` that ``SessionModel/switchTo(_:)`` has already shut down.
    private(set) var vault: CoreBridge?

    /// The local-notification schedule. Absent until the vault opens, for the
    /// same reason the menu bar is: there is nothing to remind anyone about
    /// until there is something to read it from.
    private(set) var reminders: ReminderScheduler?
    /// The schedule following the vault, from its first attach to its release
    /// and whatever windows are open: the menu bar keeps a vault open, and in
    /// sync, with none (#1582).
    @ObservationIgnored private var followingReminders: _Concurrency.Task<Void, Never>?
    /// The notification service the schedule is kept in, and what a tap or a
    /// button on a notification reaches. See ``receiveNotifications(for:)``.
    @ObservationIgnored let notificationCenter: any NotificationCenterClient
    @ObservationIgnored var responder: ReminderResponder?
    /// The last vault's notifications being taken down, which the next
    /// vault's scheduler waits for.
    @ObservationIgnored private(set) var reminderWithdrawal: _Concurrency.Task<Void, Never>?
    /// The place region manager (ADR-0051 §3), rebuilt with every vault, like the schedule.
    private(set) var places: PlaceMonitor?

    /// Files that could not be added, told after their task's editor closed.
    /// The open vault's, whatever windows it has: a file can fail after the
    /// window it was added in is gone. Dropped when the vault closes.
    private(set) var attachReports = AttachReports()

    /// What reports the OS time zone to the open vault. Absent until a vault
    /// opens, and rebuilt with every vault, like the reminder schedule: the
    /// zone is the core's to hold, so a vault switch has to report it again.
    private(set) var timeZone: TimeZoneWatch?

    /// The iCalendar import/export surface. Owned here rather than by the
    /// window because the File menu is a *scene* command: it exists with every
    /// window closed, and it has to reach whichever vault is open now.
    private(set) var ical: IcalModel?

    /// Whether the core's periodic routine materialization is running, and for
    /// which vault.
    ///
    /// Recorded rather than fired and forgotten. `Core::start_routine_timer`
    /// is idempotent and silent — it returns `Ok` when a timer is already
    /// running — so "did anything ever start one, and was it this vault's
    /// core?" is a question nothing else in the process can answer. It is the
    /// question that matters: the timer belongs to the `Core`, a vault switch
    /// shuts that `Core` down, and a client that started the timer once at
    /// launch would leave every vault opened after the first with no
    /// recurrence at all.
    private(set) var routineTimer: RoutineTimerState = .stopped

    /// Why File → Print… / Export as PDF… is unavailable for the screen the
    /// window is showing, or `nil` when it is available.
    ///
    /// Pushed here by the shell rather than read from it, and for the same
    /// reason ``requests`` travel the other way: the File menu is a
    /// *scene* command that exists with every window closed, and the selection
    /// it depends on is the window's own `@State`, which nothing outside that
    /// view can observe. It starts as a refusal, which is the truthful answer
    /// while there is no window and nothing selected.
    ///
    /// The sentence rather than a `Bool` — see
    /// ``PrintDocument/refusal(for:reviewTab:)``, which produces it.
    private(set) var printRefusal: String? = L10n.Print.refusalNothingSelected

    /// Whether time away runs in the open vault, for the menu items that change
    /// or end it: whether any of its windows shows one.
    var isAway: Bool { !awayWindows.isEmpty }

    /// The windows that show one, each by its own model of it. Pushed here by
    /// the shell, as ``printRefusal`` is; a window that closes takes back only
    /// what it said itself.
    private var awayWindows: Set<ObjectIdentifier> = []

    func showsTimeAway(_ shows: Bool, in window: ShiftModel) {
        if shows {
            awayWindows.insert(ObjectIdentifier(window))
        } else {
            awayWindows.remove(ObjectIdentifier(window))
        }
    }

    /// The window reporting what its current screen can do with ⌘P.
    func printRefusalChanged(to reason: String?) {
        printRefusal = reason
    }

    /// The session `vault` belongs to, asked whether something covers the
    /// shell. Its scene owns it, not these surfaces.
    @ObservationIgnored weak var session: SessionModel?

    /// The last of the links' own writes; each waits for the one before. See
    /// ``write(_:)``.
    @ObservationIgnored var linkWrites: _Concurrency.Task<Void, Never>?

    /// What a menu item, a key or a link has asked of the window, and the
    /// links waiting for a vault.
    ///
    /// Left here and taken by a shell (``RunsShellRequests``), because its
    /// selection, its palette and its sheets are the window's state: this
    /// object exists in scenes that have none of them, and reaching into one
    /// from here would be reaching into a view that may not be on screen.
    var requests = ShellRequests()

    /// A share link, for the accept sheet over an open vault; one window takes it (``ShareInviteInbox/take()``).
    var shareInbox = ShareInviteInbox()

    /// Notification and vim-mode settings: the core's preferences, read through whichever vault
    /// is open. One each for the life of the app, shared by every window; `attach` binds each.
    let notifications: NotificationPreferences
    let keyboard = KeyboardPreferences()

    /// The capture field's model, shared by whichever surface is presenting
    /// it. Held here rather than by that surface so a `sunrise://capture?text=`
    /// link can seed the field after the surface has cleared it.
    private(set) var capture: CaptureModel?

    /// Whether the capture field has been asked for and not dismissed. It is
    /// on screen unless the recovery-code or restore sheet covers the shell.
    ///
    /// On iOS this is what presents the sheet. On macOS the panel is a window
    /// owned by the object that owns the hotkey, which is what lets ⌘⇧N work
    /// with every window closed, so ``showCaptureField()`` presents it.
    var isCapturing = false
    /// The text a link last put in the field. The field still holding exactly
    /// that is the link's, and goes to the next vault; anything else was typed.
    @ObservationIgnored var captureLinkText: String?

    #if os(macOS)
    /// The windows a request can be granted in.
    let windows = VaultWindows()
    private(set) var panel: QuickCapturePanel?
    private let hotkey = HotkeyCenter()
    private var hotkeyWatcher: _Concurrency.Task<Void, Never>?
    private var layoutWatcher: KeyLayoutWatcher?
    #endif

    /// Bind to an open vault. Called when the session unlocks, and again on
    /// every vault it opens after that.
    ///
    /// **Rebuilds rather than skipping.** This used to return early when
    /// `menuBar` was already set, which was right while a Mac had exactly one
    /// vault and wrong the moment multi-account switching landed:
    /// ``SessionModel/switchTo(_:)`` shuts the old `Core` down, and every
    /// object below holds a bridge to it. Left in place they would show the
    /// previous vault's counts, schedule the previous vault's reminders, and —
    /// worst — accept a ⌘⇧N capture into a core that cannot write it.
    ///
    /// Still safe to call twice with the same bridge: tearing down and
    /// rebuilding costs one subscription, and the alternative is the silent
    /// data loss above.
    ///
    /// Every new window attaches the vault that is already open, so for the
    /// same bridge the capture field and what is waiting for a window both
    /// stay: the link that opened the window may be what filled them.
    ///
    /// `session` is the one `bridge` belongs to.
    func attach(bridge: CoreBridge, session: SessionModel? = nil) {
        self.session = session
        let isAlreadyOpen = vault === bridge
        if isAlreadyOpen { releaseServices() } else { releaseVault() }
        vault = bridge
        menuBar = MenuBarModel(bridge: bridge)
        widgets?.start(bridge: bridge)
        ical = IcalModel(bridge: bridge)
        timeZone = TimeZoneWatch(bridge: bridge)
        if !isAlreadyOpen { makeCaptureField(for: bridge) }
        // One for the vault, not one per window: two would each post an alert.
        let reminders = reminders ?? followedReminders(for: bridge)
        self.reminders = reminders
        // Hand the live vault to the App Intents surface. Without this an
        // intent fired while Sunrise is open finds the one-vault-per-process
        // slot taken and refuses — correct, but a refusal where the answer
        // was available.
        IntentVault.adopt(OpenVault(bridge: bridge, reminders: reminders))
        session?.account.onSignInChange = { [weak self] in self?.signInChanged(to: $0) }
        // Idle until the user opts in; the scheduler posts an arrival only when its switch is on.
        places = PlaceMonitor(bridge: bridge, monitor: SystemRegionMonitor()) { [weak self] arrival in
            await self?.reminders?.postPlaceArrival(arrival)
        }
        // Not awaited: `attach` cannot, and the windows watch what each read changes.
        _Concurrency.Task { [notifications] in await notifications.bind(to: bridge) }
        _Concurrency.Task { [keyboard] in await keyboard.bind(to: bridge) }
        #if os(macOS)
        // Again whenever its key is changed, and once the vault's own binding
        // has been read.
        keyboard.keysChanged = { [weak self] in self?.registerHotkey() }
        if layoutWatcher == nil {
            layoutWatcher = KeyLayoutWatcher { [weak self] in self?.registerHotkey() }
        }
        registerHotkey()
        // Registration can fail — another app may already hold the key — and when
        // it does, nothing will ever post this. Watching anyway costs one
        // suspended task and means the menu bar and the panel take exactly the
        // same path however capture was asked for.
        hotkeyWatcher = _Concurrency.Task { @MainActor [weak self] in
            for await _ in NotificationCenter.default.notifications(named: .sunriseQuickCapture) {
                self?.openQuickCapture()
            }
        }
        #endif
        answerPendingCaptureRequest()
        openHeldLinks()
    }

    #if os(macOS)
    private func registerHotkey() {
        if keyboard.isRecording {
            hotkey.unregister()
        } else {
            hotkey.register(keyboard.keymap.chords(for: .quickCaptureGlobal).first)
        }
        hotkeyStatus = hotkey.status
    }
    #endif

    private func followedReminders(for bridge: CoreBridge) -> ReminderScheduler {
        let reminders = ReminderScheduler(
            bridge: bridge,
            preferences: notifications,
            center: notificationCenter,
            after: reminderWithdrawal
        )
        followingReminders = _Concurrency.Task { await reminders.follow() }
        return reminders
    }

    private func makeCaptureField(for bridge: CoreBridge) {
        #if os(macOS)
        // The panel owns the field on macOS because it owns the window the
        // field lives in — see `macOS/QuickCapturePanel.swift`.
        let panel = QuickCapturePanel(
            bridge: bridge,
            commit: { [weak self] draft in try await self?.commitCapture(draft) },
            dismissed: { [weak self] in self?.captureDismissed() }
        )
        self.panel = panel
        capture = panel.capture
        #else
        // iOS presents the field in a sheet owned by the view hierarchy, so
        // the model is built here and handed to whichever view is showing it.
        capture = CaptureModel(bridge: bridge)
        #endif
    }

    /// Start the core's periodic routine materialization against the vault
    /// that is open now.
    ///
    /// Separate from ``attach(bridge:)`` only because it has to `await` — the
    /// bridge is an actor — and `attach` is called from places that cannot.
    /// Every caller of one calls the other.
    ///
    /// `docs/03-features/routines.md` asks for occurrences to appear without
    /// anybody opening the Routines screen, and until this had a caller
    /// nothing in the running app started the timer: recurrence only advanced
    /// when `Core::open` materialized once at unlock, or when somebody pressed
    /// "Generate now". A Mac left open across midnight showed yesterday's
    /// routines and no more.
    func startRoutineTimer(everyMs: UInt64 = AppSurfaces.routineIntervalMs) async {
        guard let vault else {
            routineTimer = .stopped
            return
        }
        do {
            try await vault.startRoutineTimer(everyMs: everyMs)
            routineTimer = .running(vault: ObjectIdentifier(vault))
        } catch {
            // Reported rather than thrown. Nothing on screen depends on the
            // timer having started, and an alert at unlock over a background
            // task is the wrong trade — but a silent failure would leave the
            // same "routines stopped generating" bug this method exists to
            // fix, with nothing to read.
            routineTimer = .failed(error.localizedDescription)
        }
    }

    /// Whether materialization is running against `bridge` specifically.
    ///
    /// The vault identity is the whole question: a timer running against the
    /// `Core` a switch has already shut down is indistinguishable from no
    /// timer at all, and both are `.running` if you only ask "is it on".
    func routineTimerIsRunning(against bridge: CoreBridge) -> Bool {
        routineTimer == .running(vault: ObjectIdentifier(bridge))
    }

    /// Write one captured line into the vault that is open *now*.
    ///
    /// Undoable, as a capture into a list is. Throws rather than swallowing: a
    /// capture the core refuses — most sharply, one aimed at a vault that had
    /// just been switched away from — must say so, or the fastest way in this
    /// app to record a thought is also the fastest way to lose one.
    func commitCapture(_ draft: TaskDraftIn) async throws {
        guard let vault else { throw CaptureError.noOpenVault }
        #if DEBUG
        try UITestHarness.refuseQuickCaptureIfAsked()
        #endif
        let label = L10n.Undo.captureTask(title: draft.title)
        _ = try await vault.submitUndoable(.createTask(draft: draft), label: label)
        fillCaptureField()
    }

    /// Act on a `sunrise://` link, from wherever it came.
    ///
    /// One entry point for all three sources — an external URL, a tapped
    /// notification, and the app menu — so a link cannot behave differently
    /// depending on who opened it. What each one does is
    /// ``DeepLink/destination``'s decision, not this method's; the split
    /// between "goes to a screen" and "runs and stays out of the way" is the
    /// interesting part and it is stated once, where it can be tested.
    ///
    /// With no vault open the link is held, and runs when one opens: whoever
    /// followed it is on their way to unlocking. A window is still raised for
    /// one with something to show, or there would be nothing to unlock in.
    func open(_ link: DeepLink, raisingAWindow: Bool = false) {
        // Waits in an inbox of its own, which the accept sheet takes from.
        if case let .share(token) = link {
            shareInbox.post(ShareInvite(token: token))
            return
        }
        guard vault != nil else {
            requests.hold(link)
            if raisingAWindow, link.request != nil { raiseWindow() }
            return
        }
        if case let .capture(text) = link { openQuickCapture(prefill: text) } else { runWrite(of: link) }
        guard let request = link.request else { return }
        requests.post(request)
        if raisingAWindow { raiseWindow() }
    }

    /// Make sure a vault window is on screen to run what ``requests`` holds.
    ///
    /// SwiftUI opens a window only through a view's `openWindow`, and a
    /// notification tap arrives outside every view, so ``VaultWindows`` keeps
    /// the one its windows had. The link is not handed back to the system to
    /// open the window: it would be delivered, and run, a second time.
    private func raiseWindow() {
        #if os(macOS)
        NSApplication.shared.activate(ignoringOtherApps: true)
        if !windows.bringForward() { windows.openAnother?() }
        #endif
        // Nothing to do on iOS: its one scene is already forward when a tap
        // launches or resumes the app, so there is always somewhere to land.
    }

    /// Let go of everything bound to the vault that is open.
    ///
    /// Not a `deinit`: `hotkeyWatcher` is main-actor isolated and a `deinit` is
    /// not, so cancelling there is exactly the kind of cross-actor touch Swift
    /// 6 refuses. `attach` calls this first, and so does the window when the
    /// vault closes: the core gives up its lock only when nothing holds it.
    ///
    /// The panel is closed rather than merely dropped, because its content view
    /// is an `NSHostingView` holding the old `CaptureModel` — and a borderless
    /// panel left on screen over the new vault would take a line and write it
    /// nowhere.
    func releaseVault() {
        requests.vaultClosed(unsent: isCapturing && capture?.text == captureLinkText ? captureLinkText : nil)
        #if os(macOS)
        panel?.close()
        panel = nil
        #endif
        // On iOS this dismisses the sheet, for the reason the panel is
        // closed: it holds the old vault's `CaptureModel`, and a sheet left up
        // over the new vault would take a line and write it nowhere.
        isCapturing = false
        capture = nil
        attachReports = AttachReports()
        // What the OS holds and shows carries this vault's titles.
        followingReminders?.cancel()
        followingReminders = nil
        if let reminders { reminderWithdrawal = reminders.withdraw() }
        reminders = nil
        releaseServices()
    }

    /// Everything `attach` rebuilds for each window, whichever vault it is for.
    private func releaseServices() {
        #if os(macOS)
        hotkeyWatcher?.cancel()
        hotkeyWatcher = nil
        #endif
        menuBar = nil
        places?.stop()
        places = nil
        notifications.unbind()
        keyboard.unbind()
        ical = nil
        timeZone?.stop()
        timeZone = nil
        // The timer lives on the `Core` and goes down with it. Recording that
        // here is what stops ``routineTimerIsRunning(against:)`` from claiming
        // the *next* vault is covered because the previous one was.
        routineTimer = .stopped
        vault = nil
        // Drop it in the same breath. An intent holding a bridge past this
        // point would write into the vault the user just switched away from.
        IntentVault.adopt(nil)
    }

    /// Release the vault surfaces *and* the hotkey.
    ///
    /// The hotkey is the one thing `attach` does not rebuild — it is a
    /// registration with the window server, not a thing bound to a vault — so
    /// giving it back belongs here and not in ``releaseVault()``.
    func detach() {
        releaseVault()
        widgets?.withdraw()
        #if os(macOS)
        keyboard.keysChanged = nil
        layoutWatcher?.stop()
        layoutWatcher = nil
        hotkey.unregister()
        hotkeyStatus = hotkey.status
        #endif
    }
}
