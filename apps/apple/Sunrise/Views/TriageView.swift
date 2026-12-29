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

    @Environment(\.keymap) private var keymap
    @Environment(\.editGate) private var gate
    /// Whether the queue has the keyboard. It is given it as the sheet opens
    /// and again after a question, so the first key pressed is an answer.
    @FocusState private var focused: String?
    @State private var holders = KeyboardHolders()

    private var held: HeldFocus { HeldFocus(focus: $focused, holders: holders) }
    private static let place = "triage.queue"

    var body: some View {
        VStack(spacing: 0) {
            header
            if let errorMessage = model.errorMessage {
                NoteBanner(text: errorMessage) { model.dismissError() }
            }
            if let note = model.note {
                NoteBanner(text: note) { model.dismissNote() }
                    .accessibilityElement(children: .contain)
                    .accessibilityIdentifier("triage.note")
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
        .sheet(item: $model.prompt) { promptSheet($0) }
        .modifier(SymbolKeyCommands(
            scopes: [.triage, .window], isLive: model.prompt == nil && !model.showsKeys,
            perform: { _ = run($0) }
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
        .task(id: model.prompt == nil && !model.showsKeys) {
            guard model.prompt == nil, !model.showsKeys else { return }
            // Refused until the sheet has settled, and nothing says when.
            for _ in 0..<20 where held.place == nil && !Task.isCancelled {
                held.give(to: Self.place)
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
        .canHold(held, as: Self.place)
        #if os(iOS)
        .focusEffectDisabled()
        #endif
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
        let title = inMenu ? keymap.rowTitle(action.title, for: action.command) : action.title
        let role: ButtonRole? = action.command.isDestructive ? .destructive : nil
        return Button(title, systemImage: action.symbol, role: role) {
            model.take(action, on: ids)
        }
        .help(keymap.help(action.help, for: action.command))
        .accessibilityIdentifier("triage.\(action.rawValue)")
        .disabledUnlessEditable(.task)
        .disabled(action == .never && !model.canExempt(ids))
    }

    private func run(_ command: AppAction) -> Bool {
        model.run(command, canEdit: gate?.allows(.task) ?? true)
    }

    @ViewBuilder
    private func promptSheet(_ prompt: Prompt) -> some View {
        switch prompt {
        case let .deferTo(ids):
            PromptSheet(title: L10n.Triage.deferTitle(count: ids.count), confirm: L10n.Triage.deferConfirm) {
                DatePicker(
                    L10n.Triage.deferDate,
                    selection: $model.deferDate,
                    in: model.now...,
                    displayedComponents: model.deferHasTime ? [.date, .hourAndMinute] : [.date]
                )
                Toggle(L10n.Tasks.scheduleTime, isOn: $model.deferHasTime)
            } onConfirm: {
                let (date, hasTime) = (model.deferDate, model.deferHasTime)
                Task { await model.deferTo(ids, date: date, hasTime: hasTime) }
            }
        case let .alreadyDone(ids):
            PromptSheet(title: L10n.Triage.doneTitle, confirm: L10n.Triage.doneConfirm) {
                DatePicker(
                    L10n.Triage.doneAt,
                    selection: $model.doneAt,
                    in: ...model.now,
                    displayedComponents: [.date, .hourAndMinute]
                )
            } onConfirm: {
                let date = model.doneAt
                Task { await model.markDone(ids, at: date) }
            }
        case let .drop(ids):
            PromptSheet(title: L10n.Triage.dropTitle(count: ids.count), confirm: L10n.Triage.dropConfirm) {
                TextField(L10n.Triage.dropReason, text: $model.reason, axis: .vertical)
                    .lineLimit(1...4)
            } onConfirm: {
                let text = model.reason
                Task { await model.drop(ids, reason: text) }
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
        .onDisappear { model.close() }
    }
}
