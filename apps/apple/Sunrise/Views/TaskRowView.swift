import SwiftUI

/// One task, with the facets it actually carries.
///
/// Every string here comes from the seam. The row decides layout and nothing
/// else — which is why "overdue", "tomorrow" and "1h30m" read identically in
/// this app and in `sunrise-cli`.
struct TaskRowView: View {
    let facets: TaskFacets
    /// Whether the keyboard is standing on this row. Drawn even when the row is
    /// not part of a multi-selection, because
    /// `docs/10-cross-cutting/accessibility.md` forbids an invisible focus
    /// indicator — a cursor you cannot see is a cursor that completes the wrong
    /// task.
    var isCursor = false
    /// Whether `Space` has ticked this row into a multi-selection.
    var isTicked = false
    let complete: () async -> Void
    let edit: () -> Void
    /// Told when a drag of this row starts. A drop target cannot read a
    /// drag's payload until the drop, so a list that previews what dropping
    /// would do (Upcoming) learns what is being dragged here.
    var onDrag: (() -> Void)?

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.searchHighlights) private var highlights

    /// The title, with what a search matched in it marked. Plain outside
    /// search, and plain when the highlight was computed for a title the
    /// row no longer carries — a rename that synced in between.
    private var title: AttributedString {
        guard let highlighted = highlights[facets.id], highlighted.text == facets.title else {
            return AttributedString(facets.title)
        }
        return highlighted.attributed
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Button {
                Task { await complete() }
            } label: {
                Image(systemName: facets.isDone ? "checkmark.circle.fill" : "circle")
                    .foregroundStyle(facets.isDone ? .green : .secondary)
            }
            .buttonStyle(.plain)
            // Completing a task: the circle becomes a check once the core has
            // written the op, and the swap is drawn rather than cut. The
            // same on the first completion as on the hundredth (ADR-0072
            // decision 4), and `nil` under Reduce Motion.
            .contentTransition(.symbolEffect(.replace))
            .animation(Motion.fast(reduceMotion: reduceMotion), value: facets.isDone)
            .accessibilityLabel(
                facets.isDone ? L10n.TaskRow.completed : L10n.TaskRow.complete(title: facets.title)
            )
            .disabled(facets.isDone)
            .disabledUnlessEditable(.task)

            if isTicked {
                Image(systemName: "checkmark")
                    .font(.caption.weight(.bold))
                    .foregroundStyle(.tint)
                    .accessibilityHidden(true)
            }

            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    if let priority = facets.priority {
                        Text("!\(priority)")
                            .font(.caption.weight(.bold))
                            .foregroundStyle(priority <= 2 ? .orange : .secondary)
                            .accessibilityLabel(L10n.TaskRow.priority(priority: Int(priority)))
                    }
                    Text(title)
                        .strikethrough(facets.isDone)
                        .foregroundStyle(facets.isDone ? .secondary : .primary)
                    if facets.isBlocked {
                        Image(systemName: "pause.circle")
                            .foregroundStyle(.secondary)
                            .help(L10n.TaskRow.waiting)
                    }
                }
                facetLine
            }

            Spacer(minLength: 0)
        }
        .contentShape(.rect)
        // The enclosing `List` draws the highlight, so the cursor is visible
        // without a background of our own. What it does *not* do is say so out
        // loud, and a multi-selection made with `Space` has to reach VoiceOver
        // as a selection rather than as an unexplained tick.
        .accessibilityAddTraits(isTicked || isCursor ? [.isSelected] : [])
        .accessibilityValue(isTicked ? L10n.TaskRow.selected : "")
        .onTapGesture(count: 2, perform: edit)
        // Dragged onto the calendar grid, a task is planned for the time it is
        // dropped at.
        // The payload is the id's own text — the same string the CLI accepts —
        // so a drop target has something it can verify rather than an opaque
        // pasteboard type only this app understands.
        // The payload is an autoclosure, read when the drag starts, which is
        // when ``onDrag`` fires.
        .draggable(dragPayload())
        .padding(.vertical, 3)
    }

    private func dragPayload() -> String {
        onDrag?()
        TaskDragLedger.lend(facets.id)
        return facets.id
    }

    @ViewBuilder
    private var facetLine: some View {
        let chips = chipTexts
        if !chips.isEmpty {
            HStack(spacing: 8) {
                ForEach(Array(chips.enumerated()), id: \.offset) { _, chip in
                    Text(chip.text)
                        .font(.caption)
                        .foregroundStyle(chip.isLate ? .orange : .secondary)
                }
            }
        }
    }

    private struct Chip {
        let text: String
        var isLate = false
    }

    private var chipTexts: [Chip] {
        var chips: [Chip] = []
        // First, and drawn like a late date: it is the one fact on the row
        // about where the user is now. It blocks nothing.
        if facets.notActionableHere {
            chips.append(Chip(text: L10n.Places.notActionable, isLate: true))
        }
        if let stream = facets.streamName { chips.append(Chip(text: "#\(stream)")) }
        chips.append(contentsOf: facets.contextNames.map { Chip(text: "@\($0)") })
        if let due = facets.due {
            chips.append(Chip(text: L10n.TaskRow.due(when: due.text), isLate: due.isPast))
        }
        if let scheduled = facets.scheduled, facets.due == nil {
            chips.append(Chip(text: scheduled.text, isLate: scheduled.isPast))
        }
        if let estimate = facets.estimate { chips.append(Chip(text: estimate)) }
        if let energy = facets.energy { chips.append(Chip(text: energy)) }
        if let constraints = facets.constraints { chips.append(Chip(text: constraints)) }
        if facets.deferrals > 1 {
            chips.append(Chip(text: L10n.TaskRow.deferred(count: Int(facets.deferrals))))
        }
        return chips
    }
}
