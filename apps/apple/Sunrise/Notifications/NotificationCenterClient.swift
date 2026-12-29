import Foundation
import UserNotifications

/// What ``ReminderScheduler`` needs from the notification service.
///
/// A protocol rather than `UNUserNotificationCenter.current()` reached for
/// directly, and not for style. `current()` talks to a system service that a
/// unit test cannot answer for: the pending list belongs to the *machine*, so
/// two tests running in the same host would see each other's requests, and
/// asking for authorization would put a real prompt on the developer's screen.
/// Behind this seam the reconciliation is deterministic and isolated, which is
/// what `CLAUDE.md` asks of core logic.
protocol NotificationCenterClient: Sendable {
    /// What the system says right now — re-read rather than remembered, since
    /// the user can revoke permission in System Settings while the app runs.
    func authorization() async -> NotificationAuthorization
    /// Ask. Only meaningful once; afterwards the system answers from its own
    /// record without showing anything.
    func requestAuthorization() async -> NotificationAuthorization
    /// Whether time-sensitive requests are delivered as such, re-read for the
    /// same reason as ``authorization()``.
    func timeSensitiveDelivery() async -> TimeSensitiveDelivery
    /// Install the action buttons. Idempotent, and cheap enough to repeat.
    ///
    /// Not `async`, nor is ``install(delegate:)``: both have to be done before
    /// launch finishes, or the press that launched the app reaches nobody.
    @MainActor func registerCategories()
    /// Route button presses and body taps back to the app.
    ///
    /// The notification centre holds its delegate **weakly**, so whoever calls
    /// this owns the object's lifetime.
    @MainActor func install(delegate: ReminderResponder)
    /// Every request the OS is holding for this app, with the revision each
    /// was scheduled with where it carries one.
    func pendingRequests() async -> [PendingNotificationItem]
    /// Every notification of this app still on screen or in the list, with
    /// the occurrence each was scheduled with.
    func deliveredNotifications() async -> [DeliveredNotificationItem]
    /// Hand one over.
    func schedule(_ notification: PlannedNotification) async throws
    /// Withdraw pending requests by identifier.
    func cancel(identifiers: [String]) async
    /// Take delivered notifications off the screen by identifier.
    func removeDelivered(identifiers: [String]) async
}

/// The real one.
///
/// A `struct` with no stored state, so `Sendable` is free and honest: every
/// method reaches for `UNUserNotificationCenter.current()`, which is the
/// process-wide singleton and is safe to call from anywhere.
struct SystemNotificationCenter: NotificationCenterClient {
    private var center: UNUserNotificationCenter { .current() }

    func authorization() async -> NotificationAuthorization {
        NotificationAuthorization(await center.notificationSettings().authorizationStatus)
    }

    func requestAuthorization() async -> NotificationAuthorization {
        do {
            _ = try await center.requestAuthorization(options: [.alert, .sound, .badge])
        } catch {
            // A refusal is *not* an error — it comes back as `false` and then
            // as `.denied` below. Reaching here means the service itself would
            // not answer, which is a different sentence in Settings.
            return .unavailable(error.localizedDescription)
        }
        return await authorization()
    }

    func timeSensitiveDelivery() async -> TimeSensitiveDelivery {
        TimeSensitiveDelivery(await center.notificationSettings().timeSensitiveSetting)
    }

    func registerCategories() {
        center.setNotificationCategories(Set(ReminderCategory.all.map(Self.category)))
    }

    func install(delegate: ReminderResponder) {
        center.delegate = delegate
    }

    func pendingRequests() async -> [PendingNotificationItem] {
        await center.pendingNotificationRequests().map {
            PendingNotificationItem(
                identifier: $0.identifier,
                revision: $0.content.userInfo[ReminderPayload.revision] as? String
            )
        }
    }

    func deliveredNotifications() async -> [DeliveredNotificationItem] {
        await center.deliveredNotifications().map {
            DeliveredNotificationItem(
                identifier: $0.request.identifier,
                occurrence: $0.request.content.userInfo[ReminderPayload.occurrence] as? String
            )
        }
    }

