import SwiftUI

/// Upcoming's sections, drawn by the shared task rows: the phone's agenda.
///
/// Every heading and every row of a section is a drop target for that
/// section: a day takes a task as a reschedule onto it, the Unplanned section
/// as clearing its plan. While a drag hovers one, the core's plan for
/// dropping there is previewed and its consequence shown on the heading; the
/// drop commits it (``UpcomingPlanner``).
///
/// A row is marked as the grids mark their chips (``UpcomingMark``): a
/// time-blocked task by a clock and its time, a deadline by its glyph and
/// word.
extension TaskRows {
    @ViewBuilder
    func upcomingSection(_ section: UpcomingSection) -> some View {
        let planner = model.upcomingPlanner
        let events = UpcomingLayout.plan(
            of: section,
            defaultDurationS: timeSettings.defaultTaskDurationS,
            timeZone: model.timeZone
        ).events
        Section {
            if section.isEmpty {
                Text(L10n.Upcoming.nothingPlanned)
                    .font(.callout)
                    .foregroundStyle(.muted)
                    .upcomingCell()
            }
            ForEach(section.blocks, id: \.gridKey) { block in
                UpcomingBlockLine(row: block, timeZone: model.timeZone)
                    .upcomingCell()
            }
            ForEach(section.rows) { item in
                let event = item.mark == .planned ? events.first { $0.id == item.id } : nil
                row(item.task, day: section.target)
                    .upcomingMark(UpcomingMark(row: item, time: event.map(timeMark)))
                    .accessibilityIdentifier("upcoming-row-\(section.id)")
                    .upcomingCell(
                        highlighted: selection.cursor == item.task.id
                            || selection.explicit.contains(item.task.id)
                    )
                    .upcomingIdentity("\(section.id)/\(item.id)")
            }
        } header: {
            UpcomingSectionHeader(
                title: model.upcomingHeading(section.date),
                total: section.rows.count,
                summary: planner.target == section.target ? planner.summary : nil,
                identifier: "upcoming-\(section.id)"
            )
            .upcomingHeading()
            .modifier(RowCover(sight: sight))
            .dropDestination(for: String.self) { items, _ in
                dropUpcoming(items, on: section.target)
            } isTargeted: { hoverUpcoming(section.target, $0) }
        }
    }

    /// The Unplanned section pinned above Today's and Upcoming's rows
    /// (#1386): open tasks with no plan and no deadline, newest first, the
    /// first few and then "Show all". Its heading folds it, and the fold is
    /// kept on this device. In Upcoming it is also where a task is dropped
    /// to clear its plan, as the per-stream no-date lane it replaced was.
    @ViewBuilder
    var unplannedSection: some View {
        if model.showsUnplanned {
            let upcoming = model.kind.isUpcoming
            Section {
                if !model.unplannedFolded {
                    ForEach(model.unplannedTasks, id: \.id) { task in
                        row(task, day: upcoming ? UpcomingTarget.noDate : nil)
                            .accessibilityIdentifier("unplanned-row")
                            .unplannedCell(
                                upcoming: upcoming,
                                highlighted: selection.cursor == task.id
                                    || selection.explicit.contains(task.id),
                                identity: "unplanned/\(task.id)"
                            )
                    }
                    unplannedMore(upcoming: upcoming)
                }
            } header: {
                unplannedHeader(upcoming: upcoming)
            }
        }
    }

    /// "Show all N tasks" under the first few, or "Show fewer" once all of
    /// them are listed.
    @ViewBuilder
    private func unplannedMore(upcoming: Bool) -> some View {
        if model.unplannedHidden > 0 {
            Button(L10n.Unplanned.showAll(count: model.unplannedTotal)) {
                Task { await model.showAllUnplanned(true) }
            }
            .buttonStyle(.borderless)
            .accessibilityIdentifier("unplanned-show-all")
            .unplannedCell(upcoming: upcoming)
        } else if model.unplannedShowsAll, model.unplannedTotal > Int(TaskListModel.unplannedPreview) {
            Button(L10n.Unplanned.showFewer) {
                Task { await model.showAllUnplanned(false) }
            }
            .buttonStyle(.borderless)
            .accessibilityIdentifier("unplanned-show-fewer")
            .unplannedCell(upcoming: upcoming)
        }
    }

