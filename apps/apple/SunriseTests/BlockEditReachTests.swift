import Foundation
import Testing

@testable import Sunrise

/// What a move, edit or delete of a block sends, for each answer to "which
/// events?" (`docs/02-domain/time-blocks.md` §Lifecycle).
///
/// Pure, without a vault: no command yet creates a repeating block, so a
/// vault cannot hold one for the model to read back. The core's side of each
/// scope is `crates/sunrise-core/src/engine/tests/series.rs`.
@MainActor
struct BlockEditReachTests {
    private static let tz = "UTC"
    private static let key = "2026-03-11T09:00"
    private static let series = "blk_01000000000000000000000001"

    private func floating(_ civil: String) -> TimeValue {
        .floating(civil: civil)
    }

    private func ms(_ civil: String) -> Int64 {
        timeValueMs(value: floating(civil), tz: Self.tz)
    }

    /// A weekly series anchored on Wednesday 4 March, 09:00–10:00.
    private func anchor() -> BlockItem {
        item(starts: "2026-03-04T09:00:00", ends: "2026-03-04T10:00:00")
    }

    private func item(starts: String, ends: String, kind: String = "flexible") -> BlockItem {
        BlockItem(
            id: Self.series,
            createdAt: 0,
            updatedAt: 0,
            streamId: inboxStreamId(),
            startsAt: floating(starts),
            endsAt: floating(ends),
            title: "Review",
            titleTrackTask: false,
            tasks: [],
            deleted: false,
            kind: kind
        )
    }

    /// Its event on 11 March, as the week query returns it: the event's times
    /// and the event's key.
    private func occurrence() -> BlockGridRow {
        BlockGridRow(
            block: item(starts: "2026-03-11T09:00:00", ends: "2026-03-11T10:00:00"),
            title: "Review",
            taskTitles: [],
            occurrenceKey: Self.key
        )
    }

    private func oneOff() -> BlockGridRow {
        BlockGridRow(
            block: item(starts: "2026-03-11T09:00:00", ends: "2026-03-11T10:00:00"),
            title: "Review",
            taskTitles: []
        )
    }

    /// The editor's form on the event, before anything is changed.
    private func form() throws -> BlockEditorForm {
        try blockEditorForm(block: occurrence().block, tz: Self.tz)
    }

    /// The form with the event an hour later.
    private func anHourLater() throws -> BlockEditorForm {
        var form = try form()
        form.startsAtMs = ms("2026-03-11T10:00:00")
        form.endsAtMs = ms("2026-03-11T11:00:00")
        return form
    }

    private func sentEdit(_ command: CoreCommand?) -> (id: EntityRef, edit: BlockEdit)? {
        guard case let .updateBlock(id, edit)? = command else { return nil }
        return (id, edit)
    }

    private func sentScope(_ command: CoreCommand?) -> (id: EntityRef, scope: EditScopeIn?)? {
        guard case let .deleteBlock(id, scope)? = command else { return nil }
        return (id, scope)
    }

