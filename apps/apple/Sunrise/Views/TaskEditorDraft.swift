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

    /// The edit `sent` made was written: what it changed is what the user sees
    /// stored, and their next change is measured from there. What they typed
    /// since is still unsaved.
    @MainActor
    mutating func markSaved(as sent: Sent) {
        fields.markSaved(as: sent.fields)
        if let written = sent.note { note.markSaved(as: written) }
        constraints.markSaved(as: sent.constraints)
    }

    /// The form as a save sent it. The note is a model of its own that goes on
    /// changing, so its blocks are copied, when they were part of the save.
    struct Sent {
        let fields: TaskEditorFields
        let constraints: ConstraintsModel
        let note: [NoteBlock]?
    }

    @MainActor
    var sent: Sent {
        Sent(fields: fields, constraints: constraints, note: note.isDirty ? note.noteBlocks : nil)
    }

    /// The task is now `task`: an undo of one of the editor's saves, or an
    /// edit synced from another device. What the user changed and has not
    /// saved stays as typed; everything else shows the task as it now is, so
    /// the next save does not write the old values back.
    ///
    /// What is stored as the form shows it is left as it is on screen, whatever
    /// form it is stored in: a save never moves the text under the caret.
    @MainActor
    mutating func rebase(onto task: TaskItem) {
        fields = fields.rebased(onto: task)
        constraints.rebase(onto: task.schedulingConstraints, plan: RequirementPlan(of: task))
        // `follow`, not `load`: the editor's own save returns here too, and
        // reloading it would drop the caret (#1410).
        if !note.isDirty, !note.hasRead(task.body) { note.follow(body: task.body) }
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
@dynamicMemberLookup
struct TaskEditorFields {
    /// The fields the form shows.
    struct Values: Equatable {
        var title: String
        /// 1...5, or 0 for none.
        var priority: Int
        var energy: Energy?
        /// Whole minutes; 0 is no estimate.
        var estimateMinutes: Int
        var hasDue: Bool
        /// The deadline picker. Seeded from the task's own deadline — starting
        /// it at "now" moved every deadline to today the moment anyone opened
        /// the sheet to change something else — and from now only when there
        /// is none.
        var due: Date
        /// The day aimed for (`target_at`, ADR-0047 §1): a date missed
        /// quietly, set apart from the deadline that must not be.
        var hasTarget: Bool
        var target: Date
        /// Whether the target is a time and not only a day. A first one is a
        /// day: what is aimed for is seldom a minute.
        var targetHasTime: Bool
        /// Never ask about this task for lying untouched. A target or a
        /// deadline overrides it, so the form offers it only while there is
        /// neither.
        var neverStale: Bool

        /// These values with every change made between `old` and `new` laid
        /// over them. A date and the switch it hangs on are one change: a
        /// deadline cleared elsewhere does not take the date being picked.
        func with(changesFrom old: Values, to new: Values) -> Values {
            var out = self
            if new.title != old.title { out.title = new.title }
            if new.priority != old.priority { out.priority = new.priority }
            if new.energy != old.energy { out.energy = new.energy }
            if new.estimateMinutes != old.estimateMinutes { out.estimateMinutes = new.estimateMinutes }
            if (new.hasDue, new.due) != (old.hasDue, old.due) {
                (out.hasDue, out.due) = (new.hasDue, new.due)
            }
            if (new.hasTarget, new.target, new.targetHasTime)
                != (old.hasTarget, old.target, old.targetHasTime) {
                (out.hasTarget, out.target, out.targetHasTime)
                    = (new.hasTarget, new.target, new.targetHasTime)
            }
            if new.neverStale != old.neverStale { out.neverStale = new.neverStale }
            return out
        }

        /// These stored values, with what `form` holds in place of each it
        /// would be stored as. A title is the one that differs: it is trimmed.
        func shown(as form: Values) -> Values {
            var out = self
            if form.title.trimmed == title { out.title = form.title }
            return out
        }
    }

    /// What is on screen.
    var values: Values
    /// What was last read or saved, so the user's changes can be told from
    /// what they left alone.
    private var base: Values

    /// The form the seam seeded. A save posts it back with the fields above
    /// laid over it.
    private let seed: TaskEditorForm
    /// The IANA zone the seam reads and writes the dates in.
    private let zone: String

    subscript<Value>(dynamicMember path: WritableKeyPath<Values, Value>) -> Value {
        get { values[keyPath: path] }
        set { values[keyPath: path] = newValue }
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
        let date = { (at: PickedTime?) in
            at.map { Date(timeIntervalSince1970: Double($0.ms) / 1000) } ?? Date()
        }
        values = Values(
            title: seed.title,
            priority: Int(seed.priority ?? 0),
            energy: seed.energy,
            estimateMinutes: Int((seed.estimatedDurationS ?? 0) / 60),
            hasDue: seed.dueAt != nil,
            due: date(seed.dueAt),
            hasTarget: seed.targetAt != nil,
            target: date(seed.targetAt),
            targetHasTime: Self.hasTime(task.targetAt),
            neverStale: task.neverStale
        )
        base = values
    }

    /// Whether `target` is a time. One of a kind this build does not know
    /// may be, so it is shown whole.
    private static func hasTime(_ target: TimeValue?) -> Bool {
        switch target {
        case nil, .allDay: false
        default: true
        }
    }

    /// Give the target a time, or make it a whole day again. A day has no time
    /// to keep, and starting at midnight or now would be late at once, so a
    /// first time is 17:00.
    mutating func setTargetHasTime(_ hasTime: Bool) {
        guard hasTime != values.targetHasTime else { return }
        values.targetHasTime = hasTime
        guard hasTime else { return }
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: zone) ?? .current
        values.target = calendar.date(bySettingHour: 17, minute: 0, second: 0, of: values.target)
            ?? values.target
    }

    /// What `sent` changed was just written: a rebase measures the user's
    /// changes from it, so an undo of this save is taken rather than written
    /// over.
    mutating func markSaved(as sent: TaskEditorFields) {
        base = base.with(changesFrom: sent.base, to: sent.values)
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
        next.base = next.base.shown(as: values)
        next.values = next.base.with(changesFrom: base, to: values)
        return next
    }

    /// The edit these fields make to `task`: only what changed. The body is
    /// not this form's; the caller adds the note editor's fields.
    ///
    /// Throws when the seam cannot write the form: a zone it does not know,
    /// or a moment no timestamp holds.
    func edit(of task: TaskItem) throws -> TaskEdit {
        var form = seed
        form.title = values.title
        form.priority = values.priority == 0 ? nil : UInt8(values.priority)
        form.energy = values.energy
        // Minutes left where they were seeded post back the seed's own
        // seconds, so an untouched 90 s estimate is not rewritten as 60.
        let seededMinutes = Int((seed.estimatedDurationS ?? 0) / 60)
        form.estimatedDurationS = values.estimateMinutes == seededMinutes
            ? seed.estimatedDurationS
            : (values.estimateMinutes > 0 ? UInt64(values.estimateMinutes * 60) : nil)
        // Rounded, not truncated: the seed's milliseconds survive the trip
        // through `Date`'s floating seconds, so an untouched picker compares
        // equal to its seed and the seam sends no deadline at all.
        let ms = { (date: Date) in Int64((date.timeIntervalSince1970 * 1000).rounded()) }
        form.dueAt = values.hasDue ? PickedTime(ms: ms(values.due), kind: nil) : nil
        // One the task holds keeps its kind until the switch changes it.
        let keepsKind = task.targetAt != nil && values.targetHasTime == Self.hasTime(task.targetAt)
        form.targetAt = values.hasTarget
            ? PickedTime(
                ms: ms(values.target),
                kind: keepsKind ? nil : (values.targetHasTime ? .floating : .allDay)
            )
            : nil
        var edit = try taskEditorEdit(task: task, form: form, tz: zone)
        if values.neverStale != task.neverStale { edit.neverStale = values.neverStale }
        return edit
    }
}

