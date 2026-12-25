import SwiftUI

/// What the Schedule sheet opens on, and what was picked in it.
struct SchedulePick: Equatable {
    var date: Date
    /// Whether the plan has a time of day. Without one it is for the day,
    /// whatever time ``date`` happens to hold.
    var hasTime: Bool

    /// One task's own plan, so picking another day keeps the time it had, and
    /// an all-day plan stays one. A plan already behind starts from today. For
    /// several tasks, or one with no plan: today, no time.
    init(for tasks: [TaskItem], now: Date, calendar: Calendar = .current) {
        self.init(date: now, hasTime: false)
        guard tasks.count == 1, let plan = tasks[0].scheduledAt else { return }
        let ms = timeValueMs(value: plan, tz: calendar.timeZone.identifier)
        let planned = Date(timeIntervalSince1970: Double(ms) / 1000)
        switch plan {
        case .allDay, .unknown: hasTime = false
        case .instant, .zoned, .floating: hasTime = true
        }
        date = planned
        if planned < calendar.startOfDay(for: now) {
            let time = calendar.dateComponents([.hour, .minute], from: planned)
            date = calendar.date(
                bySettingHour: time.hour ?? 0, minute: time.minute ?? 0, second: 0, of: now
            ) ?? now
        }
    }

    private init(date: Date, hasTime: Bool) {
        self.date = date
        self.hasTime = hasTime
    }
}

/// `S`: give the selection a day, and a time when it needs one.
struct ScheduleSheet: View {
    let count: Int
    let commit: (SchedulePick) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var pick: SchedulePick

    init(tasks: [TaskItem], commit: @escaping (SchedulePick) async -> Void) {
        count = tasks.count
        self.commit = commit
        _pick = State(initialValue: SchedulePick(for: tasks, now: Date()))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(count == 1 ? L10n.Tasks.schedule : L10n.Tasks.scheduleMany(count: count))
                .font(.headline)
            DatePicker(
                L10n.Tasks.when,
                selection: $pick.date,
                displayedComponents: pick.hasTime ? [.date, .hourAndMinute] : [.date]
            )
            .datePickerStyle(.graphical)
            .labelsHidden()
            Toggle(L10n.Tasks.scheduleTime, isOn: $pick.hasTime)
                .accessibilityIdentifier("schedule.time")
            HStack {
                Spacer()
                Button(L10n.Action.cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(L10n.Tasks.schedule) {
                    Task {
                        await commit(pick)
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
