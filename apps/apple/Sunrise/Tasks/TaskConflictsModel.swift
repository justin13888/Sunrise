import Foundation

/// The conflicts of one task, or of every task: a field two devices changed
/// before they had synced, where the vault shows one value and keeps the other
/// (ADR-0065 §4).
///
/// Which values there are to pick between, and the command that keeps each, come
/// from the core (`ConflictItem.choices`). This only words them.
@MainActor
@Observable
final class TaskConflictsModel {
    /// One task's conflicts.
    struct Group: Identifiable, Equatable {
        let id: EntityRef
        /// What to call the task where it is not already on screen.
        let title: String
        let fields: [Field]
    }

    /// One field in conflict.
    struct Field: Identifiable, Equatable {
        /// The field's wire name.
        let id: String
        let label: String
        /// A line that says more than the values do.
        let note: String?
        let choices: [Choice]
    }

    /// One value to keep.
    struct Choice: Identifiable, Equatable {
        let id: String
        let field: String
        let text: String
        let isShown: Bool
        let keep: CoreCommand

        static func == (one: Self, other: Self) -> Bool {
            (one.id, one.field, one.text, one.isShown) == (other.id, other.field, other.text, other.isShown)
        }

        /// What the button is read out as: a screen reader user hears only the
        /// button, and there are two of them per field.
        var spokenAction: String {
            isShown
                ? L10n.Conflicts.keepSpoken(field: field, value: text)
                : L10n.Conflicts.useSpoken(field: field, value: text)
        }
    }

    /// `nil` before the first answer.
    private(set) var groups: [Group]?
    private(set) var errorMessage: String?

    private let bridge: CoreBridge
    private let task: EntityRef?

    /// `task` is the one task to read, or `nil` for all of them. `groups` is
    /// what to show before the first answer.
    init(bridge: CoreBridge, task: EntityRef?, groups: [Group]? = nil) {
        self.bridge = bridge
        self.task = task
        self.groups = groups
    }

