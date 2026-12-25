import Foundation

/// What a drag is carrying.
///
/// Every draggable surface in this app puts an `EntityRef`'s **own text** on
/// the pasteboard — the same string the CLI accepts — rather than a private
/// pasteboard type, so a drop target can verify what it was handed instead of
/// guessing. This is the verifying.
enum DropPayload {
    /// The task ids in a drop, in the order they arrived. Anything else is
    /// dropped rather than guessed at.
    static func taskIDs(_ items: [String]) -> [EntityRef] {
        items.filter { $0.hasPrefix("tsk_") }
    }

    /// The block ids in a drop.
    static func blockIDs(_ items: [String]) -> [EntityRef] {
        items.filter { $0.hasPrefix("blk_") }
    }
}

/// A drag within a task list, as the one `MoveTasks` command it is.
///
/// **A task's place in a list is a vault fact, and it syncs.** A Task carries
/// `sort_order`, a fractional index (`docs/02-domain/tasks.md` §Fields), and
/// `CoreCommand.moveTasks` is the only thing that writes it. The
/// core owns all of the arithmetic: the keys, and which neighbouring rows have
/// to move with the dragged ones so the drop can land where it was aimed
/// (`plan_task_move`). The Inbox, Stream and Context queries come back in
/// that order already, so there is nothing to lay over them here.
///
/// What is left is reading a SwiftUI drop: which rows, and which row they fell
/// on. ``StreamOrder`` is the same adapter for the sidebar's streams.
enum ListOrder {
    /// The command that puts `moved` immediately above `target` in `list`,
    /// the rows as the core returned them, or `nil` when the drop changes
    /// nothing.
    ///
    /// A multi-row drag keeps its rows in the order they are in `list`, which
    /// is what makes dragging a ⇧-selected run feel like moving one thing.
    /// Dropping onto a row that is itself being dragged, or naming rows the
    /// list does not hold, is a no-op rather than a guess.
    static func move(
        _ moved: [EntityRef],
        before target: EntityRef,
        in list: [TaskItem]
    ) -> CoreCommand? {
        guard let move = planTaskMove(list: list, moved: moved, to: .before(id: target)) else {
            return nil
        }
        return .moveTasks(ids: move.ids, after: move.after, before: move.before)
    }

    /// The command for SwiftUI's `onMove(source, destination)` over `list`,
    /// or `nil` when the move changes nothing.
    ///
    /// `destination` is an offset into `list` before the move: the rows land
    /// immediately above the row at that offset, or at the bottom when it is
    /// past the end. A row at the offset that is itself moving has no place
    /// to be above, so the first unmoved row after it is the anchor instead,
    /// which is where `Array.move(fromOffsets:toOffset:)` puts them too.
    static func move(
        from source: IndexSet,
        to destination: Int,
        in list: [TaskItem]
    ) -> CoreCommand? {
        let moved = source.filter(list.indices.contains).map { list[$0].id }
        guard !moved.isEmpty else { return nil }
        let staying = Set(moved)
        let anchor = list.dropFirst(max(destination, 0)).first { !staying.contains($0.id) }
        let drop: TaskDrop = anchor.map { .before(id: $0.id) } ?? .bottom
        guard let move = planTaskMove(list: list, moved: moved, to: drop) else { return nil }
        return .moveTasks(ids: move.ids, after: move.after, before: move.before)
    }
}

/// The one-time import of the order this device kept for itself before a
/// Task had one.
///
/// Before `Task.sort_order` existed, a hand-arranged task order was a list of
/// ids per list in `UserDefaults`, under `list.order.*`, and it never left the
/// device. This reads what an earlier build left there, writes it once into
/// the vault through the core's `import_task_list_order` (which declines when
/// the list already has a synced order, because that one is newer), and then
/// deletes the key. Nothing writes these keys any more, so a device that has
/// opened each list it ever arranged holds none of them.
///
/// Per list, on the first refresh of that list, rather than all at once at
/// launch: the import needs the list as the core shows it now, and the refresh
/// has just read exactly that.
///
/// **One task, one place.** `sort_order` is a field of the task, not of the
/// list, so a task in the Inbox and a Context, or in a Stream and a Context,
/// has one place in both. The first list this device imports therefore places
/// rows that other lists hold too, and the core's import declines any list
/// with a placed row, on the premise that another device arranged it. For
/// rows this device placed itself, by an import or by a drag, that premise is
/// false, so both remember the rows they placed, and a list whose only placed
/// rows are this device's own gets the rest of its stored order placed after
/// them instead of being declined.
@MainActor
struct ListOrderImport {
    /// Where the ids this device placed, by an import or a drag, are kept,
    /// until the last stored order is gone.
    static let placedHereKey = "taskOrderImport.placedHere"

