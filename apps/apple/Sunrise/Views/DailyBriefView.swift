import SwiftUI

/// The shared body of the two daily briefs.
///
/// The morning summary and the end-of-day plan are different reports asking
/// different questions, but on screen they are the same object: a headline, a
/// stack of sections, and rows that can be acted on without leaving. Writing
/// that twice would be two places for "Snooze until tomorrow" to mean
/// different things — the failure `TaskRows` was already split out to avoid.
struct DailyBriefBody: View {
    let sections: [BriefSection]
    let headline: String
    let subtitle: String
    let symbol: String
    let errorMessage: String?
    let bridge: CoreBridge
    /// The facts a row's facets are built from. Passed as values rather than
    /// as a closure back into the model, so the whole strip is resolved once
    /// per refresh and two rows cannot disagree about what "today" is.
    let nowMs: UInt64
    let timeZone: String
    let names: NameBook
    /// What the rows show that is not in their tasks.
    let marks: RowMarks
    let complete: (TaskItem) async -> Void
    let snooze: (TaskItem, SnoozeSpan) async -> Void
    let apply: (TaskEdit, TaskItem) async -> Bool
    let remove: (TaskItem) async -> Void

    @State private var editing: TaskItem?

    var body: some View {
        VStack(spacing: 0) {
            header
            if let errorMessage {
                Label(errorMessage, systemImage: "exclamationmark.triangle")
                    .font(.callout)
                    .foregroundStyle(.orange)
                    .padding(.horizontal, 12)
                    .padding(.bottom, 6)
            }
            Divider()
            List {
                ForEach(sections) { section in
                    Section("\(section.title) (\(section.count))") {
                        if section.tasks.isEmpty {
                            Text(section.emptyMessage)
                                .font(.callout)
                                .foregroundStyle(.muted)
                        } else {
                            ForEach(section.tasks, id: \.id) { row($0) }
                        }
                    }
                }
            }
            .listStyle(.inset)
        }
        .sheet(item: $editing) { task in
            TaskEditorView(
                task: task,
                bridge: bridge,
                apply: apply,
                delete: { await remove(task) }
            )
        }
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: symbol)
                .font(.title2)
                .foregroundStyle(.tint)
            VStack(alignment: .leading, spacing: 2) {
                Text(headline).font(.headline)
                Text(subtitle).font(.caption).foregroundStyle(.muted)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func row(_ task: TaskItem) -> some View {
        TaskRowView(
            facets: DailyBrief.facets(
                for: task, nowMs: nowMs, timeZone: timeZone, names: names,
                marks: marks
            ),
            complete: { await complete(task) }
        )
        // A brief's list selects nothing, so a double-click here delays no
        // single click, as it did on the selectable task lists.
        .onTapGesture(count: 2) { editing = task }
        .contextMenu {
            Button(L10n.Brief.complete) { Task { await complete(task) } }
                .disabledUnlessEditable(.task)
            Button(L10n.Brief.editEllipsis) { editing = task }
            Divider()
            // The spans are the domain's, not this file's — see `SnoozeSpan`
            // and `snooze_time_value`. "Tomorrow" is a date, and the two nights
            // a year when it is not 24 hours away are the reason.
            ForEach(SnoozeSpan.offered, id: \.self) { span in
                Button(span.buttonTitle) { Task { await snooze(task, span) } }
                    .disabledUnlessEditable(.task)
            }
        }
        .swipeActions(edge: .trailing) {
            Button(L10n.Brief.tomorrow) { Task { await snooze(task, .tomorrow) } }
                .tint(.orange)
                .disabledUnlessEditable(.task)
        }
    }
}

/// The morning summary — what closed yesterday, and what needs a decision now.
///
/// One of the two views `docs/08-features/notifications.md` calls "the
/// dedicated views issue #9 asks a notification to open into". Reachable three
/// ways: the sidebar, ⌘⌥M, and `sunrise://morning` — which is what the body of
/// a morning notification carries.
struct MorningSummaryView: View {
    let model: MorningSummaryModel
    let planMyDay: () -> Void
    @Environment(\.keymap) private var keymap

    var body: some View {
        DailyBriefBody(
            sections: model.sections,
            headline: model.headline,
            subtitle: L10n.Brief.morningSubtitle,
            symbol: "sunrise",
            errorMessage: model.errorMessage,
            bridge: model.bridge,
            nowMs: model.nowMs,
            timeZone: model.timeZone,
            names: model.names,
            marks: model.marks,
            complete: { await model.complete($0) },
            snooze: { await model.snooze($0, $1) },
            apply: { await model.apply($0, to: $1) },
            remove: { await model.delete($0) }
        )
        .navigationTitle(L10n.Brief.morningTitle)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button(AppAction.planMyDay.title, systemImage: AppAction.planMyDay.symbol, action: planMyDay)
                    .help(keymap.help(AppAction.planMyDay.title, for: .planMyDay))
                    .disabledUnlessEditable(.task)
                    .accessibilityIdentifier("brief.plan-my-day")
            }
        }
        .accessibilityIdentifier("brief.morning")
        .task { await model.refresh() }
        .task { await model.follow() }
    }
}

/// The end-of-day plan — what today did not finish, and where it goes.
///
/// The other of the two, behind `sunrise://evening` and ⌘⌥E.
struct EndOfDayPlanView: View {
    let model: EndOfDayPlanModel

    @State private var confirmingMove = false

    var body: some View {
        DailyBriefBody(
            sections: model.sections,
            headline: model.headline,
            subtitle: L10n.Brief.eveningSubtitle,
            symbol: "moon.stars",
            errorMessage: model.errorMessage,
            bridge: model.bridge,
            nowMs: model.nowMs,
            timeZone: model.timeZone,
            names: model.names,
            marks: model.marks,
            complete: { await model.complete($0) },
            snooze: { await model.snooze($0, $1) },
            apply: { await model.apply($0, to: $1) },
            remove: { await model.delete($0) }
        )
        .navigationTitle(L10n.Brief.eveningTitle)
        .toolbar {
            ToolbarItem {
                Button(L10n.Brief.moveToday, systemImage: "arrow.uturn.right") {
                    confirmingMove = true
                }
                .disabled(model.plan?.stillOpen.isEmpty ?? true)
                .disabledUnlessEditable(.task)
            }
        }
        .confirmationDialog(
            L10n.Brief.moveConfirm(count: model.plan?.stillOpen.count ?? 0),
            isPresented: $confirmingMove,
            titleVisibility: .visible
        ) {
            Button(L10n.Brief.moveThem) {
                Task { await model.moveEverythingToTomorrow() }
            }
        } message: {
            // Each one counts as a deferral, and the row says so from the
            // second time — which is the pattern worth seeing, and the reason
            // this asks first rather than making it a one-click habit.
            Text(L10n.Brief.moveMessage)
        }
        .task { await model.refresh() }
        .task { await model.follow() }
    }
}
