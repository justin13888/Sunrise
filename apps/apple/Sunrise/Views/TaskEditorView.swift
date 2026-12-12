import SwiftUI

/// Which pane of the task editor is showing.
///
/// Attachments and the activity timeline are per-task reads with their own
/// queries and their own change subscriptions, so they are panes rather than
/// sections of one form: a form that ran three queries to draw a priority
/// picker would pay for all three every time anyone edited a title.
enum TaskEditorPane: String, CaseIterable, Identifiable {
    case details
    case notes
    case attachments
    case activity

    var id: Self { self }

    var title: String {
        switch self {
        case .details: L10n.TaskEditor.paneDetails
        case .notes: L10n.TaskEditor.paneNotes
        case .attachments: L10n.TaskEditor.paneAttachments
        case .activity: L10n.TaskEditor.paneActivity
        }
    }
}

/// Where the editor is shown, which decides what closes it.
enum TaskEditorPresentation {
    /// The inspector beside a list. Nothing closes it: a deleted task leaves
    /// the list, the selection moves on, and the panel follows.
    case inspector
    /// Pushed onto a phone's stack. A delete pops it.
    case page
    /// A sheet: a daily brief's row, or a link on a phone. Done closes it, and
    /// so does a delete.
    case sheet
}

/// Edit the facets a Today or Inbox row shows.
///
/// Only the fields these two views render. An editor that offered everything
/// `TaskEdit` can express would be a form nobody reads; the rest arrives with
/// the views that show it.
///
/// Every change is saved as it is made: a short pause after the last one,
/// Return in the title, the title losing focus, or the editor going away (the
/// selection moving to another task, the panel closing) writes it. Each save
/// is one step on the vault's undo stack, so ⌘Z takes it back. There is no
/// Save and no Cancel.
struct TaskEditorView: View {
    let task: TaskItem
    let presentation: TaskEditorPresentation
    /// A request to put the keyboard in the title field, answered once.
    let focusRequest: DetailRequest?
    let focusTaken: (DetailRequest) -> Void
    /// Esc in the inspector: hand the keyboard back to the list.
    let returnFocus: () -> Void
    let apply: (TaskEdit) async -> Void
    let delete: () async -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.editGate) private var editGate
    @State private var pane: TaskEditorPane = .details
    /// The form, built when the editor first appears rather than in `init`.
    /// SwiftUI rebuilds this struct on every redraw of whatever holds it, and
    /// an initial `@State` value is evaluated on every one of those even
    /// though only the first is kept: seeding the form there ran the seam's
    /// reads on each keystroke into the list behind it.
    @State private var draft: TaskEditorDraft?
    /// Built the first time their pane is shown: each runs its own query and
    /// follows its own change feed, which a task whose Activity nobody opens
    /// has no reason to pay for.
    @State private var attachments: AttachmentsModel?
    @State private var activity: ActivityModel?
    /// The live places, read when the details pane appears; a ref the task
    /// holds that is not here shows as a deleted place.
    @State private var catalogue: [PlaceItem] = []
    /// Bumped by every edit; a save catches `saved` up to it.
    @State private var revision = 0
    @State private var saved = 0
    /// Set once the task is deleted, so the editor going away writes nothing
    /// to a task that is gone.
    @State private var deleted = false
    @FocusState private var titleFocused: Bool
    private let bridge: CoreBridge

    init(
        task: TaskItem,
        bridge: CoreBridge,
        presentation: TaskEditorPresentation = .sheet,
        focusRequest: DetailRequest? = nil,
        focusTaken: @escaping (DetailRequest) -> Void = { _ in },
        returnFocus: @escaping () -> Void = {},
        apply: @escaping (TaskEdit) async -> Void,
        delete: @escaping () async -> Void
    ) {
        self.task = task
        self.bridge = bridge
        self.presentation = presentation
        self.focusRequest = focusRequest
        self.focusTaken = focusTaken
        self.returnFocus = returnFocus
        self.apply = apply
        self.delete = delete
    }

    var body: some View {
        Group {
            if let draft = Binding($draft) {
                editor(draft)
            } else {
                Color.clear
            }
        }
        .onAppear(perform: load)
        // The task changed under the editor (an undo, a synced edit): the
        // form follows it, keeping only what the user has typed and not saved.
        .onChange(of: task) { old, new in draft?.rebase(from: old, onto: new) }
        // The editor going away is a selection that moved on or a panel that
        // closed: what was typed is kept, not dropped.
        .onDisappear(perform: save)
        // A pause after the last edit. Each edit restarts the wait, and the
        // editor going away cancels it, which `onDisappear` covers.
        .task(id: revision) {
            guard revision != saved else { return }
            do {
                try await Task.sleep(for: .milliseconds(600))
            } catch {
                return
            }
            save()
        }
        .task(id: focusRequest?.id) { await takeFocus() }
        .modifier(EditorFrame(isSheet: presentation == .sheet))
    }

    private func editor(_ draft: Binding<TaskEditorDraft>) -> some View {
        VStack(spacing: 0) {
            Picker(L10n.TaskEditor.panePicker, selection: $pane) {
                ForEach(TaskEditorPane.allCases) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .padding([.horizontal, .top], 12)

            switch pane {
            case .details: details(draft)
            case .notes: NoteBodyEditor(model: draft.wrappedValue.note)
            case .attachments:
                if let attachments { AttachmentsView(model: attachments) }
            case .activity:
                if let activity { ActivityTimelineView(model: activity) }
            }

            if presentation == .sheet {
                HStack {
                    Spacer()
                    Button(L10n.Action.done) {
                        save()
                        dismiss()
                    }
                    .keyboardShortcut(.defaultAction)
                }
                .padding(12)
            }
        }
        .onChange(of: pane, initial: true) { _, pane in openPane(pane) }
        // The note editor edits its own model, so its changes are read here
        // rather than through a binding.
        .onChange(of: draft.wrappedValue.note.noteBlocks) { revision += 1 }
        .onChange(of: titleFocused) { _, focused in
            if !focused { save() }
        }
        .modifier(EscapeToList(enabled: presentation == .inspector, perform: returnFocus))
    }

    private func details(_ draft: Binding<TaskEditorDraft>) -> some View {
        Form {
            TextField(L10n.TaskEditor.titleField, text: tracked(draft.fields.title))
                .focused($titleFocused)
                .onSubmit(save)
                .accessibilityIdentifier("taskEditor.title")

            Picker(L10n.TaskEditor.priority, selection: tracked(draft.fields.priority)) {
                Text(L10n.TaskEditor.priorityNone).tag(0)
                ForEach(1...5, id: \.self) { Text("!\($0)").tag($0) }
            }

            Picker(L10n.TaskEditor.energy, selection: tracked(draft.fields.energy)) {
                Text(energyLabel(energy: nil)).tag(nil as Energy?)
                Text(energyLabel(energy: .low)).tag(Energy.low as Energy?)
                Text(energyLabel(energy: .med)).tag(Energy.med as Energy?)
                Text(energyLabel(energy: .high)).tag(Energy.high as Energy?)
                // An energy a newer client wrote: offered as itself, so saving
                // without touching it keeps it.
                if let held = task.energy, case .unknown = held {
                    Text(energyLabel(energy: held)).tag(held as Energy?)
                }
            }

            LabeledContent(L10n.TaskEditor.estimate) {
                HStack {
                    TextField("", value: tracked(draft.fields.estimateMinutes), format: .number)
                        .textInput(.number)
                        .frame(width: 60)
                    let minutes = draft.wrappedValue.fields.estimateMinutes
                    Text(minutes > 0
                        ? shortDuration(secs: UInt64(minutes * 60))
                        : L10n.TaskEditor.estimateNone)
                        .foregroundStyle(.muted)
                }
            }

            Toggle(L10n.TaskEditor.hasDeadline, isOn: tracked(draft.fields.hasDue))
            if draft.wrappedValue.fields.hasDue {
                DatePicker(
                    L10n.TaskEditor.due,
                    selection: tracked(draft.fields.due),
                    displayedComponents: [.date, .hourAndMinute]
                )
            }

            placesSection(draft)

            Section {
                Button(L10n.Action.delete, role: .destructive) {
                    deleted = true
                    Task {
                        await delete()
                        if presentation != .inspector { dismiss() }
                    }
                }
                // Waits while the vault locks tasks on this build
                // (ADR-0045 §8), as every save does.
                .disabledUnlessEditable(.task)
            }
        }
        .formStyle(.grouped)
        // A catalogue that cannot be read leaves every named place reading
        // as deleted until the editor reopens; it never blocks a save.
        .task { catalogue = (try? await bridge.places()) ?? [] }
    }

    /// The places the task requires, any one of which satisfies it, and how
    /// strongly (`docs/02-domain/places.md` §Requirement).
    private func placesSection(_ draft: Binding<TaskEditorDraft>) -> some View {
        let places = draft.wrappedValue.places
        return Section {
            let rows = places.rows(catalogue: catalogue)
            if places.hasOwnedPlaces || rows.isEmpty {
                Picker(L10n.TaskEditor.placeSeverity, selection: tracked(draft.places.severity)) {
                    ForEach(places.severityChoices, id: \.self) { severity in
                        Text(Self.label(severity)).tag(severity)
                    }
                }
                if places.isHardElsewhere {
                    Label(L10n.TaskEditor.placeHardElsewhere, systemImage: "info.circle")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .accessibilityIdentifier("taskEditor.place.hardElsewhere")
                }
            }
            ForEach(rows) { row in
                HStack {
                    Label(
                        row.name ?? L10n.TaskEditor.placeDeleted,
                        systemImage: row.deleted ? "mappin.slash" : "mappin.and.ellipse"
                    )
                    .foregroundStyle(row.deleted ? .secondary : .primary)
                    Spacer()
                    Button(
                        L10n.TaskEditor.placeRemove(place: row.name ?? L10n.TaskEditor.placeDeleted),
                        systemImage: "minus.circle"
                    ) {
                        draft.wrappedValue.places.remove(row.place)
                        revision += 1
                    }
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
                }
                .accessibilityIdentifier("taskEditor.place.\(row.place)")
            }
            let addable = places.addable(catalogue: catalogue)
            Menu(L10n.TaskEditor.placeAdd, systemImage: "plus") {
                if addable.isEmpty {
                    Text(L10n.TaskEditor.placeAddNone)
                }
                ForEach(addable, id: \.id) { place in
                    Button(place.name) {
                        draft.wrappedValue.places.add(place.id)
                        revision += 1
                    }
                }
            }
            .disabled(!places.canAdd)
            .accessibilityIdentifier("taskEditor.place.add")
            if let limit = places.addLimit {
                Text(Self.message(limit))
                    .font(.callout)
                    .foregroundStyle(.muted)
            }
        } header: {
            Text(L10n.TaskEditor.placesSection)
        } footer: {
            Text(L10n.TaskEditor.placesFooter)
                .foregroundStyle(.muted)
        }
    }

    /// What the line under the disabled add menu says: the limit that is
    /// actually reached, the owned requirement's places or the task's rules.
    private static func message(_ limit: PlaceAddLimit) -> String {
        switch limit {
        case .places:
            L10n.TaskEditor.placeAddLimit(count: String(TaskPlaceRequirementModel.maxPlacesPerConstraint))
        case .constraints:
            L10n.TaskEditor.placeAddConstraintLimit(count: String(TaskPlaceRequirementModel.maxConstraints))
        }
    }

    private static func label(_ severity: ConstraintSeverity) -> String {
        switch severity {
        case .hard: L10n.TaskEditor.placeHard
        case .soft: L10n.TaskEditor.placeSoft
        case .unknown: L10n.TaskEditor.placeSeverityOther
        }
    }
}

