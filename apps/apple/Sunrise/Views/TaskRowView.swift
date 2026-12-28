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
    /// Told when a drag of this row starts. A drop target cannot read a
    /// drag's payload until the drop, so a list that previews what dropping
    /// would do (Upcoming) learns what is being dragged here.
    var onDrag: (() -> Void)?
    /// What the row offers as accessibility actions, on the Mac (#1352).
    /// Given, the row is one element: its title as the label, its state and
    /// chips as the value, and these actions in place of its completion
    /// button. `nil` leaves its parts separate elements, as the daily brief
    /// draws them.
    var actions: TaskRowActions?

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

    private var ink: RowInk { RowInk(isSelected: isTicked || isCursor) }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Button {
                Task { await complete() }
            } label: {
                Image(systemName: facets.isDone ? "checkmark.circle.fill" : "circle")
                    .foregroundStyle(facets.isDone ? ink.of(.success, else: .green) : ink.muted)
            }
            .buttonStyle(CompletionMarkStyle(dims: !facets.isDone))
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
            // The circle alone is 17 pt; a finger needs 44 on iOS (#1417).
            .modifier(MinimumTouchTarget())

            if isTicked {
                Image(systemName: "checkmark")
                    .font(.caption.weight(.bold))
                    .foregroundStyle(ink.of(.accentStrong, else: .tint))
                    .accessibilityHidden(true)
            }

            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    if let priority = facets.priority {
                        Text("!\(priority)")
                            .font(.caption.weight(.bold))
                            .foregroundStyle(priority <= 2 ? ink.of(.warning, else: .orange) : ink.muted)
                            .accessibilityLabel(L10n.TaskRow.priority(priority: Int(priority)))
                            .accessibilityHidden(TaskRowText.speaksTheRow)
                    }
                    Text(title)
                        .strikethrough(facets.isDone)
                        .foregroundStyle(facets.isDone ? ink.muted : AnyShapeStyle(.primary))
                        .modifier(TaskRowText(
                            value: Self.spokenValue(facets, isTicked: isTicked),
                            isSelected: isTicked || isCursor
                        ))
                    if facets.isBlocked {
                        Image(systemName: "pause.circle")
                            .foregroundStyle(ink.muted)
                            .help(L10n.TaskRow.waiting)
                            .accessibilityHidden(TaskRowText.speaksTheRow)
                    }
                    if facets.attachments > 0 {
                        let label = L10n.TaskRow.attachments(count: Int(facets.attachments))
                        Image(systemName: "paperclip")
                            .foregroundStyle(ink.muted)
                            .help(label)
                            .accessibilityLabel(label)
                            .accessibilityHidden(TaskRowText.speaksTheRow)
                            .accessibilityIdentifier("task-row-attachments")
                    }
                }
                facetLine
                    .accessibilityHidden(TaskRowText.speaksTheRow)
            }

            Spacer(minLength: 0)
        }
        .contentShape(.rect)
        .modifier(rowElement)
        // No tap gesture of its own. A double-tap here made the enclosing
        // list wait out every single click before selecting, and did nothing
        // on a single tap on iOS. Opening a task is the list's: the inspector
        // follows its selection, and a double-click is its primary action.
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

    private var rowElement: TaskRowElement {
        TaskRowElement(
            title: facets.title,
            value: Self.spokenValue(facets, isTicked: isTicked),
            isSelected: isTicked || isCursor,
            isTicked: isTicked,
            actions: actions
        )
    }

    @ViewBuilder
    private var facetLine: some View {
        let chips = Self.chips(facets)
        if !chips.isEmpty {
            HStack(spacing: 8) {
                ForEach(Array(chips.enumerated()), id: \.offset) { _, chip in
                    Text(chip.text)
                        .font(.caption)
                        // The palette's muted, not `.secondary`, which falls
                        // under 4.5:1 at caption size on a light surface.
                        .foregroundStyle(chip.isLate ? ink.of(.warning, else: .orange) : ink.muted)
                }
            }
        }
    }

    struct Chip: Equatable {
        let text: String
        var isLate = false
    }

    /// What the row's one accessibility element reads after its title, as
    /// the core orders it (`sunrise_client_core::task_row::row_spoken`): the
    /// state the row draws as marks, then every chip in the order they are
    /// drawn. Empty for an open task with nothing on it.
    nonisolated static func spokenValue(_ facets: TaskFacets, isTicked: Bool) -> String {
        taskRowSpoken(facts: facts(facets), isTicked: isTicked).map { part in
            switch part {
            case .selected: L10n.TaskRow.selected
            case .completed: L10n.TaskRow.completed
            case let .priority(priority): L10n.TaskRow.priority(priority: Int(priority))
            case .waiting: L10n.TaskRow.waiting
            case let .attachments(count): L10n.TaskRow.attachments(count: Int(count))
            case let .chip(chip): Self.chip(chip).text
            }
        }
        .joined(separator: ", ")
    }

    /// The chips the row draws, in the core's order
    /// (`sunrise_client_core::task_row::row_chips`), worded.
    nonisolated static func chips(_ facets: TaskFacets) -> [Chip] {
        taskRowChips(facts: facts(facets)).map(Self.chip)
    }

    /// One chip's words, and whether the core says it is drawn late.
    nonisolated private static func chip(_ chip: TaskRowChip) -> Chip {
        let text = switch chip {
        case .notActionableHere: L10n.Places.notActionable
        case let .stream(name): "#\(name)"
        case let .context(name): "@\(name)"
        case let .target(when, _): L10n.TaskRow.target(when: when)
        case let .due(when, _): L10n.TaskRow.due(when: when)
        case let .scheduled(when, _): when
        case let .estimate(words), let .energy(words), let .constraints(words): words
        case let .deferred(count): L10n.TaskRow.deferred(count: Int(count))
        }
        return Chip(text: text, isLate: taskRowChipIsLate(chip: chip))
    }

    /// What the core reads a row from.
    nonisolated private static func facts(_ facets: TaskFacets) -> TaskRowFacts {
        let day = { (label: DayLabel) in TaskRowDay(text: label.text, isPast: label.isPast) }
        return TaskRowFacts(
            isDone: facets.isDone,
            priority: facets.priority,
            isBlocked: facets.isBlocked,
            notActionableHere: facets.notActionableHere,
            stream: facets.streamName,
            contexts: facets.contextNames,
            target: facets.target.map(day),
            due: facets.due.map(day),
            scheduled: facets.scheduled.map(day),
            estimate: facets.estimate,
            energy: facets.energy,
            constraints: facets.constraints,
            deferrals: facets.deferrals,
            attachments: facets.attachments
        )
    }
}

