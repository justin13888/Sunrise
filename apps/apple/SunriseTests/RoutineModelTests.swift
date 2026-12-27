import Foundation
import Testing

@testable import Sunrise

/// Routines against a real vault, with the cadence read and described by the
/// domain in both directions.
@MainActor
struct RoutineModelTests {
    @Test
    func creatingARoutineFromAPhraseStoresTheRuleThePhraseMeant() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let field = RecurrenceField(text: "every 2 weeks on tue")
        let rule = try #require(field.rule)

        await model.create(draft("Water the plants", rule: rule))

        let routine = try #require(model.visible.first)
        #expect(routine.template.title == "Water the plants")
        #expect(model.cadence(of: routine) == "every 2 weeks on Tu")
        await vault.bridge.shutdown()
    }

    /// The phrase and its description are inverses, and both are the domain's.
    /// A Swift parser would be a second answer to the same question.
    @Test
    func theFieldEchoesBackWhatTheParserUnderstood() throws {
        let field = RecurrenceField(text: "weekdays")
        #expect(field.isValid)
        #expect(field.summary == "every week on Mo, Tu, We, Th, Fr")

        field.text = "every blue moon"
        #expect(!field.isValid)
        let problem: String = try #require(field.problem)
        #expect(problem.contains("blue"), "\(problem)")

        field.text = "   "
        #expect(field.problem == nil, "an empty field is not yet a mistake")
        #expect(!field.isValid)
    }

    /// A rule a newer client wrote, with a frequency this build does not know,
    /// describes back as text the parser refuses. Untouched, the field keeps
    /// the held rule, so the sheet can still save; typed over, it parses.
    @Test
    func anUntouchedFieldKeepsAHeldRuleItCannotReparse() throws {
        let held = Recurrence(
            freq: .unknown("HOURLY"), interval: 1, byDay: [], byMonthDay: [],
            byMonth: [], bySetPos: [], count: nil, until: nil, wkst: nil
        )
        let field = RecurrenceField(held: held)
        #expect(field.text.contains("unrecognised"), "\(field.text)")
        #expect(field.isValid)
        #expect(field.rule?.freq == .unknown("HOURLY"))

        field.text = "every day"
        #expect(field.rule?.freq == .daily)

        field.text = recurrenceSummary(rule: held)
        #expect(field.rule?.freq == .unknown("HOURLY"), "restoring the text restores the rule")
    }

    /// Editing a routine starts from its rule described back, and saving that
    /// unchanged must not rewrite the schedule.
    @Test
    func reSavingAnUneditedCadenceKeepsTheSameRule() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every mon, wed").rule)
        await model.create(draft("Stand-up", rule: rule))
        let before = try #require(model.visible.first)

        // What the editor puts in the field, parsed back the way Save would.
        let field = RecurrenceField(text: model.cadence(of: before))
        let reparsed: Recurrence = try #require(field.rule)
        var edit = RoutineEdit()
        edit.rrule = reparsed
        await model.update(before, edit)

        let after = try #require(model.visible.first)
        #expect(model.cadence(of: after) == "every week on Mo, We")
        await vault.bridge.shutdown()
    }

    @Test
    func aRoutineReportsWhenItNextFires() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        await model.create(draft("Water the plants", rule: rule))
        let routine = try #require(model.visible.first)

        let next = try #require(model.nextLabel(for: routine))
        #expect(["today", "tomorrow"].contains(next.text), "\(next.text)")
        #expect(!next.isPast)
        await vault.bridge.shutdown()
    }

    @Test
    func pausingAndArchivingAreSeparateAndReversible() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        await model.create(draft("Water the plants", rule: rule))
        let routine = try #require(model.visible.first)

        await model.setPaused(routine, true)
        #expect(model.visible.first?.paused == true)

        await model.setArchived(try #require(model.visible.first), true)
        #expect(model.visible.isEmpty, "archived routines leave the list")
        model.showsArchived = true
        await model.refresh()
        #expect(model.routines.first?.archived == true)
        await vault.bridge.shutdown()
    }

    /// A skip takes the next occurrence by the key the core gave it, and an
    /// un-skip gives the same one back.
    @Test
    func aSkippedOccurrenceCanBeGivenBack() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        await model.create(draft("Water the plants", rule: rule, timezone: "Asia/Tokyo"))
        let routine = try #require(model.visible.first)
        let next = try #require(routine.next)
        #expect(model.givesBack(routine).isEmpty)

        await model.skipNext(routine)

        #expect(model.errorMessage == nil)
        let after = try #require(model.visible.first)
        #expect(after.next?.key != next.key)
        let skipped = try #require(model.givesBack(after).first)
        #expect(skipped.key == next.key)

        await model.unskip(skipped, of: after)

        #expect(model.errorMessage == nil)
        let back = try #require(model.visible.first)
        #expect(back.next?.key == next.key)
        #expect(model.givesBack(back).isEmpty)
        await vault.bridge.shutdown()
    }

    /// Deleting a routine is undone by a restore (ADR-0065 §3), so the model
    /// raises no note saying it cannot be, and Undo brings the routine back.
    @Test
    func deletingARoutineCanBeUndone() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let undo = UndoModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        await model.create(draft("Water the plants", rule: rule))
        let routine = try #require(model.visible.first)

        await model.delete(routine)

        #expect(model.visible.isEmpty)
        #expect(model.undoNote == nil)

        await undo.undo()
        await model.refresh()

        #expect(undo.errorMessage == nil)
        #expect(model.visible.map(\.id) == [routine.id])
        await vault.bridge.shutdown()
    }

    /// A form left as it opened is no edit; the day, the time, the zone and
    /// both deadlines each go out as the kind chosen for them.
    @Test
    func theDatesOfARoutineAreEditedAndKeptApart() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        await model.create(draft("Vitamins", rule: rule))
        let routine = try #require(model.visible.first)
        var dates = RoutineDates(form: routineEditorForm(routine: routine), now: Date())

        var edit = try self.edit(routine, dates)
        #expect(edit.setStartsAtTime == nil && edit.template == nil)
        #expect(edit.setEndsAtTime == nil && !edit.clearEndsAt)

        dates.values.allDay = true
        dates.values.hasEnd = true
        dates.values.ends = dates.values.starts.addingTimeInterval(30 * 86_400)
        dates.values.deadline.isOn = true
        dates.values.deadline.days = 2
        edit = try self.edit(routine, dates)
        #expect(await model.update(routine, edit), "\(model.errorMessage ?? "")")

        let stored = try #require(model.visible.first)
        guard case .allDay = stored.startsAtTime, case .allDay = stored.endsAtTime else {
            Issue.record("the start and the end are days")
            return
        }
        #expect(stored.template.hardDueOffset?.days == 2)
        #expect(stored.template.hardDueOffset?.minuteOfDay == nil)
        #expect(stored.template.targetOffset == nil)

        dates = RoutineDates(form: routineEditorForm(routine: stored), now: Date())
        #expect(dates.values.allDay)
        #expect(try self.edit(stored, dates).setStartsAtTime == nil)
        dates.values.allDay = false
        dates.values.zone = "Asia/Tokyo"
        guard case let .zoned(_, tz)? = try self.edit(stored, dates).setStartsAtTime else {
            Issue.record("a pinned time is zoned")
            return
        }
        #expect(tz == "Asia/Tokyo")
        dates.values.ends = dates.values.starts.addingTimeInterval(-86_400)
        #expect(!dates.endsInOrder)
        await vault.bridge.shutdown()
    }

    /// An edit of one occurrence is an edit of its task: the routine and the
    /// other occurrences stay, and Undo takes it back.
    @Test
    func oneOccurrenceIsEditedAlone() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let undo = UndoModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        await model.create(draft("Stretch", rule: rule))
        let routine = try #require(model.visible.first)
        let next = try #require(await model.nextTask(of: routine))

        var edit = TaskEdit()
        edit.title = "Stretch with the band"
        #expect(await model.apply(edit, to: next))
        #expect(await model.nextTask(of: routine)?.title == "Stretch with the band")
        #expect(model.visible.first?.template.title == "Stretch")

        await undo.undo()
        #expect(undo.errorMessage == nil)
        #expect(await model.nextTask(of: routine)?.title == "Stretch")
        await vault.bridge.shutdown()
    }

    private func edit(_ routine: RoutineItem, _ dates: RoutineDates) throws -> RoutineEdit {
        var form = routineEditorForm(routine: routine)
        try dates.apply(to: &form)
        return try routineEditorEdit(routine: routine, form: form)
    }

    private func draft(
        _ title: String,
        rule: Recurrence,
        timezone: String = "UTC"
    ) -> RoutineDraftIn {
        RoutineDraftIn(
            template: Template(
                title: title,
                streamId: inboxStreamId(),
                contexts: [],
                energy: nil,
                priority: nil,
                estimatedDurationS: nil,
                body: nil
            ),
            rrule: rule,
            timezone: timezone,
            startsAt: Timestamp(Date().timeIntervalSince1970 * 1000),
            endsAt: nil,
            schedulingConstraints: [],
            catchupPolicy: .skip
        )
    }
}
