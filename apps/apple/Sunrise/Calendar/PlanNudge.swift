import Foundation

/// A keyboard nudge in progress: how far the planning keys have taken one
/// block since the last Return or Esc.
struct PlanNudge: Equatable, Sendable {
    /// The grid key of the block's row.
    let block: String
    private(set) var mode: BlockDragMode = .move
    /// Snaps: of the start for a move, of the end for a resize.
    private(set) var steps = 0
    /// Whole days, for a move.
    private(set) var days = 0
    /// Where the keys pressed so far take the block, whether or not a preview
    /// of it is back.
    var intent: PlanIntentItem?

    init(block: String) {
        self.block = block
    }

    /// Add one key's worth. A key of the other kind starts the count again.
    mutating func press(_ key: PlanKey) {
        let wanted: BlockDragMode = key == .shorter || key == .longer ? .resizeEnd : .move
        if wanted != mode {
            mode = wanted
            steps = 0
            days = 0
        }
        switch key {
        case .earlier, .shorter: steps -= 1
        case .later, .longer: steps += 1
        case .previousDay: days -= 1
        case .nextDay: days += 1
        case .commit, .cancel: break
        }
    }
}
