import SwiftUI

/// A day's heading on the grids: its date, and Today set apart by a filled
/// badge and by its name, which VoiceOver reads.
struct UpcomingDayHeading: View {
    let date: CivilDate
    let today: CivilDate
    let template: String

    var body: some View {
        let isToday = date == today
        Text(UpcomingLayout.format(date, template: template))
            .font(.caption.weight(isToday ? .bold : .regular))
            .monospacedDigit()
            .foregroundStyle(isToday ? AnyShapeStyle(.white) : AnyShapeStyle(.primary))
            .padding(.horizontal, 6)
            .padding(.vertical, 1)
            .background(isToday ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.clear), in: Capsule())
            .accessibilityLabel(UpcomingLayout.heading(for: date, today: today))
            .accessibilityAddTraits(.isHeader)
            .accessibilityIdentifier("upcoming-day-\(date)")
    }
}

/// A day of the grids as a drop target: a task dropped anywhere on it is
/// rescheduled onto it, as one dropped on the agenda's day heading is.
struct UpcomingDayDrop: ViewModifier {
    let target: UpcomingTarget
    let drops: UpcomingDropActions

    func body(content: Content) -> some View {
        content
            .dropDestination(for: String.self) { items, _ in
                drops.drop(items, target)
            } isTargeted: { drops.hover(target, $0) }
            .dropHighlight(isActive: drops.target == target)
    }
}

/// A block on the grids, at its time: drawn as the calendar draws a block, a
/// fixed one solid and a flexible one dashed. Not something to act on here:
/// the calendar is where blocks are edited.
struct UpcomingBlockEvent: View {
    let row: BlockGridRow
    let timeZone: String
    /// Whether the time is written under the title: where the block is a line
    /// of a day cell rather than placed at its time.
    var writesTime = false
    @Environment(\.timeSettings) private var timeSettings

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                // In the label colour, as the text beside it: muted on the
                // accent fill it read 4.17:1 (#1429), and the auditor holds
                // the block, one combined element, to text's 4.5:1.
                Image(systemName: row.isFixed ? "pin.fill" : "rectangle.inset.filled")
                    .font(.caption2)
                    .accessibilityHidden(true)
                Text(row.title ?? L10n.Calendar.untitledBlock)
                    .font(.caption)
                    .lineLimit(writesTime ? 1 : 2)
                Spacer(minLength: 0)
            }
            // On a line of its own under the title, and in the label colour
            // (#1429). Beside the title in a day cell as narrow as a
            // month's, it broke a character at a time ("04: / 00 / –") and
            // cut the title to "S…"; muted on the block's accent fill, it
            // fell under 4.5:1. It shrinks a little before it truncates, so
            // "04:00–05:00" fits a narrow cell whole.
            if writesTime {
                Group {
                    Text(UpcomingClock.span(of: row, timeZone: timeZone))
                    if let home = UpcomingClock.home(
                        of: row, home: timeSettings.homeZone, timeZone: timeZone
                    ) {
                        Text(home)
                    }
                }
                .font(.caption2.monospacedDigit())
                .lineLimit(1)
                .minimumScaleFactor(0.75)
            }
        }
        .padding(.horizontal, 4)
        .padding(.vertical, 2)
        .frame(maxWidth: .infinity, maxHeight: writesTime ? nil : .infinity, alignment: .topLeading)
        .background(
            RoundedRectangle(cornerRadius: 4)
                .fill(Color.accentColor.opacity(row.isFixed ? 0.3 : 0.14))
                .stroke(Color.accentColor, style: StrokeStyle(lineWidth: 1, dash: row.isFixed ? [] : [4, 2]))
        )
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("upcoming-block")
    }
}

