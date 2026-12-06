import Foundation
import Testing

@testable import Sunrise

/// The morning summary, against a real vault.
///
/// The two briefs are the views issue #9 asks a notification to open into, and
/// `docs/08-features/notifications.md` is explicit that "the client's job is
/// to render them, not to recompute them" — so what is asserted here is the
/// rendering decisions, and nothing that would amount to a second
/// implementation of the report.
@MainActor
struct MorningSummaryModelTests {
    private func draft(_ title: String, scheduledAt: TimeValue? = nil) -> TaskDraftIn {
        TaskDraftIn(
            title: title,
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: nil,
            scheduledAt: scheduledAt,
            dueAt: nil,
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: nil
        )
    }

    @Test
    func anEmptyVaultStillShowsEverySection() async throws {
        let vault = try await TestVault()
        let model = MorningSummaryModel(bridge: vault.bridge)
        await model.refresh()

        #expect(model.sections.count == 4)
        #expect(model.sections.allSatisfy { $0.tasks.isEmpty })
        #expect(
            model.sections.allSatisfy { !$0.emptyMessage.isEmpty },
            "an empty section is the answer somebody opened the view for"
        )
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// The reason `MorningReport` carries `today_start` at all — the seam's
    /// own comment says it is there "so a client can split `completed` …
    /// without a second query", and this is that client. Anything finished
    /// since midnight is today's, not yesterday's.
    @Test
    func aTaskCompletedThisMorningIsSeparatedFromYesterdays() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(draft("Ship the thing"))
        await list.complete(try #require(list.tasks.first))

        let model = MorningSummaryModel(bridge: vault.bridge)
        await model.refresh()

        let today = try #require(model.sections.first { $0.id == "today" })
        let yesterday = try #require(model.sections.first { $0.id == "yesterday" })
        #expect(today.tasks.map(\.title) == ["Ship the thing"])
        #expect(yesterday.tasks.isEmpty)
        await vault.bridge.shutdown()
    }

    @Test
    func anOpenInboxTaskIsSomethingToTriage() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(draft("Decide about the car"))

        let model = MorningSummaryModel(bridge: vault.bridge)
        await model.refresh()

        let triage = try #require(model.sections.first { $0.id == "triage" })
        #expect(triage.tasks.map(\.title) == ["Decide about the car"])
        #expect(model.headline.contains("1 to triage"))
        await vault.bridge.shutdown()
    }

    /// Completing from the brief writes through the core and the view catches
    /// up, exactly as a list row does.
    @Test
    func completingFromTheBriefMovesTheTaskBetweenSections() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(draft("Book the ferry"))
        let task = try #require(list.tasks.first)

        let model = MorningSummaryModel(bridge: vault.bridge)
        await model.refresh()
        await model.complete(task)

        let triage = try #require(model.sections.first { $0.id == "triage" })
        let today = try #require(model.sections.first { $0.id == "today" })
        #expect(triage.tasks.isEmpty)
        #expect(today.tasks.map(\.title) == ["Book the ferry"])
        await vault.bridge.shutdown()
    }

    /// The headline is the one line somebody reads before the sections. It has
    /// to say something even when the day is empty.
    @Test
    func theHeadlineAlwaysSaysSomething() async throws {
        let vault = try await TestVault()
        let model = MorningSummaryModel(bridge: vault.bridge)
        #expect(!model.headline.isEmpty, "before the first read, too")
        await model.refresh()
        #expect(model.headline.contains("0 completed since yesterday"))
        await vault.bridge.shutdown()
    }
}

/// The end-of-day plan, against a real vault.
@MainActor
struct EndOfDayPlanModelTests {
    private func draft(_ title: String, scheduledAt: TimeValue? = nil) -> TaskDraftIn {
        TaskDraftIn(
            title: title,
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: nil,
            scheduledAt: scheduledAt,
            dueAt: nil,
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: nil
        )
    }

