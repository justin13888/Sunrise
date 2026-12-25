import Foundation

/// What a row's action does to a task, or to every task in a selection.
///
/// One vocabulary for the lists and the two daily briefs, so an action means
/// the same write in each: one command, so a selection moves whole or not at
/// all, and one undo step named after it, so ⌘Z takes back this action and
/// never the one before it.
enum TaskChange {
    case complete
    /// Undo a completion by hand. `Command::CompleteTask` has no inverse of
    /// its own.
    case reopen
    /// To this many days from today, keeping the time and the kind of the plan.
    case postpone(days: Int)
    /// A reminder's and a brief's "not now", which counts as a deferral too.
    case snooze(SnoozeSpan)
    /// Not a deferral: deferring bumps the deferral count, because being
    /// pushed out four times is a fact about a task worth surfacing, and
    /// picking a date for the first time is not. A time follows the user from
    /// zone to zone; with none picked, the plan is the day.
    case schedule(Date, hasTime: Bool)
    case move(stream: EntityRef)
    case edit(TaskEdit)
    case delete

    /// What the command's item for `task` is. Every place in time is the
    /// seam's answer (`docs/10-cross-cutting/time.md` §1, §3): nothing here
    /// adds milliseconds.
    func action(on task: TaskItem, nowMs: UInt64, timeZone: String) throws -> BulkTaskActionIn {
        switch self {
        case .complete:
            return .complete
        case .delete:
            return .delete
        case let .edit(edit):
            return .update(edit: edit)
        case let .postpone(days):
            return .deferTo(to: try deferTimeValue(
                scheduledAt: task.scheduledAt,
                days: Int32(clamping: max(1, days)),
                nowMs: nowMs,
                tz: timeZone
            ))
        case let .snooze(span):
            return .deferTo(to: try snoozeTimeValue(
                scheduledAt: task.scheduledAt, span: span, nowMs: nowMs, tz: timeZone
            ))
        case .reopen:
            var edit = TaskEdit()
            edit.state = .todo
            return .update(edit: edit)
        case let .schedule(date, hasTime):
            var edit = TaskEdit()
            edit.setScheduledAt = try scheduledTimeValue(
                ms: Int64(date.timeIntervalSince1970 * 1000),
                kind: hasTime ? nil : .allDay,
                tz: timeZone
            )
            return .update(edit: edit)
        case let .move(stream):
            var edit = TaskEdit()
            edit.streamId = stream
            return .update(edit: edit)
        }
    }

    /// What the Undo menu item calls this step.
    func label(for tasks: [TaskItem]) -> String {
        let (one, several) = labels
        guard tasks.count == 1, let task = tasks.first else { return several(tasks.count) }
        return one(task.title)
    }

    private var labels: (one: (String) -> String, several: (Int) -> String) {
        typealias Strings = L10n.Undo
        return switch self {
        case .complete: (Strings.completeTask(title:), Strings.completeTasks(count:))
        case .reopen: (Strings.reopenTask(title:), Strings.reopenTasks(count:))
        case .postpone, .snooze: (Strings.deferTask(title:), Strings.deferTasks(count:))
        case .schedule: (Strings.scheduleTask(title:), Strings.scheduleTasks(count:))
        case .move: (Strings.moveTask(title:), Strings.moveTasks(count:))
        case .edit: (Strings.editTask(title:), Strings.editTasks(count:))
        case .delete: (Strings.deleteTask(title:), Strings.deleteTasks(count:))
        }
    }
}

extension CoreBridge {
    /// Make one change to every task in `tasks`: all of them, or, when the
    /// core refuses one, none.
    func apply(_ change: TaskChange, to tasks: [TaskItem], timeZone: String) async throws {
        guard !tasks.isEmpty else { return }
        let now = nowMs()
        let items = try tasks.map { task in
            BulkTaskItemIn(
                id: task.id,
                action: try change.action(on: task, nowMs: now, timeZone: timeZone)
            )
        }
        _ = try await submitUndoable(.bulkTasks(items: items), label: change.label(for: tasks))
    }
}