/// What one task waits on, for the editor's Waiting On section (#1477).
///
/// The core answers everything here: which blockers are still open, which
/// tasks can be picked, and which would make two tasks wait on each other.
/// Each change is written at once, as its own step to undo, and names the one
/// task it adds or takes away, so what this list has not read yet is safe.
@MainActor
@Observable
final class BlockersModel {
    /// Every blocker, open ones first.
    private(set) var rows: [BlockerItem] = []
    /// What the picker lists for ``search``.
    private(set) var choices: [BlockerChoiceItem] = []
    /// Why the last change was refused, or the list could not be read.
    var errorMessage: String? { refused ?? unread }

    private var refused: String?
    private var unread: String?

    /// How many tasks the picker lists.
    static let choiceLimit: UInt32 = 30

    private let bridge: CoreBridge
    private let task: EntityRef

    init(bridge: CoreBridge, task: EntityRef) {
        self.bridge = bridge
        self.task = task
    }

    func refresh() async {
        do {
            if case let .blockers(rows) = try await bridge.query(.blockers(task: task)) { self.rows = rows }
            unread = nil
        } catch {
            unread = error.localizedDescription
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
        await write(blocker, waits: true, undo: L10n.Undo.addBlocker(title: title))
    }

    func remove(_ blocker: EntityRef) async {
        await write(blocker, waits: false, undo: L10n.Undo.removeBlocker)
    }

    private func write(_ blocker: EntityRef, waits: Bool, undo label: String) async {
        do {
            _ = try await bridge.submitUndoable(
                .setBlocker(id: task, blocker: blocker, waits: waits), label: label
            )
            refused = nil
        } catch {
            refused = error.localizedDescription
        }
        await refresh()
    }
}