    func schedule(_ notification: PlannedNotification) async throws {
        try await center.add(Self.request(for: notification))
    }

    func cancel(identifiers: [String]) async {
        guard !identifiers.isEmpty else { return }
        center.removePendingNotificationRequests(withIdentifiers: identifiers)
    }

    func removeDelivered(identifiers: [String]) async {
        guard !identifiers.isEmpty else { return }
        center.removeDeliveredNotifications(withIdentifiers: identifiers)
    }

    /// One category, with the catalog's buttons
    /// (`docs/08-features/notifications.md` §Catalog). One that opens a screen
    /// brings the app forward; one that only acts runs without it.
    ///
    /// Opening what the notification is about is not among them: that is the
    /// body tap, which carries ``PlannedNotification/link``.
    static func category(_ category: ReminderCategory) -> UNNotificationCategory {
        UNNotificationCategory(
            identifier: category.identifier,
            actions: category.actions.map {
                UNNotificationAction(
                    identifier: $0.identifier,
                    title: $0.buttonTitle,
                    options: $0.opensApp ? [.foreground] : []
                )
            },
            intentIdentifiers: [],
            options: []
        )
    }

    /// One planned notification, as the OS wants it.
    ///
    /// A calendar trigger rather than a time-interval one. The difference
    /// shows up on a laptop that was asleep at the fire time: an interval
    /// trigger counts down from when it was armed, a calendar trigger names an
    /// instant, and a reminder for 09:00 that arrives at 09:00 is the entire
    /// feature.
    ///
    /// The components are in UTC and say so, which pins the trigger to
    /// `fireAtMs` itself: in the reader's zone, the hour a clock change
    /// repeats names two instants. Without a zone the system reads them as
    /// floating wall-clock time in whatever zone the device is in when the
    /// trigger fires, so a 09:00 Toronto reminder armed in Toronto fires at
    /// 09:00 London time after a move to London. Floating and all-day times
    /// lose nothing: a zone change makes the core re-plan in the new zone
    /// (``TimeZoneWatch``), their `fireAtMs` moves, and so does the revision,
    /// so they are re-armed at the new instant.
    ///
    /// An alert that is already due has no trigger at all, which the OS reads
    /// as "now".
    static func request(
        for notification: PlannedNotification,
        now: Date = .now
    ) -> UNNotificationRequest {
        let content = UNMutableNotificationContent()
        content.title = notification.title
        if !notification.body.isEmpty { content.body = notification.body }
        content.categoryIdentifier = notification.category.identifier
        content.sound = .default
        content.interruptionLevel = interruptionLevel(notification.level)
        var info: [String: String] = [
            ReminderPayload.entity: notification.entity,
            ReminderPayload.link: notification.link?.url?.absoluteString ?? ""
        ]
        info[ReminderPayload.revision] = notification.revision
        info[ReminderPayload.occurrence] = notification.occurrence
        content.userInfo = info
        let fire = Date(timeIntervalSince1970: Double(notification.fireAtMs) / 1000)
        let trigger: UNNotificationTrigger? = notification.postsWhenDue && fire <= now
            ? nil
            : UNCalendarNotificationTrigger(dateMatching: components(of: fire), repeats: false)
        return UNNotificationRequest(
            identifier: notification.identifier,
            content: content,
            trigger: trigger
        )
    }

    /// The calendar components of an instant, in UTC **with that zone**: UTC
    /// repeats no hour, and the trigger fires at that instant wherever the
    /// device is by then.
    static func components(of fire: Date) -> DateComponents {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .gmt
        return calendar.dateComponents(
            [.timeZone, .year, .month, .day, .hour, .minute, .second],
            from: fire
        )
    }

    /// The catalog's level, as the OS spells it. Time-sensitive needs the
    /// entitlement to be honoured; without it the system delivers the request
    /// as active, which is the documented degradation (§Platform mechanisms).
    static func interruptionLevel(_ level: InterruptionLevel) -> UNNotificationInterruptionLevel {
        switch level {
        case .passive: .passive
        case .active: .active
        case .timeSensitive: .timeSensitive
        }
    }
}

