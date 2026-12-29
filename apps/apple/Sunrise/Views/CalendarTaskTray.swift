import SwiftUI

/// The task tray beside the calendar grid: drag a row onto the grid, or place
/// it from here.
///
/// A drag goes to the same drop target, with the same preview, as one from a
/// task list. For a keyboard and for VoiceOver every row places itself:
/// Return, or its button, plans the first free slot, the planning keys move
/// it and Return applies it.
struct CalendarTaskTray: View {
    let model: CalendarModel
    var focus: FocusState<String?>.Binding
    @Environment(\.keymap) private var keymap
    @Environment(RowKeyboard.self) private var keyboard: RowKeyboard?
    @State private var holders = TrayRowHolders()
    /// A row that is to have the keyboard, until the focus is on it.
    @State private var awaited: String?

    private var tray: TaskTrayModel { model.tray }

    var body: some View {
        VStack(spacing: 0) {
            header
            if let note = tray.note { NoteBanner(text: note) { tray.note = nil } }
            if let error = tray.errorMessage { NoteBanner(text: error) {} }
            Divider()
            if tray.tasks.isEmpty {
                EmptyStateView(
                    title: L10n.Calendar.Tray.emptyTitle,
                    systemImage: AppAction.taskTray.symbol,
                    description: L10n.Calendar.Tray.emptyMessage,
                    quiet: .formMuted
                )
                .frame(maxHeight: .infinity)
            } else {
                rows
            }
        }
        .task(id: tray.wantsKeyboard) { await takeKeyboard() }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(L10n.Calendar.Tray.title)
        .accessibilityIdentifier("calendar-tray")
    }

    /// Give the first row the keyboard. Refused until the panel has settled
    /// and its rows are read, and nothing says when, so it is asked for again
    /// for two seconds.
    private func takeKeyboard() async {
        guard tray.wantsKeyboard, let keyboard else { return }
        await see(to: { tray.tasks.first.map { Self.focusID($0.id) } }, by: keyboard)
        if !Task.isCancelled { tray.wantsKeyboard = false }
    }

    /// Give the keyboard to a row: by setting the focus on a Mac. On iOS it is
    /// held, and then watched until the focus is on it (``reach(_:by:)``).
    private func give(to row: String) {
        if !TrayRowHolders.areUsed {
            focus.wrappedValue = row
        } else {
            _ = holders.hold(row)
            awaited = row
        }
    }

    /// Scroll to a row that was not drawn, and see that it gets the keyboard.
    private func reach(_ row: String?, by proxy: ScrollViewProxy) async {
        guard let row, let keyboard else { return }
        if !holders.isHeld(row) { proxy.scrollTo(row) }
        await see(to: { row }, by: keyboard)
        if !Task.isCancelled { awaited = nil }
    }

