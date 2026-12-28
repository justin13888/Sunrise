import Foundation

/// Finding one row among those the grid holds, and the planning keys on it.
extension CalendarModel {
    /// The row for an id, for a Resolve menu that has a conflict and needs its
    /// two blocks.
    func row(_ id: EntityRef) -> BlockGridRow? {
        rows.first { $0.block.id == id }
    }

    /// The row for an id that `conflict` names: for a repeating block, the
    /// event the overlap is in rather than the first of its events on the
    /// grid, which a conflict's two block ids alone cannot tell apart.
    func row(_ id: EntityRef, in conflict: BlockConflict) -> BlockGridRow? {
        rows.first { row in
            guard row.block.id == id else { return false }
            let start = timeValueMs(value: row.block.startsAt, tz: timeZone)
            let end = timeValueMs(value: row.block.endsAt, tz: timeZone)
            return start < conflict.toMs && end > conflict.fromMs
        }
    }

    /// A planning key pressed on `row`'s block. `false` for one with nothing
    /// to do there: Esc with no plan, and Return with none it may commit
    /// (``CalendarPlanner/returnPlan(on:)``).
    ///
    /// A nudge is recorded before this returns, so that keys pressed quickly
    /// before Return all count (#1597).
    ///
    /// Return on one event of a repeating block has `ask` find out how far the
    /// change reaches: it is handed what every event's times would become,
    /// and what to run with the answer.
    func press(
        _ key: PlanKey, on row: BlockGridRow, ask: (String?, @escaping (OccurrenceScope) -> Void) -> Void
    ) -> Bool {
        let planner = planner
        switch key {
        case .cancel:
            guard planner.plan != nil || planner.nudge != nil else { return false }
            planner.cancel()
            return true
        case .commit:
            guard let asked = planner.returnPlan(on: row) else { return false }
            // A changed plan waiting on Return already carries its answer.
            if asked.intent.occurrenceKey != nil, !planner.awaitingDecision {
                ask(row.seriesTimes(after: asked.intent, timeZone: timeZone)) { scope in
                    Task { await planner.drop(asked.intent.reaching(scope), gesture: asked.gesture) }
                }
            } else {
                Task { await planner.drop(asked.intent, gesture: asked.gesture) }
            }
            return true
        default:
            planner.nudge(key, on: row, snapMinutes: snapMinutes, timeZone: timeZone)
            return true
        }
    }
}
