import Foundation

/// Keeps what the OS holds and shows equal to what the core says it should.
///
/// Every decision is the core's: one call returns the whole schedule, what to
/// change to make it so, the alerts to post now and what to take off the
/// screen (`docs/08-features/notifications.md` §Rules), so a reminder fires at
/// the same instant here as on any other client. This decides when to ask,
/// and hands over what comes back.
///
/// It follows the change feed the way ``MenuBarModel`` does, so what another
/// device completed or snoozed leaves this one's screen when it syncs.
@MainActor
@Observable
final class ReminderScheduler {
    /// What the system says, re-read on every reconcile.
    private(set) var authorization: NotificationAuthorization = .notDetermined

    /// What the OS is holding, earliest first. Shown in Settings so
    /// "reminders are on" is a fact the user can check rather than a claim.
    private(set) var scheduled: [PlannedNotification] = []

    /// How many requests the OS is holding for this app, for Settings.
    var heldCount: Int { scheduled.count }

    /// What the last reconcile changed. Kept for the tests.
    private(set) var lastChanges: NotificationChanges?

    /// This device's switches, as the last reconcile read them. Settings →
    /// Notifications lists one per kind from it.
    private(set) var policy: NotificationPolicyItem?

    /// What the last reconcile could not schedule, for Settings: a reminder
    /// that will not ring has to be said somewhere.
    private(set) var gaps = ReminderGaps()

    /// What the last reconcile could not read or hand over.
    private(set) var errorMessage: String?

    /// Why the last button, task link or switch here wrote nothing. Apart from
    /// ``errorMessage``, which the re-plan that follows each of them sets
    /// again: by then the OS has taken the notification down, so this is all
    /// that is left to say the write was lost.
    private(set) var writeError: String?

    /// What went wrong, for Settings → Notifications: one line each.
    var problems: [String] {
        [writeError.map { L10n.Account.Notifications.notSaved(reason: $0) }, errorMessage].compactMap { $0 }
    }

    /// How often the *authorization status* is re-read.
    ///
    /// The only thing left on a timer, because it is the only thing the change
    /// feed cannot say: nothing tells an app that its notification permission
    /// was revoked in System Settings, so that one fact still has to be asked
    /// for. The schedule itself now follows changes — see ``follow(debounce:)``.
    static let authorizationRefreshInterval: Duration = .seconds(300)

    /// How long a change batch waits before it costs a reconcile.
    ///
    /// The feed is already coalesced on 50 ms; this adds a little on top
    /// because a reconcile is a vault query plus a round trip to
    /// `UNUserNotificationCenter`, and a user completing a run of tasks would
    /// otherwise buy one of each per 50 ms. Half a second of latency against a
    /// schedule the OS holds for four hours is not a trade worth thinking
    /// about twice.
    static let changeDebounce: Duration = .milliseconds(500)

    // Internal for `Places/PlaceArrivalNotification.swift`, which posts `place_arrival`.
    let bridge: CoreBridge
    let center: any NotificationCenterClient
    let preferences: NotificationPreferences
    /// The Focus filter in force. Reminders from streams outside its scope
    /// are withdrawn while it is on; see ``FocusFilter``.
    private let focusFilter: FocusFilterStore
    /// The zone the OS says this device is in, told to the core before each plan.
    private let currentZone: @MainActor () -> String
    /// The core's answer. A test gives one no single device can bring about.
    private let plan: Planner
    typealias Planner = @Sendable (CoreBridge, NotificationScheduleRequest) async throws
        -> NotificationSchedule
    /// What ``observeTimeChanges()`` installed.
    private let clockChanges = ClockChangeObserver()
    /// The last pass asked for, which the next one waits for.
    private(set) var lastPass: _Concurrency.Task<Void, Never>?
    /// Set once the vault is closing: whatever asks after that asks of a plan
    /// that is gone.
    private var isWithdrawn = false

    /// `previous` is what the scheduler before this one left running: a pass
    /// over the same requests, or their withdrawal.
    init(
        bridge: CoreBridge,
        preferences: NotificationPreferences,
        center: any NotificationCenterClient = SystemNotificationCenter(),
        focusFilter: FocusFilterStore = .shared,
        currentZone: @escaping @MainActor () -> String = TimeZoneWatch.currentZone,
        plan: @escaping Planner = { try await $0.scheduleNotifications($1) },
        after previous: _Concurrency.Task<Void, Never>? = nil
    ) {
        self.bridge = bridge
        self.preferences = preferences
        self.center = center
        self.focusFilter = focusFilter
        self.currentZone = currentZone
        self.plan = plan
        lastPass = previous
    }

