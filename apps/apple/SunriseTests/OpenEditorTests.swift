import Foundation
import Testing

@testable import Sunrise

/// An open editor works from the task as the vault holds it now, whatever it
/// was opened from (#1479).
@MainActor
struct OpenEditorTests {
    private func add(_ title: String, _ list: TaskListModel) async throws -> TaskItem {
        await list.create(TaskDraftIn(
            title: title, body: nil, streamId: nil, contexts: [], priority: nil,
            energy: nil, estimatedDurationS: nil, scheduledAt: nil, dueAt: nil,
            schedulingConstraints: [], assignee: nil, reminderLeadS: nil
        ))
        return try #require(list.tasks.first { $0.title == title })
    }

    private func stored(_ id: EntityRef, _ bridge: CoreBridge) async throws -> TaskItem {
        guard case let .task(task) = try await bridge.query(.entityById(id: id)) else {
            throw CocoaError(.fileNoSuchFile)
        }
        return task
    }

    private func editor(_ task: TaskItem, _ list: TaskListModel) -> TaskEditorModel {
        TaskEditorModel(task: task, bridge: list.bridge) { await list.apply($0, to: $1) }
    }

    /// A target takes a task out of the Inbox it was opened from. The editor
    /// has to notice, or clearing the target writes nothing.
    @Test
    func aTargetSetFromTheInboxIsCleared() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let hall = try await add("Book the hall", list)
        let model = editor(hall, list)

        model.draft.fields.hasTarget = true
        model.edited()
        await model.save()
        #expect(list.tasks.isEmpty, "the row it was opened from is gone")
        #expect(try await stored(hall.id, vault.bridge).targetAt != nil)

