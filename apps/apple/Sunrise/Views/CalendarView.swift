import SwiftUI
import UniformTypeIdentifiers

/// The calendar grid: a day or a week of time blocks.
struct CalendarView: View {
    @Bindable var model: CalendarModel

    @State private var draft: BlockDraftSheet?
    @State private var editing: BlockGridRow?
    @State private var adjusting: BlockConflict?
    @State private var pendingReach: PendingBlockReach?
    /// The hour a key has just moved to, until the grid has scrolled to it.
    @State private var hourSought: Int?
    /// The block, or the tray's task, with the keyboard.
    @FocusState private var focused: String?
    @State private var holders = KeyboardHolders()
    @Environment(\.keymap) private var keymap
    /// How tall an hour label draws at the current text size, which sets how
    /// tall an hour is (``CalendarMetrics``).
    @ScaledMetric(relativeTo: .caption) private var hourLabelHeight: CGFloat = 16
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    private var held: HeldFocus { HeldFocus(focus: $focused, holders: holders) }
    private var blocks: HeldFocus { held.standing(as: "calendar.blocks") }

    var body: some View {
        VStack(spacing: 0) {
            toolbar
            if let note = model.note {
                NoteBanner(text: note) { model.dismissNote() }
            }
            if let error = model.errorMessage {
                NoteBanner(text: error) { model.dismissError() }
            }
            if let note = model.planner.note {
                if model.planner.awaitingDecision {
                    PlanDecisionBanner(text: note, planner: model.planner)
                } else {
                    NoteBanner(text: note) { model.planner.dismissNote() }
                }
            }
            if let error = model.planner.errorMessage {
                NoteBanner(text: error) { model.planner.dismissError() }
            }
            Divider()
            grid
                .standIn(for: blocks)
                .overlay(alignment: .top) { PlanSummaryLine(summary: model.planner.summary) }
        }
        .modifier(CalendarTray(tray: model.tray, model: model, held: held.standing(as: "calendar.tray")))
        .modifier(CalendarKeys(model: model, held: blocks) { hourSought = $0 })
        .task { await model.refresh() }
        .task { await model.follow() }
        .sheet(item: $draft) { pending in
            BlockDraftSheetView(model: model, draft: pending)
        }
        .sheet(item: $editing) { row in
            BlockEditorView(model: model, row: row)
        }
        .sheet(item: $adjusting) { conflict in
            AdjustBlocksView(model: model, conflict: conflict)
        }
        .askingBlockReach($pendingReach)
    }

