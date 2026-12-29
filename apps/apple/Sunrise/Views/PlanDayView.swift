import SwiftUI

/// "Plan My Day", or a selection spread over the coming days, as both shells
/// present it: the plan first, and Apply or Cancel.
///
/// The undated tasks are one button away and closed at first: beside the plan
/// in an inspector on the Mac, and in a sheet of their own on iPhone and iPad.
/// None is planned until it is added.
struct PlanDaySheet: View {
    let model: PlanDayModel
    /// What to spread, or empty for the day's plan.
    var spreading: [TaskItem] = []

    @State private var showsUndated = false
    @State private var timing: PlannedRow?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        NavigationStack {
            undatedPanel(plan)
                .navigationTitle(spreading.isEmpty ? L10n.PlanDay.title : L10n.PlanDay.spreadTitle)
                .toolbar { toolbar }
        }
        .macSheetFrame(minWidth: 560, minHeight: 480)
        .sheet(item: $timing) { row in
            PlanTimeSheet(row: row) { date in await model.pin(row.id, at: date) }
        }
        .task {
            await model.open(spreading: spreading)
            await model.follow()
        }
        .onDisappear { Task { await model.cancel() } }
    }

    private var plan: some View {
        VStack(spacing: 0) {
            if let message = model.errorMessage ?? model.note ?? refusal {
                Label(message, systemImage: "exclamationmark.triangle")
                    .font(.callout)
                    .foregroundStyle(.orange)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .accessibilityIdentifier("plan-day.note")
            }
            if isEmpty, model.paused.isEmpty {
                EmptyStateView(
                    title: L10n.PlanDay.emptyTitle,
                    systemImage: "calendar.badge.checkmark",
                    description: L10n.PlanDay.emptyMessage
                )
                .frame(maxHeight: .infinity)
            } else {
                rows
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("plan-day")
    }

    private var isEmpty: Bool { model.rows.isEmpty && model.day != nil }

    /// What time away sets aside, and the way to plan it all the same. It
    /// scrolls with the plan: a long name at the largest text size is taller
    /// than a phone.
    private var paused: some View {
        let (count, heading) = (model.paused.count, model.pausedHeading)
        // One over the other at the largest sizes, where side by side leaves
        // each a few letters.
        let layout = textSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 12))
        return layout {
            // Not a `Label`: a list wraps one's text back under its icon.
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Image(systemName: "suitcase").accessibilityHidden(true)
                Text(
                    model.takesPaused
                        ? L10n.PlanDay.pausedIn(count: count, heading: heading)
                        : L10n.PlanDay.pausedOut(count: count, heading: heading)
                )
            }
            .foregroundStyle(.muted)
            .frame(maxWidth: .infinity, alignment: .leading)
            Button(model.takesPaused ? L10n.PlanDay.leavePausedOut : L10n.PlanDay.includePaused) {
                Task { await model.takePaused(!model.takesPaused) }
            }
            .buttonStyle(.borderless)
            .accessibilityIdentifier("plan-day.paused")
        }
        .font(.callout)
    }

    /// Why a plan with something to write cannot be applied: a time the user
    /// chose is one its task cannot have.
    private var refusal: String? {
        model.diff?.committable == false ? L10n.PlanDay.refused : nil
    }

    private var rows: some View {
        List {
            if !model.paused.isEmpty { paused }
            if isEmpty {
                EmptyStateWords(
                    title: L10n.PlanDay.emptyTitle,
                    systemImage: "calendar.badge.checkmark",
                    description: L10n.PlanDay.emptyMessage
                )
                .frame(maxWidth: .infinity)
                .listRowSeparator(.hidden)
            }
            Section {
                ForEach(model.rows.filter { $0.startMs != nil }) { row($0) }
            } footer: {
                if model.diff?.truncated == true { Text(L10n.PlanDay.truncated) }
            }
            let left = model.rows.filter { $0.startMs == nil }
            if !left.isEmpty {
                Section(L10n.PlanDay.didNotFit) {
                    ForEach(left) { row($0) }
                }
            }
        }
        .listStyle(.inset)
    }

    private func row(_ row: PlannedRow) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            PlannedRowText(row: row, showsDay: model.isSpread)
            Spacer(minLength: 0)
            Menu(L10n.PlanDay.edit, systemImage: "ellipsis.circle") { actions(for: row) }
                .labelStyle(.iconOnly)
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel(L10n.PlanDay.editTask(title: row.item.task.title))
        }
        .contextMenu { actions(for: row) }
        .swipeActions(edge: .trailing) {
            Button(L10n.PlanDay.leaveOut) { Task { await model.remove(row.id) } }
        }
    }

    @ViewBuilder
    private func actions(for row: PlannedRow) -> some View {
        if !model.isSpread {
            Button(L10n.PlanDay.setTime, systemImage: "clock") { timing = row }
            if row.isPinned {
                Button(L10n.PlanDay.clearTime, systemImage: "wand.and.stars") {
                    Task { await model.unpin(row.id) }
                }
            }
        }
        Button(L10n.PlanDay.leaveOut, systemImage: "minus.circle") {
            Task { await model.remove(row.id) }
        }
    }

    @ToolbarContentBuilder
    private var toolbar: some ToolbarContent {
        ToolbarItem(placement: .cancellationAction) {
            Button(L10n.Action.cancel) { dismiss() }
        }
        if spreading.isEmpty {
            ToolbarItem(placement: .automatic) {
                Toggle(L10n.PlanDay.undated, systemImage: "tray", isOn: $showsUndated)
                    .help(L10n.PlanDay.undatedHelp)
                    .accessibilityIdentifier("plan-day.undated")
            }
        }
        ToolbarItem(placement: .confirmationAction) {
            Button(L10n.PlanDay.apply) {
                Task { if await model.apply() { dismiss() } }
            }
            .disabled(!model.canApply)
            .disabledUnlessEditable(.task)
            .accessibilityIdentifier("plan-day.apply")
        }
    }

    @ViewBuilder
    private func undatedPanel(_ content: some View) -> some View {
        #if os(macOS)
        content.inspector(isPresented: $showsUndated) {
            UndatedTasksView(model: model)
                .inspectorColumnWidth(min: 220, ideal: 260, max: 360)
        }
        #else
        content.sheet(isPresented: $showsUndated) {
            NavigationStack {
                UndatedTasksView(model: model)
                    .navigationTitle(L10n.PlanDay.undated)
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) {
                            Button(L10n.Action.done) { showsUndated = false }
                        }
                    }
            }
            .presentationDetents([.medium, .large])
            .presentationDragIndicator(.visible)
        }
        #endif
    }
}

