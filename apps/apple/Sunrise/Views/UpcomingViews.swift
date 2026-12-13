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
        let events = UpcomingLayout.plan(of: section, timeZone: model.timeZone).events
        Section {
            if section.isEmpty {
                Text(L10n.Upcoming.nothingPlanned)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .upcomingCell()
            }
            ForEach(section.blocks, id: \.gridKey) { block in
                UpcomingBlockLine(row: block, timeZone: model.timeZone)
                    .upcomingCell()
            }
            ForEach(section.rows) { item in
                let event = item.mark == .planned ? events.first { $0.id == item.id } : nil
                row(item.task, day: section.target)
                    .upcomingMark(UpcomingMark(row: item, time: event.map(timeSpan)))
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
                .dropDestination(for: String.self) { items, _ in
                    dropUpcoming(items, on: .noDate)
                } isTargeted: { hoverUpcoming(.noDate, $0) }
        } else {
            heading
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
        HStack(spacing: 8) {
            self
            if let mark {
                Label(mark.label, systemImage: mark.symbol)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .labelStyle(.titleAndIcon)
                    .fixedSize()
            }
        }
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
                    .foregroundStyle(.secondary)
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
                    .foregroundStyle(.secondary)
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

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "rectangle.inset.filled")
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            Text(span)
                .font(.callout.monospacedDigit())
                .foregroundStyle(.secondary)
            Text(row.title ?? L10n.Calendar.untitledBlock)
                .font(.callout)
        }
        .accessibilityElement(children: .combine)
    }

    private var span: String {
        let start = timeValueMs(value: row.block.startsAt, tz: timeZone)
        let end = timeValueMs(value: row.block.endsAt, tz: timeZone)
        return UpcomingClock.span(fromMs: start, toMs: end, timeZone: timeZone)
    }
}

/// A span of time as Upcoming writes it: "9:00–10:00".
enum UpcomingClock {
    static func span(fromMs: Int64, toMs: Int64, timeZone: String) -> String {
        "\(PrintStamp.time(msSinceEpoch: fromMs, timeZone: timeZone))–"
            + PrintStamp.time(msSinceEpoch: toMs, timeZone: timeZone)
    }
}

// MARK: - The grids (#1387)

/// What a chip on Upcoming's grids can do with the task it draws, lent by the
/// rows (``TaskRows``) so a chip does what a row does: a click selects it and
/// the inspector follows, a drag carries it to another day, and its menu is
/// the row's.
struct UpcomingChipActions {
    /// The keyboard's cursor.
    let cursor: () -> EntityRef?
    /// Whether the task is the cursor or a ticked row.
    let isSelected: (EntityRef) -> Bool
    let select: (TaskItem) -> Void
    /// The drag's payload, read when a drag starts.
    let lend: (EntityRef) -> String
    let menu: (TaskItem) -> AnyView
}

/// A day of the grids as a drop target, lent by the rows.
struct UpcomingDropActions {
    /// Where the plan on screen moves its tasks.
    let target: UpcomingTarget?
    let drop: ([String], UpcomingTarget) -> Bool
    let hover: (UpcomingTarget, Bool) -> Void
}

