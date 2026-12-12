import Foundation
import Testing

@testable import Sunrise

/// The task editor's place requirement (`at_place`, ADR-0051 §2), the
/// "deleted place" row, and the "not actionable here" row status.
///
/// The rules are `sunrise_client_core::places::requirement`'s, tested there.
/// The model cases here pin the wiring: that the editor's constraints cross
/// the seam and come back as themselves, weekdays and an unknown severity
/// included.
@MainActor
struct TaskPlaceRequirementTests {
    private let gym: EntityRef = "plc_01HZX4T7Q0000000000000000Z"
    private let office: EntityRef = "plc_01HZX4T7Q0000000000000001Z"

    private func place(_ id: EntityRef, _ name: String) -> PlaceItem {
        PlaceItem(
            id: id, createdAt: 0, updatedAt: 0, name: name,
            latE7: 10, lonE7: 20, radiusM: 150, addressLabel: nil, deleted: false
        )
    }

    private func atPlace(_ places: [EntityRef], _ severity: ConstraintSeverity = .hard) -> Constraint {
        Constraint(
            timeOfDay: nil, daysOfWeek: [], dateRange: nil,
            severity: severity, atPlace: places, extra: nil
        )
    }

    private func draft(_ title: String, constraints: [Constraint] = []) -> TaskDraftIn {
        TaskDraftIn(
            title: title, body: nil, streamId: nil, contexts: [], priority: nil,
            energy: nil, estimatedDurationS: nil, scheduledAt: nil, dueAt: nil,
            schedulingConstraints: constraints, assignee: nil, reminderLeadS: nil
        )
    }

    // MARK: - The editor's model

    @Test
    func anUntouchedRequirementWritesNothing() {
        var edit = TaskEdit()
        TaskPlaceRequirementModel(task: Fixture.task(constraints: [atPlace([gym])])).apply(to: &edit)
        #expect(edit.schedulingConstraints == nil)
    }

    @Test
    func aFirstPlaceIsWrittenAsAPlaceOnlyConstraintAtThePickedSeverity() {
        var model = TaskPlaceRequirementModel(task: Fixture.task())
        #expect(model.severity == .hard, "requiring a place defaults to hard")
        model.severity = .soft
        model.add(gym)
        model.add(gym)
        #expect(model.edited == [atPlace([gym], .soft)], "added once, at the severity picked first")
    }

    /// A task change under the editor (its own title autosave, a synced
    /// edit) rebases a requirement that wrote nothing, and a severity picked
    /// before any place was added survives it.
    @Test
    func aSeverityPickedBeforeAnyPlaceSurvivesARebase() {
        var model = TaskPlaceRequirementModel(task: Fixture.task())
        model.severity = .soft
        #expect(model.edited == nil, "a severity alone writes nothing")
        model.rebase(onto: Fixture.task())
        #expect(model.severity == .soft, "the pick is kept across the rebase")
        model.add(gym)
        #expect(model.edited == [atPlace([gym], .soft)], "the first place is added at the kept pick")
    }

    /// A rebase onto a task that now names a place reads the severity from
    /// that place's constraint, whatever was picked before.
    @Test
    func aRebaseOntoAPlaceTakesItsSeverity() {
        var model = TaskPlaceRequirementModel(task: Fixture.task())
        model.severity = .soft
        model.rebase(onto: Fixture.task(constraints: [atPlace([gym], .hard)]))
        #expect(model.severity == .hard)
        #expect(model.edited == nil)
    }

    @Test
    func morePlacesWidenTheOneConstraintAndSeverityRewritesIt() {
        var model = TaskPlaceRequirementModel(task: Fixture.task(constraints: [atPlace([gym], .soft)]))
        model.add(office)
        model.severity = .hard
        #expect(model.edited == [atPlace([gym, office], .hard)])
    }

    /// A constraint with a time or weekday dimension is not the editor's: a
    /// new place goes into a constraint of its own, and the other is handed
    /// back untouched.
    @Test
    func aMixedConstraintIsKeptAndANewPlaceGetsItsOwn() {
        let weekday = Constraint(
            timeOfDay: nil, daysOfWeek: [.mo], dateRange: nil,
            severity: .hard, atPlace: [], extra: nil
        )
        var model = TaskPlaceRequirementModel(task: Fixture.task(constraints: [weekday]))
        #expect(!model.hasOwnedPlaces)
        model.add(gym)
        #expect(model.edited == [weekday, atPlace([gym])])
    }