    @Test
    func aBlockThatDoesNotRecurSendsNoScope() throws {
        let sent = try #require(sentEdit(try CalendarModel.updateCommand(
            row: oneOff(), form: anHourLater(), reach: nil, anchor: nil, timeZone: Self.tz
        )))
        #expect(sent.id == Self.series)
        #expect(sent.edit.scope == nil, "the whole block, as before there were repeating ones")
        #expect(sent.edit.startsAt == floating("2026-03-11T10:00:00"))
        let deleted = try #require(sentScope(CalendarModel.deleteCommand(row: oneOff(), reach: nil)))
        #expect(deleted.scope == nil)
    }

    /// The question went unanswered, so nothing is sent: a reach is never
    /// guessed for a change to a repeating block.
    @Test
    func anUnansweredEventSendsNothing() throws {
        #expect(try CalendarModel.updateCommand(
            row: occurrence(), form: anHourLater(), reach: nil, anchor: anchor(), timeZone: Self.tz
        ) == nil)
        #expect(CalendarModel.deleteCommand(row: occurrence(), reach: nil) == nil)
    }

    /// *This event* and *this and following* send the event's own new times
    /// with its key: the core writes them into its exception, or starts the
    /// continuing series at them.
    @Test
    func thisEventAndFollowingSendTheEventsTimesAndKey() throws {
        let cases: [(BlockEditReach, EditScopeIn)] = [
            (.thisEvent, .this(key: Self.key)),
            (.thisAndFollowing, .thisAndFuture(key: Self.key))
        ]
        for (reach, scope) in cases {
            let sent = try #require(sentEdit(try CalendarModel.updateCommand(
                row: occurrence(), form: anHourLater(), reach: reach, anchor: nil, timeZone: Self.tz
            )))
            #expect(sent.id == Self.series)
            #expect(sent.edit.scope == scope)
            #expect(sent.edit.startsAt == floating("2026-03-11T10:00:00"))
            #expect(sent.edit.endsAt == floating("2026-03-11T11:00:00"))
        }
    }

    /// *All events* moves the series' anchor by as much as the event moved,
    /// keeping it on 4 March. Sending the event's own times would re-anchor
    /// the series on 11 March and drop the event before it.
    @Test
    func allEventsShiftsTheAnchorByTheEventsMove() throws {
        let sent = try #require(sentEdit(try CalendarModel.updateCommand(
            row: occurrence(), form: anHourLater(), reach: .allEvents, anchor: anchor(), timeZone: Self.tz
        )))
        #expect(sent.edit.scope == .all)
        #expect(sent.edit.startsAt == floating("2026-03-04T10:00:00"))
        #expect(sent.edit.endsAt == floating("2026-03-04T11:00:00"))
        // And no anchor means nothing correct to send.
        #expect(try CalendarModel.updateCommand(
            row: occurrence(), form: anHourLater(), reach: .allEvents, anchor: nil, timeZone: Self.tz
        ) == nil)
    }

    /// A resize moves only the end, and only the end of the anchor moves.
    @Test
    func allEventsShiftsOnlyTheBoundTheEditSets() throws {
        var longer = try form()
        longer.endsAtMs = ms("2026-03-11T10:30:00")
        let sent = try #require(sentEdit(try CalendarModel.updateCommand(
            row: occurrence(), form: longer, reach: .allEvents, anchor: anchor(), timeZone: Self.tz
        )))
        #expect(sent.edit.startsAt == nil)
        #expect(sent.edit.endsAt == floating("2026-03-04T10:30:00"))
    }

    /// A retitle of every event moves no time.
    @Test
    func allEventsRetitleMovesNothing() throws {
        var retitle = try form()
        retitle.title = "Weekly review"
        let sent = try #require(sentEdit(try CalendarModel.updateCommand(
            row: occurrence(), form: retitle, reach: .allEvents, anchor: anchor(), timeZone: Self.tz
        )))
        #expect(sent.edit.scope == .all)
        #expect(sent.edit.setTitle == "Weekly review")
        #expect(sent.edit.startsAt == nil)
        #expect(sent.edit.endsAt == nil)
    }

    /// An event of a 45-minute series moved, on the night New York's clocks go
    /// back, to 1:30 for the first time and 1:15 for the second. That event is
    /// stored to 2:00, and every other night keeps its 45 minutes (#1544).
    @Test
    func aRepeatedHourLengthensNoOtherEvent() throws {
        let tz = "America/New_York"
        let row = BlockGridRow(
            block: item(starts: "2026-11-01T09:00:00", ends: "2026-11-01T09:45:00"),
            title: "Review",
            taskTitles: [],
            occurrenceKey: "2026-11-01T09:00"
        )
        let anchor = item(starts: "2026-10-04T09:00:00", ends: "2026-10-04T09:45:00")
        var form = try blockEditorForm(block: row.block, tz: tz)
        form.startsAtMs = timeValueMs(value: floating("2026-11-01T01:30:00"), tz: tz)
        form.endsAtMs = form.startsAtMs + 45 * 60_000
        let ends: [(BlockEditReach, String)] = [
            (.thisEvent, "2026-11-01T02:00:00"),
            (.thisAndFollowing, "2026-11-01T02:15:00"),
            (.allEvents, "2026-10-04T02:15:00")
        ]
        for (reach, end) in ends {
            let sent = try #require(sentEdit(try CalendarModel.updateCommand(
                row: row, form: form, reach: reach, anchor: anchor, timeZone: tz
            )))
            #expect(sent.edit.endsAt == floating(end), "\(reach)")
        }
    }

    /// On the night New York's clocks go forward, 2:00 is shown as 3:00, and an
    /// end picked at 3:15 is the end every event gets (#1576).
    @Test
    func aTimePickedFromTheSkippedHourIsTheOneEveryEventGets() throws {
        let tz = "America/New_York"
        let row = BlockGridRow(
            block: item(starts: "2026-03-08T01:00:00", ends: "2026-03-08T02:00:00"),
            title: "Review",
            taskTitles: [],
            occurrenceKey: "2026-03-08T01:00"
        )
        let anchor = item(starts: "2026-03-01T01:00:00", ends: "2026-03-01T02:00:00")
        var form = try blockEditorForm(block: row.block, tz: tz)
        form.endsAtMs = timeValueMs(value: floating("2026-03-08T03:15:00"), tz: tz)
        let ends: [(BlockEditReach, String)] = [
            (.thisEvent, "2026-03-08T03:15:00"),
            (.thisAndFollowing, "2026-03-08T03:15:00"),
            (.allEvents, "2026-03-01T03:15:00")
        ]
        for (reach, end) in ends {
            let sent = try #require(sentEdit(try CalendarModel.updateCommand(
                row: row, form: form, reach: reach, anchor: anchor, timeZone: tz
            )))
            #expect(sent.edit.startsAt == nil, "\(reach)")
            #expect(sent.edit.endsAt == floating(end), "\(reach)")
        }
        #expect(row.seriesTimes(after: form, timeZone: tz) == nil, "every event gets what is on screen")
    }

    /// "Which events?" says what every event will have where that is not what is
    /// on screen: a start left alone at 2:15, which that night shows as 3:15,
    /// and an hour that lasts two on the night the clocks go back. The editor,
    /// a drag and its keyboard nudge ask alike (#1576).
    @Test
    func theQuestionSaysWhatEveryEventWillHave() throws {
        let tz = "America/New_York"
        let formatter = DateFormatter()
        formatter.timeZone = .gmt
        formatter.dateStyle = .none
        formatter.timeStyle = .short
        let said = { (from: String, to: String) in
            let clock = { (civil: String) -> String in
                let ms = timeValueMs(value: .floating(civil: civil), tz: "UTC")
                return formatter.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
            }
            return L10n.Calendar.reachTimes(times: "\(clock(from)) – \(clock(to))")
        }
        let row = { (starts: String, ends: String) in
            BlockGridRow(
                block: self.item(starts: starts, ends: ends),
                title: "Review",
                taskTitles: [],
                occurrenceKey: "key"
            )
        }
        let spring = row("2026-03-08T02:15:00", "2026-03-08T02:45:00")
        let to = timeValueMs(value: floating("2026-03-08T04:00:00"), tz: tz)
        var form = try blockEditorForm(block: spring.block, tz: tz)
        #expect(spring.seriesTimes(after: form, timeZone: tz) == nil, "nothing was changed")
        form.endsAtMs = to
        let told = said("2026-03-08T02:15:00", "2026-03-08T04:00:00")
        #expect(spring.seriesTimes(after: form, timeZone: tz) == told)
        let resize = try CalendarPlanner.intent(for: spring, mode: .resizeEnd, toMs: to, timeZone: tz)
        #expect(spring.seriesTimes(after: resize, timeZone: tz) == told)
        let move = try CalendarPlanner.intent(for: spring, mode: .move, toMs: to, timeZone: tz)
        #expect(spring.seriesTimes(after: move, timeZone: tz) == nil)

        // Over midnight, clock times still, and not the dates of one night.
        let overnight = row("2026-03-07T23:00:00", "2026-03-08T02:30:00")
        form = try blockEditorForm(block: overnight.block, tz: tz)
        form.startsAtMs += 30 * 60_000
        let night = said("2026-03-07T23:30:00", "2026-03-08T02:30:00")
        #expect(overnight.seriesTimes(after: form, timeZone: tz) == night)

        let autumn = row("2026-11-01T01:00:00", "2026-11-01T02:00:00")
        let nine = timeValueMs(value: floating("2026-11-01T09:00:00"), tz: tz)
        let later = try CalendarPlanner.intent(for: autumn, mode: .move, toMs: nine, timeZone: tz)
        let times = autumn.seriesTimes(after: later, timeZone: tz)
        #expect(times == said("2026-11-01T09:00:00", "2026-11-01T10:00:00"))

        #expect(PendingBlockReach(action: .edit) { _ in }.message == L10n.Calendar.reachMessage)
        let asked = PendingBlockReach.planned(times: times, dismissed: {}, commit: { _ in })
        #expect(asked.message == "\(L10n.Calendar.reachMessage)\n\(times ?? "")")
    }

    @Test
    func eachAnswerDeletesAsFarAsItSays() throws {
        let cases: [(BlockEditReach, EditScopeIn)] = [
            (.thisEvent, .this(key: Self.key)),
            (.thisAndFollowing, .thisAndFuture(key: Self.key)),
            (.allEvents, .all)
        ]
        for (reach, scope) in cases {
            let sent = try #require(sentScope(CalendarModel.deleteCommand(row: occurrence(), reach: reach)))
            #expect(sent.id == Self.series)
            #expect(sent.scope == scope)
        }
    }

    /// A conflict names two block ids; it marks only the event it falls on,
    /// not every event of a repeating block.
    @Test
    func aConflictMarksOnlyTheEventItFallsOn() {
        let placed = PlacedBlock(
            row: occurrence(),
            startMs: ms("2026-03-11T09:00:00"),
            endMs: ms("2026-03-11T10:00:00"),
            clock: ClockBounds(topMs: 9 * 3_600_000, bottomMs: 10 * 3_600_000),
            lane: 0,
            laneCount: 1
        )
        let here = BlockConflict(
            a: Self.series, b: "blk_other",
            fromMs: ms("2026-03-11T09:30:00"), toMs: ms("2026-03-11T10:00:00")
        )
        let lastWeek = BlockConflict(
            a: Self.series, b: "blk_other",
            fromMs: ms("2026-03-04T09:30:00"), toMs: ms("2026-03-04T10:00:00")
        )
        let otherBlocks = BlockConflict(
            a: "blk_x", b: "blk_y",
            fromMs: ms("2026-03-11T09:30:00"), toMs: ms("2026-03-11T10:00:00")
        )
        #expect(CalendarModel.isPart(placed, of: here))
        #expect(!CalendarModel.isPart(placed, of: lastWeek))
        #expect(!CalendarModel.isPart(placed, of: otherBlocks))
    }

    @Test
    func aFixedBlockReadsFixedAndEveryOtherKindFlexible() {
        let fixed = BlockGridRow(
            block: item(starts: "2026-03-11T09:00:00", ends: "2026-03-11T10:00:00", kind: "fixed"),
            title: nil,
            taskTitles: []
        )
        #expect(fixed.isFixed)
        #expect(!oneOff().isFixed)
        #expect(occurrence().recurs)
        #expect(!oneOff().recurs)
    }
}
