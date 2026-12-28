import SwiftUI

/// Any list of tasks: capture at the top where it makes sense, rows below.
struct TaskListView: View {
    let model: TaskListModel
    @Bindable var capture: CaptureModel
    let selection: ListSelection
    let sheets: RowSheets
    let preferences: KeyboardPreferences
    var escapes = ListEscapes()
    var focus: FocusState<PaneFocus?>.Binding

    var body: some View {
        VStack(spacing: 0) {
            // A context or search list is where capture has nowhere to land: a
            // capture writes to a stream, not to a context. A Today narrowed by
            // contexts is the same list under a different name, and refused
            // for the same reason — see ``TaskListKind/acceptsCapture``.
            if model.kind.acceptsCapture {
                CaptureBar(model: capture, focus: focus) { draft in await model.create(draft) }
                if let note = model.captureNote {
                    Label(note, systemImage: "checkmark.circle")
                        .font(.caption)
                        .foregroundStyle(.muted)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 16)
                        .padding(.top, 6)
                        .accessibilityIdentifier("capture.note")
                }
            }
            if model.kind.isUpcoming {
                UpcomingHeader(model: model)
            }
            TaskRows(
                model: model,
                selection: selection,
                sheets: sheets,
                preferences: preferences,
                escapes: escapes,
                focus: focus
            )
        }
        .navigationTitle(model.kind.title)
        .modifier(TaskInspector(list: model, selection: selection, sheets: sheets, focus: focus))
        .task(id: model.kind) { await model.refresh() }
        .task { await model.follow() }
    }
}

/// The rows, their grouping, and everything that can be done to one.
///
/// Split out of `TaskListView` because Search shows the same rows under a
/// different header, and two copies of the context menu would be two places
/// for "Defer a week" to mean different things.
struct TaskRows: View {
    let model: TaskListModel
    let selection: ListSelection
    let sheets: RowSheets
    let preferences: KeyboardPreferences
    var escapes = ListEscapes()
    var focus: FocusState<PaneFocus?>.Binding

