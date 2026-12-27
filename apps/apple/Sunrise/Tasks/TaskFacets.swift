import Foundation

/// A day, as the domain words it.
struct DayLabel: Equatable {
    /// `yesterday` / `today` / `tomorrow` / `+3d` / `-3d`.
    let text: String
    /// Whether it is drawn late: a plan whose day has passed, or a target or
    /// deadline the core reads as missed, which can still be `today`.
    let isPast: Bool

    init(_ day: RelativeDay) {
        text = day.text
        isPast = day.isPast
    }
}

/// What a row needs that is not in its own task: the core's answers, read once
/// for a list and never worked out here, so a row costs no read of its own.
struct RowMarks: Equatable {
    /// Waiting on a task that is still open (`CoreQuery.blocked`).
    var blocked: Set<EntityRef> = []
    /// A `hard` place requirement known unmet where the user is
    /// (`TaskPlaceStatusItem.notActionableHere`).
    var notActionableHere: Set<EntityRef> = []
    /// When the vault's days begin, so a row says the day its group does.
    /// Empty is midnight.
    var schedule = DayScheduleItem(weekday: [], monthDay: [], date: [])
    /// How many files each task has; a task with none is not in it
    /// (`CoreQuery.attachmentCounts`).
    var attachments: [EntityRef: UInt32] = [:]

    /// Read them all. Advisory: a read that fails marks no row rather than
    /// failing the screen.
    static func read(from bridge: CoreBridge) async -> RowMarks {
        var marks = RowMarks()
        if case let .blocked(ids)? = try? await bridge.query(.blocked) { marks.blocked = Set(ids) }
        marks.notActionableHere = Set(((try? await bridge.placeRequirements()) ?? [])
            .filter(\.notActionableHere)
            .map(\.task))
        if case let .daySchedule(day)? = try? await bridge.query(.daySchedule(atMs: bridge.nowMs())) {
            marks.schedule = day.schedule
        }
        if case let .attachmentCounts(counts)? = try? await bridge.query(.attachmentCounts) {
            marks.attachments = counts
        }
        return marks
    }
}

/// Everything one task row shows.
///
/// Built entirely out of the exported vocabulary — `taskDays`,
/// `shortDuration`, `energyLabel`, `constraintSummary`. Nothing here decides
/// what a fact *means*; it decides only which facts a row has room for.
struct TaskFacets: Equatable {
    let id: EntityRef
    let title: String
    let isDone: Bool
    /// 1 is highest.
    let priority: UInt8?
    /// "low" / "med" / "high"; absent when the task carries no facet, because
    /// "any" is a planner input rather than something to show on a row.
    let energy: String?
    /// `30m`, `1h30m`.
    let estimate: String?
    let scheduled: DayLabel?
    /// The day the user aims for: a soft date, missed quietly.
    let target: DayLabel?
    /// The day it must be done by: the hard deadline.
    let due: DayLabel?
    let streamName: String?
    let contextNames: [String]
    /// `2 constraints (1 hard)`, absent when there are none.
    let constraints: String?
    /// Waiting on a task that is still open. The core's answer
    /// (`CoreQuery.blocked`): a done or dropped blocker holds nothing back.
    let isBlocked: Bool
    /// How many times this has been pushed out. Shown from the second
    /// deferral, where it stops being noise and starts being a pattern.
    let deferrals: Int64
    /// A `hard` place requirement known not to be met where the user is
    /// (`TaskPlaceStatusItem.notActionableHere`). Said on the row; it never
    /// blocks a write, and an unknown evaluation never sets it.
    let notActionableHere: Bool
    /// How many files it has, removed ones not counted.
    let attachments: UInt32

    init(
        task: TaskItem,
        nowMs: UInt64,
        timeZone: String,
        names: NameBook,
        marks: RowMarks = RowMarks()
    ) {
        id = task.id
        title = task.title
        isDone = task.state == .done || task.state == .cancelled
        priority = task.priority
        energy = task.energy.map { energyLabel(energy: $0) }
        estimate = task.estimatedDurationS.map { shortDuration(secs: $0) }
        let days = taskDays(
            task: TaskDatesItem(
                scheduledAt: task.scheduledAt, targetAt: task.targetAt, dueAt: task.dueAt,
                state: task.state, archived: task.archived, deleted: task.deleted
            ),
            nowMs: nowMs, tz: timeZone, schedule: marks.schedule
        )
        scheduled = days.scheduled.map(DayLabel.init)
        target = days.target.map(DayLabel.init)
        due = days.due.map(DayLabel.init)
        streamName = names.stream(task.streamId)
        contextNames = names.contextNames(task.contexts)
        let summary = task.schedulingConstraints.isEmpty
            ? ""
            : constraintSummary(constraints: task.schedulingConstraints)
        constraints = summary.isEmpty ? nil : summary
        isBlocked = marks.blocked.contains(task.id)
        deferrals = task.deferredCount
        notActionableHere = marks.notActionableHere.contains(task.id)
        attachments = marks.attachments[task.id] ?? 0
    }
}

/// One group of Today and its rows, as the core composed them
/// (`CoreQuery.todayView`, ADR-0047).
struct TodayGroup: Equatable, Identifiable {
    let group: TodayGroupItem
    let tasks: [TaskItem]

    var id: TodayGroupItem { group }

    /// The core's rows cut where the group changes. They come in group order,
    /// and in the core's order inside each, so nothing is sorted here; a group
    /// with no row has no heading.
    static func groups(of rows: [TodayRowItem]) -> [TodayGroup] {
        rows.reduce(into: []) { groups, row in
            if let last = groups.last, last.group == row.group {
                groups[groups.count - 1] = TodayGroup(group: last.group, tasks: last.tasks + [row.task])
            } else {
                groups.append(TodayGroup(group: row.group, tasks: [row.task]))
            }
        }
    }
}

extension TodayGroupItem {
    var heading: String {
        switch self {
        case .planned: L10n.Tasks.sectionPlanned
        case .carriedOver: L10n.Tasks.sectionCarriedOver
        case .dueToday: L10n.Tasks.sectionDueToday
        case .late: L10n.Tasks.sectionLate
        }
    }

    /// Folded by default, per the spec: a backlog, not the first thing to
    /// read in the morning.
    var startsFolded: Bool { self == .late }
}