    /// The section's heading: a button that folds it, with the count; in
    /// Upcoming, a drop target that clears a task's plan, showing what the
    /// drop would do while a drag hovers it.
    @ViewBuilder
    private func unplannedHeader(upcoming: Bool) -> some View {
        let planner = model.upcomingPlanner
        let folded = model.unplannedFolded
        let heading = HStack(spacing: 6) {
            Button {
                model.unplannedFolded.toggle()
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: folded ? "chevron.right" : "chevron.down")
                        .font(.caption2)
                        .accessibilityHidden(true)
                    Text(L10n.Unplanned.title)
                    Text("\(model.unplannedTotal)")
                        .monospacedDigit()
                }
                // The label colour itself rather than the header's inherited
                // secondary: at a header's size the iOS audit fails the
                // secondary for contrast and only nearly passes the palette's
                // muted. `Color.primary`, not the hierarchical `.primary`,
                // which a section header resolves to its own dimmed style.
                .foregroundStyle(Color.primary)
                // The whole width up to the summary folds the section: on
                // iOS the header's accessibility element spans the row, so
                // a press anywhere on it lands on the button.
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityValue(folded ? L10n.Unplanned.collapsed : L10n.Unplanned.expanded)
            .accessibilityHint(L10n.Unplanned.toggleHint)
            .accessibilityIdentifier("unplanned-header")
            if upcoming, planner.target == .noDate, let summary = planner.summary {
                Text(summary)
                    .font(.caption.weight(.medium))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 2)
                    .background(.tint.opacity(0.15), in: Capsule())
                    .accessibilityIdentifier("upcoming-plan-summary")
                    .onChange(of: summary, initial: true) { _, said in
                        AccessibilityNotification.Announcement(said).post()
                    }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        if upcoming {
            heading
                .upcomingHeading()
                .modifier(RowCover(sight: sight))
                .dropDestination(for: String.self) { items, _ in
                    dropUpcoming(items, on: .noDate)
                } isTargeted: { hoverUpcoming(.noDate, $0) }
        } else {
            heading.modifier(RowCover(sight: sight))
        }
    }

    /// Tasks dropped on an Upcoming section: reschedule them there. Marked
    /// dropping first, so the hover ending with the drop leaves its plan for
    /// the commit.
    func dropUpcoming(_ items: [String], on target: UpcomingTarget) -> Bool {
        let ids = DropPayload.taskIDs(items)
        guard !ids.isEmpty else { return false }
        model.upcomingPlanner.willDrop()
        Task { await model.reschedule(ids, to: target) }
        return true
    }

    func hoverUpcoming(_ target: UpcomingTarget, _ isOver: Bool) {
        Task {
            await model.upcomingPlanner.hover(isOver ? target : nil, leaving: isOver ? nil : target)
        }
    }

    /// Everything `row` can be drawn as here, since Upcoming keys a row by its
    /// section as well (``SwiftUI/View/upcomingIdentity(_:)``) and draws a grid
    /// of chips. Asking to scroll to one that is not drawn does nothing. An
    /// unplanned task is on no day, and asking for the grid too would leave the
    /// list on the grid.
    func scrollTargets(of row: EntityRef) -> [String] {
        guard model.kind.isUpcoming else { return [row] }
        if model.unplannedTasks.contains(where: { $0.id == row }) { return ["unplanned/\(row)"] }
        return [Self.gridID, UpcomingTaskChip.scrollID(row)] + model.upcoming.map { "\($0.id)/\(row)" }
    }

    /// What sees a key press before the list's own bindings: Upcoming's
    /// planning keys, and nothing in any other list.
    var keyIntercept: ((KeyChord) -> Bool)? {
        guard model.kind.isUpcoming else { return nil }
        return { chord in upcomingKey(chord) }
    }

    /// The planning keys on the selection: ⌥← and ⌥→ move it a day, Return
    /// commits the move and Esc drops it. Return and Esc mean what they
    /// always mean in a list while no move is on screen.
    func upcomingKey(_ chord: KeyChord) -> Bool {
        guard let key = Keymap.planKey(for: chord) else { return false }
        let planner = model.upcomingPlanner
        switch key {
        case .previousDay, .nextDay:
            let ids = selection.targets
            guard !ids.isEmpty else { return false }
            guard sight.admits(cursor: selection.cursor) else { return true }
            Task { await model.moveUpcoming(ids, days: key == .nextDay ? 1 : -1) }
            return true
        case .commit:
            guard planner.plan != nil else { return false }
            Task { await model.commitUpcomingPlan() }
            return true
        case .cancel:
            guard planner.plan != nil else { return false }
            planner.cancel()
            return true
        case .earlier, .later, .shorter, .longer:
            return false
        }
    }
}

