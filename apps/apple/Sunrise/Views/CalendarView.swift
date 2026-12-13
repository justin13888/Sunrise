import SwiftUI
import UniformTypeIdentifiers

/// The calendar grid: a day or a week of time blocks.
struct CalendarView: View {
    @Bindable var model: CalendarModel

    @State private var draft: BlockDraftSheet?
    @State private var editing: BlockGridRow?
    @State private var adjusting: BlockConflict?
    @State private var pendingReach: PendingBlockReach?
    /// How tall an hour label draws at the current text size, which sets how
    /// tall an hour is (``CalendarMetrics``).
    @ScaledMetric(relativeTo: .caption) private var hourLabelHeight: CGFloat = 16
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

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
                .overlay(alignment: .top) { PlanSummaryLine(summary: model.planner.summary) }
        }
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
    /// `ViewThatFits` rather than a size class or a width test, because the
    /// question really is "does this row fit", and the answer depends on the
    /// date being drawn as much as on the device. A Mac window and an iPad
    /// take the wide row; an iPhone takes the stacked one.
    private var toolbar: some View {
        ViewThatFits(in: .horizontal) {
            wideToolbar
            stackedToolbar
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .accessibilityIdentifier("calendar-toolbar")
    }

    private var wideToolbar: some View {
        HStack(spacing: 12) {
            spanPicker.frame(width: 140)
            stepper
            dateLabel
            Spacer()
            snapPicker.frame(width: 130)
        }
    }

    /// The stepper and the date share a row, and at the accessibility text
    /// sizes the date takes a line of its own below the stepper. The date
    /// wraps at its words rather than being cut or shrunk: the stepper keeps
    /// its width, so the date is never offered less than a word, which is
    /// what once wrapped it into a column of single characters.
    ///
    /// `AnyLayout` rather than a third `ViewThatFits` candidate, so the date
    /// stays the same view as the text grows (see `FocusStatsStrip`).
    private var stackedToolbar: some View {
        let dateRow = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
            : AnyLayout(HStackLayout(spacing: 12))
        return VStack(spacing: 8) {
            HStack(spacing: 12) {
                spanPicker
                snapPicker
                    .labelsHidden()
                    .fixedSize()
            }
            dateRow {
                HStack(spacing: 12) { stepper }.fixedSize()
                Text(rangeTitle)
                    .font(.headline)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    private var spanPicker: some View {
        Picker(L10n.Calendar.span, selection: $model.span) {
            ForEach(CalendarSpan.allCases) { Text($0.title).tag($0) }
        }
        .pickerStyle(.segmented)
        .labelsHidden()
    }

    private var snapPicker: some View {
        Picker(L10n.Calendar.snap, selection: $model.snapMinutes) {
            ForEach(CalendarModel.snapChoices, id: \.self) {
                Text(L10n.Calendar.snapMinutes(minutes: $0)).tag($0)
            }
        }
    }

    @ViewBuilder
    private var stepper: some View {
        step(L10n.Calendar.previous, "chevron.left", by: -1)
        Button(L10n.Calendar.today) { Task { await model.goToToday() } }
        step(L10n.Calendar.next, "chevron.right", by: 1)
    }

    /// The 44-point frame is on the label: outside it, the hit area stays the glyph's.
    private func step(_ title: String, _ symbol: String, by offset: Int) -> some View {
        Button { Task { await model.step(offset) } } label: {
            Label(title, systemImage: symbol).labelStyle(.iconOnly).modifier(MinimumTouchTarget())
        }
    }

    /// The date in the wide row, whole, on one line: a row too narrow for it
    /// does not fit, and `toolbar` takes the stacked one.
    private var dateLabel: some View {
        Text(rangeTitle).font(.headline).fixedSize()
    }

    private var rangeTitle: String {
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: model.timeZone)
        formatter.dateFormat = model.span == .day ? "EEEE d MMMM" : "d MMM"
        let start = Date(timeIntervalSince1970: Double(model.windowStartMs) / 1000)
        guard model.span == .week else { return formatter.string(from: start) }
        let end = Date(timeIntervalSince1970: Double(model.dayStartMs(offset: 6)) / 1000)
        return "\(formatter.string(from: start)) – \(formatter.string(from: end))"
    }

    private var grid: some View {
        ScrollView {
            HStack(alignment: .top, spacing: 0) {
                HourGutter(timeZone: model.timeZone)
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
                        ask: { pendingReach = $0 }
                    )
                }
            }
            .padding(.bottom, 24)
        }
        .environment(\.calendarMetrics, CalendarMetrics(labelHeight: hourLabelHeight))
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

    /// The geometry for an hour label `labelHeight` points tall.
    init(labelHeight: CGFloat) {
        self.init(hourHeight: max(44, (labelHeight + 12).rounded()))
    }

    init(hourHeight: CGFloat) {
        self.hourHeight = hourHeight
    }

    /// Where an instant sits in a day column.
    func offset(ms: Int64, dayStartMs: Int64) -> CGFloat {
        CGFloat(ms - dayStartMs) / 3_600_000 * hourHeight
    }

    /// The instant at a vertical position.
    func instant(at y: CGFloat, dayStartMs: Int64) -> Int64 {
        dayStartMs + Int64(max(0, min(dayHeight, y)) / hourHeight * 3_600_000)
    }
}

extension EnvironmentValues {
    @Entry var calendarMetrics = CalendarMetrics.standard
}

/// The rule at each hour of a day column, as tall as the grid's hour. Shared
/// with Upcoming's week grid, so the two grids rule their hours alike.
struct HourLines: View {
    @Environment(\.calendarMetrics) private var metrics

    var body: some View {
        VStack(spacing: 0) {
            ForEach(0..<24, id: \.self) { _ in
                Divider()
                Spacer(minLength: 0).frame(height: metrics.hourHeight - 1)
            }
        }
        // Rules, not content: the gutter's labels say which hour each is.
        .accessibilityHidden(true)
    }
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

    @State private var dragFrom: CGFloat?
    @State private var dragTo: CGFloat?
    /// The last snapped position a block drag previewed, so a pointer that
    /// moves within one snap does not ask the planner again.
    @State private var dragSnapped: Int64?
    /// Esc pressed during a block drag: its drop commits nothing.
    @State private var dragCancelled = false
    /// The block with keyboard focus, which the planning keys act on.
    @FocusState private var focusedBlock: String?
    @Environment(\.calendarMetrics) private var metrics

    private var dayStartMs: Int64 { model.dayStartMs(offset: dayOffset) }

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

    private var header: String { day("EEE d") }

    private func day(_ format: String) -> String {
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: model.timeZone)
        formatter.dateFormat = format
        return formatter.string(from: Date(timeIntervalSince1970: Double(dayStartMs) / 1000))
    }

    private var canvas: some View {
        GeometryReader { proxy in
            let tasks = model.placedTasks(dayOffset: dayOffset)
            let ghosts = model.planner.ghosts(
                fromMs: dayStartMs,
                toMs: model.dayStartMs(offset: dayOffset + 1),
                timeZone: model.timeZone
            )
            let showsTasks = !tasks.isEmpty || ghosts.contains(where: \.isTask)
            let track = TaskTrack(width: proxy.size.width, shown: showsTasks)
            ZStack(alignment: .topLeading) {
                hourLines
                shading
                ForEach(model.placed(dayOffset: dayOffset)) { placed in
                    BlockChip(
                        placed: placed,
                        width: track.blockWidth,
                        dayStartMs: dayStartMs,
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
                    .modifier(PlanningKeys(focus: $focusedBlock, id: placed.id) { chord in
                        planKey(chord, on: placed)
                    })
                }
                ForEach(tasks) { TaskChip(placed: $0, model: model, dayOffset: dayOffset, track: track) }
                ForEach(ghosts) { ghost in
                    PlanGhostView(ghost: ghost, dayStartMs: dayStartMs, width: track.width(of: ghost))
                        .offset(x: track.x(of: ghost))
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
            .modifier(DayColumnName(name: day("EEEE d MMMM"), insideDragAndDrop: true))
            .contentShape(Rectangle())
            .gesture(dragToCreate)
            .modifier(GridTaskDropTarget(model: model, dayOffset: dayOffset))
        }
        .frame(height: metrics.dayHeight)
        .border(.quaternary, width: 0.5)
        // The drop target makes the column an element on iOS, and an unnamed
        // one; named by its day, it holds the blocks drawn on it.
        .modifier(DayColumnName(name: day("EEEE d MMMM"), insideDragAndDrop: false))
    }

    private var hourLines: some View { HourLines() }

    /// The overlap regions, shaded. `docs/02-domain/time-blocks.md` §Conflicts
    /// asks for exactly this and for the Resolve menu on top of it.
    private var shading: some View {
        ForEach(model.shading(dayOffset: dayOffset)) { placed in
            let top = metrics.offset(ms: placed.conflict.fromMs, dayStartMs: dayStartMs)
            let bottom = metrics.offset(ms: placed.conflict.toMs, dayStartMs: dayStartMs)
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
                let start = model.snap(
                    metrics.instant(at: value.startLocation.y, dayStartMs: dayStartMs),
                    dayOffset: dayOffset
                )
                let end = model.snap(
                    metrics.instant(at: value.location.y, dayStartMs: dayStartMs),
                    dayOffset: dayOffset
                )
                let from = min(start, end)
                // A block must end after it starts; a flick that snapped to one
                // slot becomes one slot long rather than being rejected.
                let to = max(end, from + Int64(model.snapMinutes) * 60_000)
                beginDraft(from, to)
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
        let held = timeValueMs(value: mode == .move ? row.block.startsAt : row.block.endsAt, tz: zone)
        let deltaMs = Int64(points / metrics.hourHeight * 3_600_000)
        let toMs = model.snap(held + deltaMs, dayOffset: dayOffset)
        let planner = model.planner
        guard ended else {
            guard !dragCancelled, toMs != dragSnapped else { return }
            if dragSnapped == nil { focusedBlock = placed.id }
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
        askPlanned { scope in
            Task { await planner.dropDrag(row, mode: mode, toMs: toMs, timeZone: zone, scope: scope) }
        }
    }

    /// "Which events?" for the plan on screen: dismissing it takes the plan
    /// away.
    private func askPlanned(_ commit: @escaping (OccurrenceScope) -> Void) {
        let planner = model.planner
        ask(.planned(dismissed: { planner.cancel() }, commit: commit))
    }

    /// A planning key pressed on a block with focus (``Keymap/planning``).
    /// Esc during a drag also cancels the drag's drop.
    private func planKey(_ chord: KeyChord, on placed: PlacedBlock) -> Bool {
        guard let key = Keymap.planKey(for: chord) else { return false }
        let planner = model.planner
        switch key {
        case .cancel:
            guard dragSnapped != nil || planner.plan != nil || planner.nudge != nil else { return false }
            dragCancelled = dragSnapped != nil
            planner.cancel()
            return true
        case .commit:
            guard planner.plan != nil else { return false }
            // A nudge of one event asks how far it reaches before it commits;
            // a changed plan waiting on Return already carries its answer.
            if planner.plansOccurrence, !planner.awaitingDecision {
                askPlanned { scope in Task { await planner.commitPlan(reaching: scope) } }
                return true
            }
        default:
            break
        }
        let (snap, zone) = (model.snapMinutes, model.timeZone)
        Task { await planner.press(key, on: placed.row, snapMinutes: snap, timeZone: zone) }
        return true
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