    /// Settle authorization, and schedule.
    ///
    /// The prompt happens here, once, on the first unlock — and only if the
    /// user has not already switched reminders off, because asking for a
    /// permission the app has been told not to use is how people learn to
    /// press Don't Allow without reading. A refusal is not an error path: the
    /// only consequence is that ``reconcile()`` schedules nothing.
    func start() async {
        authorization = await center.authorization()
        if authorization.canRequest, await isWanted() {
            authorization = await center.requestAuthorization()
        }
        observeTimeChanges()
        await reconcile()
    }

    /// Ask for permission, then schedule whatever was waiting on it.
    func requestAuthorization() async {
        authorization = await center.requestAuthorization()
        await reconcile()
    }

    /// Re-read the status without asking. The user can revoke in System
    /// Settings while the app is running, and Settings must not keep claiming
    /// reminders work after they have stopped.
    ///
    /// Every pass does this itself, so no path can plan on a status nobody
    /// read: planned as refused, a reconcile withdraws everything held. A
    /// request the service would not answer stays reported while the system
    /// still says it was never asked.
    private func readAuthorization() async {
        let read = await center.authorization()
        if case .unavailable = authorization, read == .notDetermined { return }
        authorization = read
    }

    /// Whether this device is to remind at all, asked of the vault: the
    /// preferences may not have been read from it yet.
    private func isWanted() async -> Bool {
        guard !preferences.isSilenced else { return false }
        await preferences.saved()
        return (try? await bridge.notificationPolicy().enabled) ?? preferences.isOn
    }

    /// Make what the OS holds and shows match the core's answer.
    ///
    /// Safe to call as often as anything wants to. Two of the ways it ends
    /// with nothing scheduled are not failures and are not reported as such:
    /// permission was never granted, and the user turned this device off. Each
    /// withdraws whatever was held.
    ///
    /// One pass at a time: a zone change arrives twice (the clock observer
    /// and the change feed), and two passes that both read the ledger before
    /// either saves it would both post the same alert.
    func reconcile() async {
        await enqueue { await $0.reconcileOnce() }
    }

    /// Run `pass` after every one asked for before it.
    private func enqueue(_ pass: @escaping @MainActor (ReminderScheduler) async -> Void) async {
        let previous = lastPass
        let next = _Concurrency.Task { @MainActor in
            await previous?.value
            await pass(self)
        }
        lastPass = next
        await next.value
    }

    private func reconcileOnce() async {
        guard !isWithdrawn else { return }
        await readAuthorization()
        // A switch flipped a moment ago is in the vault before the plan reads
        // it there.
        await preferences.saved()
        // A vault opened by an App Intent, a Focus filter, a button or a
        // background run has no window's ``TimeZoneWatch`` to do this.
        _ = try? await bridge.reportTimeZone(currentZone())
        var failure: String?
        do {
            let device = await bridge.deviceId()
            let plan = try await plan(bridge, NotificationScheduleRequest(
                nowMs: await bridge.nowMs(),
                authorized: authorization.allowsScheduling && !preferences.isSilenced,
                focusScope: Array(focusFilter.streams ?? []),
                pending: await center.pendingRequests(),
                delivered: await center.deliveredNotifications(),
                clock: NotificationCatalog.clockStyle(),
                ledgerJson: preferences.ledger(for: device),
                networkAvailable: NetworkClassMonitor.shared.isOnline
            ))
            // The vault may have closed while the core was planning, and its
            // tasks' titles must not go up after it.
            guard !isWithdrawn else { return }
            let changes = plan.changes
            await center.cancel(identifiers: changes.cancel)
            await center.removeDelivered(identifiers: changes.clear)
            for item in changes.add + changes.replace {
                do {
                    try await center.schedule(PlannedNotification(item))
                } catch { failure = failure ?? error.localizedDescription }
            }
            // Kept only once every alert is handed over, or a failed or
            // crashed post would be remembered as shown and never raised
            // again. An alert posted beside a failed one is posted again,
            // replacing itself.
            var alertsPosted = true
            for item in plan.alerts {
                do {
                    try await center.schedule(PlannedNotification(item, alert: true))
                } catch {
                    alertsPosted = false
                    failure = failure ?? error.localizedDescription
                }
            }
            if alertsPosted { preferences.setLedger(plan.ledgerJson, for: device) }
            policy = plan.policy
            scheduled = plan.planned.map { PlannedNotification($0) }
            lastChanges = changes
            gaps = ReminderGaps(plan)
        } catch {
            failure = error.localizedDescription
        }
        errorMessage = failure
    }

