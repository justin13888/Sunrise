import SwiftUI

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
            isSelected: { selection.isSelected($0) },
            select: { task in
                tapped(task)
                // The keys go where the click was, as a `List` takes them.
                if focus.wrappedValue != .rows { focus.handToRows() }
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
        let columns = UpcomingLayout.weekColumns(of: days, plans: plans, timeZone: timeZone)
        let lines = max(1, zip(plans, columns).map { $0.allDay.count + $1.unreachedCount }.max() ?? 0)
        let stripHeight = CGFloat(lines) * (max(stripLine, UpcomingTaskChip.minHeight) + 2) + 4
        HStack(alignment: .top, spacing: 0) {
            VStack(alignment: .trailing, spacing: 0) {
                Color.clear.frame(height: CalendarMetrics.headerHeight)
                Text(L10n.Upcoming.allDay)
                    .font(.caption)
                    .foregroundStyle(.muted)
                    .fixedSize()
                    .accessibilityIdentifier("upcoming.all-day")
                    .padding(.trailing, 4)
                    .padding(.top, 4)
                    .frame(height: stripHeight, alignment: .top)
                HourGutter(timeZone: timeZone, topInset: 0)
            }
            ForEach(Array(days.enumerated()), id: \.element.id) { index, day in
                column(day, plan: plans[index], hours: columns[index], stripHeight: stripHeight)
            }
        }
        .environment(\.calendarMetrics, CalendarMetrics(labelHeight: hourLabelHeight))
        .accessibilityElement(children: .contain)
        // Named, so VoiceOver says what it has entered and the auditor does
        // not find an unnamed container around the days (#1429).
        .accessibilityLabel(L10n.Upcoming.title)
        .accessibilityValue(L10n.Upcoming.spanDays(count: days.count))
        .accessibilityIdentifier("upcoming-grid-week")
    }

    private func column(
        _ day: UpcomingSection,
        plan: UpcomingDayPlan,
        hours: UpcomingWeekColumn,
        stripHeight: CGFloat
    ) -> some View {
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
                ForEach(hours.unreachedBlocks, id: \.gridKey) { row in
                    UpcomingBlockEvent(row: row, timeZone: timeZone, span: UpcomingClock.span(
                        fromMs: timeValueMs(value: row.block.startsAt, tz: timeZone),
                        toMs: timeValueMs(value: row.block.endsAt, tz: timeZone),
                        timeZone: timeZone
                    ))
                }
                ForEach(hours.unreached) { event in
                    UpcomingTaskChip(
                        task: event.task,
                        mark: .time(
                            UpcomingClock.span(fromMs: event.startMs, toMs: event.endMs, timeZone: timeZone)
                        ),
                        date: day.date,
                        chips: chips,
                        isEvent: true
                    )
                }
            }
            .padding(2)
            .frame(maxWidth: .infinity, minHeight: stripHeight, maxHeight: stripHeight, alignment: .top)
            .background(.quaternary.opacity(0.3))
            UpcomingEventColumn(day: day, hours: hours, timeZone: timeZone, chips: chips)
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

/// The hours of one day of the week grid: the blocks and time-blocked tasks
/// in them, at their times, whichever planner day lists them.
private struct UpcomingEventColumn: View {
    let day: UpcomingSection
    let hours: UpcomingWeekColumn
    let timeZone: String
    let chips: UpcomingChipActions
    @Environment(\.calendarMetrics) private var metrics

    var body: some View {
        let (from, to) = (hours.fromMs, hours.toMs)
        let blocks = BlockLayout.place(rows: hours.blocks, fromMs: from, toMs: to, timeZone: timeZone)
        let placed = BlockLayout.placeEvents(hours.events, fromMs: from, toMs: to)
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
                    let span = UpcomingClock.span(
                        fromMs: event.startMs, toMs: event.endMs, timeZone: timeZone
                    )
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
        let spoken = UpcomingLayout.weekdaySymbols(
            firstWeekday: calendar.firstWeekday, symbols: calendar.weekdaySymbols
        )
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                ForEach(names.indices, id: \.self) { index in
                    // A column's title, read by its whole name. Hidden, the
                    // auditor reports drawn text the accessibility API omits.
                    Text(names[index])
                        .font(.caption)
                        .foregroundStyle(.muted)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 4)
                        .accessibilityLabel(spoken[index])
                        .accessibilityAddTraits(.isHeader)
                }
            }
            ForEach(weeks.indices, id: \.self) { week in
                HStack(alignment: .top, spacing: 0) {
                    ForEach(0..<weeks[week].count, id: \.self) { place in
                        if let day = weeks[week][place] {
                            UpcomingDayCell(
                                grid: grid,
                                day: day,
                                today: today,
                                timeZone: timeZone,
                                chips: chips,
                                drops: drops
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
        .accessibilityLabel(L10n.Upcoming.title)
        .accessibilityValue(L10n.Upcoming.spanDays(count: days.count))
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
            ForEach(cell.shown) { item in
                UpcomingCellView(item: item, date: day.date, timeZone: timeZone, chips: chips)
            }
            if cell.more > 0 {
                Button(L10n.Upcoming.more(count: cell.more)) { showsAll = true }
                    .buttonStyle(.borderless)
                    .font(.caption.weight(.medium))
                    .accessibilityIdentifier("upcoming-more-day-\(day.date)")
                    .popover(isPresented: $showsAll) {
                        UpcomingDayPopover(
                            day: day, items: items, today: today, timeZone: timeZone, chips: chips
                        )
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
                ForEach(items) { item in
                    UpcomingCellView(item: item, date: day.date, timeZone: timeZone, chips: chips)
                }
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
                isEvent: true,
                wrapsMark: true
            )
        case let .task(row):
            UpcomingTaskChip(
                task: row.task,
                mark: UpcomingMark(row: row, time: nil),
                date: date,
                chips: chips,
                wrapsMark: true
            )
        }
    }
}
