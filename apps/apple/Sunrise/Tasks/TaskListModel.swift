import Foundation

/// One list of tasks, kept current.
///
/// Every mutation goes to the core and comes back through the change stream;
/// nothing is patched locally on the way. That is slower by one round trip and
/// it is the reason a completion made on another device and a completion made
/// here look identical on screen.
@MainActor
@Observable
final class TaskListModel {
    private(set) var kind: TaskListKind
    private(set) var tasks: [TaskItem] = []
    private(set) var groups: [TodayGroup] = []
    /// Upcoming's days, as the core composed them. Empty for other lists.
    private(set) var upcoming: [UpcomingSection] = []
    /// The Unplanned section Today and Upcoming pin (``UnplannedLane``).
    private(set) var unplanned = UnplannedLane()
    /// Whether the Unplanned section is folded to its heading. One answer for
    /// Today and Upcoming, kept on this device.
    var unplannedFolded: Bool {
        didSet {
            guard unplannedFolded != oldValue else { return }
            defaults.set(unplannedFolded, forKey: Self.unplannedFoldedKey)
            if kind.isUpcoming { tasks = UpcomingLayout.tasks(in: upcoming, after: unplannedVisible) }
        }
    }
    /// The span the core answered Upcoming with: the one asked for, or the
    /// device's preference.
    private(set) var upcomingSpan: UInt32 = TaskListKind.upcomingSpans[0]
    /// The device's civil today, as Upcoming's report gives it.
    private(set) var upcomingToday: CivilDate = ""
    private(set) var names = NameBook()
    private(set) var nowMs: UInt64 = 0
    private(set) var errorMessage: String?
    /// Where the last capture went, when it is not on this screen: a line
    /// typed here that says another day or another stream is saved there, and
    /// would otherwise just vanish. Gone at the next action or list.
    private(set) var captureNote: String?
    /// What the rows show that is not in their tasks, read with every refresh.
    /// A status, never a filter: the rows stay.
    private(set) var marks = RowMarks()

    /// The device's zone, resolved once per refresh so two rows in one list
    /// cannot disagree about what "today" is.
    private(set) var timeZone: String
    /// Where the device is. Read again at every refresh and every write, so a
    /// plan made after landing is made there; a test names its own.
    private let currentZone: @MainActor () -> String

    /// The bridge, for the panes a task editor opens over one row —
    /// attachments and the activity timeline. Exposed rather than proxied: both
    /// own their own queries and their own change subscription, and routing
    /// them through this model would make it the owner of state it does not
    /// display.
    let bridge: CoreBridge

    /// The order an earlier build kept for this list on this device, written
    /// once into the vault and then forgotten. See ``ListOrderImport``.
    private let orderImport: ListOrderImport

    /// The Focus filter in force, which narrows Today and nothing else. See
    /// ``FocusFilter``.
    private let focusFilter: FocusFilterStore

    /// Rescheduling in Upcoming, planned by the core. Idle in every other list.
    let upcomingPlanner: UpcomingPlanner
    /// Where the Unplanned section's fold is kept.
    private let defaults: UserDefaults

    init(
        bridge: CoreBridge,
        kind: TaskListKind = .todayAll,
        orderImport: ListOrderImport = ListOrderImport(),
        focusFilter: FocusFilterStore = .shared,
        defaults: UserDefaults = .standard,
        currentZone: @escaping @MainActor () -> String = { TimeZone.current.identifier }
    ) {
        self.bridge = bridge
        self.currentZone = currentZone
        timeZone = currentZone()
        self.kind = kind
        self.orderImport = orderImport
        self.focusFilter = focusFilter
        self.defaults = defaults
        unplannedFolded = defaults.bool(forKey: Self.unplannedFoldedKey)
        upcomingPlanner = UpcomingPlanner(bridge: bridge)
        upcomingPlanner.afterWrite = { [weak self] in await self?.refresh() }
    }

