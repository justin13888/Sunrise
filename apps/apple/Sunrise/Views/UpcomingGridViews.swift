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
    /// Where a chip says it is on screen.
    let sight: RowSight
}

/// A day of the grids as a drop target, lent by the rows.
struct UpcomingDropActions {
    /// Where the plan on screen moves its tasks.
    let target: UpcomingTarget?
    let drop: ([String], UpcomingTarget) -> Bool
    let hover: (UpcomingTarget, Bool) -> Void
}

extension TaskRows {
    /// The grid is one item of the lazy stack, drawn whole or not at all. So
    /// it has an identity: while it is not drawn, none of its chips has one to
    /// scroll to.
    static let gridID = "upcoming-grid"

    /// Upcoming on a Mac and an iPad at regular width: the Unplanned section,
    /// then the span as a grid, chosen by the span chips (``UpcomingGrid``).
    /// The keyboard walks the same rows as the agenda's, a day at a time
    /// (`model.tasks`).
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
        let takesKeys = model.upcomingPlanner.takesKeys
        return UpcomingStack {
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
            .id(Self.gridID)
        }
        // What a planning key said gets room of its own, so that the first chip
        // can come out from under it. What a drag says is laid over the grid:
        // room that came and went would move the days under the pointer.
        .safeAreaInset(edge: .top, spacing: 0) {
            UpcomingPlanSummary(summary: takesKeys ? summary : nil, sight: sight)
        }
        .overlay(alignment: .top) {
            UpcomingPlanSummary(summary: takesKeys ? nil : summary, sight: sight)
        }
        // The next planning key has to act on a row that can still be read.
        // After a drop the grid stays where the person dropped, unless what
        // came up covers the cursor's row.
        .onChange(of: summary) {
            guard model.upcomingPlanner.nudge != nil else { return sight.uncover(selection.cursor) }
            Task {
                try? await Task.sleep(for: .milliseconds(50)) // the room is laid out by then
                _ = sight.admits(cursor: selection.cursor)
            }
        }
    }

    private var upcomingChipActions: UpcomingChipActions {
        let (selection, planner, focus, keyboard) = (selection, model.upcomingPlanner, focus, keyboard)
        return UpcomingChipActions(
            cursor: { selection.cursor },
            isSelected: { selection.isSelected($0) },
            select: { task in
                tapped(task)
                // The keys go where the click was, as a `List` takes them.
                if focus.wrappedValue != .rows { focus.handToRows(by: keyboard) }
            },
            lend: { id in
                planner.beginDrag([id])
                TaskDragLedger.lend(id)
                return id
            },
            menu: { AnyView(rowMenu($0)) },
            sight: sight
        )
    }

    /// An event's time, as its row's mark writes it.
    func timeMark(_ event: UpcomingEvent) -> UpcomingMark {
        UpcomingMark(event: event, homeZone: timeSettings.homeZone, timeZone: model.timeZone)
    }
}

/// What a drop on a day of the grids would do, over the top of the grid
/// while a drag or the keyboard plans a move. The Unplanned heading says it
/// for a drop there.
private struct UpcomingPlanSummary: View {
    let summary: String?
    let sight: RowSight

