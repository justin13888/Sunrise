import SwiftUI

/// "While you were away": what was missed, what came due and what was captured
/// while time away ran. A task opens where it lives.
struct AwaySummaryView: View {
    let model: ShiftModel
    let shift: ShiftItem
    let reveal: (EntityRef) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var report: AwayReport?
    @State private var failed = false

    var body: some View {
        List {
            Section {
                Text(L10n.TimeAway.summaryWindow(
                    name: shift.name, start: day(shift.startsAt), end: day(shift.endsAt ?? shift.startsAt)
                ))
                .foregroundStyle(.muted)
                if failed { Text(L10n.TimeAway.summaryFailed) }
                if report?.isEmpty == true { Text(L10n.TimeAway.summaryEmpty) }
            }
            if let report {
                if !report.missed.isEmpty {
                    Section(L10n.TimeAway.missed) {
                        ForEach(report.missed) { missed in
                            VStack(alignment: .leading, spacing: 2) {
                                Text(missed.title)
                                Text(moment(missed.at)).font(.caption).foregroundStyle(.muted)
                            }
                            .accessibilityElement(children: .combine)
                        }
                    }
                }
                tasks(L10n.TimeAway.deadlinesPassed, report.deadlines)
                tasks(L10n.TimeAway.captured, report.captured)
            }
        }
        .macSheetFrame(width: 440, height: 420)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button(L10n.Action.done) { dismiss() }
                    .keyboardShortcut(.defaultAction)
                    .accessibilityIdentifier("time-away.summary.done")
            }
        }
        .sheetTitle(L10n.TimeAway.summaryTitle)
        .task(id: shift.id) {
            report = await model.summary(of: shift)
            failed = report == nil
        }
    }

    @ViewBuilder
    private func tasks(_ title: String, _ tasks: [TaskItem]) -> some View {
        if !tasks.isEmpty {
            Section(title) {
                ForEach(tasks, id: \.id) { task in
                    Button {
                        reveal(task.id)
                        dismiss()
                    } label: {
                        Text(task.title)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }

    private func day(_ at: Timestamp) -> String {
        ShiftForm.date(at).formatted(date: .abbreviated, time: .omitted)
    }

    private func moment(_ at: Timestamp) -> String {
        ShiftForm.date(at).formatted(date: .abbreviated, time: .shortened)
    }
}
