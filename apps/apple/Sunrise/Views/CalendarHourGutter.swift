import SwiftUI

/// The rule at each hour of a day column, as tall as the grid's hour. Shared
/// by the calendar's day columns and Upcoming's week grid, so the two grids
/// rule their hours alike.
///
/// Every day has the same 24, so a week's columns line up with the gutter and
/// one another. On a day the clocks change, the hour they skip or repeat is
/// shaded and says so.
struct HourLines: View {
    let clock: DayClock
    @Environment(\.calendarMetrics) private var metrics

    var body: some View {
        ZStack(alignment: .topLeading) {
            VStack(spacing: 0) {
                ForEach(0..<24, id: \.self) { _ in
                    Divider()
                    Spacer(minLength: 0).frame(height: metrics.hourHeight - 1)
                }
            }
            // Rules, not content: the gutter's labels say which hour each is.
            .accessibilityHidden(true)
            ForEach(clock.changes, id: \.clock.topMs) { change($0) }
        }
    }

    /// The words are drawn where the column has the width for them, and read
    /// by VoiceOver in either case.
    private func change(_ change: ClockChangeItem) -> some View {
        let (top, bottom) = (change.clock.topMs, change.clock.bottomMs)
        let hours = "\(HomeClock.hour(at: top, in: "UTC"))–\(HomeClock.hour(at: bottom, in: "UTC"))"
        let words = change.repeated
            ? L10n.Calendar.clockRepeated(hours: hours)
            : L10n.Calendar.clockSkipped(hours: hours)
        return Rectangle()
            .fill(Color.secondary.opacity(change.repeated ? 0.08 : 0.2))
            .overlay(alignment: .topTrailing) {
                ViewThatFits(in: .horizontal) {
                    Text(words).font(.caption2).fixedSize().padding(4)
                    Color.clear
                }
            }
            .clipped()
            .frame(height: metrics.offset(clockMs: bottom - top))
            .offset(y: metrics.offset(clockMs: top))
            .allowsHitTesting(false)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(words)
            .accessibilityIdentifier("calendar-clock-change")
    }
}

/// Times down the left-hand side; while the reader is away from their home
/// zone, what the clock at home says under each one.
///
/// Under it rather than in a column of its own, because a phone's week has no
/// width to give a second column, and one gutter keeps one hour in one place.
struct HourGutter: View {
    let home: HomeClock
    /// The space above the first hour: the day columns' headings on the
    /// calendar; nothing where the caller draws its own (Upcoming's week).
    var topInset = CalendarMetrics.headerHeight
    @Environment(\.calendarMetrics) private var metrics

    /// What a `ScrollViewReader` calls an hour.
    static func id(_ hour: Int) -> String { "hour.\(hour)" }

    var body: some View {
        VStack(alignment: .trailing, spacing: 0) {
            Color.clear.frame(height: topInset)
            ForEach(0..<24, id: \.self) { hour in
                line(hour)
                    .foregroundStyle(.muted)
                    .fixedSize()
                    .frame(height: metrics.hourHeight, alignment: .top)
                    .accessibilityIdentifier("calendar.hour.\(hour)")
                    .id(Self.id(hour))
            }
        }
        // As wide as its widest label, and never narrower than 52: the labels
        // grow with Dynamic Type, and a fixed width cut "10am" to "10…".
        // `fixedSize` keeps the gutter at that width rather than at half of
        // the row, which is what a frame with only a minimum would take.
        .frame(minWidth: 52, alignment: .trailing)
        .fixedSize(horizontal: true, vertical: false)
        .padding(.trailing, 4)
    }

    @ViewBuilder
    private func line(_ hour: Int) -> some View {
        let local = HomeClock.hour(at: Int64(hour) * 3_600_000, in: "UTC")
        let here = Text(local)
        let there = home.readings(hour)
        if there.isEmpty {
            here.font(.caption)
        } else {
            VStack(alignment: .trailing, spacing: 0) {
                here.font(.caption)
                ForEach(there, id: \.self) { reading in
                    HStack(spacing: 2) {
                        Image(systemName: "house.fill").imageScale(.small)
                        Text(reading)
                    }
                    .font(.caption2)
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(
                Text(verbatim: "\(local), \(L10n.Time.atHome(time: there.formatted(.list(type: .or))))")
            )
        }
    }
}
