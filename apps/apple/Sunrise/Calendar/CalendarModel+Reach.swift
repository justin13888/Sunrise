import Foundation

/// How far a change to one event of a repeating block reaches.
///
/// `docs/02-domain/time-blocks.md` §Lifecycle: a move, edit or delete of an
/// occurrence asks *this event*, *this and following events* or *all
/// events*, and each answer is one `EditScopeIn`. A block that does not
/// recur asks nothing, which is why a change carries a reach only when the
/// row it starts from has an occurrence key.
enum BlockEditReach: String, CaseIterable, Identifiable {
    case thisEvent
    case thisAndFollowing
    case allEvents

    var id: Self { self }

    var title: String {
        switch self {
        case .thisEvent: L10n.Calendar.reachThis
        case .thisAndFollowing: L10n.Calendar.reachThisAndFollowing
        case .allEvents: L10n.Calendar.reachAll
        }
    }

    /// The scope this answer sends for the occurrence named `key`.
    func scope(at key: String) -> EditScopeIn {
        switch self {
        case .thisEvent: .this(key: key)
        case .thisAndFollowing: .thisAndFuture(key: key)
        case .allEvents: .all
        }
    }

    /// The answers a planned drag of one event offers: every one. The
    /// planner plans *this and following* as a split of the series, and its
    /// undo joins the series back (`docs/08-features/planner.md` §Recurring
    /// blocks).
    static let planned: [BlockEditReach] = allCases

    /// The scope a planned drag of one event sends for this answer.
    var occurrenceScope: OccurrenceScope {
        switch self {
        case .thisEvent: .this
        case .thisAndFollowing: .thisAndFollowing
        case .allEvents: .all
        }
    }
}

/// Which change is waiting on the reach question, for its heading.
enum BlockReachAction: Equatable {
    case move
    case edit
    case delete

    var title: String {
        switch self {
        case .move: L10n.Calendar.reachTitleMove
        case .edit: L10n.Calendar.reachTitleEdit
        case .delete: L10n.Calendar.reachTitleDelete
        }
    }
}

/// A change to one event of a repeating block, held until the person says
/// how far it reaches. `commit` runs with the answer; dismissing the question
/// drops the change, so nothing is written on a guess, and runs `dismissed`,
/// which a planned drag uses to take its plan off the grid.
struct PendingBlockReach: Identifiable {
    let id = UUID()
    let action: BlockReachAction
    /// The answers offered, in order.
    let reaches: [BlockEditReach]
    let dismissed: () -> Void
    let commit: (BlockEditReach) -> Void

    init(
        action: BlockReachAction,
        reaches: [BlockEditReach] = BlockEditReach.allCases,
        dismissed: @escaping () -> Void = {},
        commit: @escaping (BlockEditReach) -> Void
    ) {
        self.action = action
        self.reaches = reaches
        self.dismissed = dismissed
        self.commit = commit
    }

    /// "Which events?" for a planned drag of one event: it offers the
    /// answers the planner plans (``BlockEditReach/planned``), and `commit`
    /// runs with the scope the answer sends.
    static func planned(
        dismissed: @escaping () -> Void,
        commit: @escaping (OccurrenceScope) -> Void
    ) -> PendingBlockReach {
        PendingBlockReach(action: .move, reaches: BlockEditReach.planned, dismissed: dismissed) { reach in
            commit(reach.occurrenceScope)
        }
    }
}

extension BlockGridRow {
    /// Which row of the grid this is: the block, and for one occurrence of a
    /// repeating block, which occurrence. A weekly block on a week grid is
    /// seven rows with one block id, so the id alone names none of them.
    /// A block that does not recur keeps its id as its key.
    var gridKey: String {
        guard let occurrenceKey else { return block.id }
        return "\(block.id)@\(occurrenceKey)"
    }

    /// One event of a repeating block, so a change to it asks how far it
    /// reaches, and a planned drag of it names its occurrence.
    var recurs: Bool { occurrenceKey != nil }

