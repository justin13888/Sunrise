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

    /// The case a hand-written `dueAt < now` gets wrong: a deadline earlier
    /// today is not late.
    @Test
    func aDeadlineEarlierTodayIsNotMarkedLate() {
        let facets = TaskFacets(
            task: Fixture.task(dueAt: .zoned(civil: "2026-03-10T09:00:00", tz: Fixture.zone)),
            nowMs: Fixture.now,
            timeZone: Fixture.zone,
            names: names
        )
        #expect(facets.due?.text == "today")
        #expect(facets.due?.isPast == false)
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

/// The task editor's starting values, and the edit a save makes from them.
///
/// Split from the editor itself (`TaskEditorFields`) so the decisions that
/// can lose data — what a date picker starts at, and what a save writes back —
/// are testable without a window.
@MainActor
struct TaskEditorSeedTests {
    /// Opening the editor on a task with a deadline and saving without
    /// touching the date must leave the deadline where it was.
    ///
    /// It did not: the picker was seeded with `Date()`, so every visit to the
    /// sheet moved the deadline to today.
    @Test
    func aDeadlineSeedsThePickerFromTheTaskNotFromNow() async throws {
        let vault = try await TestVault()
        let deadline: Int64 = 1_800_000_000_000
        let created = try await vault.bridge.submit(.createTask(draft: TaskDraftIn(
            title: "Renew passport",
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: nil,
            scheduledAt: nil,
            dueAt: .instant(at: Timestamp(deadline)),
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: nil
        )))
        guard case let .task(task) = try await vault.bridge.query(
            .entityById(id: created.entity)
        ) else {
            Issue.record("expected a task")
            return
        }

        let due = try #require(task.dueAt)
        let seeded = timeValueMs(value: due, tz: "UTC")
        #expect(seeded == deadline, "the seam resolves it; Swift does not read the enum apart")
        await vault.bridge.shutdown()
    }

    /// Renaming a task with an all-day deadline must leave the deadline a
    /// date. Every save used to send it back as an instant at local
    /// midnight (#515).
    @Test
    func aTitleEditKeepsAnAllDayDeadline() async throws {
        let vault = try await TestVault()
        let created = try await vault.bridge.submit(.createTask(draft: TaskDraftIn(
            title: "Renew passport",
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: nil,
            scheduledAt: nil,
            dueAt: .allDay(date: "2026-03-13"),
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: nil
        )))
        guard case let .task(task) = try await vault.bridge.query(.entityById(id: created.entity)) else {
            Issue.record("expected a task")
            return
        }

        var fields = TaskEditorFields(task: task, zone: Fixture.zone)
        fields.title = "Renew passport now"
        let edit = try fields.edit(of: task)
        #expect(edit.title == "Renew passport now")
        #expect(edit.setDueAt == nil)
        #expect(!edit.clearDueAt)

        _ = try await vault.bridge.submit(.updateTask(id: task.id, edit: edit))
        guard case let .task(saved) = try await vault.bridge.query(.entityById(id: task.id)) else {
            Issue.record("expected a task")
            return
        }
        #expect(saved.title == "Renew passport now")
        #expect(saved.dueAt == .allDay(date: "2026-03-13"))
        await vault.bridge.shutdown()
    }

    /// A deadline of a kind this build does not know is handed back
    /// untouched by a title edit, not replaced by the instant it resolves to
    /// (ADR-0045 §6).
    @Test
    func aTitleEditKeepsAnUnknownDeadline() throws {
        let unknown = TimeValue.unknown(kind: "lunar", raw: Data())
        let task = Fixture.task(dueAt: unknown)

        var fields = TaskEditorFields(task: task, zone: Fixture.zone)
        #expect(fields.hasDue)
        fields.title = "Renew passport now"
        let edit = try fields.edit(of: task)
        #expect(edit.title == "Renew passport now")
        #expect(edit.setDueAt == nil)
        #expect(!edit.clearDueAt)
    }

    /// A first target is a whole day, apart from the deadline, and the switch
    /// for a task held to no date goes out only when it moved.
    @Test
    func aTargetAndTheStaleSwitchAreEditedApartFromTheDeadline() throws {
        let task = Fixture.task(dueAt: .allDay(date: "2026-03-13"))
        var fields = TaskEditorFields(task: task, zone: Fixture.zone)
        #expect(!fields.hasTarget)
        fields.hasTarget = true
        fields.target = Date(timeIntervalSince1970: Double(Fixture.now) / 1000)
        var edit = try fields.edit(of: task)
        #expect(edit.setTargetAt == .allDay(date: "2026-03-10"))
        #expect(edit.setDueAt == nil && !edit.clearDueAt)
        #expect(edit.neverStale == nil)

        let aimed = Fixture.task(targetAt: .allDay(date: "2026-03-11"), neverStale: true)
        fields = TaskEditorFields(task: aimed, zone: Fixture.zone)
        fields.hasTarget = false
        fields.neverStale = false
        edit = try fields.edit(of: aimed)
        #expect(edit.clearTargetAt)
        #expect(edit.neverStale == false)
    }

    /// The sheet left alone saves nothing but what the note editor adds.
    @Test
    func anUntouchedFormIsAnEmptyEdit() throws {
        let task = Fixture.task(
            priority: 2,
            energy: .med,
            estimateS: 90,
            dueAt: .zoned(civil: "2026-03-10T09:00:00", tz: "Europe/Berlin")
        )
        let edit = try TaskEditorFields(task: task, zone: Fixture.zone).edit(of: task)
        #expect(edit.title == nil)
        #expect(edit.setPriority == nil && !edit.clearPriority)
        #expect(edit.setEnergy == nil && !edit.clearEnergy)
        #expect(edit.setEstimatedDurationS == nil && !edit.clearEstimatedDuration)
        #expect(edit.setDueAt == nil && !edit.clearDueAt)
    }
}

/// The editor saves as it goes (#1382), so what one save writes must not be
/// written again by the next, and a form that cannot be written writes
/// nothing.
@MainActor
struct TaskEditorDraftTests {
    /// A draft nobody touched is an empty edit, which the editor skips.
    @Test
    func anUntouchedDraftWritesNothing() throws {
        let task = Fixture.task(priority: 2)
        let edit = try #require(TaskEditorDraft(task: task).edit(of: task))
        #expect(edit == TaskEdit())
    }

    /// An emptied title is not saved, and nothing else in that save is.
    @Test
    func anEmptyTitleIsNotSaved() {
        let task = Fixture.task()
        var draft = TaskEditorDraft(task: task)
        draft.fields.title = "   "
        draft.fields.priority = 1
        #expect(draft.edit(of: task) == nil)
    }

    /// A note change goes out once. After the save that wrote it, a title
    /// edit carries the title and not the note a second time.
    @Test
    func aSavedNoteIsNotWrittenAgain() throws {
        let task = Fixture.task()
        var draft = TaskEditorDraft(task: task)
        draft.note.blocks[0].text = AttributedString("Bring the old one")

        let first = try #require(draft.edit(of: task))
        #expect(first.setBody != nil)
        draft.markSaved()

        draft.fields.title = "Renew passport today"
        let second = try #require(draft.edit(of: task))
        #expect(second.title == "Renew passport today")
        #expect(second.setBody == nil && !second.clearBody)
    }

    /// A task changed under an untouched editor (a synced edit) shows the
    /// new values, and the next save writes nothing back over them.
    @Test
    func anUntouchedDraftFollowsTheTask() throws {
        let old = Fixture.task(priority: 2)
        let new = Fixture.task(title: "Renew passport now", priority: 4)
        var draft = TaskEditorDraft(task: old)

        draft.rebase(from: old, onto: new)

        #expect(draft.fields.title == "Renew passport now")
        #expect(draft.fields.priority == 4)
        #expect(try #require(draft.edit(of: new)) == TaskEdit())
    }

    /// What the user typed and has not saved survives the task changing;
    /// a field they left alone takes the new value and is not written.
    @Test
    func anUnsavedEditSurvivesTheTaskChanging() throws {
        let old = Fixture.task(priority: 2)
        let new = Fixture.task(priority: 4)
        var draft = TaskEditorDraft(task: old)
        draft.fields.title = "Renew passport today"

        draft.rebase(from: old, onto: new)

        #expect(draft.fields.priority == 4)
        let edit = try #require(draft.edit(of: new))
        #expect(edit.title == "Renew passport today")
        #expect(edit.setPriority == nil && !edit.clearPriority)
    }

    /// An undo of a save the editor made is taken, not written over: after
    /// the save, the saved title is the editor's baseline.
    @Test
    func anUndoOfASaveIsNotWrittenBack() throws {
        let before = Fixture.task()
        var draft = TaskEditorDraft(task: before)
        draft.fields.title = "Renew passport today"
        _ = try #require(draft.edit(of: before))
        draft.markSaved()
        let saved = Fixture.task(title: "Renew passport today")
        draft.rebase(from: before, onto: saved)

        draft.rebase(from: saved, onto: before)

        #expect(draft.fields.title == "Renew passport")
        #expect(try #require(draft.edit(of: before)) == TaskEdit())
    }

    /// The same undo, when the list's feed delivers only the undone task
    /// and never the saved one in between.
    @Test
    func anUndoIsTakenWithoutTheSaveArrivingFirst() throws {
        let before = Fixture.task()
        var draft = TaskEditorDraft(task: before)
        draft.fields.title = "Renew passport today"
        _ = try #require(draft.edit(of: before))
        draft.markSaved()

        let undone = Fixture.task(priority: 3)
        draft.rebase(from: before, onto: undone)

        #expect(draft.fields.title == "Renew passport")
        #expect(draft.fields.priority == 3)
    }

    /// A body changed elsewhere replaces an untouched note, and the next save
    /// does not write the old one back.
    @Test
    func anUntouchedNoteFollowsTheTask() throws {
        let old = Fixture.task()
        var new = Fixture.task()
        let blocks: [NoteBlock] = [.paragraph(inline: NoteFixture.plain("From the phone"))]
        new.body = NoteFixture.body(blocks)
        var draft = TaskEditorDraft(task: old)

        draft.rebase(from: old, onto: new)

        #expect(draft.note.noteBlocks == blocks)
        let edit = try #require(draft.edit(of: new))
        #expect(edit.setBody == nil && !edit.clearBody)
    }
}
