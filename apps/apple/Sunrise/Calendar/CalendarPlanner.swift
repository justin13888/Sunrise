import Foundation

/// The calendar's drags, planned by the core (`docs/08-features/planner.md`).
///
/// Every drag that moves time is a gesture sent to `plan_preview` on each
/// change of snapped position; the diff that comes back is what the grid
/// draws, and the drop commits exactly that diff, as one undo step. Nothing
/// here decides where anything goes: the client turns a pointer or a key into
/// a target time, and the core answers with every position, conflict and
/// violation.
///
/// Apart from ``CalendarModel`` because it is a second job with its own state
/// (the plan on screen, the one preview in flight, the keyboard nudge), and
/// the grid's model already reads and writes blocks. It owns no rows: what it
/// needs of the grid — the zone the grid draws in, the snap step — is passed
/// in with each gesture, and a commit hands back to the grid to re-read.
@MainActor
@Observable
final class CalendarPlanner {
    /// The plan on screen: what the drag or the keyboard nudge in progress
    /// would do if dropped now. `nil` when no gesture is previewing.
    private(set) var plan: PlanDiffItem?
    /// The keyboard nudge in progress, if any.
    private(set) var nudge: PlanNudge?
    /// Set after a drop that was refused or whose plan changed underneath it.
    private(set) var note: String?
    private(set) var errorMessage: String?
    /// A drop's plan changed underneath it, and the new plan is on screen
    /// waiting for the person to commit or cancel it. The calendar shows
    /// that choice as buttons, because a phone has no Return or Esc to press.
    private(set) var awaitingDecision = false

    /// The line under the gesture that names `plan`'s consequence.
    var summary: String? { plan.map(PlanGhosts.summary(of:)) }

    /// The intent `plan` was solved for.
    private(set) var planIntent: PlanIntentItem?
    /// What the gesture is, for its undo label.
    private var planGesture: PlanGesture?
    private(set) var pump = PlanPreviewPump<PlanRequest>()
    /// Who waits for the previews in flight to be over (``answer(to:gesture:)``).
    @ObservationIgnored var waiting: [CheckedContinuation<Void, Never>] = []
    /// Bumped when a gesture ends, so a preview still in flight for it is
    /// not drawn over the grid afterwards.
    private var generation = 0
    /// The task the task drag in progress carries, as last read.
    private var held: TaskItem?
    /// The last position a task drag previewed.
    private var hovered: (task: EntityRef, atMs: Int64)?
    /// A task drop is being committed: see ``willDropTask()``.
    private var dropping = false

    private let bridge: CoreBridge
    /// Re-read the grid after a write. Set by the grid's model, which owns
    /// this planner, once it exists.
    @ObservationIgnored var afterWrite: (@MainActor () async -> Void)?

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    private func refresh() async {
        await afterWrite?()
    }

    func dismissNote() { note = nil }

    func dismissError() { errorMessage = nil }

    // MARK: - Intents

    /// The intent for dragging `row` in `mode` so that the held edge lands
    /// at `toMs`: its start for a move, its end for a resize. The time keeps
    /// the kind the block already has: dragging a floating block an hour
    /// later must not quietly pin it to a zone. A resize sends the instant
    /// and the core writes it in that kind, because on a night the clocks go
    /// back a clock time does not say which of two instants it is.
    ///
    /// One event of a repeating block names its occurrence and how far the
    /// drag reaches, `scope` (`planner.md` §Recurring blocks): the times on
    /// its row are that event's. It previews as *this event* until the drop
    /// is answered, which is why that is the default.
    static func intent(
        for row: BlockGridRow,
        mode: BlockDragMode,
        toMs: Int64,
        timeZone: String,
        scope: OccurrenceScope = .this
    ) throws -> PlanIntentItem {
        let start = try movedStartValue(stored: row.block.startsAt, ms: toMs, tz: timeZone)
        let end = TimeValue.instant(at: toMs)
        switch (mode, row.occurrenceKey) {
        case (.move, nil):
            return .moveBlock(block: row.block.id, toStart: start)
        case (.resizeEnd, nil):
            return .resizeBlock(block: row.block.id, edge: .end, to: end)
        case let (.move, key?):
            return .moveBlockOccurrence(block: row.block.id, key: key, scope: scope, toStart: start)
        case let (.resizeEnd, key?):
            return .resizeBlockOccurrence(block: row.block.id, key: key, scope: scope, edge: .end, to: end)
        }
    }