    @State private var vim = VimNormalMode()
    /// Which row a drag is over, for the drop-target treatment.
    @State private var targeted: EntityRef?
    @State private var foldedSections: Set<TodayGroupItem> = [.late]
    /// Whether what time away set aside is unfolded.
    @State var pausedOpen = false
    /// The task a phone tapped, pushed onto the stack this list is in.
    @State private var pushed: TaskItem?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.editGate) private var editGate
    @Environment(\.keymap) var keymap
    @State var sight = RowSight()
    @Environment(RowKeyboard.self) var keyboard: RowKeyboard?
    @Environment(\.timeSettings) var timeSettings
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    /// Whether a row opens a page of its own rather than the inspector: a
    /// phone, or an iPad squeezed to compact width.
    private var pushesDetail: Bool {
        #if os(iOS)
        sizeClass == .compact
        #else
        false
        #endif
    }

    /// The rows the keyboard can reach: what is drawn, folded sections
    /// excluded. A cursor inside a collapsed section would be a cursor nobody
    /// can see, and `X` would then complete a task that is not on screen.
    private var visible: [TaskItem] {
        let paused = pausedOpen ? model.paused.tasks : []
        guard model.kind.isToday else { return model.shown + paused }
        return model.unplannedVisible + model.groups
            .filter { !foldedSections.contains($0.group) }
            .flatMap(\.tasks) + paused
    }

    var body: some View {
        Group {
            if let message = model.errorMessage {
                Label(message, systemImage: "exclamationmark.triangle")
                    .font(.callout)
                    .foregroundStyle(.orange)
                    .padding(.horizontal, 12)
                    .padding(.top, 6)
                    .transition(.opacity)
            }

            if model.showsNothing {
                EmptyStateView(
                    title: model.kind.title,
                    systemImage: model.kind.symbol,
                    description: model.emptyDescription(hinted: KeyboardClass.isDesktopClass, keymap)
                )
            } else {
                list
            }
        }
        // Feedback motion, on the token scale only (ADR-0072 decision 4). Each
        // presents a change the core has already made: nothing here delays a
        // write or the next keystroke, and every one is `nil` under Reduce
        // Motion. A failure the user needs to notice is `fast`; the empty
        // state and the list trading places is a whole surface, so `slow`.
        .animation(Motion.fast(reduceMotion: reduceMotion), value: model.errorMessage)
        .animation(Motion.slow(reduceMotion: reduceMotion), value: model.showsNothing)
        // The list is a query result, so it can change under the cursor at any
        // moment — a sync, a completion, a fold. The selection is told every
        // time, which is the only reason a cursor survives completing the row
        // it was standing on.
        .onChange(of: visible.map(\.id), initial: true) { _, ids in
            selection.reconcile(with: ids)
            vim.reset()
        }
        #if os(iOS)
        // Here, outside the lazy `List`, where a destination is honoured.
        .navigationDestination(item: $pushed) { TaskDetailPage(pushed: $0, list: model) }
        #endif
    }

    /// The rows, kept scrolled to the cursor: no `List` follows a selection
    /// that is set for it, on the Mac either.
    private var list: some View {
        ScrollViewReader { proxy in
            let start = selection.cursor
            rows.task(id: [ObjectIdentifier(selection), ObjectIdentifier(model)]) {
                await sight.follow(selection, from: start) { row in
                    for target in scrollTargets(of: row) { proxy.scrollTo(target) }
                }
            }
        }
    }

    private var rows: some View {
        container
            .listStyle(.inset)
            // A reorder, a drop, a completion that leaves the list, a fold:
            // rows move rather than jump, at `standard`, because they move.
            .animation(Motion.standard(reduceMotion: reduceMotion), value: visible.map(\.id))
            // The second way out of the capture keyboard, beside the Done
            // button the bar puts above it. Reaching for the list is what
            // someone does when they have finished typing and want to see what
            // they wrote, so the drag that gets them there is allowed to mean
            // it. Inert on macOS, which has no software keyboard to dismiss.
            .scrollDismissesKeyboard(.interactively)
            .holdsRowFocus(
                focus, asList: !model.kind.isUpcoming, vim: preferences.vimMode,
                planning: model.kind.isUpcoming,
                perform: { action in _ = PlanKey(action).map(upcomingPlan) ?? runRowKey(action) }
            )
            // Every row-scoped binding in `docs/08-features/keyboard.md`
            // arrives here, and only here: a focused capture field consumes
            // its own keystrokes before the list ever sees them, which is what
            // lets `d` mean Defer and still be a letter you can type.
            .onKeyChord(
                scopes: [.list, .window],
                in: keymap,
                vim: preferences.vimMode ? vim : nil,
                intercept: keyIntercept,
                isLive: { keyboard?.isCovered != true },
                perform: runRowKey
            )
            .accessibilityLabel(model.kind.title)
    }

    /// A key pressed on the rows. One that acts on a row acts only on a row
    /// that can be read (``RowSight/admits(cursor:)``).
    private func runRowKey(_ action: AppAction) -> Bool {
        guard keyboard?.isCovered != true else { return false }
        guard !action.actsOnARow || sight.admits(cursor: selection.cursor) else { return true }
        return ListCommand.perform(
            action, list: model, selection: selection, sheets: sheets, escapes: escapes
        )
    }

    /// What holds the rows: a `List`, except Upcoming on iOS.
    ///
    /// Upcoming on iOS is a stack in a scroll view (``UpcomingStack``)
    /// because the iPhone and iPad `List` never offers a drag one of its own
    /// rows started to any drop target inside it: not a row's, not a section
    /// heading's, not `ForEach.dropDestination`'s and not one on the `List`
    /// itself. The row lifts and the drop is refused. A drag from outside the
    /// `List` reaches those same targets, and the `List`'s own drag reaches
    /// targets outside it, so it is the pairing that fails. Upcoming's one
    /// gesture is a drag from a row to another section, so on iOS it is drawn
    /// where that drag lands (#1234).
    ///
    /// On a Mac, and an iPad at regular width, Upcoming is a grid instead: a
    /// week of hours, two weeks of days, or a month, by its span (#1387,
    /// ``upcomingGrid``). A phone, or an iPad squeezed to compact width, keeps
    /// the agenda, a section per day.
    @ViewBuilder
    private var container: some View {
        #if os(iOS)
        if model.kind.isUpcoming, pushesDetail {
            UpcomingStack {
                unplannedSection
                ForEach(model.upcoming) { upcomingSection($0) }
            }
        } else if model.kind.isUpcoming {
            upcomingGrid
        } else {
            rowList
        }
        #else
        if model.kind.isUpcoming {
            upcomingGrid
        } else {
            rowList
        }
        #endif
    }

    private var rowList: some View {
        List(selection: selectionBinding) {
            if model.kind.isToday {
                unplannedSection
                ForEach(model.groups) { group in
                    section(group)
                }
            } else {
                ForEach(model.shown, id: \.id) { row($0) }
                    #if os(iOS)
                    // **Task → Task (reorder)** on iOS. The row's own drop
                    // target below never receives a drag another row of this
                    // `List` started (#1297, as #1234 found for Upcoming): the
                    // row lifts and the drop is refused. `onMove` is what an
                    // iOS `List` does deliver for its own rows, so the reorder
                    // is that here, writing the same `MoveTasks`. `nil` in a
                    // list that cannot be arranged by hand.
                    .onMove(perform: model.acceptsReordering ? { source, destination in
                        Task { await model.move(from: source, to: destination) }
                    } : nil)
                    #endif
            }
            pausedSection
        }
        #if os(macOS)
        // A double-click on a row moves the keyboard into the inspector. Here
        // rather than as a row's own double-tap gesture, which made every
        // single click wait to learn whether a second was coming. No menu: each
        // row carries its own (`rowMenu`).
        .contextMenu(forSelectionType: EntityRef.self) { _ in
            EmptyView()
        } primaryAction: { ids in
            guard let id = ids.first, let task = model.rows(for: [id]).first else { return }
            sheets.openDetail(task)
        }
        #endif
    }

    /// The list's own selection, expressed over the model.
    ///
    /// Bound rather than left to SwiftUI so that a click, a shift-click and an
    /// arrow key all end up in one place. It also means the mouse and the
    /// keyboard cannot disagree: whatever the list decides, ``ListSelection``
    /// is told, and every action reads the answer from there.
    private var selectionBinding: Binding<Set<EntityRef>> {
        Binding(
            get: { Set(selection.targets) },
            set: {
                selection.adopt($0)
                sheets.followSelection()
            }
        )
    }

    /// A tap on a row on iOS, where the `List` selects nothing outside edit
    /// mode: it picks the row, and on a phone pushes its page. Single taps
    /// only — nothing here waits to see whether a second is coming. Also a
    /// click on Upcoming's grid, which is not a `List` either, so Command and
    /// Shift are read here as a `List` reads them.
    func tapped(_ task: TaskItem) {
        selection.click(task.id, .current)
        sheets.followSelection()
        if pushesDetail { pushed = task }
    }

    /// Show Details: the inspector with the keyboard in it, or a phone's page.
    private func showDetails(_ task: TaskItem) {
        if pushesDetail {
            pushed = task
            return
        }
        selection.focus(task.id)
        sheets.followSelection()
        sheets.openDetail(task)
    }

    @ViewBuilder
    private func section(_ group: TodayGroup) -> some View {
        let isFolded = foldedSections.contains(group.group)
        Section {
            if !isFolded {
                ForEach(group.tasks, id: \.id) { row($0) }
            }
        } header: {
            Button {
                if isFolded {
                    foldedSections.remove(group.group)
                } else {
                    foldedSections.insert(group.group)
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: isFolded ? "chevron.right" : "chevron.down")
                        .font(.caption2)
                    Text(group.group.heading)
                    Text("\(group.tasks.count)")
                        .monospacedDigit()
                }
                // The palette's muted, heading and count alike. iOS draws a
                // section header in its secondary label colour, under 4.5:1
                // on a light surface, and `.secondary` on the count dimmed
                // it further, which the audit failed outright (#1417).
                .foregroundStyle(.muted)
            }
            .buttonStyle(.plain)
            .modifier(RowCover(sight: sight))
            .accessibilityIdentifier("today-section-\(group.group)")
        }
    }

    /// One task row. `day` is the Upcoming section it is drawn in: a task
    /// dropped on the row is rescheduled there, as one dropped on the
    /// section's heading is.
    func row(_ task: TaskItem, day: UpcomingTarget? = nil) -> some View {
        let facets = model.facets(for: task)
        return TaskRowView(
            facets: facets,
            isCursor: selection.cursor == task.id,
            isTicked: selection.explicit.contains(task.id),
            complete: { await model.complete(task) },
            onDrag: day == nil ? nil : { model.upcomingPlanner.beginDrag([task.id]) },
            actions: TaskRowActions(
                // Read as `disabledUnlessEditable` reads it: no gate is an
                // open one.
                offered: TaskRowAction.offered(
                    isDone: facets.isDone,
                    inInbox: model.kind == .inbox,
                    editable: editGate?.allows(.task) ?? true
                ),
                perform: { perform($0, on: task) }
            )
        )
        .tag(task.id)
        .modifier(RowSighting(row: task.id, sight: sight))
        #if os(iOS)
        .onTapGesture { tapped(task) }
        #else
        // Upcoming's rows (its Unplanned section) are drawn above the grid,
        // outside a `List`, so a click there selects the row itself.
        .modifier(SelectOnClick(enabled: day != nil) { tapped(task) })
        #endif
        // **Task → Task (reorder).** Dropping a row onto another puts it
        // immediately above that one; a whole ⇧-selected run moves together
        // and keeps its internal order.
        //
        // A drop target rather than `ForEach.onMove` on the Mac, because the
        // row is already `.draggable` — it has to reach the calendar grid and
        // the sidebar too — and `onMove` would take that drag over for
        // itself. On iOS this target never receives a sibling row's drag, so
        // the reorder there is `rowList`'s `onMove` (#1297).
        //
        // Declined outright in Today and in Search: the first is sectioned by
        // urgency and the second ranked by relevance, so a row dropped there
        // would snap back on the next refresh. Returning `false` is what makes
        // the cursor say "no" rather than promising a move that never happens.
        // The answer is known before the write, which goes to the core as
        // `MoveTasks` and so syncs.
        //
        // A block dropped here, from its grip on the calendar, binds this
        // task to it or unbinds it — in every list, Today and Search
        // included, since it changes the task and not where the row sits.
        .dropDestination(for: String.self) { items, _ in
            if let block = DropPayload.blockIDs(items).first {
                Task { await model.toggleBinding(task, block: block) }
                return true
            }
            if let day {
                return dropUpcoming(items, on: day)
            }
            let moved = DropPayload.taskIDs(items).filter { $0 != task.id }
            guard model.reorderCommand(moved, before: task.id) != nil else { return false }
            Task { await model.reorder(moved, before: task.id) }
            return true
        } isTargeted: { isOver in
            targeted = isOver ? task.id : (targeted == task.id ? nil : targeted)
            if let day { hoverUpcoming(day, isOver) }
        }
        .dropHighlight(isActive: (model.acceptsReordering || day != nil) && targeted == task.id)
        .contextMenu { rowMenu(task) }
        .swipeActions(edge: .trailing) {
            Group {
                Button(L10n.Action.delete, role: .destructive) { Task { await model.delete(task) } }
                Button(L10n.Tasks.tomorrow) { Task { await model.defer_(task, byDays: 1) } }
                    .tint(.orange)
            }
            .disabledUnlessEditable(.task)
        }
        .swipeActions(edge: .leading) {
            if model.kind == .inbox, !facets.isDone {
                Button(L10n.TaskRow.actionKeepWithoutStream, systemImage: "tray.and.arrow.up") {
                    Task { await model.keepWithoutStream([task]) }
                }
                .tint(.accentColor)
                .disabledUnlessEditable(.task)
            }
        }
    }

    /// The context menu, which is also the visible affordance every row
    /// shortcut is required to have — see
    /// `docs/10-cross-cutting/accessibility.md`. Each item prints its key, so
    /// the menu teaches the keymap rather than merely duplicating it.
    ///
    /// "Edit…" stays open while the vault locks tasks on this build: the editor
    /// shows the task and holds its own writes. Every other item writes.
    @ViewBuilder
    func rowMenu(_ task: TaskItem) -> some View {
        Group {
            if task.state == .done || task.state == .cancelled {
                Button(L10n.Tasks.reopen) { perform(.reopen, on: task) }
            } else {
                Button(labelled(L10n.Tasks.complete, .markDone)) { perform(.complete, on: task) }
            }
        }
        .disabledUnlessEditable(.task)
        Button(labelled(L10n.Tasks.editEllipsis, .openDetail)) { showDetails(task) }
        Divider()
        Group {
            Button(labelled(L10n.Tasks.deferTomorrow, .deferTask)) { perform(.deferTomorrow, on: task) }
            Button(L10n.Tasks.deferWeek) { Task { await model.defer_(task, byDays: 7) } }
            Button(L10n.Tasks.spreadEllipsis) {
                sheets.spreading = SpreadRequest(selected(with: task), bridge: model.bridge)
            }
            Button(labelled(L10n.Tasks.scheduleEllipsis, .schedule)) { perform(.schedule, on: task) }
            Button(labelled(L10n.Tasks.moveToStreamEllipsis, .moveToStream)) { perform(.move, on: task) }
            if model.kind == .inbox, task.state != .done, task.state != .cancelled {
                Button(labelled(L10n.TaskRow.actionKeepWithoutStream, .keepWithoutStream)) {
                    perform(.keepWithoutStream, on: task)
                }
            }
        }
        .disabledUnlessEditable(.task)
        Button(labelled(L10n.Tasks.startFocus, .focusMode)) {
            Task {
                await model.startFocus(task)
                escapes.showFocus()
            }
        }
        .disabledUnlessEditable(.focusSession)
        Divider()
        Button(L10n.Action.delete, role: .destructive) { Task { await model.delete(task) } }
            .disabledUnlessEditable(.task)
    }

    /// The selection, when `task` is in it; otherwise `task` alone.
    private func selected(with task: TaskItem) -> [TaskItem] {
        let targets = selection.targets
        return targets.contains(task.id) ? model.rows(for: targets) : [task]
    }

    /// What a `rowMenu` entry and the row's accessibility action of the same
    /// name both run (#1352), so the two cannot come to mean different
    /// things.
    private func perform(_ action: TaskRowAction, on task: TaskItem) {
        switch action {
        case .complete: Task { await model.complete(task) }
        case .reopen: Task { await model.reopen(task) }
        case .deferTomorrow: Task { await model.defer_(task, byDays: 1) }
        case .schedule: sheets.scheduling = TaskBatch([task])
        case .move: sheets.moving = TaskBatch([task])
        case .keepWithoutStream: Task { await model.keepWithoutStream([task]) }
        }
    }

    /// A menu title with its key beside it.
    ///
    /// `contextMenu` items cannot carry a `keyboardShortcut` — the keys here
    /// are bare letters bound on the list, not menu equivalents — so the label
    /// is where the binding becomes visible. ``Keymap/menuTitle(_:for:)``
    /// renders it, so it cannot claim a key the list does not answer.
    private func labelled(_ title: String, _ action: AppAction) -> String {
        keymap.menuTitle(title, for: action)
    }
}

/// The generated record has an `id` already; conforming makes `sheet(item:)`
/// and `ForEach` take it directly.
extension TaskItem: Identifiable {}