/// The keys in a notification's `userInfo`.
enum ReminderPayload {
    static let entity = "sunrise.entity"
    static let link = "sunrise.link"
    /// The core's revision, read back by the next re-plan.
    static let revision = "sunrise.revision"
    /// Which firing it is, read back by the next re-plan and by a button.
    static let occurrence = "sunrise.occurrence"
}

extension NotificationAction {
    /// Every button of the catalog, for reading one back from the OS.
    static let known: [NotificationAction] = [
        .markDone, .snoozeOneHour, .snoozeTomorrow, .snoozeFiveMinutes, .snoozeFifteenMinutes,
        .defer, .skip, .startFocus, .planMyDay, .openTriage, .moveOpenToTomorrow, .open,
        .seeTomorrow, .addFiveMinutes, .startBreak, .endSession, .reviewTimes, .keep, .startReview,
        .openSyncStatus, .reviewDevices, .reviewSecurity, .reconnect, .openHereNow
    ]

    /// The prefix of a button's identifier.
    static let identifierPrefix = "sunrise.catalog."

    /// The identifier the OS hands back when this button is pressed.
    var identifier: String { "\(Self.identifierPrefix)\(tag)" }

    /// Read a button back from its identifier.
    init?(identifier: String) {
        guard identifier.hasPrefix(Self.identifierPrefix) else { return nil }
        let tag = identifier.dropFirst(Self.identifierPrefix.count)
        guard let action = Self.known.first(where: { $0.tag == tag }) else { return nil }
        self = action
    }

    /// Its name in an identifier.
    var tag: String {
        switch self {
        case .markDone: "mark_done"
        case .snoozeOneHour: "snooze_one_hour"
        case .snoozeTomorrow: "snooze_tomorrow"
        case .snoozeFiveMinutes: "snooze_five_minutes"
        case .snoozeFifteenMinutes: "snooze_fifteen_minutes"
        case .defer: "defer"
        case .skip: "skip"
        case .startFocus: "start_focus"
        case .planMyDay: "plan_my_day"
        case .openTriage: "open_triage"
        case .moveOpenToTomorrow: "move_open_to_tomorrow"
        case .open: "open"
        case .seeTomorrow: "see_tomorrow"
        case .addFiveMinutes: "add_five_minutes"
        case .startBreak: "start_break"
        case .endSession: "end_session"
        case .reviewTimes: "review_times"
        case .keep: "keep"
        case .startReview: "start_review"
        case .openSyncStatus: "open_sync_status"
        case .reviewDevices: "review_devices"
        case .reviewSecurity: "review_security"
        case .reconnect: "reconnect"
        case .openHereNow: "open_here_now"
        }
    }

    /// What the button says.
    var buttonTitle: String {
        switch self {
        case .markDone: L10n.Notifications.markDone
        case .snoozeOneHour: L10n.Notifications.actionSnoozeHour
        case .snoozeTomorrow: L10n.Notifications.snoozeTomorrow
        case .snoozeFiveMinutes: L10n.Notifications.actionSnoozeFiveMinutes
        case .snoozeFifteenMinutes: L10n.Notifications.actionSnoozeFifteenMinutes
        case .defer: L10n.Notifications.actionDefer
        case .skip: L10n.Notifications.actionSkip
        case .startFocus: L10n.Notifications.actionStartFocus
        case .planMyDay: L10n.Notifications.actionPlanMyDay
        case .openTriage: L10n.Notifications.actionOpenTriage
        case .moveOpenToTomorrow: L10n.Notifications.actionMoveOpenToTomorrow
        case .open: L10n.Notifications.actionOpen
        case .seeTomorrow: L10n.Notifications.actionSeeTomorrow
        case .addFiveMinutes: L10n.Notifications.actionAddFiveMinutes
        case .startBreak: L10n.Notifications.actionStartBreak
        case .endSession: L10n.Notifications.actionEndSession
        case .reviewTimes: L10n.Notifications.actionReviewTimes
        case .keep: L10n.Notifications.actionKeep
        case .startReview: L10n.Notifications.actionStartReview
        case .openSyncStatus: L10n.Notifications.actionOpenSyncStatus
        case .reviewDevices: L10n.Notifications.actionReviewDevices
        case .reviewSecurity: L10n.Notifications.actionReviewSecurity
        case .reconnect: L10n.Notifications.actionReconnect
        case .openHereNow: L10n.Notifications.actionOpenHereNow
        }
    }

