import Foundation

/// One line of a previewed plan: a task, and the time it would get or why it
/// gets none.
struct PlannedRow: Equatable, Identifiable {
    enum Place: Equatable {
        case at(startMs: Int64, endMs: Int64)
        /// No time was found, for the reason given in words.
        case none(String)
    }

    let item: TaskToPlanItem
    let place: Place
    /// The slot goes against one of the task's preferences.
    let breaksALimit: Bool
    /// The user gave it this time.
    let isPinned: Bool

    var id: EntityRef { item.task.id }

    /// The start, where it has one: what the rows are ordered by.
    var startMs: Int64? {
        guard case let .at(start, _) = place else { return nil }
        return start
    }
}

/// A selection to spread over the coming days, and the plan of it.
///
/// The plan is made with the request and not by the sheet's content: a view's
/// content is evaluated again on every change around it, and a plan made there
/// would be replaced by an empty one while it is on screen.
@MainActor
struct SpreadRequest: Identifiable {
    let id = UUID()
    let tasks: [TaskItem]
    let model: PlanDayModel

    init?(_ tasks: [TaskItem], bridge: CoreBridge) {
        guard !tasks.isEmpty else { return nil }
        self.tasks = tasks
        model = PlanDayModel(bridge: bridge)
    }
}

/// "Plan My Day", and spreading a selection over the coming days
/// (`docs/08-features/planner.md` §Plan My Day, §Placing tasks).
///
/// The core says which tasks the day takes and where each goes. This holds
/// what the user changed about that, asks for the plan again after each
/// change, and commits the one on screen. Nothing is written before
/// ``apply()``, and what it writes is one undo step.
@MainActor
@Observable
final class PlanDayModel {
    /// The day and its tasks, or `nil` before the first read.
    private(set) var day: DayToPlanItem?
    /// The plan on screen.
    private(set) var diff: PlanDiffItem?
    /// Its tasks: those with a time in time order, then those with none.
    private(set) var rows: [PlannedRow] = []
    /// Why Apply did not write what was on screen.
    private(set) var note: String?
    private(set) var errorMessage: String?

    /// Undated tasks the user added, in the order they were.
    private(set) var added: [EntityRef] = []
    private var removed: Set<EntityRef> = []
    private var pinned: [EntityRef: TimeValue] = [:]
    /// Whether ``paused`` is planned too.
    private(set) var takesPaused = false
    /// Whether this spreads a selection rather than planning a day.
    private(set) var isSpread = false
    /// The selection being spread, less what was finished or deleted since.
    private var spreading: [TaskItem] = []
    private var generation = 0

    private let bridge: CoreBridge

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    /// The undated tasks not in the plan yet.
    var undated: [TaskToPlanItem] {
        guard !isSpread, let day else { return [] }
        return day.undated.filter { !added.contains($0.task.id) }
    }

    /// The day's tasks that time away sets aside, out of the plan until the
    /// user takes them in.
    var paused: [TaskToPlanItem] { isSpread ? [] : day?.paused ?? [] }

    /// What they are grouped under in Today.
    var pausedHeading: String { L10n.TimeAway.pausedFor(name: day?.pausedFor ?? "") }

    /// Whether Apply would write anything.
    var canApply: Bool { diff.map { $0.committable && !$0.moves.isEmpty } ?? false }

    /// Start afresh: the day's plan, or a spread of `tasks`.
    func open(spreading tasks: [TaskItem] = []) async {
        isSpread = !tasks.isEmpty
        spreading = tasks
        added = []
        removed = []
        pinned = [:]
        takesPaused = false
        note = nil
        await refresh()
    }

    /// Read the day again and plan it again, keeping what the user changed.
    func refresh() async {
        let now = await bridge.nowMs()
        do {
            guard case let .dayToPlan(day) = try await bridge.query(.dayToPlan(nowMs: now)) else { return }
            self.day = day
            spreading = try await stillOpen(spreading)
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
            return
        }
        await preview()
    }

    /// `tasks` as they are now, without those finished or deleted since they
    /// were selected: deferring one would put it back on a day it is done
    /// with, and naming a deleted one fails the whole plan.
    private func stillOpen(_ tasks: [TaskItem]) async throws -> [TaskItem] {
        var open: [TaskItem] = []
        for task in tasks {
            guard case let .task(now) = try await bridge.query(.entityById(id: task.id)) else { continue }
            if !now.deleted, !now.archived, now.state != .done, now.state != .cancelled { open.append(now) }
        }
        return open
    }

    /// Plan again on every change, so a task finished elsewhere leaves the
    /// plan while it is on screen.
    func follow() async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    // MARK: - Editing the plan

    /// Leave a task out. An undated one goes back to its panel.
    func remove(_ task: EntityRef) async {
        added.removeAll { $0 == task }
        removed.insert(task)
        pinned[task] = nil
        await preview()
    }

    /// Plan an undated task too.
    func add(_ task: EntityRef) async {
        removed.remove(task)
        if !added.contains(task) { added.append(task) }
        await preview()
    }

    /// Plan what time away sets aside too, or leave it out again.
    func takePaused(_ takes: Bool) async {
        takesPaused = takes
        removed.subtract(paused.map(\.task.id))
        await preview()
    }

