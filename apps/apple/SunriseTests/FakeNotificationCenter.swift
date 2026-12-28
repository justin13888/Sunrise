import Foundation

@testable import Sunrise

/// A notification service that answers, and remembers what it was asked.
///
/// An actor, because the scheduler holds it as a `Sendable` collaborator and
/// the real one is a process-wide singleton. It models the two behaviours that
/// matter: `pending` grows when something is scheduled and shrinks when it is
/// cancelled, so a second reconcile sees the first one's work — which is the
/// whole thing under test.
actor FakeNotificationCenter: NotificationCenterClient {
    private var status: NotificationAuthorization
    /// What the system will answer when asked.
    private let answersRequestWith: NotificationAuthorization
    private(set) var pending: [String] = []
    private(set) var scheduled: [PlannedNotification] = []
    private(set) var cancelled: [String] = []
    private(set) var requestCount = 0
    /// What is on screen, by identifier, with its occurrence.
    private(set) var delivered: [DeliveredNotificationItem] = []
    /// What was installed, and when it can be asked.
    nonisolated let installed = Installed()

    @MainActor
    final class Installed {
        fileprivate(set) var delegate: ReminderResponder?
        fileprivate(set) var categoryRegistrations = 0
        nonisolated init() {}
    }

    init(
        status: NotificationAuthorization = .authorized,
        answersRequestWith: NotificationAuthorization? = nil
    ) {
        self.status = status
        self.answersRequestWith = answersRequestWith ?? status
    }

    func authorization() async -> NotificationAuthorization { status }

    func requestAuthorization() async -> NotificationAuthorization {
        requestCount += 1
        status = answersRequestWith
        return status
    }

    /// What the time-sensitive setting reads as, and how often it was read.
    private var timeSensitive: TimeSensitiveDelivery = .allowed
    private(set) var timeSensitiveReads = 0

    func setTimeSensitive(_ delivery: TimeSensitiveDelivery) { timeSensitive = delivery }

    func timeSensitiveDelivery() async -> TimeSensitiveDelivery {
        timeSensitiveReads += 1
        return timeSensitive
    }

    @MainActor func registerCategories() { installed.categoryRegistrations += 1 }

    @MainActor func install(delegate: ReminderResponder) { installed.delegate = delegate }

    /// The revision each pending request was scheduled with, as the real
    /// service keeps it in the request's `userInfo`.
    private var revisions: [String: String] = [:]

    func pendingRequests() async -> [PendingNotificationItem] {
        pending.map { PendingNotificationItem(identifier: $0, revision: revisions[$0]) }
    }

    func deliveredNotifications() async -> [DeliveredNotificationItem] { delivered }

    func removeDelivered(identifiers: [String]) async {
        delivered.removeAll { identifiers.contains($0.identifier) }
    }

    /// Put `notification` on screen, as the OS does when it fires.
    func fire(_ notification: PlannedNotification) {
        pending.removeAll { $0 == notification.identifier }
        delivered.append(DeliveredNotificationItem(
            identifier: notification.identifier,
            occurrence: notification.occurrence
        ))
    }

    /// Requests whose identifier starts with this are refused, as the real
    /// service refuses one it cannot hold.
    private var refusing: String?

    func refuse(prefix: String?) { refusing = prefix }

    struct Refused: Error {}

    func schedule(_ notification: PlannedNotification) async throws {
        if let refusing, notification.identifier.hasPrefix(refusing) { throw Refused() }
        scheduled.append(notification)
        revisions[notification.identifier] = notification.revision
        if !pending.contains(notification.identifier) {
            pending.append(notification.identifier)
        }
    }

    func cancel(identifiers: [String]) async {
        cancelled.append(contentsOf: identifiers)
        pending.removeAll { identifiers.contains($0) }
    }

    /// What was handed over, pending and withdrawn among the reminders alone:
    /// a fresh vault also has the two briefs planned, at the default 08:00
    /// and 20:00, and the tests about reminders are not about those.
    var reminders: [PlannedNotification] { scheduled.filter { Self.isReminder($0.identifier) } }
    var pendingReminders: [String] { pending.filter(Self.isReminder) }
    var cancelledReminders: [String] { cancelled.filter(Self.isReminder) }

    private static func isReminder(_ identifier: String) -> Bool {
        identifier.hasPrefix("sunrise.notify.task_reminder.")
    }

    /// Hand a request to the fake as if another part of the app, or an
    /// earlier run, had scheduled it.
    func hold(_ identifier: String, revision: String? = nil) {
        if !pending.contains(identifier) { pending.append(identifier) }
        revisions[identifier] = revision
    }
}

extension AppSurfaces {
    /// Surfaces over a notification service of their own. A vault's schedule
    /// is followed from the moment it is attached, and the real service's
    /// pending list is the machine's.
    static func isolated(widgets: WidgetFeed? = nil) -> AppSurfaces {
        AppSurfaces(widgets: widgets, notificationCenter: FakeNotificationCenter())
    }
}

extension ReminderScheduler {
    /// The task reminders alone: a fresh vault also has the two briefs
    /// planned, at the default 08:00 and 20:00.
    var reminders: [PlannedNotification] {
        scheduled.filter { $0.category == ReminderCategory(.taskReminder) }
    }
}

extension NotificationPress {
    /// `action` pressed on `notification`, as the OS hands it back.
    init(of notification: PlannedNotification, _ action: NotificationAction) {
        self.init(
            identifier: notification.identifier,
            occurrence: notification.occurrence ?? "",
            action: action
        )
    }
}
