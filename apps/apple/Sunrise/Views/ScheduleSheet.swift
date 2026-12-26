import SwiftUI

/// `S`: give the selection a day, and a time when it needs one.
struct ScheduleSheet: View {
    let tasks: [TaskItem]
    let list: TaskListModel

    /// What the sheet opens on, once the core's clock has been read for it.
    @State private var pick: SchedulePick?

    var body: some View {
        Group {
            if let pick {
                ScheduleForm(count: tasks.count, pick: pick) { date, hasTime in
                    await list.schedule(tasks, at: date, hasTime: hasTime)
                }
            } else {
                ProgressView().frame(minHeight: 360)
            }
        }
        .macSheetFrame(width: 412)
        .task { pick = await list.schedulePick(for: tasks) }
    }
}

private struct ScheduleForm: View {
    let count: Int
    let commit: (Date, _ hasTime: Bool) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var date: Date
    @State private var hasTime: Bool

    init(count: Int, pick: SchedulePick, commit: @escaping (Date, _ hasTime: Bool) async -> Void) {
        self.count = count
        self.commit = commit
        _date = State(initialValue: Date(timeIntervalSince1970: Double(pick.atMs) / 1000))
        _hasTime = State(initialValue: pick.hasTime)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(count == 1 ? L10n.Tasks.schedule : L10n.Tasks.scheduleMany(count: count))
                .font(.headline)
            DatePicker(
                L10n.Tasks.when,
                selection: $date,
                displayedComponents: hasTime ? [.date, .hourAndMinute] : [.date]
            )
            .datePickerStyle(.graphical)
            .labelsHidden()
            Toggle(L10n.Tasks.scheduleTime, isOn: $hasTime)
                .accessibilityIdentifier("schedule.time")
            HStack {
                Spacer()
                Button(L10n.Action.cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(L10n.Tasks.schedule) {
                    Task {
                        await commit(date, hasTime)
                        dismiss()
                    }
                }
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(16)
    }
}
