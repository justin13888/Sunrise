import Foundation
import Testing

@testable import Sunrise

/// Helpers shared by the task tests.
enum Fixture {
    static let zone = "America/New_York"

    /// 2026-03-10T17:00 in New York.
    static let now: UInt64 = {
        var components = DateComponents()
        components.year = 2026
        components.month = 3
        components.day = 10
        components.hour = 17
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: zone) ?? .gmt
        let date = calendar.date(from: components) ?? Date(timeIntervalSince1970: 0)
        return UInt64(date.timeIntervalSince1970 * 1000)
    }()

    static func task(
        id: String = "tsk_01ARZ3NDEKTSV4RRFFQ69G5FAV",
        title: String = "Renew passport",
        state: TaskState = .todo,
        streamId: String = "str_01ARZ3NDEKTSV4RRFFQ69G5FAV",
        contexts: [String] = [],
        priority: UInt8? = nil,
        energy: Energy? = nil,
        estimateS: UInt64? = nil,
        scheduledAt: TimeValue? = nil,
        dueAt: TimeValue? = nil,
        targetAt: TimeValue? = nil,
        constraints: [Constraint] = [],
        blockedBy: [String] = [],
        deferred: Int64 = 0,
        neverStale: Bool = false
    ) -> TaskItem {
        TaskItem(
            id: id,
            createdAt: 0,
            updatedAt: 0,
            title: title,
            body: nil,
            streamId: streamId,
            contexts: contexts,
            state: state,
            priority: priority,
            energy: energy,
            estimatedDurationS: estimateS,
            scheduledAt: scheduledAt,
            dueAt: dueAt,
            schedulingConstraints: constraints,
            completedAt: nil,
            deferredCount: deferred,
            blocks: [],
            blockedBy: blockedBy,
            assignee: nil,
            routineId: nil,
            routineOccurrence: nil,
            reminderLeadS: nil,
            archived: false,
            deleted: false,
            targetAt: targetAt,
            neverStale: neverStale
        )
    }
}

struct TaskFacetsTests {
    private let names = NameBook(
        streams: ["str_01ARZ3NDEKTSV4RRFFQ69G5FAV": "travel"],
        contexts: ["ctx_01ARZ3NDEKTSV4RRFFQ69G5FAV": "errands"]
    )

    /// Every word on a row comes from the seam, so the app and `sunrise-cli`
    /// cannot disagree about what a task says.
    @Test
    func aRowWordsItselfFromTheSharedVocabulary() {
        let facets = TaskFacets(
            task: Fixture.task(
                contexts: ["ctx_01ARZ3NDEKTSV4RRFFQ69G5FAV"],
                priority: 1,
                energy: .med,
                estimateS: 5400,
                dueAt: .allDay(date: "2026-03-11")
            ),
            nowMs: Fixture.now,
            timeZone: Fixture.zone,
            names: names
        )

        #expect(facets.estimate == "1h30m")
        #expect(facets.energy == "med")
        #expect(facets.due == DayLabel(RelativeDay(text: "tomorrow", isPast: false)))
        #expect(facets.streamName == "travel")
        #expect(facets.contextNames == ["errands"])
        #expect(facets.priority == 1)
    }

    /// A deadline or a target missed this morning is late, as the group Today
    /// puts it in says, and its day is still today. A plan for this morning is
    /// not late.
    @Test
    func aDateMissedThisMorningIsTodayAndLate() {
        let morning = TimeValue.zoned(civil: "2026-03-10T09:00:00", tz: Fixture.zone)
        let facets = TaskFacets(
            task: Fixture.task(scheduledAt: morning, dueAt: morning, targetAt: morning),
            nowMs: Fixture.now,
            timeZone: Fixture.zone,
            names: names
        )
        #expect(facets.due == DayLabel(RelativeDay(text: "today", isPast: true)))
        #expect(facets.target == DayLabel(RelativeDay(text: "today", isPast: true)))
        #expect(facets.scheduled == DayLabel(RelativeDay(text: "today", isPast: false)))
    }

    /// At 00:30 with a bedtime of 01:00 it is still the day before, so a task
    /// under "Due today" says today and is not late.
    @Test
    func aRowsDayIsThePlannersDayAndNotTheClocks() {
        let window = DayWindowItem(wake: "07:00:00", sleep: "01:00:00")
        let week: [Weekday] = [.mo, .tu, .we, .th, .fr, .sa, .su]
        let schedule = DayScheduleItem(
            weekday: week.map { WeekdayWindow(day: $0, window: window) }, monthDay: [], date: []
        )
        let halfPastMidnight = timeValueMs(
            value: .zoned(civil: "2026-03-11T00:30:00", tz: Fixture.zone), tz: Fixture.zone
        )
        let facets = TaskFacets(
            task: Fixture.task(dueAt: .allDay(date: "2026-03-10")),
            nowMs: UInt64(halfPastMidnight),
            timeZone: Fixture.zone,
            names: names,
            marks: RowMarks(schedule: schedule)
        )
        #expect(facets.due == DayLabel(RelativeDay(text: "today", isPast: false)))
    }

