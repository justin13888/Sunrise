import SwiftUI

/// `S`: give the selection a day, and a time when it needs one.
struct ScheduleSheet: View {
    let count: Int
    let commit: (Date, _ hasTime: Bool) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var date: Date
    @State private var hasTime: Bool

    init(tasks: [TaskItem], now: UInt64, commit: @escaping (Date, _ hasTime: Bool) async -> Void) {
        count = tasks.count
        self.commit = commit
        let pick = try? schedulePick(tasks: tasks, nowMs: now, tz: TimeZone.current.identifier)
        let ms = pick?.atMs ?? Int64(clamping: now)
        _date = State(initialValue: Date(timeIntervalSince1970: Double(ms) / 1000))
        _hasTime = State(initialValue: pick?.hasTime ?? false)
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
        .frame(width: 380)
    }
}