extension TaskRows {
    /// Upcoming on a Mac and an iPad at regular width: the Unplanned section,
    /// then the span as a grid, chosen by the span chips (``UpcomingGrid``).
    /// The keyboard walks the same rows as the agenda's, a day at a time
    /// (`model.tasks`); the grid scrolls to whichever chip it stands on.
    var upcomingGrid: some View {
        let grid = UpcomingGrid(span: model.upcomingSpan)
        let chips = upcomingChipActions
        let drops = UpcomingDropActions(
            target: model.upcomingPlanner.target,
            drop: { items, target in dropUpcoming(items, on: target) },
            hover: { target, isOver in hoverUpcoming(target, isOver) }
        )
        let days = model.upcoming
        let today = model.upcomingToday
        let zone = model.timeZone
        let summary = model.upcomingPlanner.target == .noDate ? nil : model.upcomingPlanner.summary
        return ScrollViewReader { proxy in
            UpcomingStack {
                unplannedSection
                Group {
                    switch grid {
                    case .week:
                        UpcomingWeekGrid(days: days, today: today, timeZone: zone, chips: chips, drops: drops)
                    case .fortnight, .month:
                        UpcomingDayGrid(
                            grid: grid, days: days, today: today, timeZone: zone, chips: chips, drops: drops
                        )
                    }
                }
                .padding(.horizontal, 8)
                .padding(.bottom, 24)
            }
            .overlay(alignment: .top) { UpcomingPlanSummary(summary: summary) }
            .onChange(of: selection.cursor) { _, cursor in
                guard let cursor else { return }
                proxy.scrollTo(UpcomingTaskChip.scrollID(cursor), anchor: nil)
            }
        }
    }

    private var upcomingChipActions: UpcomingChipActions {
        let (selection, planner, focus) = (selection, model.upcomingPlanner, focus)
        return UpcomingChipActions(
            cursor: { selection.cursor },
            isSelected: { selection.cursor == $0 || selection.explicit.contains($0) },
            select: { task in
                tapped(task)
                // The keys go where the click was, as a `List` takes them.
                focus.wrappedValue = .rows
            },
            lend: { id in
                planner.beginDrag([id])
                TaskDragLedger.lend(id)
                return id
            },
            menu: { AnyView(rowMenu($0)) }
        )
    }

    /// An event's time, as its chip writes it.
    func timeSpan(_ event: UpcomingEvent) -> String {
        UpcomingClock.span(fromMs: event.startMs, toMs: event.endMs, timeZone: model.timeZone)
    }
}

/// What a drop on a day of the grids would do, over the top of the grid
/// while a drag or the keyboard plans a move. The Unplanned heading says it
/// for a drop there.
private struct UpcomingPlanSummary: View {
    let summary: String?

    var body: some View {
        if let summary {
            Text(summary)
                .font(.caption.weight(.medium))
                .padding(.horizontal, 10)
                .padding(.vertical, 4)
                .background(.regularMaterial, in: Capsule())
                .padding(.top, 6)
                .allowsHitTesting(false)
                .accessibilityIdentifier("upcoming-plan-summary")
                .onChange(of: summary, initial: true) { _, said in
                    AccessibilityNotification.Announcement(said).post()
                }
        }
    }
}

/// The 7-day span: a week time-grid, as the calendar draws a week.
///
/// The calendar's hours (``HourGutter``, ``HourLines``, ``CalendarMetrics``)
/// down the side, a column per day from today, and above the hours an
/// all-day strip. Blocks are drawn at their time as the calendar's blocks are,
/// and time-blocked tasks as events in the column's task track beside them
/// (``TaskTrack``), packed by ``BlockLayout/placeEvents(_:fromMs:toMs:)``.
/// Every other task with that day goes in the strip, marked by glyph and word.
private struct UpcomingWeekGrid: View {
    let days: [UpcomingSection]
    let today: CivilDate
    let timeZone: String
    let chips: UpcomingChipActions
    let drops: UpcomingDropActions

    /// How tall an hour label draws, which sets how tall an hour is, as on
    /// the calendar (`CalendarView`).
    @ScaledMetric(relativeTo: .caption) private var hourLabelHeight: CGFloat = 16
    /// How tall a chip in the all-day strip is.
    @ScaledMetric(relativeTo: .caption) private var stripLine: CGFloat = 22