/// Upcoming's days in a scroll view: the phone's agenda, each heading pinned
/// while its rows scroll under it, and the grids with the Unplanned section
/// above them on a Mac and an iPad.
///
/// Not a `List`, because on iOS a `List` refuses every drop inside itself of
/// a drag one of its own rows started (see `TaskRows.container`), and a grid
/// is not rows. What the `List` drew for free is drawn by
/// ``upcomingCell(highlighted:)``, ``upcomingHeading()`` and
/// ``upcomingMark(_:)`` instead. A row here has no swipe actions, which only a
/// `List` row has: Defer and Delete are both in its context menu.
///
/// Focusable for keys only (`.edit`), so a keyboard still reaches the rows'
/// bindings and Upcoming's planning keys, and a tap on a phone does what it
/// did.
struct UpcomingStack<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                content
            }
        }
        .focusable(interactions: .edit)
        .focusEffectDisabled()
    }
}

extension View {
    /// One line of an Upcoming section: what a `List` cell gives a row,
    /// drawn by hand in ``UpcomingStack``. `highlighted` is the keyboard's
    /// cursor or a ticked row, which a `List` highlights itself and
    /// `docs/10-cross-cutting/accessibility.md` requires to be visible.
    func upcomingCell(highlighted: Bool = false) -> some View {
        padding(.horizontal, 16)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(highlighted ? AnyShapeStyle(.tint.opacity(0.15)) : AnyShapeStyle(.clear))
    }

    /// A line of the Unplanned section: an Upcoming cell where it is drawn in
    /// Upcoming's stack, keyed by `identity` there as a day's rows are
    /// (``upcomingIdentity(_:)``), and a plain `List` row in Today.
    @ViewBuilder
    func unplannedCell(upcoming: Bool, highlighted: Bool = false, identity: String? = nil) -> some View {
        if upcoming, let identity {
            upcomingCell(highlighted: highlighted).upcomingIdentity(identity)
        } else if upcoming {
            upcomingCell(highlighted: highlighted)
        } else {
            self
        }
    }

    /// An Upcoming section's heading: a band the rows scroll under, and a
    /// header to VoiceOver, both of which a `List` section header is.
    func upcomingHeading() -> some View {
        font(.subheadline.weight(.semibold))
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(.bar)
            .accessibilityAddTraits(.isHeader)
    }

    /// A row's identity in ``UpcomingStack``: its section's and its task's
    /// together. A lazy stack keys a row by its task alone, so a task dropped
    /// on another day keeps the view it had under the old one, and that view
    /// is not drawn again: it shows the old day's "tomorrow" under the new
    /// day's heading.
    func upcomingIdentity(_ identity: String) -> some View {
        id(identity)
    }

    /// A row's mark beside it, glyph and word (``UpcomingMark``). Outside a
    /// `List` a `badge` draws nothing, so it is drawn here.
    func upcomingMark(_ mark: UpcomingMark?) -> some View {
        modifier(UpcomingMarked(mark: mark))
    }
}

/// A row with its mark (`upcomingMark(_:)`): at the trailing edge, as wide as
/// its words, and under the row at accessibility text sizes, where it wraps.
/// "20:00–21:00 at home" is wider than a phone there, and beside the title it
/// left the title nothing.
private struct UpcomingMarked: ViewModifier {
    let mark: UpcomingMark?
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    func body(content: Content) -> some View {
        let stacks = dynamicTypeSize.isAccessibilitySize
        // One layout whose axis changes, not two views, so the accessibility
        // audit follows the text as it grows (#1438).
        let layout = stacks
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4))
            : AnyLayout(HStackLayout(spacing: 8))
        layout {
            content
            if let mark {
                VStack(alignment: stacks ? .leading : .trailing, spacing: 1) {
                    Label(mark.label, systemImage: mark.symbol)
                        .font(.callout)
                        .labelStyle(.titleAndIcon)
                    if let home = mark.home {
                        Text(home).font(.caption)
                    }
                }
                .foregroundStyle(.muted)
                .fixedSize(horizontal: !stacks, vertical: true)
            }
        }
    }
}

extension SelectionClick {
    /// What the click being handled means, by the modifier held with it:
    /// Command and Shift on a Mac, as a `List` reads them. A tap on iOS is
    /// always plain.
    @MainActor static var current: SelectionClick {
        #if os(macOS)
        let flags = NSEvent.modifierFlags
        if flags.contains(.command) { return .toggle }
        if flags.contains(.shift) { return .range }
        #endif
        return .plain
    }
}

