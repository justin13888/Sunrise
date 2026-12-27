import Foundation

/// The calendar's own commands, from its keys, its controls and the palette.
extension CalendarModel {
    nonisolated static let commands: Set<AppAction> = [
        .calendarToday, .calendarPrevious, .calendarNext, .calendarDay, .calendarWeek, .taskTray
    ]

    func run(_ action: AppAction) {
        switch action {
        case .calendarToday: Task { await goToToday() }
        case .calendarPrevious: Task { await step(-1) }
        case .calendarNext: Task { await step(1) }
        case .calendarDay: span = .day
        case .calendarWeek: span = .week
        case .taskTray: tray.isOpen.toggle()
        default: break
        }
    }

    /// Plan My Day: today's grid, with the tasks still to be placed on it
    /// beside it.
    func planToday() {
        tray.isOpen = true
        tray.wantsKeyboard = true
        if span != .day { span = .day }
        Task { await goToToday() }
    }

    /// Every block on the grid, day by day and then in time order, each once:
    /// one that runs past midnight is drawn on both days.
    var blocksInOrder: [PlacedBlock] {
        var seen: Set<String> = []
        return (0..<span.dayCount).flatMap { placed(dayOffset: $0) }
            .sorted { ($0.startMs, $0.id) < ($1.startMs, $1.id) }
            .filter { seen.insert($0.id).inserted }
    }

    /// The block `step` after the one called `id`, stopping at either end;
    /// the first, or the last going back, when that is no block.
    func block(from id: String?, by step: Int) -> PlacedBlock? {
        let blocks = blocksInOrder
        guard let at = blocks.firstIndex(where: { $0.id == id }) else {
            return step > 0 ? blocks.first : blocks.last
        }
        return blocks[min(max(at + step, 0), blocks.count - 1)]
    }
}
