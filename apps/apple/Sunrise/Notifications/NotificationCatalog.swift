import Foundation

/// A set of buttons the OS knows by an identifier: one per kind of the
/// catalog, and one more for a kind with another shape (a morning brief that
/// names the triage queue, and the end of a break).
///
/// The buttons are the core's (`docs/08-features/notifications.md` §Catalog),
/// read rather than listed here.
struct ReminderCategory: Hashable, Sendable {
    let kind: NotificationKind
    var isOtherShape = false

    init(_ kind: NotificationKind, isOtherShape: Bool = false) {
        self.kind = kind
        self.isOtherShape = isOtherShape
    }

    /// The category of a notification the core planned with `actions`.
    init(_ kind: NotificationKind, showing actions: [NotificationAction]) {
        let other = NotificationCatalog.info(kind)?.otherActions ?? []
        self.init(kind, isOtherShape: !other.isEmpty && actions == other)
    }

    /// Every category this app registers, in catalog order.
    static let all: [ReminderCategory] = NotificationCatalog.kinds.flatMap { info in
        info.otherActions.isEmpty
            ? [ReminderCategory(info.kind)]
            : [ReminderCategory(info.kind), ReminderCategory(info.kind, isOtherShape: true)]
    }

    /// What the OS knows it by.
    var identifier: String {
        "sunrise.category.\(NotificationCatalog.tag(of: kind))\(isOtherShape ? ".other" : "")"
    }

    /// Its buttons, in the catalog's order.
    var actions: [NotificationAction] {
        let info = NotificationCatalog.info(kind)
        return (isOtherShape ? info?.otherActions : info?.actions) ?? []
    }
}

/// The core's catalog of notification kinds, read once
/// (`docs/08-features/notifications.md` §Catalog).
///
/// Data, not a list kept here: a kind's key, default and buttons are the
/// core's, and Settings and the category registration read them from the same
/// table the planner does.
enum NotificationCatalog {
    /// Every kind, in catalog order.
    static let kinds: [NotificationKindInfo] = notificationCatalog()

    /// The kinds Settings lists: the ones this app sends. A switch for a kind
    /// that never comes would be a promise nothing keeps (#1485).
    static let listed: [NotificationKindInfo] = kinds.filter(\.sent)

    /// The identifier namespaces of everything this app posts, and of the
    /// alerts among it.
    static let prefixes: NotificationPrefixes = notificationPrefixes()

    /// One kind's row.
    static func info(_ kind: NotificationKind) -> NotificationKindInfo? {
        kinds.first { $0.kind == kind }
    }

    /// A kind's name in keys and identifiers: `morning_brief`.
    static func tag(of kind: NotificationKind) -> String {
        info(kind)?.tag ?? "unknown"
    }

    /// Whether `kind` is on in `policy`. A kind the policy does not list is
    /// on: the policy lists every kind, so that only happens across a version
    /// skew, where staying quiet would be the surprise.
    static func isOn(_ kind: NotificationKind, in policy: NotificationPolicyItem) -> Bool {
        policy.toggles.first { $0.kind == kind }?.enabled ?? true
    }

    /// 12- or 24-hour, as this locale writes a time: what the core words a
    /// "held from 06:15" body in.
    static func clockStyle(locale: Locale = .current) -> ClockStyle {
        let pattern = DateFormatter.dateFormat(fromTemplate: "j", options: 0, locale: locale) ?? ""
        return pattern.contains("a") ? .h12 : .h24
    }
}

/// One local notification to hand the OS.
///
/// Deliberately not a `UNNotificationRequest`: everything about it is decided
/// before the `UserNotifications` types appear, in the thin client that hands
/// it over, so it can be asserted without a notification service.
struct PlannedNotification: Equatable, Sendable {
    /// Stable across re-plans: what it is about, never the fire time.
    let identifier: String
    /// The core's, stored with the request and handed back on the next
    /// re-plan, so an unchanged one is left alone.
    var revision: String?
    /// Which firing it is, stored too: a button acts only on this one.
    var occurrence: String?
    let title: String
    /// Empty when the title says everything.
    var body = ""
    let category: ReminderCategory
    /// Epoch ms, after lead time, focus and quiet hours.
    let fireAtMs: Int64
    /// What it is about; empty when that is no entity (a brief).
    var entity: EntityRef = ""
    /// What tapping the body opens; `nil` opens the app where it was.
    let link: DeepLink?
    /// How loud.
    var level: InterruptionLevel = .active
    /// Post at once when ``fireAtMs`` has passed: the alerts, which are
    /// raised on an event rather than ahead of one.
    var postsWhenDue = false
}

extension PlannedNotification {
    /// One the core planned. `alert` marks the ones to post now, which wait
    /// only where focus or quiet hours moved them.
    init(_ item: PlannedNotificationItem, alert: Bool = false) {
        let said = item.notice?.words ?? (item.title, item.body)
        self.init(
            identifier: item.identifier,
            revision: item.revision,
            occurrence: item.occurrence,
            title: said.0,
            body: said.1,
            category: ReminderCategory(item.kind, showing: item.actions),
            fireAtMs: item.fireAtMs,
            entity: item.entity ?? "",
            link: URL(string: item.link).flatMap(DeepLink.init(url:)),
            level: item.level,
            postsWhenDue: alert
        )
    }
}

