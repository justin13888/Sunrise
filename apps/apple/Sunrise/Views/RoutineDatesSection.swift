import SwiftUI

/// When a routine runs: from which day, at a time or all day, where that time
/// is, and until which day.
struct RoutineDatesSection: View {
    @Binding var dates: RoutineDates

    var body: some View {
        Section(L10n.RoutineEditor.when) {
            Toggle(L10n.RoutineEditor.allDay, isOn: $dates.values.allDay)
                .accessibilityIdentifier("routine.all-day")
            DatePicker(
                L10n.RoutineEditor.starts,
                selection: $dates.values.starts,
                displayedComponents: dates.values.allDay ? [.date] : [.date, .hourAndMinute]
            )
            if !dates.values.allDay {
                Picker(L10n.RoutineEditor.timezone, selection: $dates.values.zone) {
                    Text(L10n.RoutineEditor.floating).tag(nil as String?)
                    ForEach(Self.zones, id: \.self) { Text($0).tag($0 as String?) }
                }
                .accessibilityIdentifier("routine.zone")
            }
            Toggle(L10n.RoutineEditor.stopsOnDate, isOn: $dates.values.hasEnd)
            if dates.values.hasEnd {
                DatePicker(
                    L10n.RoutineEditor.until,
                    selection: $dates.values.ends,
                    displayedComponents: [.date]
                )
                caption
            }
        }
    }

    @ViewBuilder
    private var caption: some View {
        if !dates.endsInOrder {
            Label(L10n.RoutineEditor.endBeforeStart, systemImage: "exclamationmark.triangle")
                .font(.caption)
                .foregroundStyle(.orange)
        } else if dates.keepsEndTime, let end = dates.endTime {
            Text(L10n.RoutineEditor.untilTime(time: end.formatted(date: .omitted, time: .shortened)))
                .font(.caption)
                .foregroundStyle(.formMuted)
        } else {
            Text(L10n.RoutineEditor.untilCaption)
                .font(.caption)
                .foregroundStyle(.formMuted)
        }
    }

    /// The device's zone first, then the rest. A pinned routine is nearly
    /// always in the zone of the person setting it up, and scrolling six
    /// hundred names to find that one is not a feature.
    private static let zones: [String] = {
        let current = TimeZone.current.identifier
        let rest = TimeZone.knownTimeZoneIdentifiers.filter { $0 != current }.sorted()
        return [current] + rest
    }()
}

/// How long after its day each task a routine makes is aimed at, and must be
/// done.
struct RoutineDeadlinesSection: View {
    @Binding var dates: RoutineDates

    var body: some View {
        Section(L10n.RoutineEditor.deadlines) {
            OffsetFields(
                title: L10n.TaskEditor.hasTarget,
                caption: L10n.TaskEditor.targetCaption,
                early: dates.isEarly(dates.values.target) ? dates.values.starts : nil,
                offset: $dates.values.target
            )
            OffsetFields(
                title: L10n.TaskEditor.hasDeadline,
                caption: L10n.TaskEditor.deadlineCaption,
                early: dates.isEarly(dates.values.deadline) ? dates.values.starts : nil,
                offset: $dates.values.deadline
            )
        }
    }
}

/// One deadline counted from the occurrence: a switch, the days, and a time.
private struct OffsetFields: View {
    let title: String
    let caption: String
    /// When each task starts, if this is before it.
    let early: Date?
    @Binding var offset: RoutineDates.Offset

    var body: some View {
        Toggle(isOn: $offset.isOn) {
            Text(title)
            Text(caption).font(.caption).foregroundStyle(.formMuted)
        }
        if offset.isOn {
            Stepper(value: $offset.days, in: 0...366) {
                Text(offset.days == 0
                    ? L10n.RoutineEditor.sameDay
                    : L10n.RoutineEditor.daysLater(count: offset.days))
            }
            .accessibilityLabel(L10n.RoutineEditor.offsetDays(name: title))
            .accessibilityValue(offset.days == 0
                ? L10n.RoutineEditor.sameDay
                : L10n.RoutineEditor.daysLater(count: offset.days))
            Toggle(L10n.TaskEditor.targetTime, isOn: $offset.hasTime)
                .accessibilityLabel(L10n.RoutineEditor.offsetTime(name: title))
            if offset.hasTime {
                DatePicker(
                    L10n.RoutineEditor.offsetBy,
                    selection: $offset.time,
                    displayedComponents: [.hourAndMinute]
                )
            }
            if let early {
                Label(
                    L10n.RoutineEditor.earlyDeadline(
                        time: early.formatted(date: .omitted, time: .shortened)
                    ),
                    systemImage: "exclamationmark.triangle"
                )
                .font(.caption)
                .foregroundStyle(.orange)
            }
        }
    }
}