    /// The intent a keyboard nudge stands for, from where `row` is now.
    static func intent(
        for row: BlockGridRow,
        nudge: PlanNudge,
        snapMinutes: Int,
        timeZone: String
    ) throws -> PlanIntentItem {
        let step = Int64(snapMinutes) * 60_000
        switch nudge.mode {
        case .move:
            var calendar = Calendar(identifier: .gregorian)
            calendar.timeZone = TimeZone(identifier: timeZone) ?? .current
            let start = timeValueMs(value: row.block.startsAt, tz: timeZone)
            let date = Date(timeIntervalSince1970: Double(start) / 1000)
            // Civil days, so a nudge across a DST change keeps the clock time.
            let moved = calendar.date(byAdding: .day, value: nudge.days, to: date) ?? date
            let ms = Int64(moved.timeIntervalSince1970 * 1000) + Int64(nudge.steps) * step
            return try intent(for: row, mode: .move, toMs: ms, timeZone: timeZone)
        case .resizeEnd:
            let end = timeValueMs(value: row.block.endsAt, tz: timeZone)
            let ms = end + Int64(nudge.steps) * step
            return try intent(for: row, mode: .resizeEnd, toMs: ms, timeZone: timeZone)
        }
    }

    /// What `make` returns, or `nil` with its error shown.
    private func made(_ make: () throws -> PlanIntentItem) -> PlanIntentItem? {
        do { return try make() } catch { errorMessage = error.localizedDescription }
        return nil
    }

    // MARK: - A drag

    /// A drag of `row` reached a new snapped position: preview it. The diff
    /// is drawn when it comes back, unless a newer position or the end of
    /// the gesture overtook it. One event of a repeating block previews as
    /// *this event*: nobody has said yet how far the drag reaches.
    func previewDrag(_ row: BlockGridRow, mode: BlockDragMode, toMs: Int64, timeZone: String) async {
        guard let intent = made({ try Self.intent(for: row, mode: mode, toMs: toMs, timeZone: timeZone) })
        else { return }
        await preview(intent, gesture: PlanGesture(row: row, mode: mode))
    }

    /// The drag of `row` ended with its held edge at `toMs`: commit the plan
    /// for that position, reaching `scope` for one event of a repeating
    /// block. Dropped where it started, it commits nothing.
    func dropDrag(
        _ row: BlockGridRow,
        mode: BlockDragMode,
        toMs: Int64,
        timeZone: String,
        scope: OccurrenceScope = .this
    ) async {
        guard let intent = made({
            try Self.intent(for: row, mode: mode, toMs: toMs, timeZone: timeZone, scope: scope)
        }) else { return cancel() }
        await drop(intent, gesture: PlanGesture(row: row, mode: mode))
    }

    /// Preview `intent`, which takes over from a nudge nobody answered.
    func preview(_ intent: PlanIntentItem, gesture: PlanGesture) async {
        nudge = nil
        await show(intent, gesture: gesture)
    }

    /// Preview under the one-in-flight rule (``PlanPreviewPump``).
    private func show(_ intent: PlanIntentItem, gesture: PlanGesture) async {
        settleDecision()
        let request = PlanRequest(generation: generation, intent: intent, gesture: gesture)
        var next = pump.request(request)
        while let sent = next {
            let result: Result<PlanDiffItem, Error>
            do {
                result = try await .success(bridge.planPreview(sent.intent))
            } catch {
                result = .failure(error)
            }
            let (current, queued) = pump.finished()
            next = queued
            guard current, sent.generation == generation else { continue }
            switch result {
            case let .success(diff):
                plan = diff
                planIntent = sent.intent
                planGesture = sent.gesture
            case let .failure(error):
                errorMessage = error.localizedDescription
            }
        }
        wakeWaiting()
    }

