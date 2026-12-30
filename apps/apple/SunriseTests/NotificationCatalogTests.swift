import Foundation
import Testing
import UserNotifications

@testable import Sunrise

/// The core's catalog, and how this client hands what is planned from it to
/// the OS (`docs/08-features/notifications.md` §Catalog).
struct NotificationCatalogTests {
    private let taskID = "tsk_01ARZ3NDEKTSV4RRFFQ69G5FAV"

    private func item(
        _ kind: NotificationKind,
        link: String = "sunrise://morning",
        entity: EntityRef? = nil,
        actions: [NotificationAction]? = nil,
        fireAtMs: Int64 = 1_700_000_000_000,
        notice: IdentityNotice? = nil
    ) -> PlannedNotificationItem {
        PlannedNotificationItem(
            identifier: "sunrise.notify.\(NotificationCatalog.tag(of: kind))",
            revision: "\(fireAtMs).abc",
            kind: kind,
            occurrence: "2023-11-14",
            title: "Good morning",
            body: "Plan your day",
            notice: notice,
            entity: entity,
            subject: nil,
            count: nil,
            link: link,
            actions: actions ?? NotificationCatalog.info(kind)?.actions ?? [],
            level: NotificationCatalog.info(kind)?.level ?? .active,
            fireAtMs: fireAtMs,
            deferredFromMs: nil
        )
    }

    /// One category per shape of each kind, with the catalog's buttons in the
    /// catalog's order.
    @Test
    func everyKindOfTheCatalogHasACategoryWithItsButtons() {
        let categories = ReminderCategory.all
        #expect(Set(categories.map(\.identifier)).count == categories.count, "no two share an identifier")
        for info in NotificationCatalog.kinds {
            for actions in [info.actions, info.otherActions] where !actions.isEmpty {
                let category = ReminderCategory(info.kind, showing: actions)
                #expect(categories.contains(category), "\(info.tag)")
                let registered = SystemNotificationCenter.category(category)
                #expect(registered.actions.map(\.identifier) == actions.map(\.identifier), "\(info.tag)")
            }
        }
    }

    /// What happened to the account identity comes in parts, and the words are the
    /// catalog's: every one has a title, and a line that names the device.
    @Test(arguments: [
        IdentityNotice.replaced(by: "Old laptop"),
        .contested(by: "Old laptop", thisDevice: false, removed: [], removal: nil),
        .refused(by: "Old laptop", removedBy: nil, removedHere: false, removerRemoved: false),
        .refused(by: "Old laptop", removedBy: nil, removedHere: true, removerRemoved: false),
        .doubted(by: "Old laptop", removedBy: nil, removerRemoved: false),
        .doubted(by: "Old laptop", removedBy: "Phone", removerRemoved: false),
        .removalUnfinished(device: "Old laptop")
    ])
    func aNoticeOfTheIdentityIsSaidInTheCatalogsWords(notice: IdentityNotice) {
        let shown = PlannedNotification(item(.recoveryCode, notice: notice))
        #expect(!shown.title.isEmpty && shown.title != "Good morning")
        #expect(shown.body.contains("Old laptop"))
    }

    /// Of two devices that removed each other, the notice names both.
    @Test
    func aRefusalSaysWhoRemovedTheDeviceAndWhetherThatOneWasRemovedToo() {
        let words = { (removedToo: Bool) in
            IdentityNotice.refused(
                by: "Mac", removedBy: "Phone", removedHere: false, removerRemoved: removedToo
            ).words.1
        }
        #expect(words(false).contains("Phone") && words(false).contains("Mac"))
        #expect(words(true).contains("Phone was removed as well"))
        #expect(!words(false).contains("as well"))
        let doubted = IdentityNotice.doubted(by: "Mac", removedBy: "Phone", removerRemoved: true).words.1
        #expect(doubted.contains("Phone was removed as well") && doubted.contains("cannot tell"))
    }

    /// A removal that does not count here is said first, with who made it, whoever made the other list.
    @Test(arguments: [false, true])
    func aRemovalThatDoesNotCountIsInTheNotice(own: Bool) {
        let removed = RemovedByRow(by: "Tablet (0304)", byMaker: false, devices: ["Phone (0102)"])
        let notice = IdentityNotice.contested(
            by: "Mac", thisDevice: own, removed: [removed], removal: nil
        )
        let said = notice.words.1
        #expect(said.hasPrefix("Tablet (0304) removed Phone (0102). "))
        #expect(said.contains("does not count here"))
    }