/// A click that selects, where no `List` selects for it: the rows of
/// Upcoming's Unplanned section, drawn above the grid on a Mac.
struct SelectOnClick: ViewModifier {
    let enabled: Bool
    let select: () -> Void

    func body(content: Content) -> some View {
        if enabled {
            content.onTapGesture(perform: select)
        } else {
            content
        }
    }
}

/// Upcoming's header: the span chips, then whatever the planner has to say.
///
/// Above the rows rather than in them, so the chips stay put while the days
/// scroll and are there on an empty Upcoming too, where a longer span is the
/// one thing that might fill it.
struct UpcomingHeader: View {
    let model: TaskListModel

    var body: some View {
        VStack(spacing: 0) {
            Picker(L10n.Upcoming.span, selection: spanBinding) {
                ForEach(TaskListKind.upcomingSpans, id: \.self) { span in
                    Text(L10n.Upcoming.spanDays(count: Int(span))).tag(span)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .accessibilityIdentifier("upcoming-span")
            .padding(.horizontal, 12)
            .padding(.vertical, 8)

            let planner = model.upcomingPlanner
            if let note = planner.note {
                if planner.awaitingDecision {
                    UpcomingDecisionBanner(text: note, model: model)
                } else {
                    NoteBanner(text: note) { planner.dismissNote() }
                }
            }
            if let error = planner.errorMessage {
                NoteBanner(text: error) { planner.dismissError() }
            }
            if let notice = model.upcomingNotice {
                Text(notice)
                    .font(.callout)
                    .foregroundStyle(.muted)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 12)
                    .padding(.bottom, 6)
            }
        }
    }

    private var spanBinding: Binding<UInt32> {
        Binding(
            get: { model.upcomingSpan },
            set: { span in Task { await model.setUpcomingSpan(span) } }
        )
    }
}

/// The note after a drop whose plan changed underneath it, with the two
/// answers it waits for. Buttons, because a phone has no Return or Esc.
private struct UpcomingDecisionBanner: View {
    let text: String
    let model: TaskListModel

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "info.circle")
            Text(text).font(.callout)
            Spacer()
            Button(L10n.Action.cancel) { model.upcomingPlanner.cancel() }
                .accessibilityIdentifier("upcoming-plan-cancel")
            Button(L10n.Calendar.planCommitChanged) { Task { await model.commitUpcomingPlan() } }
                .accentProminentButton()
                .accessibilityIdentifier("upcoming-plan-commit")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.quaternary.opacity(0.5))
    }
}

/// One section's heading: the day (or the stream, below the days), and, while
/// a drag or the keyboard is planning a move onto it, what dropping there
/// would do.
struct UpcomingSectionHeader: View {
    let title: String
    /// How many tasks the section holds, shown ones and "N more" alike.
    let total: Int
    /// The plan's consequence when the plan on screen moves tasks here.
    let summary: String?
    let identifier: String

    var body: some View {
        HStack(spacing: 6) {
            Text(title)
                .accessibilityIdentifier(identifier)
            if total != 0 {
                Text("\(total)")
                    .foregroundStyle(.muted)
                    .monospacedDigit()
            }
            Spacer(minLength: 8)
            if let summary {
                Text(summary)
                    .font(.caption.weight(.medium))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 2)
                    .background(.tint.opacity(0.15), in: Capsule())
                    .accessibilityIdentifier("upcoming-plan-summary")
                    .onChange(of: summary, initial: true) { _, said in
                        AccessibilityNotification.Announcement(said).post()
                    }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(.rect)
    }
}

/// A block on a day of Upcoming: its time and its title. Not a row anything
/// can be done to — the calendar is where blocks are edited.
struct UpcomingBlockLine: View {
    let row: BlockGridRow
    let timeZone: String
    @Environment(\.timeSettings) private var timeSettings

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "rectangle.inset.filled")
                .foregroundStyle(.muted)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(UpcomingClock.span(of: row, timeZone: timeZone))
                    .font(.callout.monospacedDigit())
                if let home = UpcomingClock.home(of: row, home: timeSettings.homeZone, timeZone: timeZone) {
                    Text(home).font(.caption.monospacedDigit())
                }
            }
            .foregroundStyle(.muted)
            Text(row.title ?? L10n.Calendar.untitledBlock)
                .font(.callout)
        }
        .accessibilityElement(children: .combine)
    }
}