    @Test
    func anEmptyVaultStillShowsEverySection() async throws {
        let vault = try await TestVault()
        let model = EndOfDayPlanModel(bridge: vault.bridge)
        await model.refresh()

        #expect(model.sections.map(\.id) == ["open", "week", "backlog"])
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// A task with neither a date nor a deadline is the backlog the evening
    /// plans from.
    @Test
    func anUndatedTaskIsTheBacklogToPlanFrom() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(draft("Someday: learn the piano"))

        let model = EndOfDayPlanModel(bridge: vault.bridge)
        await model.refresh()

        let backlog = try #require(model.sections.first { $0.id == "backlog" })
        #expect(backlog.tasks.map(\.title) == ["Someday: learn the piano"])
        #expect(model.headline.contains("1 unscheduled"))
        await vault.bridge.shutdown()
    }

    /// The evening's whole verb: something scheduled for earlier today is
    /// still open, and one press moves it.
    @Test
    func todaysLeftoversMoveToTomorrowInOnePress() async throws {
        let vault = try await TestVault()
        let now = await vault.bridge.nowMs()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(
            draft("Reply to Sam", scheduledAt: .instant(at: Int64(now) - 3_600_000))
        )
        await list.create(
            draft("Read the contract", scheduledAt: .instant(at: Int64(now) - 7_200_000))
        )

        let model = EndOfDayPlanModel(bridge: vault.bridge)
        await model.refresh()
        let open = try #require(model.sections.first { $0.id == "open" })
        #expect(open.count == 2)

        await model.moveEverythingToTomorrow()

        await list.refresh()
        #expect(
            list.tasks.allSatisfy { $0.deferredCount == 1 },
            "each move is a deferral, which is how a slipping task becomes visible"
        )
        let stillOpen = try #require(model.sections.first { $0.id == "open" })
        #expect(stillOpen.tasks.isEmpty, "tomorrow is not today")
        await vault.bridge.shutdown()
    }

    /// Nothing to move is a no-op, not an error banner.
    @Test
    func movingNothingToTomorrowDoesNothing() async throws {
        let vault = try await TestVault()
        let model = EndOfDayPlanModel(bridge: vault.bridge)
        await model.refresh()
        await model.moveEverythingToTomorrow()

        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// The snooze spans the two briefs offer are the domain's, in one place,
    /// so a menu here and a notification button cannot disagree.
    @Test
    func theOfferedSpansAreTheDomainsOwn() {
        #expect(SnoozeSpan.offered == [.oneHour, .tomorrow, .nextWeek])
        #expect(SnoozeSpan.tomorrow.buttonTitle == "Snooze Until Tomorrow")
    }
}

/// The "not actionable here" row status on the two briefs, as the task lists
/// show it: a `hard` place requirement known unmet sets it; a soft one, and an
/// unknown one, do not.
@MainActor
struct BriefNotActionableHereTests {
    private func atPlace(_ place: EntityRef, _ severity: ConstraintSeverity) -> Constraint {
        Constraint(
            timeOfDay: nil, daysOfWeek: [], dateRange: nil,
            severity: severity, atPlace: [place], extra: nil
        )
    }

    private func draft(_ title: String, _ constraints: [Constraint]) -> TaskDraftIn {
        TaskDraftIn(
            title: title, body: nil, streamId: nil, contexts: [], priority: nil,
            energy: nil, estimatedDurationS: nil, scheduledAt: nil, dueAt: nil,
            schedulingConstraints: constraints, assignee: nil, reminderLeadS: nil
        )
    }

    /// Writes "Lift" (hard, at the gym) and "Stretch" (soft, at the gym), both
    /// undated inbox tasks, so both appear in the morning's triage and the
    /// evening's backlog. Returns the gym.
    private func seed(_ bridge: CoreBridge) async throws -> EntityRef {
        let made = try await bridge.submit(.createPlace(draft: PlaceDraftIn(
            name: "Gym", latE7: 10, lonE7: 20, radiusM: 150, addressLabel: nil
        )))
        let gym = made.entity
        _ = try await bridge.submit(.createTask(draft: draft("Lift", [atPlace(gym, .hard)])))
        _ = try await bridge.submit(.createTask(draft: draft("Stretch", [atPlace(gym, .soft)])))
        return gym
    }

    private func rows(
        _ section: BriefSection?, _ facets: (TaskItem) -> TaskFacets
    ) throws -> [String: Bool] {
        let section = try #require(section)
        return Dictionary(uniqueKeysWithValues: section.tasks.map {
            ($0.title, facets($0).notActionableHere)
        })
    }

