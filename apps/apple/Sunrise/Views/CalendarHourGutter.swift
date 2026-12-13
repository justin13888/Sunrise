import SwiftUI

/// Times down the left-hand side.
struct HourGutter: View {
    let timeZone: String
    /// The space above the first hour: the day columns' headings on the
    /// calendar; nothing where the caller draws its own (Upcoming's week).
    var topInset = CalendarMetrics.headerHeight
    @Environment(\.calendarMetrics) private var metrics

    var body: some View {
        VStack(alignment: .trailing, spacing: 0) {
            Color.clear.frame(height: topInset)
            ForEach(0..<24, id: \.self) { hour in
                Text(label(hour))
                    .font(.caption)
                    .foregroundStyle(.muted)
                    .fixedSize()
                    .frame(height: metrics.hourHeight, alignment: .top)
                    .accessibilityIdentifier("calendar.hour.\(hour)")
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

    private func label(_ hour: Int) -> String {
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: timeZone)
        formatter.dateFormat = "ha"
        let midnight = Calendar(identifier: .gregorian).startOfDay(for: Date())
        let at = midnight.addingTimeInterval(Double(hour) * 3600)
        return formatter.string(from: at).lowercased()
    }
}
