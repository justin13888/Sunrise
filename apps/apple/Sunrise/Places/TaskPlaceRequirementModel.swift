import Foundation

/// A row of the task editor's place list is identified by the place it names.
extension RequiredPlaceRow: Identifiable {
    public var id: EntityRef { place }
}

/// The task editor's place requirement: which places a task requires and how
/// strongly, written as an `at_place` scheduling constraint (ADR-0051 §2,
/// `docs/02-domain/places.md` §Requirement).
///
/// Every rule is the core's (`sunrise_client_core::places::requirement`):
/// which constraint the editor owns, the limits that stop another place, what
/// a removal drops, and whether anything changed. This holds the state the
/// core hands back, as a value, so `@State` sees each edit and a save is
/// testable without a window.
struct TaskPlaceRequirementModel {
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

    init(task: TaskItem) {
        state = placeRequirementNew(constraints: task.schedulingConstraints)
    }

    private var summary: PlaceRequirementSummary {
        placeRequirementSummary(state: state)
    }

    /// The list as edited.
    var constraints: [Constraint] { state.constraints }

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

    /// The whole constraint list to write, or `nil` when nothing changed.
    var edited: [Constraint]? { summary.edited }

    /// Lay this requirement over `edit`.
    func apply(to edit: inout TaskEdit) {
        if let edited { edit.schedulingConstraints = edited }
    }

    /// The list as edited was just written: start measuring changes from it,
    /// so a later save that changes no place writes no constraint list.
    /// Nothing to do when nothing was written, which also keeps a severity
    /// picked before any place was added.
    mutating func markSaved() {
        guard edited != nil else { return }
        state = placeRequirementNew(constraints: state.constraints)
    }

    /// The task's constraints changed under the editor: take them, unless
    /// the user changed the list and it has not been written yet, when the
    /// list as edited stays and the next save writes it whole. A severity
    /// picked before any place was added changes no list, so it carries
    /// across: the next first place is still added at it.
    mutating func rebase(onto task: TaskItem) {
        guard edited == nil else { return }
        let pending = state.pendingSeverity
        state = placeRequirementNew(constraints: task.schedulingConstraints)
        state.pendingSeverity = pending
    }
}