    var body: some View {
        let plans = days.map { UpcomingLayout.plan(of: $0, timeZone: timeZone) }
        let lines = max(1, plans.map(\.allDay.count).max() ?? 0)
        let stripHeight = CGFloat(lines) * (stripLine + 2) + 4
        HStack(alignment: .top, spacing: 0) {
            VStack(alignment: .trailing, spacing: 0) {
                Color.clear.frame(height: CalendarMetrics.headerHeight)
                Text(L10n.Upcoming.allDay)
                    .font(.caption)
                    .foregroundStyle(.muted)
                    .fixedSize()
                    .padding(.trailing, 4)
                    .padding(.top, 4)
                    .frame(height: stripHeight, alignment: .top)
                HourGutter(timeZone: timeZone, topInset: 0)
            }
            ForEach(Array(days.enumerated()), id: \.element.id) { index, day in
                column(day, plan: plans[index], stripHeight: stripHeight)
            }
        }
        .environment(\.calendarMetrics, CalendarMetrics(labelHeight: hourLabelHeight))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("upcoming-grid-week")
    }

    private func column(_ day: UpcomingSection, plan: UpcomingDayPlan, stripHeight: CGFloat) -> some View {
        let isToday = day.date == today
        return VStack(spacing: 0) {
            UpcomingDayHeading(date: day.date, today: today, template: "EEEd")
                .frame(height: CalendarMetrics.headerHeight)
            VStack(spacing: 2) {
                ForEach(plan.allDay) { row in
                    UpcomingTaskChip(
                        task: row.task,
                        mark: UpcomingMark(row: row, time: nil),
                        date: day.date,
                        chips: chips
                    )
                }
            }
            .padding(2)
            .frame(maxWidth: .infinity, minHeight: stripHeight, maxHeight: stripHeight, alignment: .top)
            .background(.quaternary.opacity(0.3))
            UpcomingEventColumn(day: day, events: plan.events, timeZone: timeZone, chips: chips)
        }
        .frame(maxWidth: .infinity)
        .background(isToday ? AnyShapeStyle(.tint.opacity(0.06)) : AnyShapeStyle(.clear))
        .border(.quaternary, width: 0.5)
        .modifier(UpcomingDayDrop(target: day.target, drops: drops))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(UpcomingLayout.heading(for: day.date, today: today))
        .accessibilityIdentifier("upcoming-grid-day-\(day.date)")
    }
}

/// The hours of one day of the week grid: its blocks and its time-blocked
/// tasks, at their times.
private struct UpcomingEventColumn: View {
    let day: UpcomingSection
    let events: [UpcomingEvent]
    let timeZone: String
    let chips: UpcomingChipActions
    @Environment(\.calendarMetrics) private var metrics

    var body: some View {
        let from = UpcomingLayout.midnightMs(of: day.date, timeZone: timeZone) ?? day.startMs
        let next = UpcomingLayout.adding(1, to: day.date)
        let to = UpcomingLayout.midnightMs(of: next, timeZone: timeZone) ?? from + 86_400_000
        let blocks = BlockLayout.place(rows: day.blocks, fromMs: from, toMs: to, timeZone: timeZone)
        let placed = BlockLayout.placeEvents(events, fromMs: from, toMs: to)
        GeometryReader { proxy in
            let track = TaskTrack(width: proxy.size.width, shown: !placed.isEmpty)
            ZStack(alignment: .topLeading) {
                HourLines()
                ForEach(blocks) { block in
                    let top = metrics.offset(ms: block.startMs, dayStartMs: from)
                    let bottom = metrics.offset(ms: block.endMs, dayStartMs: from)
                    let lane = max(24, track.blockWidth / CGFloat(block.laneCount))
                    UpcomingBlockEvent(row: block.row, timeZone: timeZone)
                        .frame(width: lane - 2, height: max(14, bottom - top))
                        .offset(x: lane * CGFloat(block.lane) + 1, y: top)
                }
                ForEach(placed) { event in
                    let top = metrics.offset(ms: event.startMs, dayStartMs: from)
                    let bottom = metrics.offset(ms: event.endMs, dayStartMs: from)
                    let lane = max(24, track.taskWidth / CGFloat(event.laneCount))
                    let span = UpcomingClock.span(fromMs: event.startMs, toMs: event.endMs, timeZone: timeZone)
                    UpcomingTaskChip(
                        task: event.task,
                        mark: .time(span),
                        date: day.date,
                        chips: chips,
                        isEvent: true,
                        showsLabel: false
                    )
                    .frame(width: lane - 2, height: max(14, bottom - top))
                    .offset(x: track.taskX + lane * CGFloat(event.lane) + 1, y: top)
                }
            }
        }
        .frame(height: metrics.dayHeight)
    }
}

