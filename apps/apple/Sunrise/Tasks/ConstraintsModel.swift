import Foundation

/// A row of the editor's place list is identified by the place it names.
extension RequiredPlaceRow: Identifiable {
    public var id: EntityRef { place }
}

/// A rule is identified by where it is in the list.
extension SchedulingRuleRow: Identifiable {
    public var id: UInt32 { index }
}

extension RequirementPlan {
    /// Where `task` is planned, for a reader in this device's zone.
    init?(of task: TaskItem) {
        guard let at = task.scheduledAt else { return nil }
        self.init(plannedAt: at, ofRoutine: task.routineId != nil, tz: TimeZone.current.identifier)
    }
}

/// When and where a task may be done, as the task editor and the routine
/// editor hold it: scheduling rules and required places over one constraint
/// list (`docs/02-domain/scheduling-constraints.md`,
/// `docs/02-domain/places.md` §Requirement).
///
/// Every decision is the core's (`sunrise_client_core::places::requirement`
/// and `sunrise_client_core::constraint_rules`): which constraint a place goes
/// into, the limits, what a new rule starts as, what is wrong with one, and
/// whether anything changed. This holds the state the core hands back, as a
/// value, so `@State` sees each edit and a save is testable without a window.
struct ConstraintsModel {
    /// The most places one `at_place` may name: the core's `MAX_AT_PLACE`.
    static var maxPlacesPerConstraint: Int {
        Int(placeRequirementLimits().maxPlacesPerConstraint)
    }

    /// The most constraints one task may carry: the core's `MAX_CONSTRAINTS`.
    static var maxConstraints: Int {
        Int(placeRequirementLimits().maxConstraints)
    }

    /// What the core holds for this editor.
    private var state: PlaceRequirementState

    /// `plan` is where the task is planned, which a required rule must allow;
    /// a routine has none.
    init(constraints: [Constraint], plan: RequirementPlan? = nil) {
        state = placeRequirementNew(constraints: constraints, plan: plan)
    }

    private var summary: PlaceRequirementSummary {
        placeRequirementSummary(state: state)
    }

    /// The list as edited.
    var constraints: [Constraint] { state.constraints }

    // MARK: - Rules

    /// Every rule on time, day or date, worded, with places named from
    /// `catalogue`.
    func rules(catalogue: [PlaceItem]) -> [SchedulingRuleRow] {
        schedulingRules(state: state, catalogue: catalogue, unnamed: L10n.TaskEditor.placeDeleted)
    }

    /// Whether there is room for another rule.
    var canAddRule: Bool { summary.canAddRule }

    /// Whether every rule can be saved as it stands.
    var isValid: Bool { rules(catalogue: []).allSatisfy { $0.problem == nil } }

    mutating func addRule(_ kind: RuleKind) {
        state = schedulingRuleAdd(state: state, kind: kind, today: Self.civilDate(Date()))
    }

    mutating func setRule(at index: UInt32, to rule: Constraint) {
        state = schedulingRuleSet(state: state, index: index, rule: rule)
    }

    /// Take a rule out. A place it also names stays required.
    mutating func removeRule(at index: UInt32) {
        state = schedulingRuleRemove(state: state, index: index)
    }

    /// The civil date a date picker's `date` is on, here.
    static func civilDate(_ date: Date) -> CivilDate {
        DayScheduleModel.civilDate(
            ms: Int64(date.timeIntervalSince1970 * 1000), timeZone: TimeZone.current.identifier
        )
    }

    /// A civil date as the start of its day here, for a date picker.
    static func date(_ civil: CivilDate) -> Date {
        let parts = civil.split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3 else { return Date() }
        let day = DateComponents(year: parts[0], month: parts[1], day: parts[2])
        return Calendar(identifier: .gregorian).date(from: day) ?? Date()
    }

    // MARK: - Places

    /// Every place the task names, once each, named from `catalogue` (the
    /// live places).
    func rows(catalogue: [PlaceItem]) -> [RequiredPlaceRow] {
        placeRequirementRows(state: state, catalogue: catalogue)
    }

    /// The live places the task does not name yet, in the catalogue's order.
    func addable(catalogue: [PlaceItem]) -> [PlaceItem] {
        placeRequirementAddable(state: state, catalogue: catalogue)
    }

    /// How strongly the task requires its places.
    var severity: ConstraintSeverity {
        get { summary.severity }
        set { state = placeRequirementSetSeverity(state: state, severity: newValue) }
    }

    /// The severity picker's choices.
    var severityChoices: [ConstraintSeverity] { summary.severityChoices }

    /// Whether the task names any place this editor can set the severity of.
    var hasOwnedPlaces: Bool { summary.hasOwnedPlaces }

    /// Whether another constraint keeps the requirement `hard` whatever the
    /// picker says.
    var isHardElsewhere: Bool { summary.isHardElsewhere }

    /// The limit that stops another place, or `nil` while there is room.
    var addLimit: PlaceAddLimit? { summary.addLimit }

    /// Whether ``add(_:)`` has room for another place.
    var canAdd: Bool { addLimit == nil }

    /// Require `place` too; nothing once there is no room.
    mutating func add(_ place: EntityRef) {
        state = placeRequirementAdd(state: state, place: place)
    }

    /// Stop requiring `place`, wherever the task names it.
    mutating func remove(_ place: EntityRef) {
        state = placeRequirementRemove(state: state, place: place)
    }

    // MARK: - Saving

    /// The whole constraint list to write, or `nil` when nothing changed or a
    /// rule in it is not finished.
    var edited: [Constraint]? { summary.edited }

    /// Lay this list over `edit`.
    func apply(to edit: inout TaskEdit) {
        if let edited { edit.schedulingConstraints = edited }
    }

    /// The list as edited was just written: start measuring changes from it,
    /// so a later save that changes nothing here writes no constraint list.
    /// Nothing to do when nothing was written, which also keeps a severity
    /// picked before any place was added.
    mutating func markSaved() {
        guard edited != nil else { return }
        state = placeRequirementNew(constraints: state.constraints, plan: state.plan)
    }

    /// The constraints changed under the editor: take them, unless the user
    /// changed the list and it has not been written yet, when the list as
    /// edited stays and the next save writes it whole. A severity picked
    /// before any place was added changes no list, so it carries across: the
    /// next first place is still added at it.
    mutating func rebase(onto constraints: [Constraint], plan: RequirementPlan? = nil) {
        // A plan is not the editor's to keep: a rule it refused may be one the
        // new plan allows.
        state.plan = plan
        guard !summary.changed else { return }
        let pending = state.pendingSeverity
        state = placeRequirementNew(constraints: constraints, plan: plan)
        state.pendingSeverity = pending
    }
}
