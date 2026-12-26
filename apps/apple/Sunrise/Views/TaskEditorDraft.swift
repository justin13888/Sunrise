import Foundation

/// Everything the editor's form holds: the details, when and where the task
/// may be done, and the note, with the one edit they make together.
struct TaskEditorDraft {
    var fields: TaskEditorFields
    var constraints: ConstraintsModel
    /// Seeded from the task's own body. The editor decides for itself
    /// whether that body is one it may write back — see `NoteEditorModel`.
    let note: NoteEditorModel

    @MainActor
    init(task: TaskItem) {
        fields = TaskEditorFields(task: task)
        constraints = ConstraintsModel(
            constraints: task.schedulingConstraints, plan: RequirementPlan(of: task)
        )
        note = NoteEditorModel(body: task.body)
    }

    /// The edit the form makes to `task`, or `nil` when it cannot make one:
    /// an empty title, or a form the seam cannot write.
    @MainActor
    func edit(of task: TaskItem) -> TaskEdit? {
        guard !fields.title.trimmed.isEmpty, var edit = try? fields.edit(of: task) else { return nil }
        // Sets neither body field unless the note was actually changed; a
        // body it could not fully read is one it must leave exactly as it
        // found it.
        note.apply(to: &edit)
        // The whole constraint list, and only when a rule or a place changed
        // and every rule is finished.
        constraints.apply(to: &edit)
        return edit
    }

    /// The edit was written: the details, the note and the constraints measure
    /// their next change from here.
    @MainActor
    mutating func markSaved() {
        fields.markSaved()
        note.markSaved()
        constraints.markSaved()
    }

    /// The task changed under the editor, from `old` to `task`: an undo of
    /// one of its saves, or an edit synced from another device. What the user
    /// changed and has not saved stays as typed; everything else shows the
    /// task as it now is, so the next save does not write the old values back.
    @MainActor
    mutating func rebase(from old: TaskItem, onto task: TaskItem) {
        fields = fields.rebased(onto: task)
        constraints.rebase(onto: task.schedulingConstraints, plan: RequirementPlan(of: task))
        if old.body != task.body, !note.isDirty {
            // `follow`, not `load`: the editor's own save returns here too,
            // and reloading it would drop the caret (#1410).
            note.follow(body: task.body)
        }
    }
}

/// What the task editor's details pane holds, and the edit a save makes.
///
/// The seam seeds it (`taskEditorForm`) and turns it back into an edit
/// (`taskEditorEdit`) that carries only what the user changed, with a moved
/// deadline kept in the kind it was stored as. A title edit therefore sends
/// neither `setDueAt` nor `clearDueAt`, and an all-day, zoned, floating or
/// unknown deadline survives it (#515, ADR-0045 §6, ADR-0066 §4). Split from
/// the view so a save is testable without a window.
struct TaskEditorFields {
    var title: String
    /// 1...5, or 0 for none.
    var priority: Int
    var energy: Energy?
    /// Whole minutes; 0 is no estimate.
    var estimateMinutes: Int
    var hasDue: Bool
    /// The deadline picker. Seeded from the task's own deadline — starting it
    /// at "now" moved every deadline to today the moment anyone opened the
    /// sheet to change something else — and from now only when there is none.
    var due: Date
    /// The day aimed for (`target_at`, ADR-0047 §1): a date missed quietly,
    /// set apart from the deadline that must not be.
    var hasTarget: Bool
    var target: Date
    /// Never ask about this task for lying untouched. A target or a deadline
    /// overrides it, so the form offers it only while there is neither.
    var neverStale: Bool

    /// Whether the target is a time and not only a day. One picked here is a
    /// day: what is aimed for is seldom a minute.
    let targetHasTime: Bool

    /// The form the seam seeded. A save posts it back with the fields above
    /// laid over it.
    private let seed: TaskEditorForm
    /// The IANA zone the seam reads and writes the deadline in.
    private let zone: String
    /// The fields as they were seeded or last saved, so a rebase can tell
    /// what the user changed from what they left alone.
    private var base: Values

    /// The fields the form shows, as one comparable value.
    private struct Values {
        var title: String
        var priority: Int
        var energy: Energy?
        var estimateMinutes: Int
        var hasDue: Bool
        var due: Date
        var hasTarget: Bool
        var target: Date
        var neverStale: Bool
    }

    init(task: TaskItem, zone: String = TimeZone.current.identifier) {
        self.zone = zone
        // A zone the seam refuses still opens the sheet on the task's values;
        // the save then fails in `edit(of:)` rather than writing in the wrong
        // zone.
        let seed = (try? taskEditorForm(task: task, tz: zone)) ?? TaskEditorForm(
            title: task.title,
            priority: task.priority,
            energy: task.energy,
            estimatedDurationS: task.estimatedDurationS,
            dueAt: task.dueAt.map { PickedTime(ms: timeValueMs(value: $0, tz: zone), kind: nil) },
            targetAt: task.targetAt.map { PickedTime(ms: timeValueMs(value: $0, tz: zone), kind: nil) }
        )
        self.seed = seed
        title = seed.title
        priority = Int(seed.priority ?? 0)
        energy = seed.energy
        estimateMinutes = Int((seed.estimatedDurationS ?? 0) / 60)
        hasDue = seed.dueAt != nil
        due = seed.dueAt.map { Date(timeIntervalSince1970: Double($0.ms) / 1000) } ?? Date()
        hasTarget = seed.targetAt != nil
        target = seed.targetAt.map { Date(timeIntervalSince1970: Double($0.ms) / 1000) } ?? Date()
        targetHasTime = switch task.targetAt {
        case nil, .allDay: false
        default: true
        }
        neverStale = task.neverStale
        base = Values(
            title: title,
            priority: priority,
            energy: energy,
            estimateMinutes: estimateMinutes,
            hasDue: hasDue,
            due: due,
            hasTarget: hasTarget,
            target: target,
            neverStale: neverStale
        )
    }

