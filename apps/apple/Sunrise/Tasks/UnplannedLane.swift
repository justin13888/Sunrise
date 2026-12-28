import Foundation

/// The Unplanned section pinned above Today's and Upcoming's rows (#1386):
/// open tasks with no planned date and no deadline, newest first, as
/// `Query::Unplanned` returns them. Which tasks, in what order and how many
/// is the core's; this holds the answer and how much of it was asked for.
struct UnplannedLane {
    /// The rows: the first ``preview`` of them, or
    /// every one while ``showsAll`` is set.
    var tasks: [TaskItem] = []
    /// How many tasks are unplanned in all, listed or not.
    var total = 0
    /// Whether every unplanned task is listed rather than the first few. For
    /// one list while it is open; not kept.
    var showsAll = false

    /// How many rows the section lists before "Show all".
    static let preview: UInt32 = 5

    /// The section for `kind`, narrowed by the contexts a filtered Today
    /// names; empty for a list that does not pin it.
    static func read(
        for kind: TaskListKind,
        showingAll showsAll: Bool,
        from bridge: CoreBridge
    ) async throws -> UnplannedLane {
        guard kind.pinsUnplanned else { return UnplannedLane(showsAll: showsAll) }
        let contexts: [EntityRef] = if case let .today(contexts) = kind { contexts } else { [] }
        let limit = showsAll ? nil : preview
        let result = try await bridge.query(.unplanned(limit: limit, contexts: contexts))
        guard case let .unplanned(report) = result else { return UnplannedLane(showsAll: showsAll) }
        return UnplannedLane(tasks: report.tasks, total: Int(report.total), showsAll: showsAll)
    }

    /// The section without the tasks time away sets aside, of a lane that
    /// holds every one.
    func without(_ aside: ShiftFocus, showsAll: Bool) -> UnplannedLane {
        let rest = tasks.filter { !aside.contains($0.id) }
        return UnplannedLane(
            tasks: showsAll ? rest : Array(rest.prefix(Int(Self.preview))),
            total: rest.count, showsAll: showsAll
        )
    }
}

/// The Unplanned section as a list draws it.
extension TaskListModel {
    /// How many rows the section lists before "Show all".
    static let unplannedPreview = UnplannedLane.preview

    /// The device-local key the section's fold is kept under.
    static let unplannedFoldedKey = "views.unplanned.folded"

    /// The section's rows, folded or not.
    var unplannedTasks: [TaskItem] { unplanned.tasks }

    /// How many tasks are unplanned in all.
    var unplannedTotal: Int { unplanned.total }

    /// Whether every unplanned task is listed, after "Show all".
    var unplannedShowsAll: Bool { unplanned.showsAll }

    /// Whether this list draws the section: it pins one, and at least one
    /// task is unplanned.
    var showsUnplanned: Bool { kind.pinsUnplanned && unplanned.total > 0 }

    /// The rows on screen: none while the section is folded.
    var unplannedVisible: [TaskItem] {
        showsUnplanned && !unplannedFolded ? unplanned.tasks : []
    }

    /// How many unplanned tasks the section does not list yet: what "Show
    /// all" adds.
    var unplannedHidden: Int { max(0, unplanned.total - unplanned.tasks.count) }
}
