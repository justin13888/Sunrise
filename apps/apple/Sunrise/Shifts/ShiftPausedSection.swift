import SwiftUI

/// "Paused for Trip to Tokyo": what time away sets aside, at the end of the
/// list, folded until it is opened. Its rows are the list's own, with every
/// action they have anywhere.
extension TaskRows {
    @ViewBuilder
    var pausedSection: some View {
        if !model.paused.isEmpty {
            Section {
                if pausedOpen {
                    ForEach(model.paused.tasks, id: \.id) { row($0) }
                }
            } header: {
                Button { pausedOpen.toggle() } label: {
                    HStack(spacing: 6) {
                        Image(systemName: pausedOpen ? "chevron.down" : "chevron.right")
                            .font(.caption2)
                            .accessibilityHidden(true)
                        Text(model.paused.heading)
                        Text("\(model.paused.tasks.count)").monospacedDigit()
                    }
                    .foregroundStyle(.muted)
                    // The whole width, not only the words.
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityValue(pausedOpen ? L10n.Unplanned.expanded : L10n.Unplanned.collapsed)
                .accessibilityHint(L10n.TimeAway.pausedHint)
                .modifier(RowCover(sight: sight))
                .accessibilityIdentifier("paused-section")
            }
        }
    }
}