    @Test
    func aMorningRowCarriesAViolatedHardRequirement() async throws {
        let vault = try await TestVault()
        let gym = try await seed(vault.bridge)
        let model = MorningSummaryModel(bridge: vault.bridge)
        await model.refresh()
        let unknown = try rows(model.sections.first { $0.id == "triage" }, model.facets(for:))
        #expect(unknown == ["Lift": false, "Stretch": false], "unknown is never shown as a violation")

        try await vault.bridge.onPlacePresence(gym, present: false)
        await model.refresh()
        let away = try rows(model.sections.first { $0.id == "triage" }, model.facets(for:))
        #expect(away["Lift"] == true)
        #expect(away["Stretch"] == false, "a soft requirement only ranks lower")
        await vault.bridge.shutdown()
    }

    @Test
    func anEveningRowCarriesAViolatedHardRequirement() async throws {
        let vault = try await TestVault()
        let gym = try await seed(vault.bridge)
        let model = EndOfDayPlanModel(bridge: vault.bridge)
        await model.refresh()
        let unknown = try rows(model.sections.first { $0.id == "backlog" }, model.facets(for:))
        #expect(unknown == ["Lift": false, "Stretch": false], "unknown is never shown as a violation")

        try await vault.bridge.onPlacePresence(gym, present: false)
        await model.refresh()
        let away = try rows(model.sections.first { $0.id == "backlog" }, model.facets(for:))
        #expect(away["Lift"] == true)
        #expect(away["Stretch"] == false, "a soft requirement only ranks lower")

        try await vault.bridge.onPlacePresence(gym, present: true)
        await model.refresh()
        let here = try rows(model.sections.first { $0.id == "backlog" }, model.facets(for:))
        #expect(here.values.allSatisfy { !$0 })
        await vault.bridge.shutdown()
    }

    /// A place crossing reaches an open brief with no vault write in between,
    /// through the same ``VaultModels/presenceChanged(to:)`` both shells call
    /// for the task list (#1349), and once per revision.
    @Test
    func aPresenceChangeReachesBothBriefs() async throws {
        let vault = try await TestVault()
        let suite = "sunrise-tests-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { UserDefaults.standard.removePersistentDomain(forName: suite) }
        let gym = try await seed(vault.bridge)
        let monitor = PlaceMonitor(
            bridge: vault.bridge,
            monitor: FakeRegionMonitor(access: .always),
            defaults: defaults
        )
        await monitor.optIn()
        let models = VaultModels(
            bridge: vault.bridge, account: AccountModel(store: StubCredentialStore())
        )
        let morning = models.morning
        let evening = models.evening
        await morning.refresh()
        await evening.refresh()
        func lift() throws -> (Bool?, Bool?) {
            (
                try rows(morning.sections.first { $0.id == "triage" }, morning.facets(for:))["Lift"],
                try rows(evening.sections.first { $0.id == "backlog" }, evening.facets(for:))["Lift"]
            )
        }
        #expect(try lift() == (false, false), "unknown before any crossing")

        await monitor.handle(.exited(identifier: gym))
        #expect(try lift() == (false, false), "nothing re-read the briefs yet")
        await models.presenceChanged(to: monitor.presenceRevision)
        #expect(try lift() == (true, true))

        // A revision already read for is not read again.
        try await vault.bridge.onPlacePresence(gym, present: true)
        await models.presenceChanged(to: monitor.presenceRevision)
        #expect(try lift() == (true, true))

        await monitor.handle(.entered(identifier: gym))
        await models.presenceChanged(to: monitor.presenceRevision)
        #expect(try lift() == (false, false))
        await vault.bridge.shutdown()
    }
}

/// Both briefs are reachable without ever allowing a notification.
struct BriefDestinationTests {
    @Test
    func bothBriefsAreInTheSidebar() {
        #expect(Destination.fixed.contains(.morning))
        #expect(Destination.fixed.contains(.evening))
    }

    /// Every fixed destination needs a label and a symbol, or the sidebar draws
    /// a blank row.
    @Test
    func everyFixedDestinationIsRenderable() {
        for destination in Destination.fixed {
            #expect(!destination.title.isEmpty)
            #expect(!destination.symbol.isEmpty)
        }
    }
}
