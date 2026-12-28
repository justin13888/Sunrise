import Foundation

/// What time away sets aside of one list: the tasks behind "Paused for …"
/// (ADR-0073 §5). Which they are is the core's; a deadline that is due is
/// never among them.
struct ShiftFocus: Equatable {
    /// The name of the shift in force, when it sets anything aside at all.
    private(set) var name = ""
    /// The tasks set aside, in the order the list would show them.
    private(set) var tasks: [TaskItem] = []
    private var ids: Set<EntityRef> = []

    var isEmpty: Bool { tasks.isEmpty }
    var heading: String { L10n.TimeAway.pausedFor(name: name) }

    func contains(_ id: EntityRef) -> Bool { ids.contains(id) }

    /// What `shift` sets aside of `rows`, each once.
    static func of(
        _ rows: [TaskItem], under shift: ShiftItem?, nowMs: UInt64, timeZone: String
    ) throws -> ShiftFocus {
        guard let shift else { return ShiftFocus() }
        var ids = Set(try shiftSetsAside(shift: shift, tasks: rows, nowMs: nowMs, tz: timeZone))
        let aside = ids
        let tasks = rows.filter { ids.remove($0.id) != nil }
        return ShiftFocus(name: shift.name, tasks: tasks, ids: aside)
    }

    /// The shift that decides what `kind` groups, or `nil` when none is in
    /// force, it names nothing to keep, or the list is one it leaves alone.
    static func shift(for kind: TaskListKind, from bridge: CoreBridge) async throws -> ShiftItem? {
        guard kind.groupsWhatIsPaused,
              case let .activeShift(shift?) = try await bridge.query(.activeShift),
              !shift.primaryStreams.isEmpty || !shift.primaryContexts.isEmpty
        else { return nil }
        return shift
    }
}

extension TaskListKind {
    /// Whether time away groups what it does not keep in view here: Today, a
    /// stream and a context. Not the Inbox, where what is captured meanwhile
    /// waits to be sorted, nor a list the user asked a question of (search, a
    /// saved view, a place), nor the plan of the days ahead.
    var groupsWhatIsPaused: Bool {
        switch self {
        case .today, .stream, .context: true
        case .inbox, .search, .upcoming, .unplanned, .place, .savedView: false
        }
    }
}

extension TaskListModel {
    /// A list's own rows, without what is set aside. Today's are in its
    /// sections instead (``groups``).
    var shown: [TaskItem] {
        paused.isEmpty ? tasks : tasks.filter { !paused.contains($0.id) }
    }
}
