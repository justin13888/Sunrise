import SwiftUI

/// Settings → Day schedule: the weekday defaults, the day-of-month defaults
/// and the dates with hours of their own (`docs/02-domain/day-schedule.md`).
///
/// Every control writes one entry at once, so there is no Save: the entry is
/// a vault preference of its own, and a screen that batched its edits would
/// overwrite whatever another device changed in the meantime.
struct DayScheduleSections: View {
    let model: DayScheduleModel

    @State private var adding: DateHoursEdit?

    var body: some View {
        Section(L10n.DaySchedule.title) {
            ForEach(DayScheduleModel.weekdays, id: \.self) { day in
                weekdayRow(day)
            }
            // A write the core refuses (wake == sleep) snaps the picker back,
            // so say why here: the window's banner sits behind this sheet.
            if let error = model.errorMessage {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("day-schedule.error")
            }
            Text(L10n.DaySchedule.caption)
                .font(.caption)
                .foregroundStyle(.muted)
            Text(L10n.DaySchedule.sleepCaption)
                .font(.caption)
                .foregroundStyle(.muted)
        }
        Section(L10n.DaySchedule.monthDays) {
            ForEach(model.schedule.monthDay, id: \.day) { entry in
                DayWindowRow(
                    window: entry.window,
                    save: { await model.set(.monthDay(day: entry.day), window: $0) },
                    remove: { await model.clear(.monthDay(day: entry.day)) },
                    title: { Text(Self.monthDayTitle(entry.day)) }
                )
            }
            addMonthDayMenu
            Text(L10n.DaySchedule.monthDaysCaption)
                .font(.caption)
                .foregroundStyle(.muted)
        }
        Section(L10n.DaySchedule.dates) {
            ForEach(model.comingDates, id: \.date) { entry in
                DateHoursRow(entry: entry, schedule: model)
            }
            // The sheet hangs on this one row: on the section it would be
            // presented once for every row in it.
            Button(L10n.DaySchedule.addDate) { adding = model.newDate() }
                .accessibilityIdentifier("day-schedule.add-date")
                .dateHoursSheet($adding, schedule: model)
            Text(L10n.DaySchedule.datesCaption)
                .font(.caption)
                .foregroundStyle(.muted)
        }
    }

    /// A weekday: a switch, and its two times once it is on. Off clears the
    /// entry, which is "no default for this weekday", not a window of zero.
    @ViewBuilder
    private func weekdayRow(_ day: Weekday) -> some View {
        let window = model.window(for: day)
        let isOn = Binding(
            get: { window != nil },
            set: { on in
                Task {
                    if on {
                        await model.set(.weekday(day: day), window: DayScheduleModel.defaultWindow)
                    } else {
                        await model.clear(.weekday(day: day))
                    }
                }
            }
        )
        let toggle = Toggle(day.name, isOn: isOn)
            .accessibilityIdentifier("day-schedule.\(day.calendarWeekday)")
        if let window {
            DayWindowRow(
                window: window,
                save: { await model.set(.weekday(day: day), window: $0) },
                title: { toggle }
            )
        } else {
            toggle
        }
    }

    private var addMonthDayMenu: some View {
        let taken = Set(model.schedule.monthDay.map(\.day))
        return Menu(L10n.DaySchedule.addMonthDay) {
            ForEach(DayScheduleModel.monthDays.filter { !taken.contains($0) }, id: \.self) { day in
                Button(Self.monthDayTitle(day)) {
                    Task { await model.set(.monthDay(day: day), window: DayScheduleModel.defaultWindow) }
                }
            }
        }
        .disabled(taken.count == DayScheduleModel.monthDays.count)
    }

    static func monthDayTitle(_ day: Int8) -> String {
        day == -1 ? L10n.DaySchedule.lastDay : L10n.DaySchedule.monthDay(day: String(day))
    }
}

/// A date with its own hours, and the calendar menu's choices for it.
struct DateHoursRow: View {
    let entry: DateOverrideItem
    let schedule: DayScheduleModel

    @State private var editing: DateHoursEdit?

    var body: some View {
        let title = DayScheduleModel.dateTitle(entry.date)
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(DateHoursActions.state(entry)).font(.callout).foregroundStyle(.muted)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("day-schedule.date.\(entry.date)")
            Spacer()
            Menu(L10n.Calendar.editEllipsis, systemImage: "ellipsis.circle") {
                DateHoursActions(date: entry.date, title: title, schedule: schedule, editing: $editing)
            }
            .labelStyle(.iconOnly)
            .menuStyle(.button)
            .buttonStyle(.borderless)
            .fixedSize()
        }
        .dateHoursSheet($editing, schedule: schedule)
    }
}