    /// Span, the date stepper and the snap size.
    ///
    /// Two layouts, chosen by whether the first one fits. Everything in the
    /// wide row has a real intrinsic width — two pickers, three controls and a
    /// date that runs to "Monday 8 September" — and their sum is well over an
    /// iPhone's 402 points, so on a phone this row overflowed: the stepper ran
    /// off the trailing edge and the date between the chevrons was squeezed
    /// into a column of single characters.
    ///
    /// The question really is "does this row fit", and the answer depends on
    /// the date being drawn as much as on the device, so it is asked of the
    /// controls' own widths rather than of a size class. A Mac window and an
    /// iPad take the wide row, with the date wrapping once the text has grown;
    /// an iPhone takes the stacked one.
    ///
    /// One layout that places the same four views either way, rather than a
    /// `ViewThatFits` of a wide row whose date never wrapped and a stacked
    /// one: on an iPad the wide row stopped fitting as the accessibility audit
    /// grew the text, the stacked row's date and Today button replaced the
    /// wide row's, and the audit read the views it lost as text that stopped
    /// following Dynamic Type (#1438). `CalendarToolbarLayout` says why its
    /// choice no longer moves as the text grows.
    private var toolbar: some View {
        CalendarToolbarLayout(dateBelowStepper: dynamicTypeSize.isAccessibilitySize) {
            spanPicker
            HStack(spacing: 12) { stepper }.fixedSize()
            Text(rangeTitle)
                .font(.headline)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            snapPicker
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .accessibilityIdentifier("calendar-toolbar")
    }

    private var spanPicker: some View {
        Picker(L10n.Calendar.span, selection: $model.span) {
            ForEach(CalendarSpan.allCases) { Text($0.title).tag($0) }
        }
        .pickerStyle(.segmented)
        .labelsHidden()
        .help(
            [AppAction.calendarDay, .calendarWeek].map { keymap.help($0.title, for: $0) }
                .joined(separator: "\n")
        )
    }

    /// On iOS the menu's label is drawn here rather than by the picker. The
    /// picker's own is a UIKit button, which can keep the size it had at larger
    /// text after the text has shrunk: the toolbar stayed too tall, and what is
    /// in and below it was not where the accessibility auditor had just read it
    /// (#1575). The padding is the button's.
    private var snapPicker: some View {
        #if os(iOS)
        Menu { snapChoices } label: {
            HStack(spacing: 4) {
                Text(L10n.Calendar.snapMinutes(minutes: model.snapMinutes))
                Image(systemName: "chevron.up.chevron.down").imageScale(.small)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .contentShape(.rect)
        }
        .accessibilityLabel(L10n.Calendar.snap)
        .accessibilityValue(L10n.Calendar.snapMinutes(minutes: model.snapMinutes))
        #else
        snapChoices
        #endif
    }

    private var snapChoices: some View {
        Picker(L10n.Calendar.snap, selection: $model.snapMinutes) {
            ForEach(CalendarModel.snapChoices, id: \.self) {
                Text(L10n.Calendar.snapMinutes(minutes: $0)).tag($0)
            }
        }
    }

    @ViewBuilder
    private var stepper: some View {
        step(L10n.Calendar.previous, .calendarPrevious)
        Button(L10n.Calendar.today) { model.run(.calendarToday) }.boundKey(for: .calendarToday)
        step(L10n.Calendar.next, .calendarNext)
    }

    /// The 44-point frame is on the label: outside it, the hit area stays the glyph's.
    private func step(_ title: String, _ action: AppAction) -> some View {
        Button { model.run(action) } label: {
            Label(title, systemImage: action.symbol).labelStyle(.iconOnly).modifier(MinimumTouchTarget())
        }
        .boundKey(for: action)
    }

    private var rangeTitle: String {
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: model.timeZone)
        formatter.dateFormat = model.span == .day ? "EEEE d MMMM" : "d MMM" // i18n-exempt: a date pattern
        let start = Date(timeIntervalSince1970: Double(model.windowStartMs) / 1000)
        guard model.span == .week else { return formatter.string(from: start) }
        let end = Date(timeIntervalSince1970: Double(model.dayStartMs(offset: 6)) / 1000)
        return "\(formatter.string(from: start)) – \(formatter.string(from: end))"
    }

    private var grid: some View {
        let home = HomeClock(
            zone: model.time.settings.homeZone, days: model.days, timeZone: model.timeZone
        )
        return ScrollViewReader { scroll in ScrollView {
            HStack(alignment: .top, spacing: 0) {
                HourGutter(home: home)
                ForEach(0..<model.span.dayCount, id: \.self) { offset in
                    DayColumn(
                        model: model,
                        dayOffset: offset,
                        showsHeader: model.span == .week,
                        beginDraft: { from, to in
                            draft = BlockDraftSheet(fromMs: from, toMs: to)
                        },
                        edit: { editing = $0 },
                        adjust: { adjusting = $0 },
                        ask: { pendingReach = $0 },
                        held: blocks
                    )
                }
            }
            .padding(.bottom, 24)
        }
        .onChange(of: hourSought) { _, hour in
            guard let hour else { return }
            scroll.scrollTo(HourGutter.id(hour), anchor: .center)
            hourSought = nil
        } }
        .environment(
            \.calendarMetrics, CalendarMetrics(labelHeight: hourLabelHeight, homeLines: home.lines)
        )
    }
}

/// A drag on the grid that has not been committed yet.
///
/// A struct rather than two `@State` numbers so the sheet is `item:`-driven:
/// a `isPresented:` sheet reading two separate pieces of state can be shown
/// before both have been set, which is how a "new block" sheet ends up
/// proposing midnight to midnight.
struct BlockDraftSheet: Identifiable {
    let fromMs: Int64
    let toMs: Int64
    var id: String { "\(fromMs)-\(toMs)" }
}

/// The grid's geometry, in one place so the gutter and the columns cannot
/// disagree; `CalendarView` puts it in the environment for the grid. An hour
/// is 44 points, and more when larger text makes its label taller, so labels
/// never run into each other. A Mac has no Dynamic Type: its hour stays 44.
struct CalendarMetrics {
    static let headerHeight: CGFloat = 24
    static let standard = CalendarMetrics(hourHeight: 44)