    /// What is on screen was just written: a rebase measures the user's
    /// changes from here, so an undo of this save is taken rather than
    /// written over.
    mutating func markSaved() {
        base = Values(
            title: title,
            priority: priority,
            energy: energy,
            estimateMinutes: estimateMinutes,
            hasDue: hasDue,
            due: due,
            hasTarget: hasTarget,
            target: target,
            neverStale: neverStale
        )
    }

    /// These fields over `task` as it now is: what the user changed since
    /// the seed or the last save is kept, and what they left alone takes the
    /// task's value.
    ///
    /// The task under an open editor changes without the editor: an undo of
    /// one of its saves, or an edit synced from another device. A form still
    /// on the old values would show them, and its next save would diff them
    /// against the new task and write them back.
    func rebased(onto task: TaskItem) -> TaskEditorFields {
        var next = TaskEditorFields(task: task, zone: zone)
        if title != base.title { next.title = title }
        if priority != base.priority { next.priority = priority }
        if energy != base.energy { next.energy = energy }
        if estimateMinutes != base.estimateMinutes { next.estimateMinutes = estimateMinutes }
        if hasDue != base.hasDue { next.hasDue = hasDue }
        if due != base.due { next.due = due }
        if hasTarget != base.hasTarget { next.hasTarget = hasTarget }
        if target != base.target { next.target = target }
        if neverStale != base.neverStale { next.neverStale = neverStale }
        return next
    }

    /// The edit these fields make to `task`: only what changed. The body is
    /// not this form's; the caller adds the note editor's fields.
    ///
    /// Throws when the seam cannot write the form: a zone it does not know,
    /// or a moment no timestamp holds.
    func edit(of task: TaskItem) throws -> TaskEdit {
        var form = seed
        form.title = title
        form.priority = priority == 0 ? nil : UInt8(priority)
        form.energy = energy
        // Minutes left where they were seeded post back the seed's own
        // seconds, so an untouched 90 s estimate is not rewritten as 60.
        let seededMinutes = Int((seed.estimatedDurationS ?? 0) / 60)
        form.estimatedDurationS = estimateMinutes == seededMinutes
            ? seed.estimatedDurationS
            : (estimateMinutes > 0 ? UInt64(estimateMinutes * 60) : nil)
        // Rounded, not truncated: the seed's milliseconds survive the trip
        // through `Date`'s floating seconds, so an untouched picker compares
        // equal to its seed and the seam sends no deadline at all.
        form.dueAt = hasDue
            ? PickedTime(ms: Int64((due.timeIntervalSince1970 * 1000).rounded()), kind: nil)
            : nil
        // A first target is a whole day; one the task holds keeps its kind.
        form.targetAt = hasTarget
            ? PickedTime(
                ms: Int64((target.timeIntervalSince1970 * 1000).rounded()),
                kind: task.targetAt == nil ? .allDay : nil
            )
            : nil
        var edit = try taskEditorEdit(task: task, form: form, tz: zone)
        if neverStale != task.neverStale { edit.neverStale = neverStale }
        return edit
    }
}

/// What one task waits on, for the editor's Waiting On section (#1477).
///
/// The core answers everything here: which blockers are still open, which
/// tasks can be picked, and which would make two tasks wait on each other.
/// Each change is written at once, as its own step to undo.
@MainActor
@Observable
final class BlockersModel {
    /// Every blocker, open ones first.
    private(set) var rows: [BlockerItem] = []
    /// What the picker lists for ``search``.
    private(set) var choices: [BlockerChoiceItem] = []
    /// Why the last change was refused.
    private(set) var errorMessage: String?

    /// How many tasks the picker lists.
    static let choiceLimit: UInt32 = 30

    private let bridge: CoreBridge
    private let task: EntityRef

    init(bridge: CoreBridge, task: EntityRef) {
        self.bridge = bridge
        self.task = task
    }

    func refresh() async {
        if case let .blockers(rows)? = try? await bridge.query(.blockers(task: task)) {
            self.rows = rows
        }
    }

    /// A blocker completed elsewhere is no longer open, and nothing on this
    /// task says so.
    func follow() async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    func search(_ text: String) async {
        let query = CoreQuery.blockerChoices(task: task, text: text, limit: Self.choiceLimit)
        guard case let .blockerChoices(found)? = try? await bridge.query(query),
              !Task.isCancelled else { return }
        choices = found
    }

    func add(_ blocker: EntityRef, title: String) async {
        await write(rows.map(\.task) + [blocker], undo: L10n.Undo.addBlocker(title: title))
    }

    func remove(_ blocker: EntityRef) async {
        await write(rows.map(\.task).filter { $0 != blocker }, undo: L10n.Undo.removeBlocker)
    }

    private func write(_ blockers: [EntityRef], undo label: String) async {
        var edit = TaskEdit()
        edit.blockedBy = blockers
        do {
            _ = try await bridge.submitUndoable(.updateTask(id: task, edit: edit), label: label)
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
        await refresh()
    }
}