// Loading, saving and the keyboard: what the form's controls call, apart
// from the form so the type's own body stays one read.
extension TaskEditorView {
    /// A binding that counts as an edit when it is written.
    private func tracked<Value>(_ binding: Binding<Value>) -> Binding<Value> {
        Binding(
            get: { binding.wrappedValue },
            set: { value in
                binding.wrappedValue = value
                revision += 1
            }
        )
    }

    /// Seed the form, once. A later change to the task rebases it rather
    /// than seeding it again (`TaskEditorDraft.rebase`).
    private func load() {
        guard draft == nil else { return }
        draft = TaskEditorDraft(task: task)
    }

    /// Build a pane's model the first time the pane is shown.
    private func openPane(_ pane: TaskEditorPane) {
        switch pane {
        case .attachments where attachments == nil:
            attachments = AttachmentsModel(bridge: bridge, task: task.id)
        case .activity where activity == nil:
            activity = ActivityModel(bridge: bridge, entity: task.id)
        default:
            break
        }
    }

    /// Write what changed since the last save, if anything did and it can be
    /// written.
    ///
    /// A form the seam cannot write (an empty title, a zone it does not know,
    /// a moment no timestamp holds) writes nothing and stays as typed; the
    /// next edit tries again. So does a vault that locks tasks on this build
    /// (ADR-0045 §8).
    private func save() {
        guard !deleted, revision != saved, editGate?.allows(.task) ?? true,
              var draft, let edit = draft.edit(of: task) else { return }
        saved = revision
        guard edit != TaskEdit() else { return }
        draft.markSaved()
        self.draft = draft
        Task { await apply(edit) }
    }

