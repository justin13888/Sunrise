import SwiftUI

/// The occurrences that passed and were let go, at the end of the routines:
/// folded, since most need nothing.
struct LapsedSection: View {
    let model: RoutineModel

    @State private var isOpen = false

    var body: some View {
        if !model.lapsed.isEmpty {
            Section {
                if isOpen {
                    Text(L10n.Routines.lapsedCaption)
                        .font(.caption)
                        .foregroundStyle(.muted)
                    ForEach(model.lapsed, id: \.id) { row($0) }
                    Button(L10n.Routines.lapsedDropAll, role: .destructive) {
                        Task { await model.drop(model.lapsed) }
                    }
                    .disabledUnlessEditable(.task)
                }
            } header: {
                Button { isOpen.toggle() } label: {
                    HStack(spacing: 6) {
                        Image(systemName: isOpen ? "chevron.down" : "chevron.right")
                            .font(.caption2)
                        Text(L10n.Routines.lapsed)
                        Text("\(model.lapsed.count)").monospacedDigit()
                        Spacer(minLength: 0)
                    }
                    .foregroundStyle(.muted)
                    // The whole heading, not only its words.
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("routines.lapsed")
            }
        }
    }

    private func row(_ task: TaskItem) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Button { complete(task) } label: { Image(systemName: "circle") }
                .buttonStyle(.plain)
                .accessibilityLabel(L10n.Routines.lapsedDoneNamed(title: task.title))
                .help(L10n.Routines.lapsedDone)
                .disabledUnlessEditable(.task)
            VStack(alignment: .leading, spacing: 3) {
                Text(task.title)
                if let day = model.lapsedLabel(for: task) {
                    Text(day.text).font(.caption).foregroundStyle(.muted)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, 3)
        .contextMenu {
            Group {
                Button(L10n.Routines.lapsedDone) { complete(task) }
                Button(L10n.Routines.lapsedDrop, role: .destructive) { drop(task) }
            }
            .disabledUnlessEditable(.task)
        }
        .swipeActions(edge: .trailing) {
            Button(L10n.Routines.lapsedDrop, role: .destructive) { drop(task) }
                .disabledUnlessEditable(.task)
        }
    }

    private func complete(_ task: TaskItem) {
        Task { await model.complete(task) }
    }

    private func drop(_ task: TaskItem) {
        Task { await model.drop([task]) }
    }
}
