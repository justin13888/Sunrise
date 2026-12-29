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

    /// Days that passed undone are listed until each is done or dropped, and
    /// Drop all is one step to undo. The vault reads the real clock, so they
    /// are made by a routine that queues them and is then told to skip.
    @Test
    func missedOccurrencesAreDoneOrDropped() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let undo = UndoModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        var draft = self.draft("Stretch", rule: rule)
        draft.startsAt = Timestamp((Date().timeIntervalSince1970 - 5 * 86_400) * 1000)
        draft.catchupPolicy = .queue
        await model.create(draft)
        #expect(model.lapsed.isEmpty, "a queue keeps each one in the lists")
        var skip = RoutineEdit()
        skip.catchupPolicy = .skip
        await model.update(try #require(model.visible.first), skip)

        let missed = model.lapsed
        #expect(missed.count >= 4)
        #expect(missed.allSatisfy { $0.title == "Stretch" && model.lapsedLabel(for: $0)?.isPast == true })

        await model.complete(try #require(missed.first))
        #expect(model.errorMessage == nil)
        #expect(model.lapsed.map(\.id) == missed.dropFirst().map(\.id))
        await model.drop([missed[1]])
        #expect(model.lapsed.map(\.id) == missed.dropFirst(2).map(\.id))

        await model.drop(model.lapsed)
        #expect(model.lapsed.isEmpty)
        await undo.undo()
        #expect(undo.errorMessage == nil)
        // Open again, each in the ordinary lists: a person gave it back, so
        // the policy that let go of it no longer decides.
        var states: [TaskState] = []
        for task in missed {
            guard case let .task(now) = try await vault.bridge.query(.entityById(id: task.id))
            else { continue }
            states.append(now.state)
        }
        let given = Array(repeating: TaskState.todo, count: missed.count - 2)
        #expect(states == [.done, .cancelled] + given, "one step gives all back")
        await vault.bridge.shutdown()
    }

    /// A write other devices are too old for names them, and says what to do,
    /// with no id in it.
    @Test
    func aRefusalForOlderDevicesNamesThem() {
        let ids = ["0a", "0b", "0c"].map { String(repeating: $0, count: 16) }
        let refused = { (ids: [String]) in
            BindingError.FeatureUnsupportedByDevices(
                message: "enabling `routine.all_day` needs \(ids.count) other device(s) to update first: "
                    + ids.joined(separator: ", ")
            )
        }
        let names = [ids[0]: "Phone", ids[1]: "Studio Mac"]
        #expect(
            RoutineModel.refusal(refused([ids[0]]), devices: names)
                == L10n.RoutineEditor.updateDevices(count: 1, names: "Phone")
        )
        let all = RoutineModel.refusal(refused(ids), devices: names)
        for name in ["Phone", "Studio Mac", L10n.RoutineEditor.unnamedDevices(count: 1)] {
            #expect(all.contains(name), "\(all)")
        }
        #expect(!all.contains("routine.all_day") && !ids.contains { all.contains($0) })
    }

    /// A routine whose next task is made asks which to edit; one that starts
    /// far ahead has none, so the editor opens on the routine alone.
    @Test
    func editingAsksOnlyWhenATaskCanBeEditedAlone() async throws {
        let vault = try await TestVault()
        let model = RoutineModel(bridge: vault.bridge)
        let rule = try #require(RecurrenceField(text: "every day").rule)
        var draft = self.draft("Swim", rule: rule)
        draft.startsAt = Timestamp((Date().timeIntervalSince1970 + 90 * 86_400) * 1000)
        await model.create(draft)
        #expect(await model.whatToEdit(of: try #require(model.visible.first)) == .routine)

        await model.create(self.draft("Stretch", rule: rule))
        let stretch = try #require(model.visible.first { $0.template.title == "Stretch" })
        guard case let .ask(next) = await model.whatToEdit(of: stretch) else {
            Issue.record("it asks which to edit")
            await vault.bridge.shutdown()
            return
        }
        #expect(next.title == "Stretch" && next.id == stretch.next?.task)
        await vault.bridge.shutdown()
    }

    func draft(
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