    /// The prefix every stored order's key has; see
    /// ``TaskListKind/legacyOrderKey``.
    private static let legacyPrefix = "list.order."

    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The ids an earlier build stored for this list, or `nil` when there is
    /// nothing left to import.
    func stored(for kind: TaskListKind) -> [EntityRef]? {
        guard let key = kind.legacyOrderKey else { return nil }
        return defaults.stringArray(forKey: key)
    }

    /// The tasks this device has placed, by an import or a drag, while a
    /// stored order was left to import.
    var placedHere: Set<EntityRef> {
        Set(defaults.stringArray(forKey: Self.placedHereKey) ?? [])
    }

    /// The command that writes the stored order into `list`, or `nil` when
    /// there is nothing to write: no stored order, none of its rows still
    /// unplaced in the list, or a list another device has already arranged.
    ///
    /// A list whose placed rows were all placed on this device, by its own
    /// import of another list or by a drag, keeps them where they are, and
    /// its stored rows that nobody has placed go after them, in the stored
    /// order: the rows shared with the list imported first follow that list's
    /// order, and nothing is lost from either.
    func command(for kind: TaskListKind, in list: [TaskItem]) -> CoreCommand? {
        guard let stored = stored(for: kind) else { return nil }
        if let move = importTaskListOrder(stored: stored, list: list) {
            return .moveTasks(ids: move.ids, after: move.after, before: move.before)
        }
        let placed = list.filter { $0.sortOrder != nil }
        let here = placedHere
        guard let last = placed.last, placed.allSatisfy({ here.contains($0.id) }) else { return nil }
        let unplaced = Set(list.filter { $0.sortOrder == nil }.map(\.id))
        var ids: [EntityRef] = []
        for id in stored where unplaced.contains(id) && !ids.contains(id) {
            ids.append(id)
        }
        guard !ids.isEmpty else { return nil }
        // A list shows its placed rows first, by key, so the last of them is
        // the highest, and nothing placed comes after it.
        return .moveTasks(ids: ids, after: last.id, before: nil)
    }

    /// Remember the rows `command` placed on this device — an import's, or a
    /// drag's — once the core has accepted it.
    ///
    /// Nothing is kept once no stored order is left to read it: every drag
    /// records, and with nothing left to ``forget(_:)`` the record would
    /// otherwise grow for good.
    func recordPlaced(_ command: CoreCommand) {
        guard case let .moveTasks(ids, _, _) = command, anyStored else { return }
        defaults.set(Array(placedHere.union(ids)).sorted(), forKey: Self.placedHereKey)
    }

    /// Delete the stored order, once it has been written or found to have
    /// nothing to write, and the record of what this device placed once no
    /// stored order is left to read it.
    func forget(_ kind: TaskListKind) {
        guard let key = kind.legacyOrderKey else { return }
        defaults.removeObject(forKey: key)
        if !anyStored {
            defaults.removeObject(forKey: Self.placedHereKey)
        }
    }

    /// Whether any list still has a stored order to import.
    private var anyStored: Bool {
        defaults.dictionaryRepresentation().keys.contains { $0.hasPrefix(Self.legacyPrefix) }
    }
}

extension TaskListKind {
    /// Whether rows in this list can be dragged into a hand-made order.
    ///
    /// Today and Search cannot, and both refusals are the point rather than
    /// an omission. Today is sectioned by *urgency* — the core decides which
    /// rows are overdue and which are later — so a row dragged across a
    /// section heading would either snap back on the next refresh or claim
    /// that a deadline had moved. Search is ranked by relevance to a query
    /// that changes on every keystroke, and an arrangement keyed to one query
    /// is an arrangement nobody would ever see twice. Upcoming is laid out
    /// by day, and a row dropped there is a reschedule to that day, not a
    /// place in an order (``UpcomingPlanner``). Unplanned is newest first by
    /// the core's rule, so a hand-made order there would never be seen; a
    /// place's list is ranked as search is, and a saved view carries its own
    /// order.
    var acceptsReordering: Bool {
        switch self {
        case .today, .search, .upcoming, .unplanned, .place, .savedView: false
        case .inbox, .stream, .context: true
        }
    }

    /// Where an earlier build kept this list's order in `UserDefaults`, read
    /// only by ``ListOrderImport``; `nil` for a list that never had one.
    var legacyOrderKey: String? {
        switch self {
        case .today, .search, .upcoming, .unplanned, .place, .savedView: nil
        case .inbox: "list.order.inbox"
        case let .stream(id, _): "list.order.stream.\(id)"
        case let .context(id, _): "list.order.context.\(id)"
        }
    }
}