        model.draft.fields.hasTarget = false
        model.edited()
        await model.save()
        #expect(try await stored(hall.id, vault.bridge).targetAt == nil)
        #expect(!model.hasEdits)
        await vault.bridge.shutdown()
    }

    /// A link's or a brief's copy is as old as when it was read. A save from
    /// it writes the one field changed, over what the vault holds.
    @Test
    func anOldCopyWritesOnlyWhatWasChanged() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let hall = try await add("Book the hall", list)
        var elsewhere = TaskEdit()
        elsewhere.title = "Book the big hall"
        elsewhere.setEstimatedDurationS = 1800
        _ = try await vault.bridge.submit(.updateTask(id: hall.id, edit: elsewhere))

        let model = editor(hall, list)
        model.draft.fields.priority = 2
        model.edited()
        await model.save()

        let task = try await stored(hall.id, vault.bridge)
        #expect(task.title == "Book the big hall")
        #expect(task.estimatedDurationS == 1800)
        #expect(task.priority == 2)
        #expect(model.draft.fields.title == "Book the big hall")
        await vault.bridge.shutdown()
    }

    /// A title arriving while one is typed does not wipe the text, and the
    /// save writes what was typed.
    @Test
    func whatIsBeingTypedSurvivesAChangeToTheSameField() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let hall = try await add("Book the hall", list)
        let model = editor(hall, list)
        model.draft.fields.title = "Book the hall for June"
        model.draft.note.blocks[0].text = AttributedString("Ask about chairs")
        model.edited()

        var elsewhere = TaskEdit()
        elsewhere.title = "Book the big hall"
        elsewhere.setPriority = 3
        _ = try await vault.bridge.submit(.updateTask(id: hall.id, edit: elsewhere))
        await model.refresh()

        #expect(model.task.title == "Book the big hall")
        #expect(model.draft.fields.title == "Book the hall for June")
        #expect(model.draft.fields.priority == 3)
        #expect(model.draft.note.isDirty)
        await model.save()
        let task = try await stored(hall.id, vault.bridge)
        #expect(task.title == "Book the hall for June")
        #expect(task.priority == 3)
        #expect(task.body != nil)
        await vault.bridge.shutdown()
    }

    /// What is stored is not always what was typed: a title is trimmed. A save
    /// leaves the text as typed, and an undo of it is still taken.
    @Test
    func aSaveLeavesWhatWasTypedOnScreen() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let hall = try await add("Book the hall", list)
        let model = editor(hall, list)
        model.draft.fields.title = "Book the hall for "
        model.draft.fields.estimateMinutes = 90
        model.draft.note.blocks[0].text = AttributedString("Ask about ")
        let note = model.draft.note.blocks
        model.edited()
        await model.save()

        #expect(try await stored(hall.id, vault.bridge).title == "Book the hall for")
        #expect(model.draft.fields.title == "Book the hall for ")
        #expect(model.draft.fields.estimateMinutes == 90)
        #expect(model.draft.note.blocks == note)

        _ = try await vault.bridge.undo()
        await model.refresh()
        #expect(model.draft.fields.title == "Book the hall")
        await vault.bridge.shutdown()
    }

    /// Text typed while a save is on its way is not taken for saved, and goes
    /// out in the same call.
    @Test
    func whatIsTypedDuringASaveIsSavedToo() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let hall = try await add("Book the hall", list)
        var typeMore: (() -> Void)?
        let model = TaskEditorModel(task: hall, bridge: vault.bridge) { edit, task in
            typeMore?()
            typeMore = nil
            return await list.apply(edit, to: task)
        }
        typeMore = {
            model.draft.fields.title = "Book the hall for June"
            model.edited()
        }
        model.draft.fields.title = "Book the hall for"
        model.edited()
        await model.save()

        #expect(model.draft.fields.title == "Book the hall for June")
        #expect(try await stored(hall.id, vault.bridge).title == "Book the hall for June")
        await vault.bridge.shutdown()
    }

    /// A save the core refused is not taken for saved: the next one still
    /// carries it.
    @Test
    func aRefusedSaveIsSentAgain() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let hall = try await add("Book the hall", list)
        var refuse = true
        let model = TaskEditorModel(task: hall, bridge: vault.bridge) { edit, task in
            if refuse { return false }
            return await list.apply(edit, to: task)
        }
        model.draft.fields.priority = 1
        model.edited()
        await model.save()
        #expect(model.hasEdits)

        refuse = false
        model.draft.fields.title = "Book the big hall"
        model.edited()
        await model.save()
        let task = try await stored(hall.id, vault.bridge)
        #expect(task.priority == 1)
        #expect(task.title == "Book the big hall")
        await vault.bridge.shutdown()
    }

    /// An undo of the editor's own save is taken, not written back.
    @Test
    func anUndoneSaveIsNotWrittenBack() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let hall = try await add("Book the hall", list)
        let model = editor(hall, list)
        model.draft.fields.title = "Book the big hall"
        model.edited()
        await model.save()
        _ = try await vault.bridge.undo()
        await model.refresh()
        #expect(model.draft.fields.title == "Book the hall")

        model.draft.fields.priority = 2
        model.edited()
        await model.save()
        #expect(try await stored(hall.id, vault.bridge).title == "Book the hall")
        await vault.bridge.shutdown()
    }

    /// "Keep without a stream" takes the task off the Inbox and leaves it in
    /// no stream, and undo puts it back (#1493).
    @Test
    func keepWithoutAStreamLeavesTheInboxAndUndoBringsItBack() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let hall = try await add("Book the hall", list)
        await list.keepWithoutStream([hall])
        #expect(list.tasks.isEmpty)
        let kept = try await stored(hall.id, vault.bridge)
        #expect(kept.state == hall.state && !kept.deleted)

        _ = try await vault.bridge.undo()
        await list.refresh()
        #expect(list.tasks.map(\.id) == [hall.id])
        await vault.bridge.shutdown()
    }

    /// The routine sheet writes its template and rules whole, so a save takes
    /// everything the user left alone from the routine as it is now.
    @Test
    func aRoutineSavedFromAnOldCopyKeepsTheChangeElsewhere() async throws {
        let vault = try await TestVault()
        let made = try await vault.bridge.submit(.createRoutine(draft: RoutineDraftIn(
            template: Template(
                title: "Water the plants", streamId: inboxStreamId(), contexts: [], energy: nil,
                priority: nil, estimatedDurationS: nil, body: nil, extra: nil
            ),
            rrule: try parseRecurrence(text: "FREQ=DAILY"), timezone: "UTC", startsAt: 0, endsAt: nil,
            schedulingConstraints: [], catchupPolicy: .skip
        )))
        func read() async throws -> RoutineItem {
            let result = try await vault.bridge.query(.entityById(id: made.entity))
            guard case let .routine(routine) = result else {
                throw CocoaError(.fileNoSuchFile)
            }
            return routine
        }
        let opened = try await read()
        var elsewhere = RoutineEdit()
        elsewhere.template = opened.template
        elsewhere.template?.priority = 2
        _ = try await vault.bridge.submit(.updateRoutine(id: opened.id, edit: elsewhere))

        var form = routineEditorForm(routine: opened)
        form.title = "Water the ferns"
        let edit = try await RoutineEditorView.edit(
            opened: opened, form: form,
            constraints: ConstraintsModel(constraints: opened.schedulingConstraints), bridge: vault.bridge
        )
        _ = try await vault.bridge.submit(.updateRoutine(id: opened.id, edit: edit))
        let saved = try await read()
        #expect(saved.template.title == "Water the ferns")
        #expect(saved.template.priority == 2)

        await vault.bridge.shutdown()
        await #expect(throws: (any Error).self) {
            try await RoutineEditorView.edit(
                opened: opened, form: form, constraints: ConstraintsModel(constraints: []),
                bridge: vault.bridge
            )
        }
    }
}