    /// Put a task at a time of the user's own, which the others go around.
    func pin(_ task: EntityRef, at date: Date) async {
        do {
            let ms = Int64((date.timeIntervalSince1970 * 1000).rounded())
            pinned[task] = try scheduledTimeValue(ms: ms, kind: .floating, tz: TimeZone.current.identifier)
            await preview()
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Let the planner choose the time again.
    func unpin(_ task: EntityRef) async {
        pinned[task] = nil
        await preview()
    }

    // MARK: - The plan

    /// Write the plan on screen. `false` when it was not written: ``note``
    /// says why, and the plan as it is now is on screen.
    func apply() async -> Bool {
        guard canApply, let shown = diff else { return false }
        note = nil
        do {
            try await commit(shown)
            return true
        } catch BindingError.PlanStale(_), BindingError.PlanUnknown(_) {
            // Something was edited since. The same plan again is what the
            // user agreed to, unless a time in it has passed; that and any
            // other are shown for them to decide.
            await refresh()
            guard let diff, diff.moves == shown.moves else {
                note = L10n.PlanDay.changed
                return false
            }
            let now = await bridge.nowMs()
            guard !rows.contains(where: { ($0.startMs ?? .max) < now }) else {
                note = L10n.PlanDay.passed
                return false
            }
            guard (try? await commit(diff)) != nil else {
                note = L10n.PlanDay.changed
                return false
            }
            return true
        } catch {
            errorMessage = error.localizedDescription
            return false
        }
    }

    /// Forget the plan on screen, writing nothing.
    func cancel() async {
        generation += 1
        if let diff { await bridge.planCancel(diff.id) }
        diff = nil
        rows = []
    }

    private func commit(_ diff: PlanDiffItem) async throws {
        let label = isSpread
            ? L10n.PlanDay.undoSpread(count: diff.moves.count)
            : L10n.PlanDay.undo(count: diff.moves.count)
        _ = try await bridge.planCommit(diff.id, label: label)
        self.diff = nil
    }

    /// The tasks to place, in the core's order and then as added.
    private var listed: [TaskToPlanItem] {
        guard let day else { return [] }
        let own = isSpread
            ? spreading.map { TaskToPlanItem(task: $0, why: nil, places: []) }
            : day.tasks + (takesPaused ? day.paused : [])
        let extra = added.compactMap { id in day.undated.first { $0.task.id == id } }
        return (own + extra).filter { !removed.contains($0.task.id) }
    }

    private func intent(for tasks: [EntityRef], on date: CivilDate) -> PlanIntentItem {
        guard !isSpread else { return .spread(tasks: tasks, from: date) }
        let pins = tasks.compactMap { id in pinned[id].map { PlanPinItem(task: id, at: $0) } }
        return .autoPlace(tasks: tasks, day: date, notBefore: nil, pinned: pins)
    }

    private func preview() async {
        generation += 1
        let mine = generation
        let items = listed
        guard let day, !items.isEmpty else {
            diff = nil
            rows = []
            return
        }
        do {
            let found = try await bridge.planPreview(intent(for: items.map(\.task.id), on: day.date))
            let rows = await rows(of: found, for: items)
            guard mine == generation else { return }
            diff = found
            self.rows = rows
            errorMessage = nil
        } catch {
            guard mine == generation else { return }
            diff = nil
            rows = []
            errorMessage = error.localizedDescription
        }
    }

    private func rows(of diff: PlanDiffItem, for items: [TaskToPlanItem]) async -> [PlannedRow] {
        let zone = TimeZone.current.identifier
        var out: [PlannedRow] = []
        for item in items {
            let id = item.task.id
            let place: PlannedRow.Place
            if case let .slot(start, end)? = slot(of: item.task, in: diff) {
                place = .at(
                    startMs: timeValueMs(value: start, tz: zone),
                    endMs: timeValueMs(value: end, tz: zone)
                )
            } else if let left = diff.unplaced.first(where: { $0.item == id }) {
                place = await .none(words(for: left.reason, among: items))
            } else {
                continue
            }
            out.append(PlannedRow(
                item: item,
                place: place,
                breaksALimit: diff.violations.contains {
                    $0.item == id && $0.introduced && $0.severity != .info
                },
                isPinned: pinned[id] != nil
            ))
        }
        let timed = out.filter { $0.startMs != nil }
            .sorted { ($0.startMs ?? 0, $0.id) < ($1.startMs ?? 0, $1.id) }
        return timed + out.filter { $0.startMs == nil }
    }

    private func slot(of task: TaskItem, in diff: PlanDiffItem) -> PlanPositionItem? {
        diff.moves.first { $0.item == task.id }?.after
    }

    private func words(for reason: UnplacedReasonItem, among items: [TaskToPlanItem]) async -> String {
        switch reason {
        case .noRoom: return L10n.PlanDay.noRoom
        case .pastDeadline: return L10n.PlanDay.pastDeadline
        case .constraint: return L10n.PlanDay.constraint
        case .plannedLater: return L10n.PlanDay.plannedLater
        case .notSearched: return L10n.PlanDay.notSearched
        case let .waitsOn(blocker):
            if let here = items.first(where: { $0.task.id == blocker }) {
                return L10n.PlanDay.waitsOn(title: here.task.title)
            }
            guard case let .task(task)? = try? await bridge.query(.entityById(id: blocker)) else {
                return L10n.PlanDay.waits
            }
            return L10n.PlanDay.waitsOn(title: task.title)
        }
    }
}