    let hourHeight: CGFloat
    var dayHeight: CGFloat { hourHeight * 24 }

    /// The geometry for an hour label `labelHeight` points tall with
    /// `homeLines` lines of the home clock under it (``HomeClock/lines``).
    init(labelHeight: CGFloat, homeLines: Int = 0) {
        self.init(hourHeight: max(44, (labelHeight * CGFloat(1 + homeLines) + 12).rounded()))
    }

    init(hourHeight: CGFloat) {
        self.hourHeight = hourHeight
    }

    /// How far down a day column a time on the clock is, in milliseconds from
    /// midnight (``DayClock``).
    func offset(clockMs: Int64) -> CGFloat {
        CGFloat(clockMs) / 3_600_000 * hourHeight
    }

    /// The time on the clock at a vertical position.
    func clock(at y: CGFloat) -> Int64 { clock(across: max(0, min(dayHeight, y))) }

    /// How much of the clock a drag of `points` crosses.
    func clock(across points: CGFloat) -> Int64 { Int64(points / hourHeight * 3_600_000) }
}

extension EnvironmentValues {
    @Entry var calendarMetrics = CalendarMetrics.standard
}

/// One day's column of the grid.
private struct DayColumn: View {
    let model: CalendarModel
    let dayOffset: Int
    let showsHeader: Bool
    let beginDraft: (Int64, Int64) -> Void
    let edit: (BlockGridRow) -> Void
    let adjust: (BlockConflict) -> Void
    /// Put "which events?" to the person, for a change to a repeating block.
    let ask: (PendingBlockReach) -> Void
    /// What has the keyboard: one of these blocks, which the planning keys
    /// then act on, another day's, or a row of the tray.
    let held: HeldFocus

    @State private var dragFrom: CGFloat?
    @State private var dragTo: CGFloat?
    /// The last snapped position a block drag previewed, so a pointer that
    /// moves within one snap does not ask the planner again.
    @State private var dragSnapped: Int64?
    /// Esc pressed during a block drag: its drop commits nothing.
    @State private var dragCancelled = false
    @Environment(\.calendarMetrics) private var metrics

    private var dayStartMs: Int64 { model.dayStartMs(offset: dayOffset) }
    private var clock: DayClock { model.clock(dayOffset: dayOffset) }

    var body: some View {
        VStack(spacing: 0) {
            if showsHeader {
                Text(header)
                    .font(.caption)
                    .frame(height: CalendarMetrics.headerHeight)
            } else {
                Color.clear.frame(height: CalendarMetrics.headerHeight)
            }
            canvas
        }
        .frame(maxWidth: .infinity)
    }

    private var header: String { day("EEE d") } // i18n-exempt: a date pattern

    private func day(_ format: String) -> String {
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: model.timeZone)
        formatter.dateFormat = format
        return formatter.string(from: Date(timeIntervalSince1970: Double(dayStartMs) / 1000))
    }

