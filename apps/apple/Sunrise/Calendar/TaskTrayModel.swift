import Foundation

/// The calendar's task tray: the open tasks with no time of day, beside the
/// grid they can be put on.
///
/// Two lists, both the core's: what is planned for the days on the grid with
/// no hour yet, and what is not planned at all. ``CalendarModel`` reads it
/// again whenever it reads the grid, and only while it is open.
@MainActor
@Observable
final class TaskTrayModel {
    /// Whether the tray is on screen. Kept on this device.
    var isOpen: Bool {
        didSet {
            guard isOpen != oldValue else { return }
            defaults.set(isOpen, forKey: Self.openKey)
            wantsKeyboard = isOpen
        }
    }

    /// Whether the first row is still to be given the keyboard: set as the
    /// tray is opened, and not when it was open already as the calendar came.
    var wantsKeyboard = false

    static let openKey = "calendar.tray.open"

    /// Planned for a day on the grid, with no time.
    private(set) var dated: [TaskItem] = []
    /// Not planned, and with no deadline.
    private(set) var undated: [TaskItem] = []
    private(set) var errorMessage: String?

    /// Where the task being placed without a drag would start, for as long as
    /// its plan is on screen (``CalendarModel/aim(of:)``).
    var aim: Aim?
    /// Whether a task's slot is being asked for, until the planner answers.
    var isPlacing = false
    /// Why the last task could not be placed.
    var note: String?

    struct Aim: Equatable {
        let task: EntityRef
        let startMs: Int64
        /// Whether a planning key put it there, rather than the planner.
        var isMoved = false
    }

    /// Every row, in the order they are drawn: what ↑ and ↓ walk.
    var tasks: [TaskItem] { dated + undated }

    private let bridge: CoreBridge
    private let defaults: UserDefaults

    init(bridge: CoreBridge, defaults: UserDefaults = .standard) {
        self.bridge = bridge
        self.defaults = defaults
        isOpen = defaults.bool(forKey: Self.openKey)
    }

    func read(for days: [CalendarDayBounds], timeZone: String) async {
        guard isOpen, let first = days.first else { return }
        do {
            // The first span past the longest grid, from its first day.
            let coming = try await bridge.query(
                .upcoming(nowMs: UInt64(max(0, first.startMs)), spanDays: 14, contexts: [])
            )
            let loose = try await bridge.query(.unplanned(limit: nil, contexts: []))
            if case let .upcoming(report) = coming {
                let shown = Set(days.map(\.date))
                dated = report.days.filter { shown.contains($0.date) }.flatMap(\.planned)
                    .filter { BlockLayout.timedStartMs(of: $0, timeZone: timeZone) == nil }
            }
            if case let .unplanned(report) = loose { undated = report.tasks }
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

// Placing a task without dragging it: Return on its row, or its button, puts
// it in the first free slot of the day as a plan on the grid, the planning
// keys move that plan, and nothing is written until it is applied.
extension CalendarModel {
    /// The day a task is placed on: today when the grid shows it, otherwise
    /// the first day the grid does.
    var placingDay: CalendarDayBounds? {
        days.first { $0.startMs <= Int64(nowMs) && Int64(nowMs) < $0.endMs } ?? days.first
    }

    /// Where `task`'s plan on screen starts, when it is being placed from the
    /// tray.
    func aim(of task: EntityRef) -> Int64? {
        guard let aim = tray.aim, aim.task == task, planner.moves(task) else { return nil }
        return aim.startMs
    }

    /// Plan `task` into the day's first free slot. A second one asked for
    /// before the planner has answered is ignored.
    func place(_ task: TaskItem) async {
        guard !tray.isPlacing else { return }
        tray.isPlacing = true
        defer { tray.isPlacing = false }
        tray.note = nil
        tray.aim = nil
        guard let day = placingDay else { return }
        // Its own answer: a nudge's preview may still be on its way.
        guard let plan = await planner.answer(
            to: .autoPlace(tasks: [task.id], day: day.date, notBefore: nil, pinned: []),
            gesture: PlanGesture(task: task)
        ) else { return }
        guard case let .slot(start, _)? = plan.moves.first(where: { $0.item == task.id })?.after else {
            planner.cancel()
            tray.note = L10n.Calendar.Tray.noRoom(title: task.title)
            return
        }
        tray.aim = TaskTrayModel.Aim(task: task.id, startMs: timeValueMs(value: start, tz: timeZone))
    }

    /// Take the plan of the task being placed off the grid, if there is one.
    func stopPlacing() {
        if tray.isPlacing { planner.cancel() }
        guard let aim = tray.aim else { return }
        if planner.moves(aim.task) { planner.cancel() }
        tray.aim = nil
    }

    /// The planning keys a task with no block of its own answers: it has a
    /// start and no end to move.
    static let placingKeys = PlanKey.allCases.filter { $0 != .shorter && $0 != .longer }

    /// A planning key on `task`'s row. Only while its plan is on screen, so
    /// Return is free to begin one and Esc to close the tray.
    func press(_ key: PlanKey, placing task: TaskItem) -> Bool {
        guard let start = aim(of: task.id) else { return false }
        let moved: Int64
        switch key {
        case .earlier: moved = start - Int64(snapMinutes) * 60_000
        case .later: moved = start + Int64(snapMinutes) * 60_000
        case .previousDay: moved = Self.shift(start, days: -1, timeZone: timeZone)
        case .nextDay: moved = Self.shift(start, days: 1, timeZone: timeZone)
        case .shorter, .longer: return false
        case .commit:
            let (moved, zone) = (tray.aim?.isMoved == true, timeZone)
            Task {
                // At the time the row shows, which the plan on screen may not
                // have caught up with yet.
                if moved {
                    await planner.dropTask(task.id, atMs: start, timeZone: zone)
                } else {
                    await planner.commitPlan()
                }
                // Kept when it was refused, with its plan.
                if !planner.moves(task.id) { tray.aim = nil }
            }
            return true
        case .cancel:
            stopPlacing()
            return true
        }
        tray.aim = TaskTrayModel.Aim(task: task.id, startMs: moved, isMoved: true)
        let zone = timeZone
        Task { await planner.previewTask(task.id, toMs: moved, timeZone: zone) }
        return true
    }

    /// Whole civil days, so the clock time stays over a change of the clocks.
    private static func shift(_ ms: Int64, days: Int, timeZone: String) -> Int64 {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: timeZone) ?? .current
        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
        let moved = calendar.date(byAdding: .day, value: days, to: date) ?? date
        return Int64(moved.timeIntervalSince1970 * 1000)
    }
}

extension CalendarPlanner {
    /// Whether a preview is on its way.
    var isPreviewing: Bool { pump.inFlight }

    /// Preview `intent`, and return its own answer: `nil` when it failed, or
    /// was cancelled or overtaken by another before it came.
    /// ``preview(_:gesture:)`` returns at once while an earlier one is in
    /// flight.
    func answer(to intent: PlanIntentItem, gesture: PlanGesture) async -> PlanDiffItem? {
        await preview(intent, gesture: gesture)
        while isPreviewing { await withCheckedContinuation { waiting.append($0) } }
        return planIntent == intent ? plan : nil
    }

    /// Let those go on that waited for the previews in flight, if none is left.
    func wakeWaiting() {
        guard !isPreviewing else { return }
        let done = waiting
        waiting = []
        for one in done { one.resume() }
    }
}