    /// Whether pressing it changes the vault, which the core does
    /// (``ReminderScheduler/press(_:)``). Every other button opens something.
    var runsInCore: Bool {
        switch self {
        case .markDone, .snoozeOneHour, .snoozeTomorrow, .snoozeFiveMinutes, .snoozeFifteenMinutes,
             .skip, .startFocus, .addFiveMinutes, .startBreak, .endSession:
            true
        default:
            false
        }
    }

    /// Whether pressing it brings the app forward: it opens a screen, or
    /// starts a session whose screen is the next thing to look at.
    var opensApp: Bool { self == .startFocus || !(runsInCore || self == .keep) }
}

/// A button pressed on a notification, by what the core knows it as.
///
/// Small enough to hold until a vault opens, and safe to run late: the core
/// acts only while this firing of the notification still stands.
struct NotificationPress: Equatable, Sendable {
    /// The notification's identifier.
    let identifier: String
    /// Which firing of it; empty on one an older build scheduled, which
    /// stands for nothing.
    let occurrence: String
    let action: NotificationAction
}

/// What the user did with a notification, as something the app can follow.
enum ReminderResponse {
    /// What `actionIdentifier` asks for, or `nil` for a swipe, a Keep, a
    /// button this build does not know and a tap on a notification with
    /// nowhere to go.
    ///
    /// Takes no `UserNotifications` type, because an app cannot construct a
    /// `UNNotificationResponse` and so could not test this half.
    static func link(
        actionIdentifier: String,
        identifier: String,
        payload: [AnyHashable: Any]
    ) -> DeepLink? {
        let text = { (key: String) in payload[key] as? String ?? "" }
        let link = URL(string: text(ReminderPayload.link)).flatMap(DeepLink.init(url:))
        if actionIdentifier == UNNotificationDefaultActionIdentifier { return link }
        switch NotificationAction(identifier: actionIdentifier) {
        case nil, .keep, .reconnect: return nil
        case .openTriage: return .triage
        // The brief itself opens the morning summary; its button, the plan.
        case .planMyDay: return .planMyDay
        // An alert is posted once and is in no plan, so there is no firing to
        // check. The one alert with this button is a place arrival's, and
        // completing its task twice is completing it once.
        case .markDone where identifier.hasPrefix(NotificationCatalog.prefixes.alert):
            let task = text(ReminderPayload.entity)
            return task.isEmpty ? nil : .task(task, .complete)
        case let action? where action.runsInCore:
            return .press(NotificationPress(
                identifier: identifier,
                occurrence: text(ReminderPayload.occurrence),
                action: action
            ))
        default: return link
        }
    }
}

/// The `UNUserNotificationCenterDelegate`, and nothing else.
///
/// `@unchecked Sendable` with a straight face: the one stored property is a
/// `let` closure that is itself `@Sendable`, and `NSObject` contributes no
/// mutable state. The alternative — isolating the class to the main actor —
/// would not compile against a delegate protocol whose isolation this app does
/// not control.
final class ReminderResponder: NSObject, UNUserNotificationCenterDelegate, @unchecked Sendable {
    private let handle: @Sendable @MainActor (DeepLink) async -> Void

    init(handle: @escaping @Sendable @MainActor (DeepLink) async -> Void) {
        self.handle = handle
    }

    /// Returns once what was asked for is done: iOS suspends an app it woke
    /// for a button as soon as this does.
    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        let request = response.notification.request
        guard let link = ReminderResponse.link(
            actionIdentifier: response.actionIdentifier,
            identifier: request.identifier,
            payload: request.content.userInfo
        ) else { return }
        await handle(link)
    }

    /// Show reminders even while Sunrise is the front app.
    ///
    /// The default is to swallow them, which would mean the one alert most
    /// worth seeing — the block starting in fifteen minutes, while you are
    /// looking at the app — is the one that never appears.
    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }
}