    /// Answer a request for the keyboard, when it is for this task.
    private func takeFocus() async {
        guard let request = focusRequest, request.task == task.id else { return }
        load()
        pane = .details
        // One turn of the run loop, so the title field exists to take it.
        await Task.yield()
        titleFocused = true
        focusTaken(request)
    }
}

/// Everything the editor's form holds: the details, the place requirement and
/// the note, with the one edit they make together.
struct TaskEditorDraft {
    var fields: TaskEditorFields
    var places: TaskPlaceRequirementModel
    /// Seeded from the task's own body. The editor decides for itself
    /// whether that body is one it may write back — see `NoteEditorModel`.
    let note: NoteEditorModel

    @MainActor
    init(task: TaskItem) {
        fields = TaskEditorFields(task: task)
        places = TaskPlaceRequirementModel(task: task)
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
        // The whole constraint list, and only when a place was added,
        // removed, or its severity changed.
        places.apply(to: &edit)
        return edit
    }

    /// The edit was written: the details, the note and the places measure
    /// their next change from here.
    @MainActor
    mutating func markSaved() {
        fields.markSaved()
        note.markSaved()
        places.markSaved()
    }

    /// The task changed under the editor, from `old` to `task`: an undo of
    /// one of its saves, or an edit synced from another device. What the user
    /// changed and has not saved stays as typed; everything else shows the
    /// task as it now is, so the next save does not write the old values back.
    @MainActor
    mutating func rebase(from old: TaskItem, onto task: TaskItem) {
        fields = fields.rebased(onto: task)
        places.rebase(onto: task)
        if old.body != task.body, !note.isDirty {
            note.load(body: task.body)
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

    /// The form the seam seeded. A save posts it back with the fields above
    /// laid over it, so what this sheet does not show (the soft deadline) is
    /// handed back exactly as it came.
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
            dueAt: task.dueAt.map { PickedTime(ms: timeValueMs(value: $0, tz: zone), kind: nil) }
        )
        self.seed = seed
        title = seed.title
        priority = Int(seed.priority ?? 0)
        energy = seed.energy
        estimateMinutes = Int((seed.estimatedDurationS ?? 0) / 60)
        hasDue = seed.dueAt != nil
        due = seed.dueAt.map { Date(timeIntervalSince1970: Double($0.ms) / 1000) } ?? Date()
        base = Values(
            title: title,
            priority: priority,
            energy: energy,
            estimateMinutes: estimateMinutes,
            hasDue: hasDue,
            due: due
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
            due: due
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
        return try taskEditorEdit(task: task, form: form, tz: zone)
    }
}