    /// The streams a Focus filter has narrowed this list to, or `nil` when it
    /// shows everything. Only Today is ever narrowed: a stream or a context the
    /// user opened by name is a list they asked for.
    var focusScope: Set<EntityRef>? {
        kind.isToday ? focusFilter.streams : nil
    }

    func show(_ kind: TaskListKind) async {
        if kind != self.kind { unplanned = UnplannedLane() }
        captureNote = nil
        self.kind = kind
        await refresh()
    }

    /// Re-run the query behind this list.
    func refresh() async {
        timeZone = currentZone()
        nowMs = await bridge.nowMs()
        names = await NameBook.load(from: bridge)
        marks = await RowMarks.read(from: bridge)
        guard kind.isWorthQuerying else {
            tasks = []
            groups = []
            upcoming = []
            unplanned = UnplannedLane(showsAll: unplanned.showsAll)
            errorMessage = nil
            return
        }
        do {
            unplanned = try await UnplannedLane.read(for: kind, showingAll: unplanned.showsAll, from: bridge)
            var result = try await bridge.query(kind.query(nowMs: nowMs))
            if case let .tasks(queried) = result, await importStoredOrder(into: queried) {
                result = try await bridge.query(kind.query(nowMs: nowMs))
            }
            if case let .upcoming(report) = result {
                adopt(report)
                return
            }
            upcoming = []
            guard let queried = result.taskRows else {
                tasks = []
                groups = []
                return
            }
            // In the order the core returned them, which for the lists that
            // can be arranged by hand is the vault's manual order.
            let rows = FocusFilter.scoping(queried, to: focusScope)
            tasks = rows
            groups = []
            if case let .todayView(today) = result {
                let kept = Set(rows.map(\.id))
                groups = TodayGroup.groups(of: today.filter { kept.contains($0.task.id) })
            }
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Upcoming, as the core composed it. The rows the keyboard walks are its
    /// tasks in screen order, each once, the Unplanned rows on screen first;
    /// the Focus filter does not narrow it, as it narrows only Today.
    private func adopt(_ report: UpcomingReport) {
        upcoming = UpcomingLayout.sections(of: report)
        upcomingSpan = report.spanDays
        upcomingToday = report.today
        tasks = UpcomingLayout.tasks(in: upcoming, after: unplannedVisible)
        groups = []
        errorMessage = nil
    }

    /// "Show all" (or "Show fewer"): list every unplanned task in place.
    func showAllUnplanned(_ all: Bool) async {
        unplanned.showsAll = all
        await refresh()
    }

    /// Upcoming's chips: show `span` days. The span is the device's
    /// `views.upcoming.span_days` preference, so the next Upcoming opened here
    /// shows the same; a list opened at an explicit span moves to this one.
    func setUpcomingSpan(_ span: UInt32) async {
        guard case let .upcoming(asked) = kind else { return }
        if asked != nil { kind = .upcoming(span: span) }
        do {
            _ = try await bridge.submit(.setPreference(
                key: Self.upcomingSpanKey,
                value: .uint(value: UInt64(span)),
                target: .device
            ))
        } catch {
            errorMessage = error.localizedDescription
            return
        }
        await refresh()
    }

    /// The device-local preference Upcoming's span is kept in.
    static let upcomingSpanKey = "views.upcoming.span_days"

    /// Write the order an earlier build kept for this list on this device
    /// into the vault, once; `true` when it wrote, so the caller re-reads.
    ///
    /// A stored order with nothing left to write — its rows are gone or
    /// already placed, or another device has arranged the list since — is
    /// forgotten without a write. Rows this device's own import of another
    /// list placed are not another device's arrangement; see
    /// ``ListOrderImport``. One the core refuses is kept and tried again on
    /// the next refresh, against the list as it is then: the import is the
    /// only copy of that arrangement, and deleting it on a failed write would
    /// lose it.
    private func importStoredOrder(into list: [TaskItem]) async -> Bool {
        let kind = kind
        guard orderImport.stored(for: kind) != nil else { return false }
        guard let command = orderImport.command(for: kind, in: list) else {
            orderImport.forget(kind)
            return false
        }
        do {
            _ = try await bridge.submit(command)
        } catch {
            return false
        }
        orderImport.recordPlaced(command)
        orderImport.forget(kind)
        return true
    }

    /// Follow the change stream for as long as the view is on screen.
    ///
    /// A batch that is not complete means the feed dropped notifications, so
    /// the ids in it are not the whole story — the only safe response is the
    /// same full re-query, which is what this does either way. Keeping the two
    /// paths identical is deliberate: an optimisation that patched only the
    /// named rows would be correct until the first lag and wrong after it.
    func follow() async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    /// The ``PlaceMonitor/presenceRevision`` this list last re-read for. It
    /// starts where a monitor starts, so a monitor that has not moved costs
    /// no re-read and one that moved before the list looked still gets one.
    private var presenceSeen = 0

    /// Re-read the list because presence moved, so "not actionable here"
    /// follows the user in and out of a required place (#1349).
    ///
    /// A presence change is not a vault change, so ``follow()`` never sees
    /// it: the shell hands this the monitor's revision whenever it changes.
    /// `nil` — no monitor — and a revision already read for do nothing.
    func presenceChanged(to revision: Int?) async {
        guard let revision, revision != presenceSeen else { return }
        presenceSeen = revision
        await refresh()
    }

    func facets(for task: TaskItem) -> TaskFacets {
        TaskFacets(
            task: task,
            nowMs: nowMs,
            timeZone: timeZone,
            names: names,
            marks: marks
        )
    }

    /// The rows in the order they are drawn.
    ///
    /// Today is sectioned, so its screen order is the Unplanned rows and then
    /// the sections' order, and not `tasks`'s. The keyboard moves down the
    /// screen rather than down the query, so the cursor walks this.
    var ordered: [TaskItem] {
        kind.isToday ? unplannedVisible + groups.flatMap(\.tasks) : tasks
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

    // MARK: - Mutations

    func complete(_ task: TaskItem) async { await write(.complete, to: [task]) }

    /// Undo a completion by hand: a mis-click on a checkbox must not be
    /// irreversible, however much was done since.
    func reopen(_ task: TaskItem) async { await write(.reopen, to: [task]) }

    func delete(_ task: TaskItem) async { await write(.delete, to: [task]) }

    /// Take `task` out of the Inbox and leave it with no stream and no date:
    /// the answer "this needs neither" (ADR-0046 §3).
    func keepWithoutStream(_ task: TaskItem) async {
        await run(.markTriaged(ids: [task.id]), label: L10n.Undo.keepWithoutStream(title: task.title))
    }

    /// Push a task out to `days` days from today, keeping its time of day and
    /// the kind of its plan.
    func defer_(_ task: TaskItem, byDays days: Int) async { await defer_([task], byDays: days) }

    /// Write an editor's changes; `false`, with ``errorMessage``, if refused.
    @discardableResult
    func apply(_ edit: TaskEdit, to task: TaskItem) async -> Bool {
        await write(.edit(edit: edit), to: [task])
    }

    /// Bind a task to a time block, which is what a drop onto the grid does
    /// from the other direction.
    func bind(_ task: EntityRef, to block: EntityRef) async {
        await run(.bindTask(block: block, task: task), label: L10n.Calendar.undoBindTask)
    }

    /// **Calendar block → Task**: a block dropped on a task row binds the
    /// task to it, or, when the task is bound to it already, unbinds it. The
    /// same two commands the block editor sends, so the drop and the editor
    /// cannot disagree about what binding means. An unbind from the whole
    /// block: the row knows the block, not which of its events was dragged.
    func toggleBinding(_ task: TaskItem, block: EntityRef) async {
        if task.blocks.contains(block) {
            await run(
                .unbindTask(block: block, task: task.id, occurrenceKey: nil),
                label: L10n.Calendar.undoUnbindTask
            )
        } else {
            await bind(task.id, to: block)
        }
    }

    /// The command a drop of `moved` onto `target` would submit, or `nil`
    /// when it would change nothing.
    ///
    /// `nil` too when this list cannot be arranged by hand — Today is
    /// sectioned by urgency and Search is ranked by relevance, and in both a
    /// dropped row would snap back on the next refresh. Answering before the
    /// drop is what lets the row decline it, so the cursor shows "no" instead
    /// of promising a move that will not happen.
    func reorderCommand(_ moved: [EntityRef], before target: EntityRef) -> CoreCommand? {
        guard kind.acceptsReordering else { return nil }
        return ListOrder.move(moved, before: target, in: tasks)
    }

    /// **Drag-to-reorder**: put `moved` immediately before `target`.
    ///
    /// A vault write, `MoveTasks`, so the arrangement syncs to every device.
    /// The list is re-read rather than patched here, so the one answer to
    /// "what order is this list in" stays the core's. `false` when nothing
    /// was submitted; see ``reorderCommand(_:before:)``.
    ///
    /// The rows the move placed are recorded with the import once the core
    /// accepts it, and not before: a task has one place in every list that
    /// holds it, and a list sharing one of them whose stored order has not
    /// been imported yet would otherwise take this device's drag for another
    /// device's arrangement and delete that order unwritten. See
    /// ``ListOrderImport``.
    @discardableResult
    func reorder(_ moved: [EntityRef], before target: EntityRef) async -> Bool {
        guard let command = reorderCommand(moved, before: target) else { return false }
        await place(command)
        return true
    }

    /// **Drag-to-reorder** as a `List`'s own `onMove` reports it: the rows at
    /// `source` land at `destination`, both offsets into ``tasks``. The same
    /// `MoveTasks` write as ``reorder(_:before:)``, for iOS, where a row's
    /// drop target never receives a drag another row of the same `List`
    /// started (#1297). `false` when nothing was submitted.
    @discardableResult
    func move(from source: IndexSet, to destination: Int) async -> Bool {
        guard kind.acceptsReordering,
              let command = ListOrder.move(from: source, to: destination, in: tasks) else { return false }
        await place(command)
        return true
    }

    private func place(_ command: CoreCommand) async {
        await run(command, label: L10n.Undo.reorderTasks) { orderImport.recordPlaced(command) }
    }

    /// Whether a row in this list can be dragged onto another to move it.
    var acceptsReordering: Bool { kind.acceptsReordering }

    /// Start a focus session on a task, from the list rather than from the
    /// planner. One pomodoro, and the task's own energy facet — the two
    /// defaults `FocusView` starts with, so `F` on a row and picking that row
    /// in Focus produce the same session.
    func startFocus(_ task: TaskItem) async {
        // Not a step to undo: a session is ended, not taken back.
        await commit {
            _ = try await bridge.submit(.startFocus(
                taskId: task.id,
                kind: .work,
                length: .onePomodoro,
                energy: nil
            ))
        }
    }

    // MARK: - The same, over a selection

    /// One command, so the core takes the whole selection or none of it, and
    /// one step on the undo stack. See ``TaskChange``.
    func complete(_ tasks: [TaskItem]) async { await write(.complete, to: tasks) }

    func delete(_ tasks: [TaskItem]) async { await write(.delete, to: tasks) }

    func defer_(_ tasks: [TaskItem], byDays days: Int) async {
        await write(.deferBy(days: Int32(clamping: days)), to: tasks)
    }

    /// What a "Schedule…" sheet opens on for `tasks`. The clock is read here,
    /// as ``create(_:)`` reads it: `nowMs` is yesterday's in a list left open.
    func schedulePick(for tasks: [TaskItem]) async -> SchedulePick {
        let now = await bridge.nowMs()
        let pick = try? Sunrise.schedulePick(tasks: tasks, nowMs: now, tz: currentZone())
        return pick ?? SchedulePick(atMs: Int64(clamping: now), hasTime: false)
    }

    /// Plan the rows for `date`: at its time, or, with no time picked, for the
    /// day.
    func schedule(_ tasks: [TaskItem], at date: Date, hasTime: Bool) async {
        await write(.schedule(atMs: Int64(date.timeIntervalSince1970 * 1000), hasTime: hasTime), to: tasks)
    }

    func move(_ tasks: [TaskItem], toStream stream: EntityRef) async {
        await write(.move(stream: stream), to: tasks)
    }

    /// Commit a parsed capture. The draft comes from `previewCapture`, so what
    /// is written is exactly what the preview showed.
    ///
    /// Captured into a stream list, an untagged line lands in *that* stream.
    /// An explicit `#stream` in the line still wins: the user said where it
    /// goes, and the list they happened to be looking at does not override
    /// what they typed.
    ///
    /// Today gets the same treatment for the field *it* filters on. A draft
    /// carries no stream, so it is written to the Inbox; `Query::Today` returns
    /// only tasks that carry a date. Without a date supplied here, a line typed
    /// into the bar at the top of Today was written correctly and then vanished
    /// off the screen it was typed on. The plan is the day and not this
    /// minute, and only a line that says nothing about when gets one: a target
    /// or a deadline is an answer, and Today does not overrule it. A line that
    /// leaves the screen for its own reasons is named in ``captureNote``.
    ///
    /// `false` when nothing was written, and ``errorMessage`` says why: the
    /// bar then puts the line back.
    @discardableResult
    func create(_ draft: TaskDraftIn) async -> Bool {
        var draft = draft
        if case let .stream(id, _) = kind, draft.streamId == nil {
            draft.streamId = id
        }
        // Undoable, as every user-made create is
        // (`docs/07-clients/interaction-patterns.md` §Undo): the core records
        // the delete of the task it mints, so ⌘Z takes a capture back.
        var created: EntityRef?
        await commit {
            // The clock is read here rather than taken from `nowMs`, which is
            // only refreshed by a query: in a session left open overnight the
            // cached value would file this capture under yesterday.
            if case .today = kind, draft.scheduledAt == nil, draft.targetAt == nil, draft.dueAt == nil {
                draft.scheduledAt = try todayCaptureScheduledAt(
                    nowMs: await bridge.nowMs(), tz: currentZone()
                )
            }
            created = try await bridge.submitUndoable(
                .createTask(draft: draft),
                label: L10n.Undo.captureTask(title: draft.title)
            ).outcome.entity
        }
        guard let created else { return false }
        if !(ordered + tasks).contains(where: { $0.id == created }),
           case let .task(task)? = try? await bridge.query(.entityById(id: created)) {
            let fromStream = if case .stream = kind { true } else { false }
            captureNote = captureLanding(task: task, fromStreamList: fromStream)
                .note(on: task.title, streams: names.streams, timeZone: timeZone)
        }
        return true
    }

    @discardableResult private func write(_ change: TaskChange, to tasks: [TaskItem]) async -> Bool {
        guard !tasks.isEmpty else { return false }
        return await commit { try await bridge.change(tasks, by: change, timeZone: currentZone()) }
    }

    /// `accepted` runs once the core has taken the command and before the
    /// re-read, so whatever it records is in place when that re-read runs.
    private func run(_ command: CoreCommand, label: String, accepted: () -> Void = {}) async {
        await commit {
            _ = try await bridge.submitUndoable(command, label: label)
            accepted()
        }
    }

    /// Write, then re-read.
    ///
    /// The change stream will also fire; refreshing here means the row updates
    /// on the click rather than one broadcast hop later. It runs after a
    /// failure too, and the message is set afterwards, because a successful
    /// re-read clears it.
    @discardableResult private func commit(_ body: () async throws -> Void) async -> Bool {
        captureNote = nil
        var failure: String?
        do {
            try await body()
        } catch {
            failure = error.localizedDescription
        }
        await refresh()
        if let failure { errorMessage = failure }
        return failure == nil
    }
}