/// An entry's title with its wake and sleep pickers: on one line on the Mac,
/// and on a line of their own under it on iOS, where a phone has no width for
/// both.
struct DayWindowRow<Title: View>: View {
    let window: DayWindowItem
    let save: (DayWindowItem) async -> Void
    /// Removes the entry; without it the row has no button, its switch being
    /// what clears it.
    var remove: (() async -> Void)?
    @ViewBuilder let title: Title

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        #if os(macOS)
        HStack {
            title.fixedSize()
            Spacer()
            wake
            sleep
            removeButton
        }
        #else
        HStack {
            title
            if remove != nil { Spacer() }
            removeButton
        }
        .listRowSeparator(.hidden, edges: .bottom)
        // One layout whose axis changes, not two views, so the accessibility
        // audit follows the text as it grows (#1438).
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading))
            : AnyLayout(HStackLayout())
        layout {
            HStack {
                Text(L10n.DaySchedule.wake).foregroundStyle(.muted).accessibilityHidden(true)
                wake
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack {
                Text(L10n.DaySchedule.sleep).foregroundStyle(.muted).accessibilityHidden(true)
                sleep
            }
        }
        .labelsHidden()
        #endif
    }

    @ViewBuilder
    private var removeButton: some View {
        if let remove {
            Button(L10n.Action.remove, systemImage: "minus.circle") { Task { await remove() } }
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
        }
    }

    private var wake: some View {
        ClockPicker(label: L10n.DaySchedule.wake, minutes: DayScheduleModel.minutes(window.wake)) {
            await save(DayWindowItem(wake: DayScheduleModel.civilTime($0), sleep: window.sleep))
        }
        .accessibilityIdentifier("day-schedule.wake")
    }

    private var sleep: some View {
        ClockPicker(label: L10n.DaySchedule.sleep, minutes: DayScheduleModel.minutes(window.sleep)) {
            await save(DayWindowItem(wake: window.wake, sleep: DayScheduleModel.civilTime($0)))
        }
        .accessibilityIdentifier("day-schedule.sleep")
    }
}

/// One clock time, every quarter hour, in the user's own clock format.
struct ClockPicker: View {
    let label: String
    let minutes: Int
    let save: (Int) async -> Void

    var body: some View {
        Picker(
            label,
            selection: Binding(get: { minutes }, set: { new in Task { await save(new) } })
        ) {
            ForEach(DayScheduleModel.clockChoices(including: minutes), id: \.self) {
                Text(NotificationPreferences.clockLabel(minutesPastMidnight: $0)).tag($0)
            }
        }
        .fixedSize()
    }
}

/// The calendar's per-date override: for each day on the grid, give it its
/// own hours, give it none, or send it back to its usual schedule.
///
/// Keyed by the column's civil date, because a calendar column is a civil
/// date (`day-schedule.md` §In the tree: the grid stays civil).
struct DateOverrideMenu: View {
    let schedule: DayScheduleModel
    let calendar: CalendarModel

    @State private var editing: DateHoursEdit?

    var body: some View {
        Menu(L10n.DaySchedule.title, systemImage: "bed.double") {
            if calendar.span.dayCount == 1 {
                items(dayOffset: 0)
            } else {
                ForEach(0..<calendar.span.dayCount, id: \.self) { offset in
                    Menu(dayTitle(offset)) { items(dayOffset: offset) }
                }
            }
        }
        .accessibilityIdentifier("day-schedule.dates")
        .dateHoursSheet($editing, schedule: schedule)
    }

    private func items(dayOffset: Int) -> some View {
        DateHoursActions(
            date: civilDate(dayOffset),
            title: dayTitle(dayOffset),
            schedule: schedule,
            editing: $editing
        )
    }

    private func civilDate(_ offset: Int) -> CivilDate {
        DayScheduleModel.civilDate(ms: calendar.dayStartMs(offset: offset), timeZone: calendar.timeZone)
    }

    private func dayTitle(_ offset: Int) -> String {
        DayScheduleModel.dateTitle(civilDate(offset))
    }
}

/// What can be done to one date's hours, under what they are now: the items
/// of the calendar's menu, and of a date's in Settings.
struct DateHoursActions: View {
    let date: CivilDate
    let title: String
    let schedule: DayScheduleModel
    @Binding var editing: DateHoursEdit?

    var body: some View {
        let current = schedule.dateOverride(on: date)
        Text(Self.state(current))
        Button(L10n.DaySchedule.dateHours) {
            editing = DateHoursEdit(
                date: date,
                title: title,
                window: current?.window ?? DayScheduleModel.defaultWindow
            )
        }
        Button(L10n.DaySchedule.dateNone) {
            Task { await schedule.set(.date(date: date), window: nil) }
        }
        if current != nil {
            Button(L10n.DaySchedule.dateClear) {
                Task { await schedule.clear(.date(date: date)) }
            }
        }
    }