/// What a row of the plan says: when, what, and why it is there.
private struct PlannedRowText: View {
    let row: PlannedRow
    let showsDay: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(row.item.task.title)
            switch row.place {
            case let .at(start, end):
                Label(time(start, end), systemImage: row.isPinned ? "pin" : "clock")
                    .font(.callout.monospacedDigit())
            case let .none(reason):
                Label(reason, systemImage: "calendar.badge.exclamationmark")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }
            if let why = row.item.why {
                Text(why.heading).font(.caption).foregroundStyle(.muted)
            }
            if !row.item.places.isEmpty {
                Label(row.item.places.formatted(.list(type: .or)), systemImage: "mappin.and.ellipse")
                    .font(.caption)
                    .foregroundStyle(.muted)
            }
            if row.breaksALimit {
                Label(L10n.PlanDay.breaksALimit, systemImage: "exclamationmark.circle")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }

    private func time(_ start: Int64, _ end: Int64) -> String {
        let from = Date(timeIntervalSince1970: Double(start) / 1000)
        let to = Date(timeIntervalSince1970: Double(end) / 1000)
        let span = (from..<max(from, to)).formatted(.interval.hour().minute())
        guard showsDay else { return span }
        return "\(from.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated))), \(span)"
    }
}

/// The open tasks with no date, each with a button that puts it in the plan.
private struct UndatedTasksView: View {
    let model: PlanDayModel

    var body: some View {
        Group {
            if model.undated.isEmpty {
                EmptyStateView(
                    title: L10n.PlanDay.undatedEmpty,
                    systemImage: "tray",
                    description: L10n.PlanDay.undatedHelp
                )
            } else {
                List(model.undated, id: \.task.id) { item in
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.task.title)
                            if !item.places.isEmpty {
                                Text(item.places.formatted(.list(type: .or)))
                                    .font(.caption)
                                    .foregroundStyle(.muted)
                            }
                        }
                        Spacer(minLength: 0)
                        Button(L10n.PlanDay.add, systemImage: "plus.circle") {
                            Task { await model.add(item.task.id) }
                        }
                        .labelStyle(.iconOnly)
                        .buttonStyle(.borderless)
                        .accessibilityLabel(L10n.PlanDay.addTask(title: item.task.title))
                    }
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(L10n.PlanDay.undated)
        .accessibilityIdentifier("plan-day.undated-tasks")
    }
}

/// The time of day the user gives one task of the plan.
private struct PlanTimeSheet: View {
    let row: PlannedRow
    let commit: (Date) async -> Void

    @State private var time: Date
    @Environment(\.dismiss) private var dismiss

    init(row: PlannedRow, commit: @escaping (Date) async -> Void) {
        self.row = row
        self.commit = commit
        let start = row.startMs.map { Date(timeIntervalSince1970: Double($0) / 1000) }
        _time = State(initialValue: start ?? Date())
    }

    var body: some View {
        NavigationStack {
            Form {
                DatePicker(row.item.task.title, selection: $time, displayedComponents: .hourAndMinute)
            }
            .navigationTitle(L10n.PlanDay.setTimeTitle)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.Action.cancel) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L10n.PlanDay.setTimeConfirm) {
                        Task { await commit(time) }
                        dismiss()
                    }
                }
            }
        }
        .macSheetFrame(minWidth: 340, minHeight: 160)
        #if os(iOS)
        .presentationDetents([.medium])
        #endif
    }
}
