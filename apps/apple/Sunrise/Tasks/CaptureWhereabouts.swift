import Foundation

/// What the list says about a capture it does not show.
extension TaskListModel {
    /// Where a task this list does not show is: the stream, when the line
    /// left a stream's list for another; else its day; else its stream or the
    /// Inbox.
    func whereabouts(of id: EntityRef) async -> String? {
        guard case let .task(task)? = try? await bridge.query(.entityById(id: id)) else { return nil }
        let stream = names.streams[task.streamId]
        if case .stream = kind, let stream {
            return L10n.Capture.savedInStream(title: task.title, stream: stream)
        }
        if let when = task.scheduledAt ?? task.targetAt ?? task.dueAt {
            let day = Date(timeIntervalSince1970: Double(timeValueMs(value: when, tz: timeZone)) / 1000)
            let formatter = DateFormatter()
            formatter.timeZone = TimeZone(identifier: timeZone)
            formatter.setLocalizedDateFormatFromTemplate("EEEEdMMMy")
            return L10n.Capture.savedForDay(title: task.title, day: formatter.string(from: day))
        }
        if let stream { return L10n.Capture.savedInStream(title: task.title, stream: stream) }
        return L10n.Capture.savedInInbox(title: task.title)
    }
}