    static func state(_ current: DateOverrideItem?) -> String {
        guard let current else { return L10n.DaySchedule.dateUsual }
        guard let window = current.window else { return L10n.DaySchedule.dateNoSchedule }
        return L10n.DaySchedule.dateWindow(
            wake: DayScheduleModel.clockLabel(window.wake),
            sleep: DayScheduleModel.clockLabel(window.sleep)
        )
    }
}

extension View {
    /// The sheet that writes `edit`'s date its own hours.
    func dateHoursSheet(_ edit: Binding<DateHoursEdit?>, schedule: DayScheduleModel) -> some View {
        sheet(item: edit) { item in
            DateHoursSheet(edit: item, schedule: schedule)
        }
    }
}

/// Wake and sleep for one date, written on Save.
///
/// It shows what the date has now, hours or "No schedule", and again when
/// another date is chosen, so Save changes only what was in front of the user
/// (``DayScheduleModel/save(_:on:seen:)``).
struct DateHoursSheet: View {
    let edit: DateHoursEdit
    let schedule: DayScheduleModel

    @Environment(\.dismiss) private var dismiss
    @State private var day = Date()
    @State private var wake = 0
    @State private var sleep = 0
    @State private var hasHours = true
    /// The date's own entry as the sheet last showed it.
    @State private var seen: DateOverrideItem?

    var body: some View {
        #if os(macOS)
        form.macSheetFrame(width: 380)
        #else
        // A sheet's buttons are a navigation bar's here, and the calendar is
        // worth keeping in sight above it.
        NavigationStack {
            form
                .navigationTitle(L10n.DaySchedule.title)
                .navigationBarTitleDisplayMode(.inline)
        }
        .presentationDetents([.medium, .large])
        #endif
    }

    private var form: some View {
        Form {
            Section(edit.picksDate ? "" : L10n.DaySchedule.dateSheetTitle(date: edit.title)) {
                if edit.picksDate {
                    DatePicker(
                        L10n.DaySchedule.date, selection: $day, in: Date()..., displayedComponents: .date
                    )
                }
                LabeledContent(L10n.DaySchedule.dateNow, value: DateHoursActions.state(current))
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("day-schedule.date-now")
                Toggle(L10n.DaySchedule.dateHasHours, isOn: $hasHours)
                    .accessibilityIdentifier("day-schedule.date-has-hours")
                if hasHours {
                    Picker(L10n.DaySchedule.wake, selection: $wake) { choices(including: wake) }
                    Picker(L10n.DaySchedule.sleep, selection: $sleep) { choices(including: sleep) }
                    Text(L10n.DaySchedule.sleepCaption)
                        .font(.caption)
                        .foregroundStyle(.muted)
                }
            }
        }
        .formStyle(.grouped)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button(L10n.Action.cancel) { dismiss() }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button(L10n.Action.save) {
                    Task {
                        let window = DayWindowItem(
                            wake: DayScheduleModel.civilTime(wake),
                            sleep: DayScheduleModel.civilTime(sleep)
                        )
                        if await schedule.save(hasHours ? window : nil, on: date, seen: seen) {
                            dismiss()
                        } else {
                            show(current)
                        }
                    }
                }
            }
        }
        .onAppear {
            day = DayScheduleModel.day(of: edit.date) ?? Date()
            show(current)
            if !edit.picksDate { show(hours: edit.window) }
        }
        // Another date, or this one set by another device.
        .onChange(of: current) { _, now in
            if now != seen { show(now) }
        }
    }

    /// What the chosen date has of its own now.
    private var current: DateOverrideItem? { schedule.dateOverride(on: date) }

    /// Start from `entry`: its hours, its having none, or for a date that
    /// follows its usual schedule, a new entry's.
    private func show(_ entry: DateOverrideItem?) {
        seen = entry
        show(hours: entry == nil ? DayScheduleModel.defaultWindow : entry?.window)
    }

    private func show(hours window: DayWindowItem?) {
        hasHours = window != nil
        guard let window else { return }
        wake = DayScheduleModel.minutes(window.wake)
        sleep = DayScheduleModel.minutes(window.sleep)
    }

    private var date: CivilDate {
        guard edit.picksDate else { return edit.date }
        return DayScheduleModel.civilDate(
            ms: Int64(day.timeIntervalSince1970 * 1000), timeZone: TimeZone.current.identifier
        )
    }

    private func choices(including current: Int) -> some View {
        ForEach(DayScheduleModel.clockChoices(including: current), id: \.self) {
            Text(NotificationPreferences.clockLabel(minutesPastMidnight: $0)).tag($0)
        }
    }
}