/// A task on the grids: a click selects it and the inspector opens on it, a
/// drag carries it to another day, and its menu is the row's.
///
/// A time-blocked task is drawn as an event, in the block colour with a
/// clock; any other is a task chip, a circle on a plain fill as a row draws
/// it. Due and Target are marked by glyph and word (``UpcomingMark``), never
/// by colour alone.
struct UpcomingTaskChip: View {
    let task: TaskItem
    let mark: UpcomingMark?
    let date: CivilDate
    let chips: UpcomingChipActions
    var isEvent = false
    /// Whether the mark's word is drawn; an event placed at its time on the
    /// week grid says its time by where it is, and VoiceOver reads it still.
    var showsLabel = true
    /// Whether the mark has a line of its own under the title: in a two-week
    /// or month day cell, not in the week grid's all-day strip, whose lines
    /// are a fixed height.
    var wrapsMark = false

    /// What the grid scrolls to when the keyboard's cursor reaches `task`.
    static func scrollID(_ task: EntityRef) -> String { "upcoming-chip/\(task)" }

    /// How tall a chip is at least: a touch target on iOS (44 points, the
    /// size the accessibility audit holds a control to), a line on the Mac.
    #if os(iOS)
    static let minHeight: CGFloat = 44
    /// Lines a title may take before it truncates: on iOS, as many as it
    /// needs, so a title grown by Dynamic Type wraps rather than clips.
    private static let titleLines: Int? = nil
    #else
    static let minHeight: CGFloat = 0
    private static let titleLines: Int? = 1
    #endif

    var body: some View {
        let selected = chips.isSelected(task.id)
        Button {
            chips.select(task)
        } label: {
            Group {
                // In a day cell the mark goes under the title (#1429). Beside
                // it, the mark never gives up width, so in a cell as narrow
                // as a month's it squeezed "Dentist" to a letter a line.
                // Always, not only when the line does not fit: a
                // `ViewThatFits` clipped the title at the largest Dynamic
                // Type sizes, where neither layout fits.
                if wrapsMark {
                    stacked
                } else {
                    sideBySide
                }
            }
            .padding(.horizontal, 4)
            .padding(.vertical, 2)
            .frame(
                maxWidth: .infinity,
                // An event placed at its time is as tall as its time.
                minHeight: isEvent && !showsLabel ? nil : Self.minHeight,
                maxHeight: isEvent && !showsLabel ? .infinity : nil,
                alignment: .topLeading
            )
            .background(
                RoundedRectangle(cornerRadius: 4)
                    .fill(isEvent ? Color.accentColor.opacity(0.22) : Color.secondary.opacity(0.12))
                    .stroke(selected ? Color.accentColor : Color.clear, lineWidth: 2)
            )
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .draggable(chips.lend(task.id))
        .contextMenu { chips.menu(task) }
        .accessibilityLabel(mark.map { "\(task.title), \($0.spoken)" } ?? task.title)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("upcoming-chip-day-\(date)")
        .modifier(RowSighting(row: task.id, sight: chips.sight))
        .id(Self.scrollID(task.id))
    }

    private var glyph: some View {
        Image(systemName: mark?.symbol ?? "circle")
            .font(.caption2)
            .foregroundStyle(.muted)
            .accessibilityHidden(true)
    }

    private var title: some View {
        Text(task.title)
            .font(.caption.weight(isEvent ? .medium : .regular))
            .lineLimit(isEvent && !showsLabel ? 2 : Self.titleLines)
            .fixedSize(
                horizontal: false,
                vertical: !(isEvent && !showsLabel) && Self.titleLines == nil
            )
    }

    /// The title, then the mark at the trailing edge, on one line.
    private var sideBySide: some View {
        HStack(alignment: .firstTextBaseline, spacing: 3) {
            glyph
            title
            Spacer(minLength: 0)
            if showsLabel, let mark {
                Text(mark.label)
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.muted)
                    .lineLimit(1)
                    .fixedSize()
            }
        }
    }

    /// The title, then the mark on a line of its own under it, shrinking a
    /// little before it truncates.
    private var stacked: some View {
        VStack(alignment: .leading, spacing: 1) {
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                glyph
                title
                Spacer(minLength: 0)
            }
            if showsLabel, let mark {
                Group {
                    Text(mark.label)
                    if let home = mark.home { Text(home) }
                }
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.muted)
                .lineLimit(1)
                .minimumScaleFactor(0.75)
            }
        }
    }
}
