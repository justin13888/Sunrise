import Foundation

/// One place a task names, as the task editor lists it.
struct RequiredPlaceRow: Identifiable, Equatable {
    /// The `plc_` ref the task holds.
    let ref: EntityRef
    /// The place's name, or `nil` when the live catalogue has no such place.
    let name: String?

    var id: EntityRef { ref }

    /// A ref the catalogue does not hold: the place was deleted, or it is
    /// another identity's and this vault cannot read it. Either way it reads
    /// `Unknown` and the editor offers to remove it
    /// (`docs/02-domain/places.md` §Deletion).
    var isDeleted: Bool { name == nil }
}

/// The task editor's place requirement: which places a task requires and how
/// strongly, written as an `at_place` scheduling constraint (ADR-0051 §2,
/// `docs/02-domain/places.md` §Requirement).
///
/// The editor writes one constraint, the first that names places and nothing
/// else; places it adds go there, and its severity is the picker's. Every
/// other constraint — a time window, a weekday set, one carrying fields this
/// build does not know — is handed back exactly as it came, except that a
/// place removed here is removed from it too, so a deleted place can be taken
/// off a task whichever constraint names it. A constraint that named only
/// places and has none left is dropped rather than written empty.
///
/// A value, like ``TaskEditorFields``, so a save is testable without a window.
struct TaskPlaceRequirementModel {
    /// The most places one `at_place` may name: the core's `MAX_AT_PLACE`
    /// (`crates/sunrise-domain/src/constraint/mod.rs`). A save naming more
    /// fails validation and loses the sheet's other edits, so the editor
    /// stops adding at it.
    static let maxPlacesPerConstraint = 8
    /// The most constraints one task may carry: the core's `MAX_CONSTRAINTS`.
    /// A first place needs a constraint of its own, so it waits on this.
    static let maxConstraints = 16

    /// What the task held when the editor opened.
    private let seed: [Constraint]
    /// The list as edited.
    private(set) var constraints: [Constraint]
    /// The severity a new place-only constraint starts with, while there is
    /// none to read it from.
    private var pendingSeverity: ConstraintSeverity = .hard

    init(task: TaskItem) {
        seed = task.schedulingConstraints
        constraints = task.schedulingConstraints
    }

    /// Whether `constraint` names places and nothing else, so this editor may
    /// own it. `extra` is fields a newer client wrote: a dimension this build
    /// cannot see, so a constraint carrying one is never this editor's.
    static func isPlaceOnly(_ constraint: Constraint) -> Bool {
        !constraint.atPlace.isEmpty
            && constraint.timeOfDay == nil
            && constraint.daysOfWeek.isEmpty
            && constraint.dateRange == nil
            && constraint.extra == nil
    }

    /// The constraint this editor writes, by index.
    private var owned: Int? {
        constraints.firstIndex(where: Self.isPlaceOnly)
    }

    /// Every place the task names, in the order its constraints name them,
    /// each once, with its name from `catalogue` (the live places).
    func rows(catalogue: [PlaceItem]) -> [RequiredPlaceRow] {
        let names = Dictionary(catalogue.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
        var seen = Set<EntityRef>()
        return constraints.flatMap(\.atPlace).compactMap { ref in
            guard seen.insert(ref).inserted else { return nil }
            return RequiredPlaceRow(ref: ref, name: names[ref])
        }
    }

    /// The live places the task does not name yet, in the catalogue's order.
    func addable(catalogue: [PlaceItem]) -> [PlaceItem] {
        let named = Set(constraints.flatMap(\.atPlace))
        return catalogue.filter { !named.contains($0.id) }
    }

    /// How strongly the task requires its places: the owned constraint's
    /// severity, or the one a first place will be added with.
    var severity: ConstraintSeverity {
        get { owned.map { constraints[$0].severity } ?? pendingSeverity }
        set {
            if let owned {
                constraints[owned].severity = newValue
            } else {
                pendingSeverity = newValue
            }
        }
    }

    /// The severity picker's choices: hard and soft, and a severity a newer
    /// client wrote, offered as itself so saving without touching it keeps it.
    var severityChoices: [ConstraintSeverity] {
        var choices: [ConstraintSeverity] = [.hard, .soft]
        if case .unknown = severity { choices.append(severity) }
        return choices
    }

    /// Whether the task names any place this editor can set the severity of.
    var hasOwnedPlaces: Bool { owned != nil }

    /// Whether the requirement is `hard` whatever the picker says: the core
    /// reads a task's places as one requirement, `hard` when any constraint
    /// naming a place is (`TaskPlaceReq::of` in
    /// `crates/sunrise-domain/src/place.rs`). So a `hard` constraint this
    /// editor does not own — one that also sets a time window, say — keeps
    /// the task "not actionable here" while the picker says "Preferred".
    var isHardElsewhere: Bool {
        guard severity != .hard else { return false }
        return constraints.indices.contains { index in
            index != owned
                && !constraints[index].atPlace.isEmpty
                && constraints[index].severity == .hard
        }
    }

    /// Which core limit leaves ``add(_:)`` no room, so the editor can say the
    /// true one.
    enum AddLimit: Equatable {
        /// The owned constraint names ``maxPlacesPerConstraint`` places.
        case places
        /// There is no owned constraint, and the task already carries
        /// ``maxConstraints`` constraints, so a first place has nowhere to go.
        case constraints
    }

    /// The limit that stops another place, or `nil` while there is room.
    var addLimit: AddLimit? {
        if let owned {
            return constraints[owned].atPlace.count < Self.maxPlacesPerConstraint ? nil : .places
        }
        return constraints.count < Self.maxConstraints ? nil : .constraints
    }

    /// Whether ``add(_:)`` has room for another place: the owned constraint
    /// is below ``maxPlacesPerConstraint``, or there is none yet and the task
    /// is below ``maxConstraints``.
    var canAdd: Bool { addLimit == nil }

    /// Require `place` too. Any one of the owned constraint's places
    /// satisfies it, so this widens where the task can be done. Does nothing
    /// once ``canAdd`` is false, rather than write a list the core refuses.
    mutating func add(_ place: EntityRef) {
        guard canAdd, !constraints.contains(where: { $0.atPlace.contains(place) }) else { return }
        if let owned {
            constraints[owned].atPlace.append(place)
        } else {
            constraints.append(Constraint(
                timeOfDay: nil,
                daysOfWeek: [],
                dateRange: nil,
                severity: pendingSeverity,
                atPlace: [place],
                extra: nil
            ))
        }
    }

    /// Stop requiring `place`, wherever the task names it.
    mutating func remove(_ place: EntityRef) {
        // Should the last place go, the picker keeps showing what it held.
        pendingSeverity = severity
        constraints = constraints.compactMap { constraint in
            guard constraint.atPlace.contains(place) else { return constraint }
            let wasPlaceOnly = Self.isPlaceOnly(constraint)
            var trimmed = constraint
            trimmed.atPlace.removeAll { $0 == place }
            // One that named only places, and now names none, says nothing.
            return wasPlaceOnly && trimmed.atPlace.isEmpty ? nil : trimmed
        }
    }

    /// The whole constraint list to write, or `nil` when nothing changed, so
    /// an edit that never touched places sends no `schedulingConstraints`.
    var edited: [Constraint]? {
        constraints == seed ? nil : constraints
    }

    /// Lay this requirement over `edit`.
    func apply(to edit: inout TaskEdit) {
        if let edited { edit.schedulingConstraints = edited }
    }
}