    /// Commit the plan for `intent`: the diff on screen when it was solved
    /// for this very position, or a fresh preview of it when the last one
    /// to come back was for an earlier position.
    func drop(_ intent: PlanIntentItem, gesture: PlanGesture) async {
        settleDecision()
        let diff: PlanDiffItem
        if let plan, planIntent == intent {
            diff = plan
        } else {
            do {
                diff = try await bridge.planPreview(intent)
            } catch {
                errorMessage = error.localizedDescription
                end()
                return
            }
        }
        await commit(diff, intent: intent, gesture: gesture, retry: true)
    }

    /// Commit whatever plan is on screen: the banner's Move button, after a
    /// drop whose plan changed underneath it.
    func commitPlan() async {
        guard let plan, let planIntent, let planGesture else { return }
        settleDecision()
        await commit(plan, intent: planIntent, gesture: planGesture, retry: true)
    }

    /// What Return on `row` commits, or `nil` for nothing: where the last nudge
    /// pressed takes the block, also while its preview is on its way and an
    /// earlier step is drawn (#1597), and with no nudge the plan on screen. So
    /// too for a changed plan waiting on a decision. A nudge is committed on its
    /// own block only (#1598).
    func returnPlan(on row: BlockGridRow) -> (intent: PlanIntentItem, gesture: PlanGesture)? {
        if let nudge {
            guard nudge.block == row.gridKey else { return nil }
            if !awaitingDecision, let intent = nudge.intent {
                return (intent, PlanGesture(row: row, mode: nudge.mode))
            }
        }
        guard plan != nil, let planIntent, let planGesture else { return nil }
        return (planIntent, planGesture)
    }

    /// Esc, the banner's Cancel button, or the end of a gesture: forget the
    /// plan on screen and write nothing.
    func cancel() {
        settleDecision()
        end(cancelling: plan?.id)
    }

    /// The choice a changed plan waited for is being made, one way or the
    /// other: its note goes with it.
    private func settleDecision() {
        guard awaitingDecision else { return }
        awaitingDecision = false
        note = nil
    }

    /// The ghosts of the plan on screen that the column `[fromMs, toMs)`
    /// draws.
    func ghosts(fromMs: Int64, toMs: Int64, timeZone: String) -> [PlanGhost] {
        guard let plan else { return [] }
        return PlanGhosts.place(diff: plan, fromMs: fromMs, toMs: toMs, timeZone: timeZone)
    }

    /// Whether the plan on screen moves `block`.
    func moves(_ block: EntityRef) -> Bool {
        plan?.moves.contains { $0.item == block } ?? false
    }

    /// Whether the plan on screen moves what `row` draws. Every event of a
    /// repeating block shares its id, and a plan moves only the event its
    /// drag names (`planner.md` §Recurring blocks), so the rest stay drawn.
    func moves(_ row: BlockGridRow) -> Bool {
        guard moves(row.block.id) else { return false }
        guard let key = row.occurrenceKey else { return true }
        return planIntent?.occurrenceKey == key
    }

    /// Commit `diff`, exactly. Stale or forgotten, it is previewed once more
    /// at the same position and committed only if the new diff moves the
    /// same things to the same places; otherwise the new one is left on
    /// screen for Return or Esc (`docs/08-features/planner.md` §Client
    /// contract).
    private func commit(
        _ diff: PlanDiffItem,
        intent: PlanIntentItem,
        gesture: PlanGesture,
        retry: Bool
    ) async {
        // Dropped back where it started: a cancel.
        guard !diff.moves.isEmpty || !diff.unscheduled.isEmpty else {
            end(cancelling: diff.id)
            return
        }
        guard diff.committable else {
            note = L10n.Calendar.notePlanRefused
            end(cancelling: diff.id)
            return
        }
        let label = gesture.label(moved: diff.moves.count + diff.unscheduled.count)
        do {
            _ = try await bridge.planCommit(diff.id, label: label)
            // Re-read before the ghosts go, so the grid steps from the plan
            // to the blocks where it put them without showing the old ones.
            await refresh()
            end()
        } catch BindingError.PlanStale(_), BindingError.PlanUnknown(_) {
            guard retry, let again = try? await bridge.planPreview(intent) else {
                await refresh()
                end()
                return
            }
            if again.moves == diff.moves, again.unscheduled == diff.unscheduled {
                await commit(again, intent: intent, gesture: gesture, retry: false)
            } else {
                await refresh()
                plan = again
                planIntent = intent
                planGesture = gesture
                note = L10n.Calendar.notePlanChanged
                awaitingDecision = true
            }
        } catch {
            errorMessage = error.localizedDescription
            end()
        }
    }

