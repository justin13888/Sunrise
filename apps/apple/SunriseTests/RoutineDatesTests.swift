import Foundation
import Testing

@testable import Sunrise

/// The dates and deadlines of a routine's editor, against a real vault.
@MainActor
struct RoutineDatesTests {
    /// A form left as it opened is no edit; the day, the time, the zone and
    /// both deadlines each go out as the kind chosen for them.
    @Test
    func theDatesOfARoutineAreEditedAndKeptApart() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        await model.create(RoutineModelTests().draft("Vitamins", rule: rule))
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

    /// Made all day, a routine that stopped at a time keeps its last day,
    /// whether that day is left alone, picked again, or switched off and on.
    @Test
    func aRoutineMadeAllDayKeepsItsLastDay() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        var draft = RoutineModelTests().draft("Vitamins", rule: rule)
        let last = Date().addingTimeInterval(5 * 86_400)
        let ms = Timestamp(last.timeIntervalSince1970 * 1000)
        let reader = TimeZone.current.identifier
        draft.endsAtTime = try routineAnchor(ms: ms, allDay: false, pinned: nil, reader: reader)
        await model.create(draft)
        let routine = try #require(model.visible.first)
        let opened = RoutineDates(form: routineEditorForm(routine: routine), now: Date())
        #expect(opened.keepsEndTime)

        let whole = try routineAnchor(ms: ms, allDay: true, pinned: nil, reader: reader)
        for again in [false, true] {
            var dates = opened
            dates.values.allDay = true
            if again {
                dates.values.hasEnd = false
                dates.values.hasEnd = true
                dates.values.ends = opened.values.ends
            }
            #expect(!dates.keepsEndTime)
            #expect(try edit(routine, dates).setEndsAtTime == whole)
        }
        await vault.bridge.shutdown()
    }

    /// A deadline earlier on the day than the task starts is told in the form,
    /// and a whole day has no time for one to be before.
    @Test
    func aDeadlineBeforeTheTaskStartsIsToldInTheForm() throws {
        let day = Calendar.current.startOfDay(for: Date())
        let evening = try #require(Calendar.current.date(bySettingHour: 20, minute: 0, second: 0, of: day))
        var dates = RoutineDates(now: evening)
        #expect(dates.deadlinesInOrder)
        dates.values.deadline.isOn = true
        #expect(dates.deadlinesInOrder, "the end of the day")
        dates.values.deadline.hasTime = true
        #expect(dates.isEarly(dates.values.deadline), "17:00 is before 20:00")
        #expect(!dates.deadlinesInOrder)
        dates.values.deadline.days = 1
        #expect(dates.deadlinesInOrder)
        dates.values.deadline.days = 0
        dates.values.allDay = true
        #expect(dates.deadlinesInOrder)
    }

    private func edit(_ routine: RoutineItem, _ dates: RoutineDates) throws -> RoutineEdit {
        var form = routineEditorForm(routine: routine)
        try dates.apply(to: &form)
        return try routineEditorEdit(routine: routine, form: form)
    }
}
