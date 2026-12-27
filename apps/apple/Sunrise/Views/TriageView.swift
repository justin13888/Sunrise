import SwiftUI

/// The triage queue: the late and stale tasks waiting on a decision, a
/// selection over them, and the actions of ADR-0047 §4.
///
/// What `sunrise://triage` opens — the triage nudge's tap and the morning
/// brief's Open Triage — on both platforms. Each row says why the core put it
/// here; the actions apply to the ticked rows from the bar at the bottom, or
/// to one row from its context menu. Defer to a Date, Already done and Drop
/// ask one more question first, in a sheet; the rest need none.
struct TriageView: View {
    @Bindable var model: TriageModel

    @State private var prompt: Prompt?
    @State private var doneAt = Date()
    @State private var deferDate = Date()
    @State private var deferHasTime = false
    @State private var reason = ""
    @Environment(\.keymap) private var keymap
    @Environment(\.editGate) private var gate
    /// Whether the queue has the keyboard. It is given it as the sheet opens
    /// and again after a question, so the first key pressed is an answer.
    @FocusState private var hasKeyboard: Bool

    var body: some View {
        VStack(spacing: 0) {
            header
            if let errorMessage = model.errorMessage {
                NoteBanner(text: errorMessage) { model.dismissError() }
            }
            Divider()
            if model.rows.isEmpty {
                ContentUnavailableView(
                    L10n.Triage.emptyTitle,
                    systemImage: "checkmark.circle",
                    description: Text(L10n.Triage.emptyMessage)
                )
                .frame(maxHeight: .infinity)
            } else {
                queue
                Divider()
                actionBar
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("triage.queue")
        .sheet(item: $prompt) { promptSheet($0) }
        .modifier(SymbolKeyCommands(
            scopes: [.triage, .window], isLive: prompt == nil && !model.showsKeys, perform: { _ = run($0) }
        ))
        .task { await model.refresh() }
        .task { await model.follow() }
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: "tray.full")
                .font(.title2)
                .foregroundStyle(.tint)
            VStack(alignment: .leading, spacing: 2) {
                Text(L10n.Triage.headline(count: model.rows.count)).font(.headline)
                Text(L10n.Triage.subtitle).font(.caption).foregroundStyle(.muted)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private var queue: some View {
        ScrollViewReader { scroll in
            queueRows.onChange(of: model.selection) { _, now in
                if now.count == 1, let row = now.first { scroll.scrollTo(row) }
            }
        }
        .task(id: prompt == nil && !model.showsKeys) {
            guard prompt == nil, !model.showsKeys else { return }
            // Refused until the sheet has settled, and nothing says when.
            for _ in 0..<20 where !hasKeyboard {
                hasKeyboard = true
                try? await Task.sleep(for: .milliseconds(50))
            }
        }
    }

    private var queueRows: some View {
        List(selection: $model.selection) {
            ForEach(model.rows, id: \.task.id) { row in
                TriageRow(row: row)
                    .contextMenu {
                        ForEach(Action.allCases) { action in
                            actionButton(action, on: [row.task.id], inMenu: true)
                        }
                    }
            }
        }
        .listStyle(.inset)
        #if os(iOS)
        // An iOS list takes the keyboard only once it is made focusable
        // (`holdsRowFocus`).
        .focusable(interactions: .edit)
        .focusEffectDisabled()
        #endif
        .focused($hasKeyboard)
        .onKeyChord(scopes: [.triage, .window], in: keymap, perform: run)
        #if os(iOS)
        // A phone shows a list's selection only while editing, and the
        // selection is what the bar acts on, so the queue is always in it.
        .environment(\.editMode, .constant(.active))
        #endif
    }

    private var actionBar: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(L10n.Triage.selection(count: model.selection.count))
                    .font(.callout)
                    .foregroundStyle(.muted)
                Spacer(minLength: 0)
                Button(L10n.Triage.selectAll) { model.selectAll() }
                    .disabled(model.selection.count == model.rows.count)
            }
            // Six actions do not fit a phone's width, and a second row of
            // them would cover the queue: the usual four show and the rest
            // are one tap away.
            ViewThatFits(in: .horizontal) {
                actions(Action.allCases, more: [])
                actions([.deferToDate, .alreadyDone, .keep], more: [.deferToNextFreeSlot, .drop, .never])
                    .labelStyle(.titleOnly)
                actions([.deferToDate, .alreadyDone, .keep], more: [.deferToNextFreeSlot, .drop, .never])
                    .labelStyle(.iconOnly)
            }
            .controlSize(.small)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func actions(_ shown: [Action], more: [Action]) -> some View {
        HStack {
            ForEach(shown) { action in
                actionButton(action, on: model.selected)
            }
            if !more.isEmpty {
                Menu(L10n.Triage.more, systemImage: "ellipsis.circle") {
                    ForEach(more) { action in
                        actionButton(action, on: model.selected, inMenu: true)
                    }
                }
                .accessibilityIdentifier("triage.more")
            }
        }
        .buttonStyle(.bordered)
        .disabled(model.selection.isEmpty)
    }

    private func actionButton(_ action: Action, on ids: [EntityRef], inMenu: Bool = false) -> some View {
        let title = inMenu && KeyboardClass.isDesktopClass
            ? keymap.menuTitle(action.title, for: action.command) : action.title
        let role: ButtonRole? = action.command.isDestructive ? .destructive : nil
        return Button(title, systemImage: action.symbol, role: role) {
            take(action, on: ids)
        }
        .help(keymap.help(action.help, for: action.command))
        .accessibilityIdentifier("triage.\(action.rawValue)")
        .disabledUnlessEditable(.task)
        .disabled(action == .never && !model.canExempt(ids))
    }

    /// A key pressed on the queue. The actions take the ticked rows, as
    /// the bar does, and nothing when none is.
    private func run(_ command: AppAction) -> Bool {
        switch command {
        case .cheatSheet: model.showsKeys = true
        case .moveUp: model.moveSelection(by: -1)
        case .moveDown: model.moveSelection(by: 1)
        default: return act(command)
        }
        return true
    }

    private func act(_ command: AppAction) -> Bool {
        let ids = model.selected
        guard !ids.isEmpty, gate?.allows(.task) ?? true else { return false }
        if command == .triageDone {
            Task { await model.markDoneNow(ids) }
            return true
        }
        guard let action = Action.allCases.first(where: { $0.command == command }),
              action != .never || model.canExempt(ids) else { return false }
        take(action, on: ids)
        return true
    }

    private func take(_ action: Action, on ids: [EntityRef]) {
        switch action {
        case .deferToNextFreeSlot:
            Task { await model.deferToNextFreeSlot(ids) }
        case .deferToDate:
            // Tomorrow, the day a deferral is most often to.
            Task {
                let now = await model.openDatePicker()
                deferDate = Calendar.current.date(byAdding: .day, value: 1, to: now) ?? now
                deferHasTime = false
                prompt = .deferTo(ids)
            }
        case .keep:
            Task { await model.keep(ids) }
        case .never:
            Task { await model.exempt(ids) }
        case .alreadyDone:
            Task {
                doneAt = await model.openDatePicker()
                prompt = .alreadyDone(ids)
            }
        case .drop:
            reason = ""
            prompt = .drop(ids)
        }
    }

    @ViewBuilder
    private func promptSheet(_ prompt: Prompt) -> some View {
        switch prompt {
        case let .deferTo(ids):
            PromptSheet(title: L10n.Triage.deferTitle(count: ids.count), confirm: L10n.Triage.deferConfirm) {
                DatePicker(
                    L10n.Triage.deferDate,
                    selection: $deferDate,
                    in: model.now...,
                    displayedComponents: deferHasTime ? [.date, .hourAndMinute] : [.date]
                )
                Toggle(L10n.Tasks.scheduleTime, isOn: $deferHasTime)
            } onConfirm: {
                let (date, hasTime) = (deferDate, deferHasTime)
                Task { await model.deferTo(ids, date: date, hasTime: hasTime) }
            }
        case let .alreadyDone(ids):
            PromptSheet(title: L10n.Triage.doneTitle, confirm: L10n.Triage.doneConfirm) {
                DatePicker(
                    L10n.Triage.doneAt,
                    selection: $doneAt,
                    in: ...model.now,
                    displayedComponents: [.date, .hourAndMinute]
                )
            } onConfirm: {
                let date = doneAt
                Task { await model.markDone(ids, at: date) }
            }
        case let .drop(ids):
            PromptSheet(title: L10n.Triage.dropTitle(count: ids.count), confirm: L10n.Triage.dropConfirm) {
                TextField(L10n.Triage.dropReason, text: $reason, axis: .vertical)
                    .lineLimit(1...4)
            } onConfirm: {
                let text = reason
                Task { await model.drop(ids, reason: text) }
            }
        }
    }
}

extension TriageView {
    /// The actions, in the order ADR-0047 §4 lists them.
    enum Action: String, CaseIterable, Identifiable {
        case deferToDate = "deferTo"
        case deferToNextFreeSlot = "defer"
        case alreadyDone = "done"
        case drop
        case keep
        case never

        var id: Self { self }

        var title: String {
            switch self {
            case .deferToDate: L10n.Triage.deferToDate
            case .deferToNextFreeSlot: L10n.Triage.deferAction
            case .alreadyDone: L10n.Triage.alreadyDone
            case .drop: L10n.Triage.drop
            case .keep: L10n.Triage.keep
            case .never: L10n.Triage.never
            }
        }

        var help: String {
            switch self {
            case .deferToDate: L10n.Triage.deferToDateHelp
            case .deferToNextFreeSlot: L10n.Triage.deferHelp
            case .alreadyDone: L10n.Triage.alreadyDoneHelp
            case .drop: L10n.Triage.dropHelp
            case .keep: L10n.Triage.keepHelp
            case .never: L10n.Triage.neverHelp
            }
        }

        /// The command whose key does this.
        var command: AppAction {
            switch self {
            case .deferToDate: .triageDeferTo
            case .deferToNextFreeSlot: .triageDefer
            case .alreadyDone: .triageDoneAt
            case .drop: .triageDrop
            case .keep: .triageKeep
            case .never: .triageNever
            }
        }

        var symbol: String {
            switch self {
            case .deferToDate: "calendar.badge.clock"
            case .deferToNextFreeSlot: "arrow.turn.up.right"
            case .alreadyDone: "checkmark.circle"
            case .drop: "xmark.circle"
            case .keep: "hand.raised"
            case .never: "bell.slash"
            }
        }
    }

    /// The question an action asks before it is taken, and the tasks it will
    /// be taken on — captured when the sheet opens, so a row that leaves the
    /// queue meanwhile is still the row the user chose.
    enum Prompt: Identifiable {
        case deferTo([EntityRef])
        case alreadyDone([EntityRef])
        case drop([EntityRef])

        var id: String {
            switch self {
            case let .deferTo(ids): "defer:" + ids.joined(separator: ",")
            case let .alreadyDone(ids): "done:" + ids.joined(separator: ",")
            case let .drop(ids): "drop:" + ids.joined(separator: ",")
            }
        }
    }
}

/// One row of the queue: the task, and why it needs a decision. A row the
/// core flags for a broken hard scheduling window says so first; the
/// lateness line follows only when the task is also late or stale.
struct TriageRow: View {
    let row: TriageRowItem

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(row.task.title)
            if row.hardViolation {
                Label(L10n.Triage.hardViolation, systemImage: "calendar.badge.exclamationmark")
                    .font(.caption)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("triage.hardViolation")
            }
            if row.lateness.state != .onTrack {
                Label(reason, systemImage: symbol)
                    .font(.caption)
                    .foregroundStyle(tint)
            }
        }
        .padding(.vertical, 2)
    }