    private func end(cancelling id: String? = nil) {
        if let id { Task { [bridge] in await bridge.planCancel(id) } }
        generation += 1
        pump.reset()
        plan = nil
        planIntent = nil
        planGesture = nil
        nudge = nil
        held = nil
        hovered = nil
        awaitingDecision = false
    }

    // MARK: - The keyboard

    /// One planning key on the block `row`: ⌥↑/⌥↓ move it a snap, ⇧⌥↑/⇧⌥↓
    /// move its end a snap, ⌥←/⌥→ move it a day, each previewing the same
    /// plan a drag there would; Return commits it and Esc cancels it.
    ///
    /// Returns whether the key did anything. One event of a repeating block
    /// is nudged as *this event*, as its drag previews; its Return drops
    /// ``returnPlan(on:)`` once the calendar has asked how far it reaches.
    /// Nudges add up until Return or Esc; switching between
    /// moving and resizing starts again from where the block is.
    @discardableResult
    func press(_ key: PlanKey, on row: BlockGridRow, snapMinutes: Int, timeZone: String) async -> Bool {
        switch key {
        case .commit:
            guard let asked = returnPlan(on: row) else { return false }
            await drop(asked.intent, gesture: asked.gesture)
            return true
        case .cancel:
            guard plan != nil || nudge != nil else { return false }
            cancel()
            return true
        default:
            await nudge(key, on: row, snapMinutes: snapMinutes, timeZone: timeZone).value
            return true
        }
    }

    /// Add one nudging key to `row`'s nudge now, so that a Return handled before
    /// the main thread gets to anything else takes it too (#1597), and preview it
    /// in the task returned.
    @discardableResult
    func nudge(
        _ key: PlanKey, on row: BlockGridRow, snapMinutes: Int, timeZone: String
    ) -> Task<Void, Never> {
        var next = nudge.flatMap { $0.block == row.gridKey ? $0 : nil } ?? PlanNudge(block: row.gridKey)
        next.press(key)
        guard let intent = made({
            try Self.intent(for: row, nudge: next, snapMinutes: snapMinutes, timeZone: timeZone)
        }) else { return Task {} }
        next.intent = intent
        nudge = next
        settleDecision() // The key is the answer to a changed plan that waited.
        return Task { await previewNudge(of: row) }
    }

    /// Preview where the nudge of `row` is now, unless it has ended since.
    private func previewNudge(of row: BlockGridRow) async {
        guard let nudge, nudge.block == row.gridKey, let intent = nudge.intent else { return }
        await show(intent, gesture: PlanGesture(row: row, mode: nudge.mode))
    }

    // MARK: - A task onto the grid
    //
    // A task dragged over the grid, from a list or from where the grid draws
    // it, is a `MoveTask` gesture like any other: previewed on each snapped
    // position with ghosts, and its drop commits that diff as one undo step.
    // The drop plans the task (it writes its `planned_at`); it does not make
    // a block. The grid draws timed tasks, so the task stays where it was
    // dropped (`docs/08-features/planner.md` §Client contract).

    /// The intent for moving `task` so that it starts at `toMs`. A task the
    /// grid draws keeps the kind of time it has; one with none, or with an
    /// all-day plan, takes a `Zoned` time in the grid's zone, as a drop onto
    /// a zoned grid does (`planner.md` §`PlanIntent`).
    static func intent(moving task: TaskItem, toMs: Int64, timeZone: String) throws -> PlanIntentItem {
        try .moveTaskTo(task: task.id, at: movedStartValue(stored: task.scheduledAt, ms: toMs, tz: timeZone))
    }