    @Test
    func aDeadlineLastWeekIsMarkedLate() {
        let facets = TaskFacets(
            task: Fixture.task(dueAt: .allDay(date: "2026-03-03")),
            nowMs: Fixture.now,
            timeZone: Fixture.zone,
            names: names
        )
        #expect(facets.due?.text == "-7d")
        #expect(facets.due?.isPast == true)
    }

    /// A context deleted between the list read and the name read must not
    /// leave a raw id on screen.
    @Test
    func anUnknownIdIsOmittedRatherThanShownRaw() {
        let facets = TaskFacets(
            task: Fixture.task(contexts: ["ctx_01BX5ZZKBKACTAV9WEVGEMMVRZ"]),
            nowMs: Fixture.now,
            timeZone: Fixture.zone,
            names: names
        )
        #expect(facets.contextNames.isEmpty)
    }

    @Test
    func aTaskWithNoFacetsCarriesNone() {
        let facets = TaskFacets(
            task: Fixture.task(),
            nowMs: Fixture.now,
            timeZone: Fixture.zone,
            names: names
        )
        #expect(facets.energy == nil)
        #expect(facets.estimate == nil)
        #expect(facets.due == nil)
        #expect(facets.constraints == nil)
        #expect(!facets.isBlocked)
    }

    /// A target is shown apart from a deadline, and either stands in for the
    /// plan's day.
    @Test
    func aTargetIsNotADeadline() {
        let facets = TaskFacets(
            task: Fixture.task(
                scheduledAt: .allDay(date: "2026-03-10"),
                targetAt: .allDay(date: "2026-03-11")
            ),
            nowMs: Fixture.now,
            timeZone: Fixture.zone,
            names: names
        )
        #expect(facets.target?.text == "tomorrow")
        #expect(facets.due == nil)
        let chips = TaskRowView.chips(facets).map(\.text)
        #expect(chips.contains(L10n.TaskRow.target(when: "tomorrow")))
        #expect(!chips.contains("today"))
    }

    /// Blocked is the core's answer: an edge to a finished task marks nothing.
    @Test
    func blockersAndConstraintsAreVisible() {
        let constraint = Constraint(
            timeOfDay: nil,
            daysOfWeek: [],
            dateRange: nil,
            severity: .hard
        )
        let task = Fixture.task(constraints: [constraint], blockedBy: ["tsk_01BX5ZZKBKACTAV9WEVGEMMVRZ"])
        func facets(_ marks: RowMarks) -> TaskFacets {
            TaskFacets(task: task, nowMs: Fixture.now, timeZone: Fixture.zone, names: names, marks: marks)
        }
        #expect(facets(RowMarks()).constraints == "1 constraint (1 hard)")
        #expect(facets(RowMarks(blocked: [task.id])).isBlocked)
        #expect(!facets(RowMarks()).isBlocked)
    }
}

struct TodayGroupTests {
    private func row(_ id: String, _ group: TodayGroupItem) -> TodayRowItem {
        TodayRowItem(
            task: Fixture.task(id: id),
            group: group,
            deadline: nil,
            lateness: LatenessItem(state: .onTrack, since: nil)
        )
    }

    /// The core's groups in the core's order, its order kept inside each, and
    /// no heading over nothing.
    @Test
    func todayIsCutWhereTheCoreChangesGroup() {
        let groups = TodayGroup.groups(of: [
            row("tsk_1", .planned), row("tsk_2", .planned), row("tsk_3", .dueToday), row("tsk_4", .late)
        ])
        #expect(groups.map(\.group) == [.planned, .dueToday, .late])
        #expect(groups[0].tasks.map(\.id) == ["tsk_1", "tsk_2"])
        #expect(groups[2].tasks.map(\.id) == ["tsk_4"])
        #expect(TodayGroup.groups(of: []).isEmpty)
    }

    @Test
    func lateStartsFoldedAndNothingElseDoes() {
        let folded = [TodayGroupItem.planned, .carriedOver, .dueToday, .late].filter(\.startsFolded)
        #expect(folded == [.late])
    }
}