    func refresh() async {
        do {
            let result = try await bridge.query(.conflicts(entity: task, includeQuiet: false))
            guard case let .conflicts(found) = result else { return }
            let tasks = found.filter { $0.entity.hasPrefix("tsk_") }
            guard !tasks.isEmpty else {
                (groups, errorMessage) = ([], nil)
                return
            }
            let names = await NameBook.load(from: bridge)
            var titles: [EntityRef: TaskItem] = [:]
            for id in Set(tasks.flatMap { [$0.entity] + $0.cycle }) {
                if case let .task(item)? = try? await bridge.query(.entityById(id: id)) {
                    titles[id] = item
                }
            }
            // A place this cannot name reads as a deleted one, as in the editor.
            let places = (try? await bridge.places()) ?? []
            groups = Self.groups(tasks, titles: titles, names: names, places: places, timeZone: .current)
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Read them, and again after every change, until cancelled.
    func run() async {
        await refresh()
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    /// Keep one value on every device. There is no undo of it (the core's
    /// `undo` module says why), so the view asks first.
    func keep(_ choice: Choice) async {
        do {
            _ = try await bridge.submit(choice.keep)
            await refresh()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

// The words, apart from the reads so that a test needs no vault for them.
extension TaskConflictsModel {
    /// The conflicts by task, in the order the core lists them.
    nonisolated static func groups(
        _ found: [ConflictItem],
        titles: [EntityRef: TaskItem],
        names: NameBook,
        places: [PlaceItem] = [],
        timeZone: TimeZone
    ) -> [Group] {
        var order: [EntityRef] = []
        var fields: [EntityRef: [Field]] = [:]
        for item in found {
            if fields[item.entity] == nil { order.append(item.entity) }
            let label = label(forField: item.field)
            let choices = item.choices.map { choice in
                Choice(
                    id: choice.id,
                    field: label,
                    text: text(choice.value, names: names, places: places, timeZone: timeZone),
                    isShown: choice.isShown,
                    keep: choice.keep
                )
            }
            let note = note(item, titles: titles)
            let field = Field(id: item.field, label: label, note: note, choices: choices)
            fields[item.entity, default: []].append(field)
        }
        return order.map { id in
            Group(id: id, title: title(titles[id]), fields: fields[id] ?? [])
        }
    }

    private nonisolated static func title(_ task: TaskItem?) -> String {
        let title = task.map(\.title).flatMap { $0.isEmpty ? nil : $0 } ?? L10n.Conflicts.untitled
        return task?.deleted == true ? L10n.Conflicts.deletedTask(title: title) : title
    }

    private nonisolated static func note(_ item: ConflictItem, titles: [EntityRef: TaskItem]) -> String? {
        if !item.cycle.isEmpty {
            // The loop ends where it began, so the last is the first again.
            let tasks = item.cycle.dropLast().map { titles[$0]?.title ?? L10n.Conflicts.cycleUnknown }
            return L10n.Conflicts.cycle(tasks: tasks.formatted(.list(type: .and)))
        }
        return item.editedWhileDeleted.isEmpty ? nil : L10n.Conflicts.editedWhileDeleted
    }

    // One case per field: splitting the list in two would hide what is missing.
    // swiftlint:disable cyclomatic_complexity
    /// The name of a field, or its wire name for one a newer build added.
    nonisolated static func label(forField field: String) -> String {
        switch field {
        case "title": L10n.Conflicts.Field.title
        case "body": L10n.Conflicts.Field.body
        case "stream_id": L10n.Conflicts.Field.stream
        case "state": L10n.Conflicts.Field.state
        case "scheduled_at": L10n.Conflicts.Field.planned
        case "target_at": L10n.Conflicts.Field.target
        case "due_at": L10n.Conflicts.Field.due
        case "scheduling_constraints": L10n.Conflicts.Field.constraints
        case "assignee": L10n.Conflicts.Field.assignee
        case "deleted": L10n.Conflicts.Field.deleted
        case "blocked_by": L10n.Conflicts.Field.blockedBy
        case "never_stale": L10n.TaskEditor.neverStale
        default: field
        }
    }
    // swiftlint:enable cyclomatic_complexity

    nonisolated static func text(
        _ value: ConflictValueItem,
        names: NameBook,
        places: [PlaceItem] = [],
        timeZone: TimeZone
    ) -> String {
        switch value {
        case .unset: L10n.Conflicts.valueUnset
        case let .text(text): text.isEmpty ? L10n.Conflicts.valueUnset : text
        case let .time(at): self.text(at, timeZone: timeZone)
        case let .state(state): self.text(state)
        case let .deleted(deleted):
            deleted ? L10n.Conflicts.valueDeleted : L10n.Conflicts.valueNotDeleted
        case let .entity(id) where id.hasPrefix("str_"):
            names.stream(id) ?? L10n.Conflicts.valueUnnamedStream
        case let .rules(rules): rules.map { text($0, places: places) }.joined(separator: "; ")
        case .entity, .other: L10n.Conflicts.valueOther
        }
    }

    /// A rule and how strongly it is meant, which may be all that two lists differ by.
    private nonisolated static func text(_ rule: Constraint, places: [PlaceItem]) -> String {
        let phrase = constraintPhrase(rule: rule, catalogue: places, unnamed: L10n.TaskEditor.placeDeleted)
        return "\(phrase) (\(rule.severity.label))"
    }

    private nonisolated static func text(_ state: TaskState) -> String {
        switch state {
        case .todo: L10n.Conflicts.State.todo
        case .inProgress: L10n.Conflicts.State.inProgress
        case .done: L10n.Conflicts.State.done
        case .cancelled: L10n.Conflicts.State.cancelled
        case .unknown: L10n.Conflicts.valueOther
        }
    }

    /// A time as the reader's clock has it. A whole day has no time of day.
    private nonisolated static func text(_ time: TimeValue, timeZone: TimeZone) -> String {
        if case .unknown = time { return L10n.Conflicts.valueOther }
        let ms = timeValueMs(value: time, tz: timeZone.identifier)
        var hours = Date.FormatStyle.TimeStyle.shortened
        if case .allDay = time { hours = .omitted }
        return Date(timeIntervalSince1970: Double(ms) / 1000)
            .formatted(Date.FormatStyle(date: .abbreviated, time: hours, timeZone: timeZone))
    }
}