    /// Ask for a row until the focus is on it. That its view is the first
    /// responder is not enough (``TrayRowHolders/holdAgain(_:)``). It ends
    /// sooner if the row had the keyboard and something else has it now.
    private func see(to row: () -> String?, by keyboard: RowKeyboard) async {
        var asks = 0
        await keyboard.keepAsking {
            guard let row = row() else { return false }
            if focus.wrappedValue == row { return true }
            if !TrayRowHolders.areUsed {
                focus.wrappedValue = row
            } else if holders.isHeld(row) {
                asks += 1
                // The focus follows within a tenth of a second when it does.
                if asks.isMultiple(of: 3) { holders.holdAgain(row) }
            } else if asks > 0, focus.wrappedValue != nil {
                return true
            } else if holders.hold(row) {
                asks += 1
            }
            return false
        }
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 2) {
                Text(L10n.Calendar.Tray.title).font(.headline)
                Text(L10n.Calendar.Tray.caption).font(.caption).foregroundStyle(.formMuted)
            }
            Spacer(minLength: 8)
            Button { tray.isOpen = false } label: {
                Label(L10n.Calendar.Tray.close, systemImage: "xmark")
                    .labelStyle(.iconOnly)
                    .modifier(MinimumTouchTarget())
            }
            .buttonStyle(.borderless)
            .help(keymap.help(L10n.Calendar.Tray.close, for: .taskTray))
            .accessibilityIdentifier("calendar-tray.close")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }

    private var rows: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    section(L10n.Calendar.Tray.dated, tray.dated)
                    section(L10n.Calendar.Tray.undated, tray.undated)
                }
                .padding(8)
            }
            // The row with the keyboard is one that can be read.
            .onChange(of: focus.wrappedValue) { _, row in
                if let row, tray.tasks.contains(where: { Self.focusID($0.id) == row }) { proxy.scrollTo(row) }
            }
            .task(id: awaited) { await reach(awaited, by: proxy) }
        }
    }

    @ViewBuilder
    private func section(_ title: String, _ tasks: [TaskItem]) -> some View {
        if !tasks.isEmpty {
            Text(title)
                .font(.caption.weight(.semibold))
                .foregroundStyle(.formMuted)
                .padding(.horizontal, 6)
                .padding(.top, 6)
                .accessibilityAddTraits(.isHeader)
            ForEach(tasks, id: \.id) { task in
                CalendarTrayRow(task: task, model: model)
                    .heldInTray(as: Self.focusID(task.id), by: holders)
                    .id(Self.focusID(task.id))
                    .modifier(PlanningKeys(
                        focus: focus, id: Self.focusID(task.id), keys: CalendarModel.placingKeys
                    ) { press($0, on: task) })
                    .onKeyChord(scopes: [.tray], in: keymap) { run($0, on: task) }
                    .modifier(SymbolKeyCommands(
                        scopes: [.tray], isLive: focus.wrappedValue == Self.focusID(task.id)
                    ) { _ = run($0, on: task) })
            }
        }
    }

    /// How a row is named among everything on the calendar that can have the
    /// keyboard, the blocks included.
    static func focusID(_ task: EntityRef) -> String { "tray.\(task)" }

    private func press(_ key: PlanKey, on task: TaskItem) -> Bool {
        let next = neighbour(of: task, by: 1) ?? neighbour(of: task, by: -1)
        guard model.press(key, placing: task) else { return false }
        // The row goes once its plan is written, and the keyboard with it.
        if key == .commit {
            if let next { give(to: Self.focusID(next.id)) } else { focus.wrappedValue = nil }
        }
        return true
    }

    private func run(_ action: AppAction, on task: TaskItem) -> Bool {
        // Return and Esc are the plan's while there is one. Said here because
        // the planning keys are not always asked first: iPadOS asks this one.
        if action == .placeTask, press(.commit, on: task) { return true }
        if action == .taskTray, press(.cancel, on: task) { return true }
        switch action {
        case .placeTask: Task { await model.place(task) }
        case .taskTray: tray.isOpen = false
        case .moveUp, .moveDown:
            guard let next = neighbour(of: task, by: action == .moveUp ? -1 : 1) else { return true }
            give(to: Self.focusID(next.id))
        default: return false
        }
        return true
    }

    private func neighbour(of task: TaskItem, by step: Int) -> TaskItem? {
        let tasks = tray.tasks
        guard let at = tasks.firstIndex(where: { $0.id == task.id }) else { return nil }
        return tasks.indices.contains(at + step) ? tasks[at + step] : nil
    }
}

/// One task of the tray.
private struct CalendarTrayRow: View {
    let task: TaskItem
    let model: CalendarModel
    @Environment(\.keymap) private var keymap
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let aim = model.aim(of: task.id)
        let isLarge = dynamicTypeSize.isAccessibilitySize
        VStack(alignment: .leading, spacing: 4) {
            TrailingRow(alignment: .firstTextBaseline) {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    // The column is narrow, and at the largest sizes the title
                    // needs all of it.
                    if !isLarge {
                        Image(systemName: "circle")
                            .font(.caption).foregroundStyle(.formMuted).accessibilityHidden(true)
                    }
                    Text(task.title).lineLimit(isLarge ? nil : 3)
                }
            } trailing: {
                if aim == nil {
                    Button { Task { await model.place(task) } } label: {
                        Label(AppAction.placeTask.title, systemImage: AppAction.placeTask.symbol)
                            .labelStyle(.iconOnly)
                            .modifier(MinimumTouchTarget())
                    }
                    .buttonStyle(.borderless)
                    .help(keymap.help(AppAction.placeTask.title, for: .placeTask))
                    .accessibilityLabel(L10n.Calendar.Tray.placeNamed(title: task.title))
                    .accessibilityIdentifier("calendar-tray.place")
                    .disabledUnlessEditable(.task)
                }
            }
            if let aim { placing(at: aim) }
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 4)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.quaternary.opacity(aim == nil ? 0 : 0.6), in: RoundedRectangle(cornerRadius: 6))
        .contentShape(.rect)
        .draggable(payload())
        .accessibilityElement(children: .contain)
        .accessibilityLabel(task.title)
        .accessibilityIdentifier("calendar-tray.task")
    }

    /// The plan on screen for this task: when it would start, and the two
    /// ways out of it.
    private func placing(at ms: Int64) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(when(ms)).font(.callout.weight(.medium)).accessibilityIdentifier("calendar-tray.when")
            HStack {
                Button(AppAction.planCommit.title) { _ = model.press(.commit, placing: task) }
                    .accentProminentButton()
                    .help(keymap.help(AppAction.planCommit.title, for: .planCommit))
                    .accessibilityIdentifier("calendar-tray.apply")
                    .disabledUnlessEditable(.task)
                Button(L10n.Action.cancel) { _ = model.press(.cancel, placing: task) }
                    .buttonStyle(.bordered)
                    .help(keymap.help(L10n.Action.cancel, for: .planCancel))
            }
            .controlSize(.small)
        }
        .onChange(of: ms, initial: true) { _, now in
            AccessibilityNotification.Announcement(when(now)).post()
        }
    }

    private func when(_ ms: Int64) -> String {
        var style = Date.FormatStyle(date: .omitted, time: .shortened).weekday(.abbreviated)
        style.timeZone = TimeZone(identifier: model.timeZone) ?? .current
        return Date(timeIntervalSince1970: Double(ms) / 1000).formatted(style)
    }

    /// Read when the drag starts, and lent then too: the grid previews what
    /// the drag carries before it can read it (``TaskDragLedger``).
    private func payload() -> String {
        TaskDragLedger.lend(task.id)
        return task.id
    }
}