    /// Take everything this app holds or shows off this device, and schedule
    /// nothing again: the vault is closing, and a notification carries the
    /// titles in it. Returns the work, for the next vault's scheduler to wait
    /// for.
    @discardableResult
    func withdraw() -> _Concurrency.Task<Void, Never> {
        isWithdrawn = true
        stopObservingTimeChanges()
        let (previous, center) = (lastPass, center)
        let work = _Concurrency.Task { @MainActor in
            await previous?.value
            await Self.clear(center)
        }
        lastPass = work
        return work
    }

    /// The account was signed out here: this device goes quiet until someone
    /// signs in or turns reminders back on, and what it shows goes now.
    func silence() async {
        preferences.isSilenced = true
        await enqueue { await Self.clear($0.center) }
        await reconcile()
    }

    /// Every identifier this app has the OS holding or showing.
    private static func clear(_ center: any NotificationCenterClient) async {
        let isOurs = { (identifier: String) in identifier.hasPrefix(NotificationCatalog.prefixes.app) }
        await center.cancel(identifiers: await center.pendingRequests().map(\.identifier).filter(isOurs))
        await center.removeDelivered(
            identifiers: await center.deliveredNotifications().map(\.identifier).filter(isOurs)
        )
    }

    /// Reconcile on every change batch, for as long as the vault is attached:
    /// ``AppSurfaces`` runs this, because a Mac keeps its vault open with
    /// every window closed.
    ///
    /// This used to be a five-minute poll, and not by choice: `changes()` kept
    /// a single subscription and cancelled the previous one, so a scheduler
    /// that followed the feed for the life of the app would have permanently
    /// stolen it from whatever list the user was looking at. Now that the
    /// bridge fans out, following is simply correct — a reminder created on
    /// another device reaches this Mac's notification centre about half a
    /// second after the op lands, rather than up to five minutes later.
    ///
    /// **A lagged batch reconciles exactly like a complete one.** The schedule
    /// is derived from a full read of the vault either way, so
    /// there is nothing to patch — and the burst that causes a lag is a sync
    /// catch-up, which is precisely when the reminders are new.
    ///
    /// The authorization watchdog runs alongside rather than inside the loop:
    /// a permission revoked in System Settings produces no change event, and a
    /// vault that is quiet all afternoon would otherwise never notice.
    func follow(debounce: Duration = ReminderScheduler.changeDebounce) async {
        let watchdog = _Concurrency.Task { [weak self] in
            await self?.watchAuthorization()
        }
        defer { watchdog.cancel() }

        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            try? await _Concurrency.Task.sleep(for: debounce)
            await reconcile()
        }
    }

    /// Re-read the authorization status every
    /// ``authorizationRefreshInterval``, and reconcile on what it says.
    ///
    /// This is what makes ``reconcile()`` withdraw the schedule after the user
    /// revokes permission, rather than keep pushing at a service that has
    /// stopped listening.
    func watchAuthorization(
        every interval: Duration = ReminderScheduler.authorizationRefreshInterval
    ) async {
        while !_Concurrency.Task.isCancelled {
            try? await _Concurrency.Task.sleep(for: interval)
            guard !_Concurrency.Task.isCancelled else { return }
            await reconcile()
        }
    }

    /// Run a button's work in the core, then take the notification down.
    ///
    /// The core runs it once and only while that firing stands, so a button
    /// on one long since answered, here or on another device, does nothing.
    /// Completing or snoozing a task is its row's, and a skip the Routines
    /// screen's, undo included.
    func press(_ press: NotificationPress) async {
        do {
            let outcome = try await bridge.pressNotification(press)
            switch outcome {
            case let .completeTask(task):
                await perform(.complete, on: task)
                return
            case let .snoozeTask(task, span):
                await perform(.snooze(span), on: task)
                return
            case let .skipOccurrence(id, key, title, at):
                guard case let .routine(routine) = try await bridge.query(.entityById(id: id)) else { break }
                _ = try await bridge.submitUndoable(
                    .skipRoutineOccurrence(id: id, occurrenceKey: key),
                    label: L10n.Routines.undoSkip(
                        occurrence: RoutineModel.moment(at, of: routine),
                        title: title
                    )
                )
            case let .answer(notification):
                writeError = nil
                await reconcile()
                await enqueue { await $0.answer(with: notification) }
                return
            case .done, .stale: break
            }
            writeError = nil
        } catch {
            writeError = error.localizedDescription
        }
        await reconcile()
    }

    /// Post the core's answer to a button that had nothing to do, in the place
    /// of the notification the OS took down as it was pressed. After a pass,
    /// not before one: a request the OS has not shown yet is in no plan, and a
    /// pass would cancel it.
    private func answer(with item: PlannedNotificationItem) async {
        guard !isWithdrawn else { return }
        do {
            try await center.schedule(PlannedNotification(item, alert: true))
        } catch {
            writeError = error.localizedDescription
        }
    }

    /// Turn one kind of the catalog on or off, then re-plan under it.
    ///
    /// Written to the vault, so the choice reaches every device, except where
    /// the key is this device's alone (sync stalled, place arrival): the
    /// key's own scope decides, read from the core's preferences.
    func setKind(_ kind: NotificationKind, enabled: Bool) async {
        guard let key = NotificationCatalog.info(kind)?.enabledKey else { return }
        do {
            var target = PreferenceTarget.vault
            if case let .preferences(items) = try await bridge.query(.preferences),
               items.first(where: { $0.key == key })?.scope == .device {
                target = .device
            }
            let command = CoreCommand.setPreference(key: key, value: .bool(value: enabled), target: target)
            _ = try await bridge.submit(command)
            writeError = nil
        } catch {
            writeError = error.localizedDescription
        }
        await reconcile()
    }

    /// Re-plan when the clock or the calendar jumps; see ``ClockChangeObserver``.
    func observeTimeChanges() {
        clockChanges.start { [weak self] in await self?.reconcile() }
    }

    /// Stop re-planning on clock changes: the vault this plans for is closing.
    func stopObservingTimeChanges() { clockChanges.stop() }

    /// Do what a `sunrise://task/<TaskId>?action=` link asks of the core.
    ///
    /// No window, no view: `docs/07-clients/interaction-patterns.md` says a
    /// deep link "translates to a CRDT op without opening UI when possible",
    /// and a button on a banner is exactly when it is possible. Undoable, and
    /// named as the same act on the task's row is.
    func perform(_ action: ReminderAction, on entity: EntityRef) async {
        do {
            let task = try await TaskLookup.read(entity, in: bridge)
            switch action {
            case .complete:
                _ = try await bridge.submitUndoable(
                    .completeTask(id: entity),
                    label: L10n.Undo.completeTask(title: task.title)
                )
            case let .snooze(span):
                // The seam's answer from the plan the task has, never
                // arithmetic here: "tomorrow" is a date, a 09:00 stays 09:00,
                // and an all-day plan stays all day.
                let to = try snoozeTimeValue(
                    scheduledAt: task.scheduledAt,
                    span: span,
                    nowMs: await bridge.nowMs(),
                    tz: TimeZone.current.identifier
                )
                _ = try await bridge.submitUndoable(
                    .deferTaskTo(id: entity, to: to),
                    label: L10n.Undo.deferTask(title: task.title)
                )
            }
            writeError = nil
        } catch {
            writeError = error.localizedDescription
        }
        await reconcile()
    }
}

