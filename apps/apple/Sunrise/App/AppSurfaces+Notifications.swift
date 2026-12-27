import Foundation

/// What a notification does to the app, and what a sign-out does to the
/// notifications.
///
/// Split out of ``AppSurfaces``, which sits at SwiftLint's `file_length`
/// limit, with the focus link's own write.
extension AppSurfaces {
    /// Be what a tap or a button on a notification reaches, and register the
    /// buttons.
    ///
    /// Called as the app is built, before launch finishes and long before a
    /// vault is open: the press that launches the app is delivered then, to
    /// whoever is listening, and once. `session` is what a button opens the
    /// vault with when there is no window to do it.
    func receiveNotifications(for session: SessionModel) {
        let responder = ReminderResponder { [weak self, weak session] link in
            await self?.followNotification(link, in: session)
        }
        // Held here, because the notification centre's `delegate` is weak.
        self.responder = responder
        IntentVault.visits.session = session
        notificationCenter.registerCategories()
        notificationCenter.install(delegate: responder)
    }

    /// Follow what was asked of a notification, and return once it is done.
    ///
    /// A button that opens nothing may have launched the app with no window,
    /// so it opens the vault itself, where a background sync would: never one
    /// the user locked, which the button waits for instead. It ends on a
    /// re-plan whatever was asked, because iOS suspends the app after it.
    func followNotification(_ link: DeepLink, in session: SessionModel?) async {
        if vault == nil, link.request == nil, let session {
            if session.mayOpenInBackground { await session.start() }
            // The window, if there is one, may have attached it by now.
            if vault == nil, session.phase == .unlocked, let bridge = session.bridge {
                attach(bridge: bridge, session: session)
            }
        }
        open(link, raisingAWindow: true)
        await linkWrites?.value
        await reminders?.reconcile()
    }

    /// Queue the write `link` asks for, if it asks for one.
    func runWrite(of link: DeepLink) {
        switch link {
        case let .task(entity, .complete):
            write { await $0.reminders?.perform(.complete, on: entity) }
        case let .task(entity, .snooze(span)):
            write { await $0.reminders?.perform(.snooze(span), on: entity) }
        case let .focus(entity): write { await $0.beginFocus(on: entity) }
        case let .press(press): write { await $0.reminders?.press(press) }
        default: break
        }
    }

    /// Quiet this device when the user signs out, and undo that when they
    /// sign in. The vault stays open and usable, but its tasks' titles leave
    /// the Lock Screen of a device they have just left.
    func signInChanged(to isSignedIn: Bool) {
        if isSignedIn {
            notifications.isSilenced = false
            _Concurrency.Task { [reminders] in await reminders?.reconcile() }
        } else if let reminders {
            _Concurrency.Task { await reminders.silence() }
        } else {
            notifications.isSilenced = true
        }
    }

    /// Start a session on the task a `sunrise://focus/<TaskId>` link names.
    ///
    /// The same write `F` on a row makes — one pomodoro, the task's own
    /// energy — because a link that named a task and then opened Focus
    /// without it would be the half-route this parser exists to refuse.
    ///
    /// It declines while a session is already running, which `F` does not.
    /// Two open sessions is a state the core allows and the screen cannot
    /// render (``FocusModel/running`` shows the newest), so a link starting a
    /// second would silently hide the first — and whoever clicked it was, by
    /// definition, not watching the timer. They land on Focus either way, so
    /// what is running is the first thing they see.
    ///
    /// Awaitable and `internal` because the write is the whole of what this
    /// route does: fired only as a detached task, "never a second session"
    /// would be a rule no test could hold it to.
    func beginFocus(on task: EntityRef) async {
        guard let vault else {
            Platform.refusalFeedback()
            return
        }
        do {
            // A refused read is not an absent session: `try?` here would
            // flatten the two into `nil` and start a second timer on top of
            // the one the query failed to report.
            guard try await FocusSessions.running(in: vault) == nil else { return }
            _ = try await vault.submit(.startFocus(
                taskId: task,
                kind: .work,
                length: .onePomodoro,
                energy: nil
            ))
        } catch {
            Platform.refusalFeedback()
        }
    }
}