/// An accessibility action on a task row (#1352): a `rowMenu` entry, for a
/// VoiceOver, Voice Control or Switch Control user who cannot open the menu.
/// The list runs each through the same handler as its menu entry. Which a row
/// offers is the core's (`sunrise_client_core::task_row::row_actions`).
extension TaskRowAction {
    /// What a row offers, in the menu's order: none when the vault's edit
    /// gate locks tasks.
    static func offered(isDone: Bool, inInbox: Bool, editable: Bool) -> [TaskRowAction] {
        taskRowActions(isDone: isDone, inInbox: inInbox, editable: editable)
    }

    /// The action's name in the actions rotor.
    var spokenName: String {
        switch self {
        case .complete: L10n.TaskRow.actionComplete
        case .reopen: L10n.TaskRow.actionReopen
        case .deferTomorrow: L10n.TaskRow.actionDefer
        case .schedule: L10n.TaskRow.actionSchedule
        case .move: L10n.TaskRow.actionMove
        case .keepWithoutStream: L10n.TaskRow.actionKeepWithoutStream
        }
    }
}

/// The actions a row offers, and what runs one.
struct TaskRowActions {
    let offered: [TaskRowAction]
    let perform: (TaskRowAction) -> Void
}

/// How a row reaches accessibility.
///
/// On the Mac, a row given actions is one element, so VoiceOver stops on it
/// once rather than on its title, each chip and its completion button in
/// turn. It keeps the static-text role its title had, so a query for the
/// title still finds the row. Its completion button is folded into it, and
/// completing is the row's Complete action instead.
///
/// On the Mac, a row with no actions keeps its parts separate; on iOS its
/// title speaks the row (``TaskRowText``) beside the button. In every case
/// the enclosing `List` draws the cursor's highlight but does not say so
/// out loud, and a multi-selection made with `Space` has to reach
/// VoiceOver as a selection rather than as an unexplained tick.
private struct TaskRowElement: ViewModifier {
    let title: String
    let value: String
    let isSelected: Bool
    let isTicked: Bool
    let actions: TaskRowActions?

    @ViewBuilder
    func body(content: Content) -> some View {
        #if os(macOS)
        if let actions {
            content
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(title)
                .accessibilityValue(value)
                .accessibilityAddTraits(isSelected ? [.isStaticText, .isSelected] : [.isStaticText])
                .accessibilityIdentifier("task-row")
                .accessibilityActions {
                    ForEach(actions.offered, id: \.self) { action in
                        Button(action.spokenName) { actions.perform(action) }
                    }
                }
        } else {
            content
                .accessibilityAddTraits(isSelected ? [.isSelected] : [])
                .accessibilityValue(isTicked ? L10n.TaskRow.selected : "")
        }
        #else
        // The row's text says its own selection (``TaskRowText``); a value
        // set here would reach that element too and overwrite its chips.
        content
        #endif
    }
}

/// How a row's text reaches accessibility on iOS: its title is the one
/// element, read by its own text, with the row's state and chips as its
/// value in the core's order (``TaskRowView/spokenValue(_:isTicked:)``),
/// beside the Complete button. The priority, the waiting mark and the chips,
/// which that value already speaks, are hidden (``speaksTheRow``).
///
/// Drawn as elements of their own inside a tappable row, the chips were
/// targets too small to touch: `#Inbox` is about 38 by 14 points, and the
/// system's audit fails it (#1417). VoiceOver now stops on the task once
/// rather than on its title and then each chip.
///
/// The title rather than a container folding the parts: on iOS 26 a
/// container with `children: .ignore` still exposes the title's text inside
/// it, so a query for the title matched two elements and neither was
/// hittable. The Mac draws the parts as they are: a row given actions is
/// already one element there (``TaskRowElement``).
private struct TaskRowText: ViewModifier {
    let value: String
    let isSelected: Bool

    /// Whether the title's element speaks the whole row, and the parts it
    /// speaks are hidden.
    #if os(iOS)
    static let speaksTheRow = true
    #else
    static let speaksTheRow = false
    #endif

    func body(content: Content) -> some View {
        #if os(iOS)
        content
            .accessibilityValue(value)
            .accessibilityAddTraits(isSelected ? [.isSelected] : [])
        #else
        content
        #endif
    }
}

/// A row's completion mark, plain but for one thing: the check of a completed
/// task is not dimmed. Its button is off because the work is done, and the check
/// is what says so (#1620).
private struct CompletionMarkStyle: ButtonStyle {
    let dims: Bool
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed || (dims && !isEnabled) ? 0.5 : 1)
    }
}