    /// Removing the last place drops a place-only constraint rather than
    /// writing it empty, and takes a place off a mixed one, whose other
    /// dimensions stay.
    @Test
    func removingAPlaceTakesItOffEveryConstraintThatNamesIt() {
        var mixed = atPlace([gym, office])
        mixed.daysOfWeek = [.sa]
        var model = TaskPlaceRequirementModel(task: Fixture.task(constraints: [atPlace([gym], .soft), mixed]))
        model.remove(gym)
        var trimmed = mixed
        trimmed.atPlace = [office]
        #expect(model.edited == [trimmed])
        #expect(model.severity == .soft, "the picker keeps what the removed constraint held")
    }

    /// A place the catalogue does not hold is a deleted place, listed once,
    /// with what can still be added beside it.
    @Test
    func aRefTheCatalogueLacksReadsAsADeletedPlace() {
        let named = [atPlace([gym, office]), atPlace([gym])]
        let model = TaskPlaceRequirementModel(task: Fixture.task(constraints: named))
        let rows = model.rows(catalogue: [place(office, "Office")])
        #expect(rows == [
            RequiredPlaceRow(place: gym, name: nil, deleted: true),
            RequiredPlaceRow(place: office, name: "Office", deleted: false)
        ])
        #expect(rows.map(\.id) == [gym, office])
        #expect(model.addable(catalogue: [place(office, "Office")]).isEmpty)
    }

    @Test
    func aSeverityANewerClientWroteIsOfferedAsItselfAndKept() {
        let held = [atPlace([gym], .unknown("must"))]
        var model = TaskPlaceRequirementModel(task: Fixture.task(constraints: held))
        #expect(model.severityChoices == [.hard, .soft, .unknown("must")])
        model.add(office)
        #expect(model.edited == [atPlace([gym, office], .unknown("must"))])
    }

    /// `n` distinct place refs, none of them `gym` or `office`.
    private func refs(_ count: Int) -> [EntityRef] {
        (0..<count).map { String(format: "plc_01HZX4T7Q00000000000001%02dZ", $0) }
    }

    /// The owned constraint stops at the core's `MAX_AT_PLACE`, so a ninth
    /// place cannot make the whole save fail validation.
    @Test
    func theOwnedConstraintStopsAtTheCoresPlaceLimit() throws {
        let full = refs(TaskPlaceRequirementModel.maxPlacesPerConstraint)
        let held = [atPlace(Array(full.dropLast()))]
        var model = TaskPlaceRequirementModel(task: Fixture.task(constraints: held))
        #expect(model.canAdd)
        #expect(model.addLimit == nil)
        model.add(try #require(full.last))
        #expect(!model.canAdd)
        #expect(model.addLimit == .places, "the editor names the per-requirement place limit")
        model.add(gym)
        #expect(model.edited == [atPlace(full)], "the place past the limit is not added")
        model.remove(full[0])
        #expect(model.canAdd, "removing one makes room again")
        #expect(model.addLimit == nil)
    }

    /// With no place-only constraint, a first place needs a constraint of its
    /// own, which a task already at the core's `MAX_CONSTRAINTS` has no room for.
    @Test
    func aFirstPlaceWaitsOnTheCoresConstraintLimit() {
        var weekday = atPlace([])
        weekday.daysOfWeek = [.mo]
        let held = Array(repeating: weekday, count: TaskPlaceRequirementModel.maxConstraints)
        var model = TaskPlaceRequirementModel(task: Fixture.task(constraints: held))
        #expect(!model.canAdd)
        #expect(model.addLimit == .constraints, "the constraint limit, not the place limit, is what stops it")
        model.add(gym)
        #expect(model.edited == nil)
    }

    /// A place-only constraint among a full set still takes places up to its
    /// own limit: the constraint count only stops a first place.
    @Test
    func anOwnedConstraintAmongAFullSetNamesThePlaceLimit() {
        var weekday = atPlace([])
        weekday.daysOfWeek = [.mo]
        let others = Array(repeating: weekday, count: TaskPlaceRequirementModel.maxConstraints - 1)
        let held = others + [atPlace([gym])]
        var model = TaskPlaceRequirementModel(task: Fixture.task(constraints: held))
        #expect(model.addLimit == nil, "the owned constraint has room")
        model.add(office)
        #expect(model.edited?.last == atPlace([gym, office]))
        let extra = refs(TaskPlaceRequirementModel.maxPlacesPerConstraint - 2)
        for ref in extra {
            model.add(ref)
        }
        #expect(model.addLimit == .places)
    }

    /// The core reads every place-naming constraint as one requirement, hard
    /// when any is: a hard mixed constraint keeps the task hard whatever the
    /// owned one's picker says, and the editor says so.
    @Test
    func aHardConstraintTheEditorDoesNotOwnIsReported() {
        var mixed = atPlace([office], .hard)
        mixed.daysOfWeek = [.sa]
        var model = TaskPlaceRequirementModel(task: Fixture.task(constraints: [atPlace([gym], .soft), mixed]))
        #expect(model.isHardElsewhere)
        model.severity = .hard
        #expect(!model.isHardElsewhere, "nothing to explain when the picker says Required")
        model.severity = .soft
        model.remove(office)
        #expect(!model.isHardElsewhere, "the mixed constraint no longer names a place")

        var softMixed = mixed
        softMixed.severity = .soft
        let bothSoft = [atPlace([gym], .soft), softMixed]
        let soft = TaskPlaceRequirementModel(task: Fixture.task(constraints: bothSoft))
        #expect(!soft.isHardElsewhere)
    }

    // MARK: - Against a vault

    /// The editor's limits are the core's: a task naming
    /// `maxPlacesPerConstraint` places in one constraint saves, and one more
    /// is refused.
    @Test
    func theEditorsPlaceLimitIsTheCores() async throws {
        let vault = try await TestVault()
        let limit = TaskPlaceRequirementModel.maxPlacesPerConstraint
        let atLimit = draft("Full", constraints: [atPlace(refs(limit))])
        _ = try await vault.bridge.submit(.createTask(draft: atLimit))
        let past = draft("Over", constraints: [atPlace(refs(limit + 1))])
        await #expect(throws: (any Error).self) { try await vault.bridge.submit(.createTask(draft: past)) }
        await vault.bridge.shutdown()
    }

    /// What the editor writes reaches the core as `at_place`, and a hard
    /// requirement known unmet shows "not actionable here" on its row while
    /// a soft one, and an unknown one, do not.
    @Test
    func aHardRequirementKnownUnmetIsNotActionableHere() async throws {
        let vault = try await TestVault()
        let made = try await vault.bridge.submit(.createPlace(draft: PlaceDraftIn(
            name: "Gym", latE7: 10, lonE7: 20, radiusM: 150, addressLabel: nil
        )))
        let place = made.entity
        _ = try await vault.bridge.submit(.createTask(draft: draft("Lift")))
        let soft = draft("Stretch", constraints: [atPlace([place], .soft)])
        _ = try await vault.bridge.submit(.createTask(draft: soft))

        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.refresh()
        let lift = try #require(list.tasks.first { $0.title == "Lift" })
        var requirement = TaskPlaceRequirementModel(task: lift)
        requirement.add(place)
        var edit = TaskEdit()
        requirement.apply(to: &edit)
        await list.apply(edit, to: lift)

        let written = try #require(list.tasks.first { $0.title == "Lift" })
        #expect(written.schedulingConstraints == [atPlace([place], .hard)])
        #expect(!list.facets(for: written).notActionableHere, "unknown is never shown as a violation")

        try await vault.bridge.onPlacePresence(place, present: false)
        await list.refresh()
        let rows = Dictionary(uniqueKeysWithValues: list.tasks.map { ($0.title, list.facets(for: $0)) })
        #expect(rows["Lift"]?.notActionableHere == true)
        #expect(rows["Stretch"]?.notActionableHere == false, "a soft requirement only ranks lower")

        try await vault.bridge.onPlacePresence(place, present: true)
        await list.refresh()
        #expect(list.tasks.allSatisfy { !list.facets(for: $0).notActionableHere })
        await vault.bridge.shutdown()
    }

    /// A deleted place stays on the task, reads as deleted, and removing it
    /// writes the task with no place requirement.
    @Test
    func aDeletedPlaceCanBeRemovedFromTheTask() async throws {
        let vault = try await TestVault()
        let made = try await vault.bridge.submit(.createPlace(draft: PlaceDraftIn(
            name: "Gym", latE7: 10, lonE7: 20, radiusM: 150, addressLabel: nil
        )))
        let place = made.entity
        _ = try await vault.bridge.submit(.createTask(draft: draft("Lift", constraints: [atPlace([place])])))
        _ = try await vault.bridge.submit(.deletePlace(id: place))

        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.refresh()
        let lift = try #require(list.tasks.first { $0.title == "Lift" })
        var requirement = TaskPlaceRequirementModel(task: lift)
        let rows = requirement.rows(catalogue: try await vault.bridge.places())
        #expect(rows == [RequiredPlaceRow(place: place, name: nil, deleted: true)])

        try await vault.bridge.onPlacePresence(place, present: false)
        await list.refresh()
        #expect(!list.facets(for: lift).notActionableHere, "a deleted place reads unknown")

        requirement.remove(place)
        var edit = TaskEdit()
        requirement.apply(to: &edit)
        #expect(edit.schedulingConstraints == [])
        await list.apply(edit, to: lift)
        #expect(list.tasks.first { $0.title == "Lift" }?.schedulingConstraints == [])
        await vault.bridge.shutdown()
    }
}
