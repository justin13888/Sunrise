import Foundation

/// What a list's rows are to the keyboard, the selection and the pickers.
extension TaskListModel {
    /// The rows in the order they are drawn.
    ///
    /// Today is sectioned, so its screen order is the Unplanned rows and then
    /// the sections' order, and not `tasks`'s. What time away sets aside is
    /// last in every list. The keyboard moves down the screen rather than down
    /// the query, so the cursor walks this.
    var ordered: [TaskItem] {
        (kind.isToday ? unplannedVisible + groups.flatMap(\.tasks) : shown) + paused.tasks
    }

    /// Resolve ids the selection is holding back into rows.
    ///
    /// Filtered from the list rather than looked up one at a time, so the
    /// result is in screen order and cannot contain a row that has since left.
    func rows(for ids: [EntityRef]) -> [TaskItem] {
        let wanted = Set(ids)
        return ordered.filter { wanted.contains($0.id) }
    }

    /// The streams a task can be moved into, by display name.
    ///
    /// Sorted here rather than in the picker: two pickers sorting it themselves
    /// is two places for the order to differ. Localised comparison, so a vault
    /// with an "Église" stream files it where the reader expects.
    var streamChoices: [StreamChoice] {
        names.streams
            .map { StreamChoice(id: $0.key, name: $0.value) }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
}
