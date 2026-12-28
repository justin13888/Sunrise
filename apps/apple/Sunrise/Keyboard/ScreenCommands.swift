import Foundation

/// The commands that change what is on screen, run the same way by both
/// shells.
///
/// A shell knows how to put a screen up, where its rows are and what it
/// presents over itself; which command means which screen is
/// ``CommandTable``'s, and what the calendar's own commands do is the
/// calendar's, as time away's are ``ShiftModel``'s. Search and the inspector
/// stay with the shells, whose focus and whose query they move.
@MainActor
struct ScreenCommands {
    let calendar: CalendarModel
    let shifts: ShiftModel
    let show: (Destination) -> Void
    let toRows: () -> Void
    let present: (DeepLink.Sheet) -> Void

    /// Run `action`, or return `false` for one that is not a screen's.
    func run(_ action: AppAction) -> Bool {
        if CalendarModel.commands.contains(action) {
            show(.calendar)
            calendar.run(action)
            return true
        }
        if shifts.run(action) { return true }
        switch action {
        case .triage: present(.triage)
        case .places: present(.places)
        case .settings: present(.settings)
        case .planMyDay:
            show(.calendar)
            calendar.planToday()
        default:
            guard let destination = action.destination else { return false }
            show(destination)
            // The keyboard to the rows, so that `?` and `X` answer at once.
            if KeyScreen(destination).hasRows { toRows() }
        }
        return true
    }
}
