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
    /// The fields another device changed at the same time.
    @State private var conflicts: TaskConflictsModel?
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

            TaskConflictsSection(model: conflicts)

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
        .task(id: task.id) {
            let model = TaskConflictsModel(bridge: bridge, task: task.id)
            conflicts = model
            await model.run()
        }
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
                        .foregroundStyle(.muted)
                        .accessibilityIdentifier("taskEditor.place.hardElsewhere")
                }
            }
            ForEach(rows) { row in
                HStack {
                    Label(
                        row.name ?? L10n.TaskEditor.placeDeleted,
                        systemImage: row.deleted ? "mappin.slash" : "mappin.and.ellipse"
                    )
                    .foregroundStyle(row.deleted ? AnyShapeStyle(.muted) : AnyShapeStyle(.primary))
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
            attachments = AttachmentsModel(
                bridge: bridge, task: task.id, syncs: AppSettings().syncIsConfigured
            )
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