    /// Where the maker of the other list was removed, the notice says so, and who did it.
    @Test
    func aNoticeSaysHowTheMakerOfTheOtherListWasRemoved() {
        let words = { (by: String?, here: Bool, both: Bool) -> String in
            let removal = RemovalRow(by: by, here: here, removerRemoved: both)
            let notice = IdentityNotice.contested(
                by: "Mac", thisDevice: false, removed: [], removal: removal
            )
            return notice.words.1
        }
        #expect(words("Phone", false, false).hasPrefix("Phone removed Mac. Mac renewed"))
        #expect(words("Phone", false, true).contains("Phone was removed as well"))
        #expect(words(nil, true, false).hasPrefix("You removed Mac"))
        #expect(words(nil, false, false).hasPrefix("Mac was removed"))
    }

    /// The buttons #1485 found missing.
    @Test
    func aBlockStartsFocusAndARoutineCanBeSkipped() {
        #expect(ReminderCategory(.blockStart).actions == [.startFocus, .snoozeFiveMinutes])
        #expect(ReminderCategory(.routineDue).actions.contains(.skip))
        #expect(ReminderCategory(.focusEnd, isOtherShape: true).actions == [.addFiveMinutes, .endSession])
    }

    /// Settings lists what this app sends: every kind but the calendar
    /// reconnect, which nothing sends yet.
    @Test
    func settingsListsOnlyTheKindsThisAppSends() {
        let unlisted = NotificationCatalog.kinds.filter { !NotificationCatalog.listed.contains($0) }
        #expect(unlisted.map(\.kind) == [.calendarReconnect])
    }

    /// A button pressed comes back as the same action, and the ones that open
    /// a screen bring the app forward.
    @Test
    func everyCatalogButtonRoundTripsThroughItsIdentifier() {
        for action in NotificationAction.known {
            #expect(NotificationAction(identifier: action.identifier) == action)
            #expect(!action.buttonTitle.isEmpty)
        }
        #expect(Set(NotificationAction.known.map(\.tag)).count == NotificationAction.known.count)
        #expect(NotificationAction(identifier: "sunrise.catalog.nonsense") == nil)
        // It can leave the task where it is, so it does not say "Defer".
        #expect(NotificationAction.snoozeOneHour.buttonTitle == "Snooze 1 Hour")
        #expect(SnoozeSpan.oneHour.buttonTitle == "Defer 1 Hour")
        #expect(NotificationAction.openTriage.opensApp)
        #expect(!NotificationAction.markDone.opensApp)
        #expect(!NotificationAction.snoozeFifteenMinutes.opensApp)
        #expect(NotificationAction.startFocus.opensApp && NotificationAction.startFocus.runsInCore)
        #expect(!NotificationAction.endSession.opensApp)
    }

    /// The core's words, instant, revision, level and link reach the request
    /// unchanged.
    @Test
    func whatTheCorePlannedIsHandedOverAsItIs() {
        let deadline = PlannedNotification(item(.deadline, link: "sunrise://task/\(taskID)", entity: taskID))
        #expect(deadline.identifier == "sunrise.notify.deadline")
        #expect(deadline.category == ReminderCategory(.deadline))
        #expect(deadline.link == .task(taskID, .open))
        #expect(deadline.entity == taskID)
        #expect(deadline.revision == "1700000000000.abc")
        #expect(deadline.occurrence == "2023-11-14")
        #expect(!deadline.postsWhenDue)

        let brief = PlannedNotification(item(.morningBrief, actions: [.planMyDay, .openTriage]))
        #expect(brief.entity.isEmpty)
        #expect(brief.link == .morningSummary)
        #expect(brief.category == ReminderCategory(.morningBrief, isOtherShape: true))
        #expect(PlannedNotification(item(.devicePaired), alert: true).postsWhenDue)
    }

    /// Every link the core puts on a notification is one this app follows.
    @Test
    func theCoresOwnLinksAllLandSomewhere() throws {
        let session = "fcs_01ARZ3NDEKTSV4RRFFQ69G5FAV"
        let landings: [(String, ShellRequest)] = [
            ("sunrise://review", .destination(.review, reveal: nil)),
            ("sunrise://shared", .sheet(.settings)),
            ("sunrise://entity/\(session)", .destination(.focus, reveal: nil)),
            ("sunrise://sync", .sheet(.settings)),
            ("sunrise://triage", .sheet(.triage))
        ]
        for (text, request) in landings {
            let link = try #require(URL(string: text).flatMap(DeepLink.init(url:)), "\(text)")
            #expect(link.request == request, "\(text)")
            #expect(link.url?.absoluteString == text)
        }
    }