    private var canvas: some View {
        GeometryReader { proxy in
            let layout = model.layout(dayOffset: dayOffset)
            let width = proxy.size.width
            ZStack(alignment: .topLeading) {
                HourLines(clock: clock)
                shading
                ForEach(layout.blocks) { placed in
                    BlockChip(
                        placed: placed,
                        columnWidth: width,
                        conflicted: isConflicted(placed),
                        streamName: model.names.stream(placed.row.block.streamId),
                        timeZone: model.timeZone,
                        open: { edit(placed.row) },
                        delete: {
                            reaching(placed.row, .delete) { reach in
                                Task { await model.delete(placed.row, reach: reach) }
                            }
                        },
                        resolve: resolveMenu(for: placed),
                        isMoving: model.planner.moves(placed.row),
                        drag: { mode, points, ended in
                            dragBlock(placed, mode: mode, byPoints: points, ended: ended)
                        }
                    )
                    .modifier(PlanningKeys(held: held, id: placed.id) { key in
                        planKey(key, on: placed)
                    })
                }
                ForEach(layout.tasks) {
                    TaskChip(placed: $0, model: model, dayOffset: dayOffset, columnWidth: width)
                }
                ForEach(layout.ghosts) {
                    PlanGhostView(placed: $0, clock: clock, columnWidth: width)
                }
                if let ghost = ghostRect {
                    RoundedRectangle(cornerRadius: 4)
                        .fill(Color.accentColor.opacity(0.65))
                        .frame(height: max(4, ghost.height))
                        .offset(y: ghost.minY)
                        .allowsHitTesting(false)
                }
            }
            .frame(height: metrics.dayHeight)
            // i18n-exempt: a date pattern
            .modifier(DayColumnName(name: day("EEEE d MMMM"), insideDragAndDrop: true))
            .contentShape(Rectangle())
            .gesture(dragToCreate)
            .modifier(GridTaskDropTarget(model: model, dayOffset: dayOffset))
        }
        .frame(height: metrics.dayHeight)
        .border(.quaternary, width: 0.5)
        // The drop target makes the column an element on iOS, and an unnamed
        // one; named by its day, it holds the blocks drawn on it.
        // i18n-exempt: a date pattern
        .modifier(DayColumnName(name: day("EEEE d MMMM"), insideDragAndDrop: false))
    }

    /// The overlap regions, shaded. `docs/02-domain/time-blocks.md` §Conflicts
    /// asks for exactly this and for the Resolve menu on top of it.
    private var shading: some View {
        ForEach(model.shading(dayOffset: dayOffset)) { placed in
            let place = clock.place(startMs: placed.conflict.fromMs, endMs: placed.conflict.toMs)
            let top = metrics.offset(clockMs: place.topMs)
            let bottom = metrics.offset(clockMs: place.bottomMs)
            Rectangle()
                .fill(Color.orange.opacity(0.22))
                .frame(height: max(2, bottom - top))
                .offset(y: top)
                .allowsHitTesting(false)
                .accessibilityIdentifier("calendar-conflict")
        }
    }

    private var ghostRect: (minY: CGFloat, height: CGFloat)? {
        guard let from = dragFrom, let to = dragTo else { return nil }
        return (min(from, to), abs(to - from))
    }

    private var dragToCreate: some Gesture {
        DragGesture(minimumDistance: 4)
            .onChanged { value in
                if dragFrom == nil { dragFrom = value.startLocation.y }
                dragTo = value.location.y
            }
            .onEnded { value in
                defer {
                    dragFrom = nil
                    dragTo = nil
                }
                guard let drawn = clock.drawn(
                    from: metrics.clock(at: value.startLocation.y),
                    to: metrics.clock(at: value.location.y),
                    snapMinutes: model.snapMinutes
                ) else { return }
                beginDraft(drawn.startMs, drawn.endMs)
            }
    }

