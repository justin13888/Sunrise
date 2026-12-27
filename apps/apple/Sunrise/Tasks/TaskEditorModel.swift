import Foundation

/// The task an open editor is on, and the form over it.
///
/// The editor works from the task as the vault holds it now, read by its id
/// and read again on every change, wherever it was opened from: a row's copy
/// is gone once the edit takes the task off that list, and a link's or a
/// brief's copy is what was read once. A save writes only what the user
/// changed since they last saw it stored, so an edit from another device to
/// another field stays.
@MainActor
@Observable
final class TaskEditorModel {
    /// The task as last read.
    private(set) var task: TaskItem
    var draft: TaskEditorDraft

    /// Bumped by every edit; a save catches `saved` up to it.
    private(set) var revision = 0
    private var saved = 0
    private var isSaving = false

    /// Reads begun, and the last one whose answer may no longer be used: a
    /// read that began before a save landed answers with the task before it,
    /// and would take the saved text off the screen.
    private var reads = 0
    private var settled = 0
    /// Whether the task was read since the last save landed.
    private var isCurrent = true

    private let bridge: CoreBridge
    private let apply: (TaskEdit, TaskItem) async -> Bool

    /// `apply` writes an edit to the task and answers whether it was written.
    init(
        task: TaskItem,
        bridge: CoreBridge,
        apply: @escaping (TaskEdit, TaskItem) async -> Bool
    ) {
        self.task = task
        self.bridge = bridge
        self.apply = apply
        draft = TaskEditorDraft(task: task)
    }

    /// Whether there is an edit no save has caught up with.
    var hasEdits: Bool { revision != saved }

    /// The user changed the form.
    func edited() { revision += 1 }

    /// Follow the task until the editor goes away.
    func follow() async {
        let changes = await bridge.changes()
        await refresh()
        for await batch in changes {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    /// Read the task again. A read that fails keeps the task last read.
    func refresh() async {
        reads += 1
        let read = reads
        guard case let .task(stored)? = try? await bridge.query(.entityById(id: task.id)),
              read > settled else { return }
        settled = read
        let held = draft.constraints.edited
        draft.rebase(onto: stored)
        task = stored
        isCurrent = true
        // A rule the old plan broke and the new one allows is saved now.
        if held == nil, draft.constraints.edited != nil { revision += 1 }
    }

    /// Write what changed since the last save, if anything did and it can be
    /// written, and again for what was typed meanwhile.
    ///
    /// A form the seam cannot write (an empty title, a zone it does not know,
    /// a moment no timestamp holds) writes nothing and stays as typed, and so
    /// does one the core refuses; the next edit tries again.
    func save() async {
        guard !isSaving else { return }
        isSaving = true
        defer { isSaving = false }
        while hasEdits {
            await refresh()
            // Against the task from before the last save, that save's own
            // fields would go out again, over whatever is there now.
            guard isCurrent, let edit = draft.edit(of: task) else { return }
            let (upTo, sent) = (revision, draft.sent)
            if edit != TaskEdit() {
                guard await apply(edit, task) else { return }
                (settled, isCurrent) = (reads, false)
                draft.markSaved(as: sent)
                await refresh()
            }
            saved = upTo
        }
    }
}