    /// A task dragged over the grid reached a new snapped position: preview
    /// moving it there. A pointer that moves within one snap does not ask
    /// the planner again.
    func previewTask(_ id: EntityRef, toMs: Int64, timeZone: String) async {
        guard !dropping, hovered?.task != id || hovered?.atMs != toMs else { return }
        hovered = (id, toMs)
        guard let task = await heldTask(id),
              let intent = made({ try Self.intent(moving: task, toMs: toMs, timeZone: timeZone) })
        else { return }
        await preview(intent, gesture: PlanGesture(task: task))
    }

    /// Mark a task drop as begun, synchronously, before its payload is read:
    /// the drag's leaving the grid may be reported first, and must not cancel
    /// the plan the drop is about to commit.
    func willDropTask() {
        dropping = true
    }

    /// A task drag left the grid without dropping: forget its plan.
    func taskDragLeft() {
        guard !dropping, !awaitingDecision else { return }
        cancel()
    }

    /// The task `id` was dropped onto the grid with its start at `atMs`:
    /// commit the plan for moving it there. `nil` when the drop carried no
    /// task, which ends the gesture and writes nothing.
    func dropTask(_ id: EntityRef?, atMs: Int64, timeZone: String) async {
        defer { dropping = false }
        guard let id, let task = await heldTask(id),
              let intent = made({ try Self.intent(moving: task, toMs: atMs, timeZone: timeZone) })
        else {
            cancel()
            return
        }
        await drop(intent, gesture: PlanGesture(task: task))
    }

    /// The task a drag carries, read once per gesture: its kind of time and
    /// its title are the intent's and the undo label's. `nil`, with the error
    /// shown, when it cannot be read.
    private func heldTask(_ id: EntityRef) async -> TaskItem? {
        if let held, held.id == id { return held }
        do {
            guard case let .task(task) = try await bridge.query(.entityById(id: id)) else { return nil }
            held = task
            return task
        } catch {
            errorMessage = error.localizedDescription
            return nil
        }
    }
}

/// What the latest drag that started in this app carries.
///
/// A drop target cannot read a drag's payload until the drop, and the grid
/// previews what dropping would do while the drag is still over it, so each
/// drag source lends its entity here when its drag starts: a task row its
/// task (`TaskRowView`), a block's grip its block (`BlockChip`). The grid
/// previews only a task. The drop itself reads the real payload; this is
/// only what the hover previews.
@MainActor
enum TaskDragLedger {
    private(set) static var lent: EntityRef?

    /// The task the drag in progress carries, if it carries one.
    static var task: EntityRef? {
        lent.flatMap { DropPayload.taskIDs([$0]).first }
    }

    static func lend(_ entity: EntityRef) {
        lent = entity
    }
}

/// What a planned gesture did to its block, for the one undo step it
/// becomes: "move ‘Standup’ (moved 3)".
struct PlanGesture: Equatable, Sendable {
    let title: String
    let mode: BlockDragMode

    init(title: String, mode: BlockDragMode) {
        self.title = title
        self.mode = mode
    }

    init(row: BlockGridRow, mode: BlockDragMode) {
        self.init(title: row.title ?? L10n.Calendar.untitledBlock, mode: mode)
    }

    /// A task moved on the grid: "move ‘Draft the proposal’".
    init(task: TaskItem) {
        self.init(title: task.title, mode: .move)
    }

    /// `moved` counts every item the commit moves, the dragged block too.
    func label(moved: Int) -> String {
        switch mode {
        case .move: L10n.Calendar.undoPlanMove(title: title, count: moved)
        case .resizeEnd: L10n.Calendar.undoPlanResize(title: title, count: moved)
        }
    }
}

/// One preview the pump sends: the gesture it belongs to and the position.
struct PlanRequest {
    let generation: Int
    let intent: PlanIntentItem
    let gesture: PlanGesture
}