/// The 14- and 30-day spans: a grid of days in weeks, without hours.
///
/// Each day lists its blocks and time-blocked tasks by time, as events, then
/// its other tasks; in the month grid a day shows its first few and "+N more",
/// which opens the rest of the day.
private struct UpcomingDayGrid: View {
    let grid: UpcomingGrid
    let days: [UpcomingSection]
    let today: CivilDate
    let timeZone: String
    let chips: UpcomingChipActions
    let drops: UpcomingDropActions

    var body: some View {
        let calendar = Calendar.current
        let weeks = UpcomingLayout.weeks(of: days, firstWeekday: calendar.firstWeekday)
        let names = UpcomingLayout.weekdaySymbols(
            firstWeekday: calendar.firstWeekday, symbols: calendar.shortWeekdaySymbols
        )
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                ForEach(names.indices, id: \.self) { index in
                    Text(names[index])
                        .font(.caption)
                        .foregroundStyle(.muted)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 4)
                }
            }
            // The days name themselves; the column titles are for the eye.
            .accessibilityHidden(true)
            ForEach(weeks.indices, id: \.self) { week in
                HStack(alignment: .top, spacing: 0) {
                    ForEach(0..<weeks[week].count, id: \.self) { place in
                        if let day = weeks[week][place] {
                            UpcomingDayCell(
                                grid: grid, day: day, today: today, timeZone: timeZone, chips: chips, drops: drops
                            )
                        } else {
                            Color.clear
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                                .accessibilityHidden(true)
                        }
                    }
                }
                // Every day of a week as tall as its tallest.
                .fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("upcoming-grid-\(grid == .month ? "month" : "fortnight")")
    }
}

/// One day of the two-week or month grid.
private struct UpcomingDayCell: View {
    let grid: UpcomingGrid
    let day: UpcomingSection
    let today: CivilDate
    let timeZone: String
    let chips: UpcomingChipActions
    let drops: UpcomingDropActions

    @State private var showsAll = false

    var body: some View {
        let items = UpcomingLayout.cellItems(of: day, timeZone: timeZone)
        let cell = UpcomingLayout.visible(items, limit: grid.cellLimit, keeping: chips.cursor())
        VStack(alignment: .leading, spacing: 2) {
            UpcomingDayHeading(
                date: day.date,
                today: today,
                // The month is named where it starts and on today, so the
                // grid says which month its numbers are in.
                template: day.date.hasSuffix("-01") || day.date == today ? "MMMd" : "d"
            )
            ForEach(cell.shown) { UpcomingCellView(item: $0, date: day.date, timeZone: timeZone, chips: chips) }
            if cell.more > 0 {
                Button(L10n.Upcoming.more(count: cell.more)) { showsAll = true }
                    .buttonStyle(.borderless)
                    .font(.caption.weight(.medium))
                    .accessibilityIdentifier("upcoming-more-day-\(day.date)")
                    .popover(isPresented: $showsAll) {
                        UpcomingDayPopover(day: day, items: items, today: today, timeZone: timeZone, chips: chips)
                    }
            }
        }
        .padding(4)
        .frame(
            maxWidth: .infinity,
            minHeight: grid == .month ? 96 : 120,
            maxHeight: .infinity,
            alignment: .topLeading
        )
        .background(day.date == today ? AnyShapeStyle(.tint.opacity(0.06)) : AnyShapeStyle(.clear))
        .border(.quaternary, width: 0.5)
        .modifier(UpcomingDayDrop(target: day.target, drops: drops))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(UpcomingLayout.heading(for: day.date, today: today))
        .accessibilityIdentifier("upcoming-grid-day-\(day.date)")
    }
}

