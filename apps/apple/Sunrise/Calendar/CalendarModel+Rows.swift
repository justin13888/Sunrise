import Foundation

/// Finding one row among those the grid holds.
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
}