extension IdentityNotice {
    /// The title and the line. The core says what happened to the account identity, and
    /// the sentence is the catalog's.
    var words: (String, String) {
        typealias Words = L10n.Common.IdentityNotice
        let named = { (name: String?) in name ?? Words.aDevice }
        return switch self {
        case let .replaced(by): (Words.replacedTitle, Words.replacedBody(name: named(by)))
        case let .contested(by, thisDevice, removed, removal):
            (Words.contestedTitle, Self.contested(named(by), removal: removal) + Self.removals(removed)
                + (thisDevice ? Words.contestedOwnBody : Words.contestedBody(name: named(by))))
        case let .refused(by, remover, here, both):
            (Words.refusedTitle, Self.refused(named(by), by: remover, here: here, removedToo: both))
        case let .doubted(by, remover, both):
            (Words.doubtedTitle(name: named(by)), Self.doubted(named(by), by: remover, removedToo: both))
        case let .removalUnfinished(device):
            (Words.unfinishedTitle(name: named(device)), Words.unfinishedBody(name: named(device)))
        }
    }

    /// How the maker of the other list, `name`, was removed itself.
    private static func contested(_ name: String, removal: RemovalRow?) -> String {
        typealias Words = L10n.Common.IdentityNotice
        guard let removal else { return "" }
        if removal.here { return Words.contestedMakerRemovedHere(name: name) + " " }
        guard let remover = removal.by else { return Words.contestedMakerRemoved(name: name) + " " }
        return (removal.removerRemoved
            ? Words.contestedMakerRemovedBoth(remover: remover, name: name)
            : Words.contestedMakerRemovedBy(remover: remover, name: name)) + " "
    }

    /// What to say of the devices that the other list removed, and who removed each.
    private static func removals(_ removed: [RemovedByRow]) -> String {
        typealias Words = L10n.Common.IdentityNotice
        guard !removed.isEmpty else { return "" }
        let said = removed.map {
            let named = ListFormatter.localizedString(byJoining: $0.devices)
            return Words.contestedRemovedBy(remover: $0.by, devices: named)
        }
        return (said + [Words.contestedNotCounted, ""]).joined(separator: " ")
    }

    private static func doubted(_ name: String, by remover: String?, removedToo: Bool) -> String {
        typealias Words = L10n.Common.IdentityNotice
        guard let remover else { return Words.doubtedBody(name: name) }
        return removedToo
            ? Words.doubtedBothBody(name: name, remover: remover)
            : Words.doubtedByBody(name: name, remover: remover)
    }

    /// How `name` came to be removed. Where the one that did it was removed too, this
    /// device cannot tell which of the two is the person's, and says so.
    private static func refused(_ name: String, by remover: String?, here: Bool, removedToo: Bool) -> String {
        typealias Words = L10n.Common.IdentityNotice
        if here { return Words.refusedHereBody(name: name) }
        guard let remover else { return Words.refusedBody(name: name) }
        return removedToo
            ? Words.refusedBothBody(remover: remover, name: name)
            : Words.refusedByBody(remover: remover, name: name)
    }
}

extension NotificationKind {
    /// Its row in Settings → Notifications.
    var settingsTitle: String {
        typealias Kinds = L10n.Account.NotificationKinds
        return switch self {
        case .taskReminder: Kinds.taskReminder
        case .deadline: Kinds.deadline
        case .routineDue: Kinds.routineDue
        case .blockStart: Kinds.blockStart
        case .morningBrief: Kinds.morningBrief
        case .triageNudge: Kinds.triageNudge
        case .eveningPlan: Kinds.eveningPlan
        case .windDown: Kinds.windDown
        case .focusEnd: Kinds.focusEnd
        case .timezoneChanged: Kinds.timezoneChanged
        case .weeklyReview: Kinds.weeklyReview
        case .syncStalled: Kinds.syncStalled
        case .devicePaired: Kinds.devicePaired
        case .deviceRevoked: Kinds.deviceRevoked
        case .recoveryCode: Kinds.recoveryCode
        case .calendarReconnect: Kinds.calendarReconnect
        case .sharedChange: Kinds.sharedChange
        case .placeArrival: Kinds.placeArrival
        }
    }

    /// The command that does in the app what this kind's notification opens,
    /// where the keymap binds one — the key hint its Settings row shows
    /// (`docs/08-features/notifications.md` §Settings → Notifications): the
    /// two briefs, the triage queue for its nudge, Mark Done for the task
    /// kinds, and Focus for a block.
    var keyAction: AppAction? {
        switch self {
        case .morningBrief: .morningSummary
        case .triageNudge: .triage
        case .eveningPlan, .windDown: .endOfDay
        case .taskReminder, .deadline, .routineDue: .markDone
        case .blockStart: .focusMode
        default: nil
        }
    }

    /// That command's key in `keymap`, or nothing where it has none.
    func keyLabel(in keymap: Keymap) -> String {
        keyAction.map(keymap.shortcutLabel(for:)) ?? ""
    }
}
