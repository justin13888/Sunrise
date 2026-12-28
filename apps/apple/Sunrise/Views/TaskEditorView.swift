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
/// Dates first, then what holds the task back: the tasks it waits on and the
/// rules about when and where it may be done, each empty until it is used, so
/// a plain task stays a short form.
///
/// Every change is saved as it is made: a short pause after the last one,
/// Return in the title, the title losing focus, or the editor going away (the
/// selection moving to another task, the panel closing) writes it. Each save
/// is one step on the vault's undo stack, so ⌘Z takes it back. There is no
/// Save and no Cancel.
struct TaskEditorView: View {
    /// The task as whatever opened the editor held it, which only starts the
    /// form: ``TaskEditorModel`` reads it by its id from then on.
    private let opened: TaskItem
    let presentation: TaskEditorPresentation
    /// A request to put the keyboard in the title field, answered once.
    let focusRequest: DetailRequest?
    let focusTaken: (DetailRequest) -> Void
    /// Esc in the inspector: hand the keyboard back to the list.
    let returnFocus: () -> Void
    let apply: (TaskEdit, TaskItem) async -> Bool
    let delete: () async -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.editGate) private var editGate
    @Environment(\.attachReports) private var attachReports
    @State private var pane: TaskEditorPane
    /// The task and the form over it, built when the editor first appears
    /// rather than in `init`. SwiftUI rebuilds this struct on every redraw of
    /// whatever holds it, and an initial `@State` value is evaluated on every
    /// one of those even though only the first is kept: seeding the form there
    /// ran the seam's reads on each keystroke into the list behind it.
    @State private var model: TaskEditorModel?
    /// Built the first time their pane is shown: each runs its own query and
    /// follows its own change feed, which a task whose Activity nobody opens
    /// has no reason to pay for.
    @State private var attachments: AttachmentsModel?
    @State private var activity: ActivityModel?
    @State private var blockers: BlockersModel?
    /// The live places, read when the details pane appears; a ref the task
    /// holds that is not here shows as a deleted place.
    @State private var catalogue: [PlaceItem] = []
    /// The fields another device changed at the same time.
    @State private var conflicts: TaskConflictsModel?
    /// Set once the task is deleted, so the editor going away writes nothing
    /// to a task that is gone.
    @State private var deleted = false
    @FocusState private var titleFocused: Bool
    private let bridge: CoreBridge

    init(
        task: TaskItem,
        bridge: CoreBridge,
        presentation: TaskEditorPresentation = .sheet,
        pane: TaskEditorPane = .details,
        focusRequest: DetailRequest? = nil,
        focusTaken: @escaping (DetailRequest) -> Void = { _ in },
        returnFocus: @escaping () -> Void = {},
        apply: @escaping (TaskEdit, TaskItem) async -> Bool,
        delete: @escaping () async -> Void
    ) {
        opened = task
        self.bridge = bridge
        self.presentation = presentation
        _pane = State(initialValue: pane)
        self.focusRequest = focusRequest
        self.focusTaken = focusTaken
        self.returnFocus = returnFocus
        self.apply = apply
        self.delete = delete
    }

    var body: some View {
        Group {
            if let model {
                editor(model)
            } else {
                Color.clear
            }
        }
        .onAppear(perform: load)
        .task(id: model != nil) { await model?.follow() }
        // The editor going away is a selection that moved on or a panel that
        // closed: what was typed is kept, not dropped.
        .onDisappear(perform: save)
        // A pause after the last edit. Each edit restarts the wait, and the
        // editor going away cancels it, which `onDisappear` covers.
        .task(id: model?.revision) {
            guard model?.hasEdits == true else { return }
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

    private func editor(_ model: TaskEditorModel) -> some View {
        VStack(spacing: 0) {
            PanePicker(pane: $pane)
                .padding([.horizontal, .top], 12)

            switch pane {
            case .details: details(model)
            case .notes: NoteBodyEditor(model: model.draft.note)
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
        .onChange(of: model.draft.note.noteBlocks) { model.edited() }
        .onChange(of: titleFocused) { _, focused in
            if !focused { save() }
        }
        .modifier(EscapeToList(enabled: presentation == .inspector, perform: returnFocus))
    }

    private func details(_ model: TaskEditorModel) -> some View {
        let fields = model.draft.fields.values
        return Form {
            TextField(L10n.TaskEditor.titleField, text: field(model, \.title))
                .focused($titleFocused)
                .onSubmit(save)
                .accessibilityIdentifier("taskEditor.title")

            Picker(L10n.TaskEditor.priority, selection: field(model, \.priority)) {
                Text(L10n.TaskEditor.priorityNone).tag(0)
                ForEach(1...5, id: \.self) { Text("!\($0)").tag($0) }
            }

            Picker(L10n.TaskEditor.energy, selection: field(model, \.energy)) {
                Text(energyLabel(energy: nil)).tag(nil as Energy?)
                Text(energyLabel(energy: .low)).tag(Energy.low as Energy?)
                Text(energyLabel(energy: .med)).tag(Energy.med as Energy?)
                Text(energyLabel(energy: .high)).tag(Energy.high as Energy?)
                // An energy a newer client wrote: offered as itself, so saving
                // without touching it keeps it.
                if let held = model.task.energy, case .unknown = held {
                    Text(energyLabel(energy: held)).tag(held as Energy?)
                }
            }

            LabeledContent(L10n.TaskEditor.estimate) {
                HStack {
                    MinutesField(minutes: field(model, \.estimateMinutes))
                        .frame(width: 60)
                    Text(fields.estimateMinutes > 0
                        ? shortDuration(secs: UInt64(fields.estimateMinutes * 60))
                        : L10n.TaskEditor.estimateNone)
                        .foregroundStyle(.formMuted)
                }
            }

            TaskConflictsSection(model: conflicts)

            datesSection(model)
            if let blockers { BlockersSection(model: blockers) }
            ConstraintSections(model: tracked(model, \.constraints), catalogue: catalogue)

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
        .task(id: opened.id) {
            let model = TaskConflictsModel(bridge: bridge, task: opened.id)
            conflicts = model
            await model.run()
        }
        .task(id: blockers != nil) {
            await blockers?.refresh()
            await blockers?.follow()
        }
    }

    /// The two dates a task can be held to, each saying what missing it means,
    /// and the switch for a task held to neither.
    private func datesSection(_ model: TaskEditorModel) -> some View {
        let fields = model.draft.fields.values
        return Section {
            Toggle(isOn: field(model, \.hasTarget)) {
                Text(L10n.TaskEditor.hasTarget)
                Text(L10n.TaskEditor.targetCaption).foregroundStyle(.formMuted)
            }
            .accessibilityIdentifier("taskEditor.hasTarget")
            if fields.hasTarget {
                DatePicker(
                    L10n.TaskEditor.target,
                    selection: field(model, \.target),
                    displayedComponents: fields.targetHasTime ? [.date, .hourAndMinute] : [.date]
                )
                Toggle(L10n.TaskEditor.targetTime, isOn: Binding {
                    fields.targetHasTime
                } set: { hasTime in
                    model.draft.fields.setTargetHasTime(hasTime)
                    model.edited()
                })
                .accessibilityIdentifier("taskEditor.targetTime")
            }
            Toggle(isOn: field(model, \.hasDue)) {
                Text(L10n.TaskEditor.hasDeadline)
                Text(L10n.TaskEditor.deadlineCaption).foregroundStyle(.formMuted)
            }
            .accessibilityIdentifier("taskEditor.hasDeadline")
            if fields.hasDue {
                DatePicker(
                    L10n.TaskEditor.due,
                    selection: field(model, \.due),
                    displayedComponents: [.date, .hourAndMinute]
                )
            }
            Toggle(isOn: field(model, \.neverStale)) {
                Text(L10n.TaskEditor.neverStale)
                Text(fields.hasTarget || fields.hasDue
                    ? L10n.TaskEditor.neverStaleOverridden
                    : L10n.TaskEditor.neverStaleCaption)
                    .foregroundStyle(.formMuted)
                    .accessibilityIdentifier("taskEditor.neverStale.caption")
            }
            .disabled(fields.hasTarget || fields.hasDue)
            .accessibilityIdentifier("taskEditor.neverStale")
        } header: {
            Text(L10n.TaskEditor.datesSection)
        }
    }
}

extension ShapeStyle where Self == ThemedColor {
    /// Secondary text in the inspector's form. A Mac draws a form's rows on
    /// a grey fill, #ececec in light, where ``muted`` reads 4.29:1; this is
    /// muted a quarter of the way to the text colour, and holds AA there.
    static var formMuted: ThemedColor {
        let light = SunrisePalette.resolved(for: .light)
        return ThemedColor(
            light: light.muted.mix(with: light.fg, by: 0.25),
            dark: SunrisePalette.resolved(for: .dark).muted
        )
    }
}

/// The task editor's four panes: segments where they fit, a menu where they
/// do not.
///
/// A segmented control on the Mac never goes narrower than its labels, and the
/// inspector's column does: the control then widened the whole editor past the
/// column, which cut it on both sides (#1547).
private struct PanePicker: View {
    @Binding var pane: TaskEditorPane

    var body: some View {
        #if os(macOS)
        ViewThatFits(in: .horizontal) {
            LeastWidth { picker.pickerStyle(.segmented) }
            picker.pickerStyle(.menu).frame(maxWidth: .infinity)
        }
        #else
        picker.pickerStyle(.segmented)
        #endif
    }

    private var picker: some View {
        Picker(L10n.TaskEditor.panePicker, selection: $pane) {
            ForEach(TaskEditorPane.allCases) { Text($0.title).tag($0) }
        }
        .labelsHidden()
    }
}

#if os(macOS)
/// Asks for the least width its one view can take, where a view asks for its
/// ideal, so `ViewThatFits` keeps the segments until they really do not fit.
private struct LeastWidth: Layout {
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let least = ProposedViewSize(width: proposal.width ?? 0, height: proposal.height)
        return subviews.first?.sizeThatFits(least) ?? .zero
    }

    func placeSubviews(
        in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()
    ) {
        subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
    }
}
#endif

/// The tasks this one waits on, each saying whether it is still open, and the
/// way to add another.
private struct BlockersSection: View {
    let model: BlockersModel

    @State private var picking = false

    var body: some View {
        Section {
            ForEach(model.rows, id: \.task) { row in
                HStack {
                    Label {
                        Text(row.title ?? L10n.Blockers.gone)
                            .strikethrough(!row.open)
                            .foregroundStyle(row.open ? AnyShapeStyle(.primary) : AnyShapeStyle(.formMuted))
                    } icon: {
                        Image(systemName: row.open ? "pause.circle" : "checkmark.circle")
                            .foregroundStyle(.formMuted)
                    }
                    .accessibilityValue(row.open ? L10n.Blockers.open : L10n.Blockers.closed)
                    Spacer()
                    Button(
                        L10n.Blockers.remove(title: row.title ?? L10n.Blockers.gone),
                        systemImage: "minus.circle"
                    ) {
                        Task { await model.remove(row.task) }
                    }
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
                    .modifier(MinimumTouchTarget())
                    .disabledUnlessEditable(.task)
                }
            }
            // The sheet hangs on the button: on the section, every row of it
            // would present one.
            Button(L10n.Blockers.add, systemImage: "plus") { picking = true }
                .sheet(isPresented: $picking) { BlockerPicker(model: model) }
                .disabledUnlessEditable(.task)
                .accessibilityIdentifier("taskEditor.blockers.add")
            if let message = model.errorMessage {
                Label(message, systemImage: "exclamationmark.triangle")
                    .font(.callout)
                    .foregroundStyle(.orange)
            }
        } header: {
            Text(L10n.Blockers.section)
        } footer: {
            Text(L10n.Blockers.footer)
                .foregroundStyle(.formMuted)
                .accessibilityIdentifier("taskEditor.blockers.footer")
        }
    }
}

/// Search for a task to wait on. One that already waits on this task is
/// listed and cannot be chosen, and says why.
private struct BlockerPicker: View {
    let model: BlockersModel

    @Environment(\.dismiss) private var dismiss
    @State private var text = ""

    var body: some View {
        NavigationStack {
            List(model.choices, id: \.task) { choice in
                Button {
                    Task {
                        await model.add(choice.task, title: choice.title)
                        dismiss()
                    }
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(choice.title)
                        if choice.cycles {
                            Text(L10n.Blockers.cycle)
                                .font(.caption)
                                .foregroundStyle(.muted)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .disabled(choice.cycles)
            }
            .overlay {
                if model.choices.isEmpty { ContentUnavailableView.search(text: text) }
            }
            .searchable(text: $text, prompt: L10n.Blockers.searchPrompt)
            .navigationTitle(L10n.Blockers.pickerTitle)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.Action.cancel) { dismiss() }
                }
            }
            .task(id: text) { await model.search(text) }
        }
        .accessibilityIdentifier("blockers.picker")
        .macSheetFrame(minWidth: 420, minHeight: 380)
    }
}

// Loading, saving and the keyboard: what the form's controls call, apart
// from the form so the type's own body stays one read.
extension TaskEditorView {
    /// A binding to part of the form that counts as an edit when it is
    /// written.
    private func tracked<Value>(
        _ model: TaskEditorModel, _ path: WritableKeyPath<TaskEditorDraft, Value>
    ) -> Binding<Value> {
        Binding {
            model.draft[keyPath: path]
        } set: { value in
            model.draft[keyPath: path] = value
            model.edited()
        }
    }

    private func field<Value>(
        _ model: TaskEditorModel, _ path: WritableKeyPath<TaskEditorFields.Values, Value>
    ) -> Binding<Value> {
        let values: WritableKeyPath<TaskEditorDraft, TaskEditorFields.Values> = \.fields.values
        return tracked(model, values.appending(path: path))
    }

    /// Open the form, once. A later change to the task is laid under it
    /// (`TaskEditorDraft.rebase`).
    private func load() {
        guard model == nil else { return }
        model = TaskEditorModel(task: opened, bridge: bridge, apply: apply)
    }

    /// Build a pane's model the first time the pane is shown.
    private func openPane(_ pane: TaskEditorPane) {
        switch pane {
        case .attachments where attachments == nil:
            attachments = AttachmentsModel(
                bridge: bridge, task: opened.id, title: model?.task.title ?? opened.title,
                syncs: AppSettings().syncIsConfigured, reports: attachReports
            )
        case .details where blockers == nil:
            blockers = BlockersModel(bridge: bridge, task: opened.id)
        case .activity where activity == nil:
            activity = ActivityModel(bridge: bridge, entity: opened.id)
        default:
            break
        }
    }

    /// Write what changed, unless the vault locks tasks on this build
    /// (ADR-0045 §8). The model outlives the editor until it is written.
    private func save() {
        guard let model, !deleted, model.hasEdits, editGate?.allows(.task) ?? true else { return }
        Task { await model.save() }
    }

    /// Answer a request for the keyboard, when it is for this task.
    private func takeFocus() async {
        guard let request = focusRequest, request.task == opened.id else { return }
        load()
        pane = .details
        // One turn of the run loop, so the title field exists to take it.
        await Task.yield()
        titleFocused = true
        focusTaken(request)
    }
}