/// "+N more", opened: every item of the day.
private struct UpcomingDayPopover: View {
    let day: UpcomingSection
    let items: [UpcomingCellItem]
    let today: CivilDate
    let timeZone: String
    let chips: UpcomingChipActions

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 4) {
                Text(UpcomingLayout.heading(for: day.date, today: today))
                    .font(.headline)
                    .accessibilityAddTraits(.isHeader)
                ForEach(items) { UpcomingCellView(item: $0, date: day.date, timeZone: timeZone, chips: chips) }
            }
            .padding(12)
        }
        .frame(minWidth: 240, idealWidth: 280, maxHeight: 420)
        .presentationCompactAdaptation(.popover)
    }
}

/// One item of a day cell.
private struct UpcomingCellView: View {
    let item: UpcomingCellItem
    let date: CivilDate
    let timeZone: String
    let chips: UpcomingChipActions

    var body: some View {
        switch item {
        case let .block(row, start, end):
            UpcomingBlockEvent(row: row, timeZone: timeZone, span: UpcomingClock.span(
                fromMs: start, toMs: end, timeZone: timeZone
            ))
        case let .event(event):
            UpcomingTaskChip(
                task: event.task,
                mark: .time(UpcomingClock.span(fromMs: event.startMs, toMs: event.endMs, timeZone: timeZone)),
                date: date,
                chips: chips,
                isEvent: true
            )
        case let .task(row):
            UpcomingTaskChip(task: row.task, mark: UpcomingMark(row: row, time: nil), date: date, chips: chips)
        }
    }
}

/// A day's heading on the grids: its date, and Today set apart by a filled
/// badge and by its name, which VoiceOver reads.
private struct UpcomingDayHeading: View {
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
private struct UpcomingDayDrop: ViewModifier {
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
private struct UpcomingBlockEvent: View {
    let row: BlockGridRow
    let timeZone: String
    /// The time, written beside the title where the block is a line of a
    /// day cell rather than placed at its time.
    var span: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 3) {
            Image(systemName: row.isFixed ? "pin.fill" : "rectangle.inset.filled")
                .font(.caption2)
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            if let span {
                Text(span)
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            Text(row.title ?? L10n.Calendar.untitledBlock)
                .font(.caption)
                .lineLimit(span == nil ? 2 : 1)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 4)
        .padding(.vertical, 2)
        .frame(maxWidth: .infinity, maxHeight: span == nil ? .infinity : nil, alignment: .topLeading)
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

    /// What the grid scrolls to when the keyboard's cursor reaches `task`.
    static func scrollID(_ task: EntityRef) -> String { "upcoming-chip/\(task)" }

    var body: some View {
        let selected = chips.isSelected(task.id)
        Button {
            chips.select(task)
        } label: {
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Image(systemName: mark?.symbol ?? "circle")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                Text(task.title)
                    .font(.caption.weight(isEvent ? .medium : .regular))
                    .lineLimit(isEvent && !showsLabel ? 2 : 1)
                Spacer(minLength: 0)
                if showsLabel, let mark {
                    Text(mark.label)
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .fixedSize()
                }
            }
            .padding(.horizontal, 4)
            .padding(.vertical, 2)
            .frame(maxWidth: .infinity, maxHeight: isEvent && !showsLabel ? .infinity : nil, alignment: .topLeading)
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
        .accessibilityLabel(mark.map { "\(task.title), \($0.label)" } ?? task.title)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("upcoming-chip-day-\(date)")
        .id(Self.scrollID(task.id))
    }
}