    /// **Moving or resizing a block by dragging it.**
    ///
    /// The translation is turned into the snapped instant the held edge is
    /// over — points are the view's unit and the grid's scale is the view's
    /// business — and that is the gesture the planner is sent. Where the
    /// block lands, what moves out of its way and what it would break are
    /// the core's answers, drawn as ghosts while the drag goes on and
    /// committed exactly as drawn on release (`docs/08-features/planner.md`).
    /// Released where it started, or after Esc, it writes nothing.
    ///
    /// One event of a repeating block previews as *this event*, its ghost on
    /// that event alone, and its release asks "which events?" with the plan
    /// still drawn (`planner.md` §Recurring blocks).
    private func dragBlock(
        _ placed: PlacedBlock,
        mode: BlockDragMode,
        byPoints points: CGFloat,
        ended: Bool
    ) {
        let row = placed.row
        let zone = model.timeZone
        let item = GridSpan(
            startMs: timeValueMs(value: row.block.startsAt, tz: zone),
            endMs: timeValueMs(value: row.block.endsAt, tz: zone)
        )
        let held = mode == .move ? item.startMs : item.endMs
        let toMs = clock.dragged(
            mode, item, by: metrics.clock(across: points), snapMinutes: model.snapMinutes
        )
        let planner = model.planner
        guard ended else {
            guard !dragCancelled, toMs != dragSnapped else { return }
            if dragSnapped == nil { self.held.give(to: placed.id) }
            dragSnapped = toMs
            Task { await planner.previewDrag(row, mode: mode, toMs: toMs, timeZone: zone) }
            return
        }
        let cancelled = dragCancelled
        dragSnapped = nil
        dragCancelled = false
        guard !cancelled else { return }
        guard row.recurs else {
            Task { await planner.dropDrag(row, mode: mode, toMs: toMs, timeZone: zone) }
            return
        }
        guard toMs != held else {
            planner.cancel()
            return
        }
        let intent = try? CalendarPlanner.intent(for: row, mode: mode, toMs: toMs, timeZone: zone)
        askPlanned(times: intent.flatMap { row.seriesTimes(after: $0, timeZone: zone) }) { scope in
            Task { await planner.dropDrag(row, mode: mode, toMs: toMs, timeZone: zone, scope: scope) }
        }
    }

    /// "Which events?" for the plan on screen: dismissing it takes the plan
    /// away. `times` is what the question says every event will be given.
    private func askPlanned(times: String?, _ commit: @escaping (OccurrenceScope) -> Void) {
        let planner = model.planner
        ask(.planned(times: times, dismissed: { planner.cancel() }, commit: commit))
    }

    /// A planning key pressed on a block with focus.
    /// Esc during a drag also cancels the drag's drop.
    private func planKey(_ key: PlanKey, on placed: PlacedBlock) -> Bool {
        if key == .cancel, dragSnapped != nil {
            dragCancelled = true
            model.planner.cancel()
            return true
        }
        return model.press(key, on: placed.row, ask: askPlanned)
    }

    /// Make `change` now for a block that does not recur, which asks nothing,
    /// or once the person has said how far a change to this event of a
    /// repeating block reaches. Dismissing the question makes no change.
    private func reaching(
        _ row: BlockGridRow,
        _ action: BlockReachAction,
        _ change: @escaping (BlockEditReach?) -> Void
    ) {
        guard row.recurs else {
            change(nil)
            return
        }
        ask(PendingBlockReach(action: action) { change($0) })
    }

    private func isConflicted(_ placed: PlacedBlock) -> Bool {
        model.conflicts.contains { CalendarModel.isPart(placed, of: $0) }
    }

    /// The conflicts this block is part of, for its Resolve menu.
    private func resolveMenu(for placed: PlacedBlock) -> [ResolveOption] {
        model.conflicts
            .filter { CalendarModel.isPart(placed, of: $0) }
            .compactMap { conflict in
                let otherId = conflict.a == placed.blockId ? conflict.b : conflict.a
                guard let other = model.row(otherId, in: conflict) else { return nil }
                return ResolveOption(
                    conflict: conflict,
                    otherTitle: other.title ?? L10n.Calendar.untitledBlock,
                    keepBoth: { model.keepBoth() },
                    merge: { Task { await model.merge(conflict) } },
                    adjust: { adjust(conflict) }
                )
            }
    }
}