    /// The core's reason, with the moment it began. An on-track row is in the
    /// queue only for its hard window and shows no lateness line, so the
    /// fallback is only for completeness.
    private var reason: String {
        let date = row.lateness.since.map {
            Date(timeIntervalSince1970: Double($0) / 1000).formatted(date: .abbreviated, time: .omitted)
        } ?? ""
        switch row.lateness.state {
        case .lateHard: return L10n.Triage.lateHard(date: date)
        case .lateSoft: return L10n.Triage.lateSoft(date: date)
        case .stale, .onTrack: return L10n.Triage.stale(date: date)
        }
    }

    private var symbol: String {
        switch row.lateness.state {
        case .lateHard: "exclamationmark.circle.fill"
        case .lateSoft: "exclamationmark.circle"
        case .stale, .onTrack: "clock"
        }
    }

    /// Colours the whole lateness line, its caption text as well as the
    /// glyph, so the quiet case is the palette's muted rather than the
    /// system's `.secondary`, which is under 4.5:1 in light.
    private var tint: AnyShapeStyle {
        switch row.lateness.state {
        case .lateHard: AnyShapeStyle(.red)
        case .lateSoft: AnyShapeStyle(.orange)
        case .stale, .onTrack: AnyShapeStyle(.muted)
        }
    }
}

/// A sheet that asks one question before an action is taken.
private struct PromptSheet<Field: View>: View {
    let title: String
    let confirm: String
    @ViewBuilder let field: () -> Field
    let onConfirm: () -> Void

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form { field() }
                .navigationTitle(title)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button(L10n.Action.cancel) { dismiss() }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button(confirm) {
                            onConfirm()
                            dismiss()
                        }
                        .accessibilityIdentifier("triage.confirm")
                    }
                }
        }
        .macSheetFrame(minWidth: 360, minHeight: 180)
    }
}

/// The queue as the shells present it: a sheet over whatever was on screen,
/// with its own title and a Done button, on both platforms.
struct TriageSheet: View {
    @Bindable var model: TriageModel
    let preferences: KeyboardPreferences

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            TriageView(model: model)
                .navigationTitle(L10n.Triage.title)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button(L10n.Action.done) { dismiss() }
                    }
                }
        }
        .macSheetFrame(minWidth: 520, minHeight: 460)
        .sheet(isPresented: $model.showsKeys) {
            CheatSheetView(preferences: preferences, screen: .triage) { model.showsKeys = false }
        }
        .onAppear { model.isPresented = true }
        .onDisappear {
            model.isPresented = false
            model.showsKeys = false
        }
    }
}