    /// Planning may not move it. The core sends the effective kind, so any
    /// spelling but `fixed` is the flexible default.
    var isFixed: Bool { block.kind == "fixed" }
}

extension PlanIntentItem {
    /// The intent with its reach changed to `scope`, for a drag of one event
    /// of a repeating block; any other intent as it is.
    func reaching(_ scope: OccurrenceScope) -> PlanIntentItem {
        switch self {
        case let .moveBlockOccurrence(block, key, _, toStart):
            .moveBlockOccurrence(block: block, key: key, scope: scope, toStart: toStart)
        case let .resizeBlockOccurrence(block, key, _, edge, to):
            .resizeBlockOccurrence(block: block, key: key, scope: scope, edge: edge, to: to)
        default:
            self
        }
    }

    /// The occurrence a drag of one event names, or `nil` for any other
    /// intent.
    var occurrenceKey: String? {
        switch self {
        case let .moveBlockOccurrence(_, key, _, _), let .resizeBlockOccurrence(_, key, _, _, _): key
        default: nil
        }
    }
}

/// The commands a change to a block sends, by how far it reaches.
extension CalendarModel {
    /// The command the block editor's `form` for `row` sends, or `nil` when
    /// it must send none.
    ///
    /// A block that does not recur sends no scope: the whole block, as before
    /// there were repeating ones. One event of a repeating block sends the
    /// scope `reach` names, and sends nothing without one, so a change nobody
    /// answered the question for is never applied to a guessed reach.
    ///
    /// What the form writes is the core's (`blockEditorEdit`), and for more
    /// than one event `seriesEditorEdit`'s: *all events* moves the series'
    /// anchor, which `anchor` holds, by as much as the form moved the event;
    /// sending the event's own times would instead re-anchor the series on
    /// that day and drop every event before it. *This and following* starts
    /// the continuing series at the event, which is therefore its own anchor.
    ///
    /// Pure, so the scope each answer sends is testable without a vault —
    /// and no command yet creates a repeating block for a vault to hold.
    static func updateCommand(
        row: BlockGridRow,
        form: BlockEditorForm,
        reach: BlockEditReach?,
        anchor: BlockItem?,
        timeZone: String
    ) throws -> CoreCommand? {
        let event = row.block
        guard let key = row.occurrenceKey else {
            let edit = try blockEditorEdit(block: event, form: form, tz: timeZone)
            return .updateBlock(id: event.id, edit: edit)
        }
        guard let reach else { return nil }
        var edit: BlockEdit
        switch reach {
        case .thisEvent:
            edit = try blockEditorEdit(block: event, form: form, tz: timeZone)
        case .thisAndFollowing:
            edit = try seriesEditorEdit(event: event, anchor: event, form: form, tz: timeZone)
        case .allEvents:
            // Without the anchor there is nothing correct to send.
            guard let anchor else { return nil }
            edit = try seriesEditorEdit(event: event, anchor: anchor, form: form, tz: timeZone)
        }
        edit.scope = reach.scope(at: key)
        return .updateBlock(id: event.id, edit: edit)
    }

    /// The command a delete of `row` sends, or `nil` when it must send none:
    /// one event of a repeating block with no answer to "which events?".
    static func deleteCommand(row: BlockGridRow, reach: BlockEditReach?) -> CoreCommand? {
        guard let key = row.occurrenceKey else {
            return .deleteBlock(id: row.block.id, scope: nil)
        }
        guard let reach else { return nil }
        return .deleteBlock(id: row.block.id, scope: reach.scope(at: key))
    }

    /// Whether `placed` is part of `conflict`: its block is one of the two,
    /// and the overlap falls on this event of it. Every event of a repeating
    /// block shares its id, so the id alone would mark them all.
    static func isPart(_ placed: PlacedBlock, of conflict: BlockConflict) -> Bool {
        (conflict.a == placed.blockId || conflict.b == placed.blockId)
            && conflict.fromMs < placed.endMs && conflict.toMs > placed.startMs
    }
}