/// The tray at the calendar's trailing edge, and the button that opens it:
/// the panel the task inspector is beside a list.
///
/// Not on a phone, where a panel is a sheet over the very grid it feeds.
struct CalendarTray: ViewModifier {
    @Bindable var tray: TaskTrayModel
    let model: CalendarModel
    var focus: FocusState<String?>.Binding

    /// On an iPad the system may close the tray and not open it. As the
    /// calendar is first laid out, iPadOS 26 says the panel is shown when it
    /// was asked not to be, and the tray would open with nobody asking and be
    /// kept open. Only the tray's own commands open it.
    private var isPresented: Binding<Bool> {
        #if os(iOS)
        Binding { tray.isOpen } set: { if !$0 { tray.isOpen = false } }
        #else
        $tray.isOpen
        #endif
    }

    func body(content: Content) -> some View {
        if KeyboardClass.isDesktopClass {
            content
                .inspector(isPresented: isPresented) {
                    CalendarTaskTray(model: model, focus: focus)
                        .inspectorColumnWidth(min: 220, ideal: 280, max: 420)
                }
                .toolbar {
                    ToolbarItem(placement: .primaryAction) {
                        Button(AppAction.taskTray.title, systemImage: AppAction.taskTray.symbol) {
                            model.run(.taskTray)
                        }
                        .boundKey(for: .taskTray)
                        .accessibilityIdentifier("calendar-tray.toggle")
                    }
                }
                .onChange(of: tray.isOpen) { _, open in
                    guard open else { return model.stopPlacing() }
                    Task { await tray.read(for: model.days, timeZone: model.timeZone) }
                }
        } else {
            content
        }
    }
}

/// The calendar's keys that no control of its toolbar carries, as buttons
/// nobody sees: the two spans, whose picker names their keys, and the walk
/// from block to block.
struct CalendarKeys: ViewModifier {
    let model: CalendarModel
    var focus: FocusState<String?>.Binding
    /// Bring an hour of the grid into sight.
    let showHour: (Int) -> Void

    private static let actions: [AppAction] = [
        .calendarDay, .calendarWeek, .calendarNextBlock, .calendarPreviousBlock
    ]

    func body(content: Content) -> some View {
        content
            .background {
                ForEach(Self.actions, id: \.self) { action in
                    Button(action.title) { perform(action) }
                        .boundKey(for: action)
                        .opacity(0)
                        .accessibilityHidden(true)
                }
            }
            .onChange(of: model.tray.aim) { _, aim in
                if let aim { showHour(hour(of: aim.startMs)) }
            }
    }

    private func perform(_ action: AppAction) {
        switch action {
        case .calendarNextBlock: walk(1)
        case .calendarPreviousBlock: walk(-1)
        default: model.run(action)
        }
    }

    /// Give the keyboard to the block after, or before, the one that has it;
    /// to the first, or the last, when none does.
    private func walk(_ step: Int) {
        guard let next = model.block(from: focus.wrappedValue, by: step) else { return }
        focus.wrappedValue = next.id
        showHour(hour(of: next.startMs))
    }

    private func hour(of ms: Int64) -> Int {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: model.timeZone) ?? .current
        return calendar.component(.hour, from: Date(timeIntervalSince1970: Double(ms) / 1000))
    }
}
