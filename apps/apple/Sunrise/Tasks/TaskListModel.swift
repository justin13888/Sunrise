import Foundation

/// One list of tasks, kept current.
///
/// Every mutation goes to the core and comes back through the change stream;
/// nothing is patched locally on the way. That is slower by one round trip and
/// it is the reason a completion made on another device and a completion made
/// here look identical on screen.
/// One entry of a "move to stream" picker.
///
/// A named type rather than the tuple it wants to be, because `ForEach` needs a
/// key path to the id and Swift has none for a tuple label.
struct StreamChoice: Identifiable, Hashable, Sendable {
    let id: EntityRef
    let name: String
}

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
    /// Open tasks whose `hard` place requirement evaluates `Violated` now,
    /// read with every refresh. A status, never a filter: the rows stay.
    private(set) var notActionableHere: Set<EntityRef> = []

    /// The device's zone, resolved once per refresh so two rows in one list
    /// cannot disagree about what "today" is.
    private(set) var timeZone: String = TimeZone.current.identifier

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
        defaults: UserDefaults = .standard
    ) {
        self.bridge = bridge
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
        self.kind = kind
        await refresh()
    }

    /// Re-run the query behind this list.
    func refresh() async {
        timeZone = TimeZone.current.identifier
        nowMs = await bridge.nowMs()
        names = await NameBook.load(from: bridge)
        // Advisory: a read that fails shows no row as not actionable rather
        // than failing the list. The briefs read it through the same helper.
        notActionableHere = await DailyBrief.notActionableHere(bridge: bridge)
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
            if case let .unplanned(report) = result { result = .tasks(tasks: report.tasks) }
            guard case let .tasks(queried) = result else {
                tasks = []
                groups = []
                return
            }
            // In the order the core returned them, which for the lists that
            // can be arranged by hand is the vault's manual order.
            let rows = FocusFilter.scoping(queried, to: focusScope)
            tasks = rows
            groups = kind.isToday
                ? TaskGrouping.today(tasks: rows, nowMs: nowMs, timeZone: timeZone)
                : []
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
            notActionableHere: notActionableHere.contains(task.id)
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

    func complete(_ task: TaskItem) async {
        await run(.completeTask(id: task.id))
    }

    /// Undo a completion. A mis-click on a checkbox must not be irreversible,
    /// and `Command::CompleteTask` has no inverse of its own.
    func reopen(_ task: TaskItem) async {
        var edit = TaskEdit()
        edit.state = .todo
        await run(.updateTask(id: task.id, edit: edit))
    }

    func delete(_ task: TaskItem) async {
        await run(.deleteTask(id: task.id))
    }

    /// Push a task out by whole days, keeping its time of day.
    func defer_(_ task: TaskItem, byDays days: Int) async {
        let now = await bridge.nowMs()
        let target = now &+ UInt64(max(1, days)) &* 24 &* 60 &* 60 &* 1000
        await run(.deferTask(id: task.id, toMs: target))
    }

    func apply(_ edit: TaskEdit, to task: TaskItem) async {
        await run(.updateTask(id: task.id, edit: edit))
    }

    /// Give a task a scheduled time. Distinct from ``defer_(_:byDays:)``:
    /// deferring bumps the deferral count, because being pushed out four times
    /// is a fact about a task worth surfacing, and picking a date for the first
    /// time is not a deferral.
    func schedule(_ task: TaskItem, at date: Date) async {
        var edit = TaskEdit()
        edit.setScheduledAt = .instant(at: Int64(date.timeIntervalSince1970 * 1000))
        await run(.updateTask(id: task.id, edit: edit))
    }

    func move(_ task: TaskItem, toStream stream: EntityRef) async {
        await run(.promoteToStream(id: task.id, stream: stream))
    }

    /// Bind a task to a time block, which is what a drop onto the grid does
    /// from the other direction.
    func bind(_ task: EntityRef, to block: EntityRef) async {
        await run(.bindTask(block: block, task: task))
    }

    /// **Calendar block → Task**: a block dropped on a task row binds the
    /// task to it, or, when the task is bound to it already, unbinds it. The
    /// same two commands the block editor sends, so the drop and the editor
    /// cannot disagree about what binding means. An unbind from the whole
    /// block: the row knows the block, not which of its events was dragged.
    func toggleBinding(_ task: TaskItem, block: EntityRef) async {
        if task.blocks.contains(block) {
            await run(.unbindTask(block: block, task: task.id, occurrenceKey: nil))
        } else {
            await run(.bindTask(block: block, task: task.id))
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
        let orderImport = orderImport
        await runAll([command]) { orderImport.recordPlaced($0) }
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
        let orderImport = orderImport
        await runAll([command]) { orderImport.recordPlaced($0) }
        return true
    }

    /// Whether a row in this list can be dragged onto another to move it.
    var acceptsReordering: Bool { kind.acceptsReordering }

    /// Start a focus session on a task, from the list rather than from the
    /// planner. One pomodoro, and the task's own energy facet — the two
    /// defaults `FocusView` starts with, so `F` on a row and picking that row
    /// in Focus produce the same session.
    func startFocus(_ task: TaskItem) async {
        await run(.startFocus(
            taskId: task.id,
            kind: .work,
            length: .onePomodoro,
            energy: nil
        ))
    }

    // MARK: - The same, over a selection

    /// Run a mutation over several rows.
    ///
    /// Sequential, and re-querying only once at the end. Twenty completions
    /// that each refreshed would be twenty full re-reads of a list that is
    /// changing under them — and nineteen of the answers would be thrown away.
    func complete(_ tasks: [TaskItem]) async {
        await runAll(tasks.map { .completeTask(id: $0.id) })
    }

    func delete(_ tasks: [TaskItem]) async {
        await runAll(tasks.map { .deleteTask(id: $0.id) })
    }

    func defer_(_ tasks: [TaskItem], byDays days: Int) async {
        let now = await bridge.nowMs()
        let target = now &+ UInt64(max(1, days)) &* 24 &* 60 &* 60 &* 1000
        await runAll(tasks.map { .deferTask(id: $0.id, toMs: target) })
    }

    func schedule(_ tasks: [TaskItem], at date: Date) async {
        var edit = TaskEdit()
        edit.setScheduledAt = .instant(at: Int64(date.timeIntervalSince1970 * 1000))
        await runAll(tasks.map { .updateTask(id: $0.id, edit: edit) })
    }

    func move(_ tasks: [TaskItem], toStream stream: EntityRef) async {
        await runAll(tasks.map { .promoteToStream(id: $0.id, stream: stream) })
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
    /// off the screen it was typed on — no row, no error, nothing to say where
    /// it had gone. A list that offers capture has to show what it captured.
    func create(_ draft: TaskDraftIn) async {
        var draft = draft
        if case let .stream(id, _) = kind, draft.streamId == nil {
            draft.streamId = id
        }
        // The clock is read here rather than taken from `nowMs`, which is only
        // refreshed by a query: in a session left open overnight the cached
        // value would date this capture into yesterday and file it as overdue.
        if case .today = kind, draft.scheduledAt == nil, draft.dueAt == nil {
            draft.scheduledAt = .instant(at: Int64(await bridge.nowMs()))
        }
        // Undoable, as every user-made create is
        // (`docs/07-clients/interaction-patterns.md` §Undo): the core records
        // the delete of the task it mints, so ⌘Z takes a capture back.
        do {
            _ = try await bridge.submitUndoable(
                .createTask(draft: draft),
                label: L10n.Undo.captureTask(title: draft.title)
            )
            await refresh()
        } catch {
            await refresh()
            errorMessage = error.localizedDescription
        }
    }

    private func run(_ command: CoreCommand) async {
        await runAll([command])
    }

    /// Submit every command, then re-read once.
    ///
    /// The first failure stops the batch and is reported. Carrying on would
    /// leave a selection half-applied with nothing on screen to say which half
    /// — and the core takes each command in its own transaction, so what
    /// already landed has landed either way.
    ///
    /// `accepted` sees each command the core took, before the re-read, so
    /// whatever it records is in place when that re-read runs.
    private func runAll(
        _ commands: [CoreCommand],
        accepted: (CoreCommand) -> Void = { _ in }
    ) async {
        guard !commands.isEmpty else { return }
        var failure: String?
        for command in commands {
            do {
                _ = try await bridge.submit(command)
            } catch {
                failure = error.localizedDescription
                break
            }
            accepted(command)
        }
        // The change stream will also fire; refreshing here means the row
        // updates on the click rather than one broadcast hop later. It runs
        // after a failure too — the commands before the failing one landed —
        // and the message is set afterwards, because a successful re-read
        // clears it.
        await refresh()
        if let failure { errorMessage = failure }
    }
}