/// What a task link does without opening anything.
enum ReminderAction: Equatable, Sendable {
    case complete
    case snooze(SnoozeSpan)
}

/// What a plan left unscheduled, and what may make the rest wrong
/// (`docs/08-features/notifications.md` §Settings → Notifications).
struct ReminderGaps: Equatable, Sendable {
    /// Why each reminder that has no instant has none, in the core's words.
    private(set) var reasons: [String] = []
    /// The reader's zone is a stand-in, so a reminder may ring at the wrong
    /// wall clock.
    private(set) var isZoneUnknown = false
    /// The account removed this device, so nothing is scheduled on it.
    private(set) var isDeviceRemoved = false

    init() {}

    init(_ plan: NotificationSchedule) {
        reasons = plan.unscheduled.map(\.reason)
        isZoneUnknown = plan.zoneUnknown
        isDeviceRemoved = plan.deviceRemoved
    }

    /// One sentence per thing to say, for the captions in Settings.
    @MainActor var captions: [String] {
        typealias Strings = L10n.Account.Notifications
        var lines: [String] = []
        if isDeviceRemoved { lines.append(Strings.deviceRemoved(device: Platform.deviceName)) }
        if isZoneUnknown { lines.append(Strings.zoneUnknown(device: Platform.deviceName)) }
        let counted = Dictionary(grouping: reasons) { $0 }.mapValues(\.count)
        lines += counted.sorted { $0.key < $1.key }
            .map { Strings.unplacedReason(count: $0.value, reason: $0.key) }
        return lines
    }
}