    var body: some View {
        if let summary {
            Text(summary)
                .font(.caption.weight(.medium))
                .padding(.horizontal, 10)
                .padding(.vertical, 4)
                .background(.regularMaterial, in: Capsule())
                .modifier(RowCover(sight: sight))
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
/// and time-blocked tasks as events among them, in the lanes the calendar's
/// columns use (``BlockLayout/layOut(rows:tasks:fromMs:toMs:timeZone:)``).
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
    @Environment(\.timeSettings) private var timeSettings

    var body: some View {
        let plans = days.map {
            UpcomingLayout.plan(
                of: $0, defaultDurationS: timeSettings.defaultTaskDurationS, timeZone: timeZone
            )
        }
        let columns = UpcomingLayout.weekColumns(of: days, plans: plans, timeZone: timeZone)
        let home = HomeClock(
            zone: timeSettings.homeZone,
            days: columns.map { CalendarDayBounds(date: $0.date, startMs: $0.fromMs, endMs: $0.toMs) },
            timeZone: timeZone
        )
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
                HourGutter(home: home, topInset: 0)
            }
            ForEach(Array(days.enumerated()), id: \.element.id) { index, day in
                column(day, plan: plans[index], hours: columns[index], stripHeight: stripHeight)
            }
        }
        // A chip shortly before midnight is a line tall however little of the
        // day is left, and so ends below the hours. At a large text size that is
        // past the space the shell leaves, where the list cannot scroll (#1617).
        .padding(.bottom, max(0, hourLabelHeight - 16))
        .environment(\.calendarMetrics, CalendarMetrics(labelHeight: hourLabelHeight, homeLines: home.lines))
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
                    UpcomingBlockEvent(row: row, timeZone: timeZone, writesTime: true)
                }
                ForEach(hours.unreached) { event in
                    UpcomingTaskChip(
                        task: event.task,
                        mark: UpcomingMark(
                            event: event, homeZone: timeSettings.homeZone, timeZone: timeZone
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
    @Environment(\.timeSettings) private var timeSettings

    var body: some View {
        let (from, to) = (hours.fromMs, hours.toMs)
        let layout = BlockLayout.layOut(
            rows: hours.blocks, tasks: hours.events, fromMs: from, toMs: to, timeZone: timeZone
        )
        let marks = Dictionary(uniqueKeysWithValues: hours.events.map {
            ($0.id, UpcomingMark(event: $0, homeZone: timeSettings.homeZone, timeZone: timeZone))
        })
        GeometryReader { proxy in
            ZStack(alignment: .topLeading) {
                HourLines(clock: DayClock(fromMs: from, toMs: to, timeZone: timeZone))
                ForEach(layout.blocks) { block in
                    let top = metrics.offset(clockMs: block.clock.topMs)
                    let bottom = metrics.offset(clockMs: block.clock.bottomMs)
                    let lane = LaneFrame(
                        lane: block.lane, of: block.laneCount, columnWidth: proxy.size.width
                    )
                    UpcomingBlockEvent(row: block.row, timeZone: timeZone)
                        .frame(width: lane.width, height: max(14, bottom - top))
                        .offset(x: lane.x, y: top)
                }
                ForEach(layout.tasks) { event in
                    let top = metrics.offset(clockMs: event.clock.topMs)
                    let bottom = metrics.offset(clockMs: event.clock.bottomMs)
                    let lane = LaneFrame(
                        lane: event.lane, of: event.laneCount, columnWidth: proxy.size.width
                    )
                    UpcomingTaskChip(
                        task: event.task,
                        mark: marks[event.id],
                        date: day.date,
                        chips: chips,
                        isEvent: true,
                        showsLabel: false
                    )
                    .frame(width: lane.width, height: max(14, bottom - top))
                    .offset(x: lane.x, y: top)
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
    @Environment(\.timeSettings) private var timeSettings

    var body: some View {
        let (calendar, start) = (Calendar.current, timeSettings.weekStart)
        let weeks = UpcomingLayout.weeks(of: days, weekStart: start)
        let names = UpcomingLayout.weekdaySymbols(weekStart: start, symbols: calendar.shortWeekdaySymbols)
        let spoken = UpcomingLayout.weekdaySymbols(weekStart: start, symbols: calendar.weekdaySymbols)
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
    @Environment(\.timeSettings) private var timeSettings

    var body: some View {
        let items = UpcomingLayout.cellItems(
            of: day, defaultDurationS: timeSettings.defaultTaskDurationS, timeZone: timeZone
        )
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
    @Environment(\.timeSettings) private var timeSettings

    var body: some View {
        switch item {
        case let .block(row, _, _):
            UpcomingBlockEvent(row: row, timeZone: timeZone, writesTime: true)
        case let .event(event):
            UpcomingTaskChip(
                task: event.task,
                mark: UpcomingMark(event: event, homeZone: timeSettings.homeZone, timeZone: timeZone),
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