    /// The request the OS gets: the revision is stored for the next re-plan
    /// to read back, the level is the catalog's, and an alert already due
    /// fires now instead of at an instant that has passed.
    @Test
    func theRequestCarriesTheRevisionTheLevelAndAnAlertsImmediacy() throws {
        let now = Date(timeIntervalSince1970: 1_700_000_100)
        let wind = SystemNotificationCenter.request(
            for: PlannedNotification(item(.windDown)),
            now: now
        )
        #expect(wind.content.userInfo[ReminderPayload.revision] as? String == "1700000000000.abc")
        #expect(wind.content.userInfo[ReminderPayload.occurrence] as? String == "2023-11-14")
        #expect(wind.content.categoryIdentifier == ReminderCategory(.windDown).identifier)

        let alert = SystemNotificationCenter.request(
            for: PlannedNotification(item(.devicePaired, link: "sunrise://devices"), alert: true),
            now: now
        )
        #expect(alert.trigger == nil, "due already: posted now")
        #expect(alert.content.interruptionLevel == .timeSensitive)

        let later = item(.devicePaired, fireAtMs: 1_700_000_200_000)
        let held = SystemNotificationCenter.request(
            for: PlannedNotification(later, alert: true),
            now: now
        )
        #expect(held.trigger is UNCalendarNotificationTrigger, "held by quiet hours: fires when they end")
    }

    /// An armed trigger keeps its instant across a zone change: the
    /// components carry their zone, so they do not drift to the same wall
    /// clock in the new one (#520).
    @Test
    func aTriggerKeepsItsInstantInAnotherZone() throws {
        let fire = Date(timeIntervalSince1970: 1_700_000_000)
        let components = SystemNotificationCenter.components(of: fire)
        #expect(components.timeZone == .gmt)
        var london = Calendar(identifier: .gregorian)
        london.timeZone = try #require(TimeZone(identifier: "Europe/London"))
        #expect(london.date(from: components) == fire)
    }
}

/// What the user did to a notification, as what the app follows.
///
/// Split from `UserNotifications` because a `UNNotificationResponse` cannot be
/// constructed by an app at all — so without this split the mapping from
/// button to command would be the one part of the feature no test could reach.
struct ReminderResponseTests {
    private let taskID = "tsk_01ARZ3NDEKTSV4RRFFQ69G5FAV"

    private func link(
        _ action: String,
        on identifier: String = "sunrise.notify.task_reminder.1",
        _ payload: [AnyHashable: Any] = [:]
    ) -> DeepLink? {
        ReminderResponse.link(actionIdentifier: action, identifier: identifier, payload: payload)
    }

    /// Every button with work in the vault names the firing it was pressed on.
    @Test
    func aButtonThatChangesTheVaultNamesTheFiringItWasOn() {
        let payload = [ReminderPayload.occurrence: "17", ReminderPayload.link: "sunrise://task/\(taskID)"]
        for action in NotificationAction.known where action.runsInCore {
            let press = NotificationPress(
                identifier: "sunrise.notify.task_reminder.1", occurrence: "17", action: action
            )
            #expect(link(action.identifier, payload) == .press(press))
        }
    }

    @Test
    func aButtonThatOpensGoesWhereTheNotificationPoints() {
        let brief = [ReminderPayload.link: "sunrise://morning"]
        #expect(link(UNNotificationDefaultActionIdentifier, brief) == .morningSummary)
        #expect(link(NotificationAction.planMyDay.identifier, brief) == .planMyDay)
        #expect(link(NotificationAction.openTriage.identifier, brief) == .triage)
        #expect(link(NotificationAction.keep.identifier, brief) == nil)
    }

    /// A place arrival is posted, never planned, so its Mark Done names the
    /// task rather than a firing.
    @Test
    func markDoneOnAnArrivalCompletesItsTask() {
        let done = NotificationAction.markDone.identifier
        let arrival = link(done, on: PlaceArrival.identifier, [ReminderPayload.entity: taskID])
        #expect(arrival == .task(taskID, .complete))
        #expect(link(done, on: PlaceArrival.identifier, [ReminderPayload.entity: ""]) == nil)
    }

    /// Everything unrecognised is dropped rather than guessed at: a swipe, a
    /// button from a newer build, and a tap on a payload with no link.
    @Test
    func anythingUnrecognisedIsDropped() {
        #expect(link(UNNotificationDismissActionIdentifier) == nil)
        #expect(link("sunrise.catalog.detonate") == nil)
        #expect(link(UNNotificationDefaultActionIdentifier) == nil)
    }
}

/// The key that a kind's row in Settings shows.
struct NotificationKeyTests {
    @Test
    func aKindShowsTheKeyOfWhatItOpens() {
        #expect(NotificationKind.morningBrief.keyLabel(in: .standard) == "⌥⌘M")
        #expect(NotificationKind.triageNudge.keyLabel(in: .standard) == "⌘4")
        #expect(NotificationKind.placeArrival.keyLabel(in: .standard).isEmpty)
    }

    /// The key in force, not the one the command ships with.
    @Test
    func aChangedKeyIsTheOneShown() throws {
        let triage = try #require(KeySlot.byID["application.triage"])
        let moved = Keymap(overrides: [triage: [KeyChord("j", [.command])]])
        #expect(NotificationKind.triageNudge.keyLabel(in: moved) == "⌘J")
        let cleared = Keymap(overrides: [triage: []])
        #expect(NotificationKind.triageNudge.keyLabel(in: cleared).isEmpty)
    }
}
