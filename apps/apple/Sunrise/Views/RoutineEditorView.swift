import SwiftUI

/// Create or edit a routine, with the cadence typed in plain English.
///
/// The recurrence field is the point of this sheet. It reads what the user
/// types with `sunrise_domain::parse_recurrence` and echoes it back with
/// `rrule_summary` — so `every mon, wed` is confirmed as `every week on Mo,
/// We` before it is saved. Nothing here parses or words a cadence; a second
/// parser in Swift is how `weekends` would come to mean two days in one client
/// and something else in another.
struct RoutineEditorView: View {
    let routine: RoutineItem?
    let streams: NameBook
    let bridge: CoreBridge
    /// Whether to say that no coming task is there to be edited alone.
    let onlyRoutine: Bool
    /// One of the two is non-nil: a draft for a creation, an edit otherwise.
    /// Returns why it was refused, if it was, and the sheet stays open.
    let commit: (RoutineDraftIn?, RoutineEdit?) async -> String?

    @Environment(\.dismiss) private var dismiss
    @State private var title: String
    @State private var recurrence: RecurrenceField
    @State private var streamID: EntityRef
    /// When it starts and ends, and how long each task has.
    @State private var dates: RoutineDates
    @State private var priority: Int
    @State private var energy: Energy?
    @State private var estimateMinutes: Int
    @State private var catchup: RoutineCatchupPolicy
    @State private var shiftPolicy: ShiftPolicy
    /// When and where each task it makes may be done.
    @State private var constraints: ConstraintsModel
    @State private var catalogue: [PlaceItem] = []
    /// Why the last save was not made.
    @State private var saveError: String?

    init(
        routine: RoutineItem?,
        streams: NameBook,
        bridge: CoreBridge,
        onlyRoutine: Bool = false,
        commit: @escaping (RoutineDraftIn?, RoutineEdit?) async -> String?
    ) {
        self.routine = routine
        self.streams = streams
        self.bridge = bridge
        self.onlyRoutine = onlyRoutine
        self.commit = commit
        _constraints = State(
            initialValue: ConstraintsModel(constraints: routine?.schedulingConstraints ?? [])
        )
        let template = routine?.template
        _title = State(initialValue: template?.title ?? "")
        // An existing routine's phrase is its rule described back. That is the
        // only honest starting text: the phrase originally typed is not
        // stored, and the summary is what the rule actually means. Untouched,
        // the field keeps the held rule, so a rule this build cannot read
        // back from its summary still saves as itself.
        _recurrence = State(initialValue: routine.map { RecurrenceField(held: $0.rrule) }
            ?? RecurrenceField(text: "every day")) // i18n-exempt: grammar the core parses
        _streamID = State(initialValue: template?.streamId ?? inboxStreamId())
        _dates = State(initialValue: routine.map {
            RoutineDates(form: routineEditorForm(routine: $0), now: Date())
        } ?? RoutineDates(now: Date()))
        _priority = State(initialValue: Int(template?.priority ?? 0))
        _energy = State(initialValue: template?.energy)
        _estimateMinutes = State(initialValue: Int((template?.estimatedDurationS ?? 0) / 60))
        _catchup = State(initialValue: routine?.catchupPolicy ?? .skip)
        _shiftPolicy = State(initialValue: routine?.shiftPolicy ?? .pause)
    }

    private var isCreating: Bool { routine == nil }

    var body: some View {
        Form {
            if onlyRoutine {
                Text(L10n.RoutineEditor.onlyRoutine)
                    .font(.callout)
                    .foregroundStyle(.formMuted)
            }
            TextField(
                L10n.RoutineEditor.titleField,
                text: $title,
                prompt: Text(L10n.RoutineEditor.titlePrompt)
            )

            Section(L10n.RoutineEditor.cadence) {
                TextField(
                    L10n.RoutineEditor.repeats,
                    text: $recurrence.text,
                    // i18n-exempt: grammar the core parses, not prose; it stays English
                    // because only English phrases parse.
                    prompt: Text(verbatim: "every 2 weeks on tue")
                )
                // A grammar too, and one the core parses word by word: an
                // autocorrect that turns `tue` into `true` produces a rule
                // the field then reports as unreadable.
                .textInput(.syntax)
                if let summary = recurrence.summary {
                    Label(summary, systemImage: "checkmark.circle")
                        .font(.caption)
                        .foregroundStyle(.formMuted)
                } else if let problem = recurrence.problem {
                    Label(problem, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundStyle(.orange)
                } else {
                    Text(L10n.RoutineEditor.repeatsHint)
                        .font(.caption)
                        .foregroundStyle(.formMuted)
                }
                Picker(L10n.RoutineEditor.missed, selection: $catchup) {
                    Text(L10n.RoutineEditor.catchupSkip).tag(RoutineCatchupPolicy.skip)
                    Text(L10n.RoutineEditor.catchupMerge).tag(RoutineCatchupPolicy.merge)
                    Text(L10n.RoutineEditor.catchupQueue).tag(RoutineCatchupPolicy.queue)
                    // A policy a newer client wrote: offered as itself, so
                    // saving without touching it keeps it.
                    if let held = routine?.catchupPolicy, case .unknown = held {
                        Text(L10n.RoutineEditor.unknown).tag(held)
                    }
                }
                Picker(L10n.RoutineEditor.shiftPolicy, selection: $shiftPolicy) {
                    Text(L10n.RoutineEditor.shiftPause).tag(ShiftPolicy.pause)
                    Text(L10n.RoutineEditor.shiftTz).tag(ShiftPolicy.shiftTz)
                    Text(L10n.RoutineEditor.shiftSkip).tag(ShiftPolicy.skip)
                    Text(L10n.RoutineEditor.shiftUnchanged).tag(ShiftPolicy.unchanged)
                    if let held = routine?.shiftPolicy, case .unknown = held {
                        Text(L10n.RoutineEditor.unknown).tag(held)
                    }
                }
            }

            RoutineDatesSection(dates: $dates)

            Section(L10n.RoutineEditor.eachTask) {
                Picker(L10n.RoutineEditor.stream, selection: $streamID) {
                    ForEach(streams.streamsByName, id: \.0) { id, name in
                        Text(name).tag(id)
                    }
                }
                Picker(L10n.RoutineEditor.priority, selection: $priority) {
                    Text(L10n.RoutineEditor.priorityNone).tag(0)
                    ForEach(1...5, id: \.self) { Text("!\($0)").tag($0) }
                }
                Picker(L10n.RoutineEditor.energy, selection: $energy) {
                    Text(energyLabel(energy: nil)).tag(nil as Energy?)
                    Text(energyLabel(energy: .low)).tag(Energy.low as Energy?)
                    Text(energyLabel(energy: .med)).tag(Energy.med as Energy?)
                    Text(energyLabel(energy: .high)).tag(Energy.high as Energy?)
                    if let held = routine?.template.energy, case .unknown = held {
                        Text(energyLabel(energy: held)).tag(held as Energy?)
                    }
                }
                LabeledContent(L10n.RoutineEditor.estimate) {
                    HStack {
                        MinutesField(minutes: $estimateMinutes)
                            .frame(width: 60)
                        Text(estimateMinutes > 0
                            ? shortDuration(secs: UInt64(estimateMinutes * 60))
                            : L10n.RoutineEditor.estimateNone)
                            .foregroundStyle(.formMuted)
                    }
                }
            }

            RoutineDeadlinesSection(dates: $dates)

            ConstraintSections(model: $constraints, catalogue: catalogue)

            Section {
                if let saveError {
                    Label(saveError, systemImage: "exclamationmark.triangle")
                        .font(.callout)
                        .foregroundStyle(.orange)
                }
                HStack {
                    Spacer()
                    Button(L10n.Action.cancel) { dismiss() }
                    Button(isCreating ? L10n.RoutineEditor.create : L10n.Action.save, action: save)
                        .keyboardShortcut(.defaultAction)
                        .disabled(!canSave)
                        .disabledUnlessEditable(.routine, .task)
                }
            }
        }
        .formStyle(.grouped)
        // As in the task editor: a catalogue that cannot be read names every
        // place as deleted and never blocks a save.
        .task { catalogue = (try? await bridge.places()) ?? [] }
        .macSheetFrame(width: 440)
        .padding(.vertical, 8)
        .navigationTitle(isCreating ? L10n.RoutineEditor.newRoutine : L10n.RoutineEditor.editRoutine)
    }

    private var canSave: Bool {
        !title.trimmed.isEmpty && recurrence.isValid && constraints.isValid && dates.endsInOrder
            && dates.deadlinesInOrder
    }

    private func save() {
        guard let rule = recurrence.rule else { return }
        Task {
            do {
                if let routine {
                    let edit = try await Self.edit(
                        opened: routine, form: form(of: routine, rule: rule),
                        constraints: constraints, bridge: bridge
                    )
                    saveError = await commit(nil, edit)
                } else {
                    saveError = await commit(try draft(rule: rule), nil)
                }
            } catch {
                saveError = error.localizedDescription
            }
            if saveError == nil { dismiss() }
        }
    }

    private func draft(rule: Recurrence) throws -> RoutineDraftIn {
        let values = dates.values
        return RoutineDraftIn(
            template: Template(
                title: title.trimmed,
                streamId: streamID,
                contexts: [],
                energy: energy,
                priority: priority == 0 ? nil : UInt8(priority),
                estimatedDurationS: estimateMinutes > 0 ? UInt64(estimateMinutes * 60) : nil,
                body: nil,
                extra: nil,
                targetOffset: values.target.stored,
                hardDueOffset: values.deadline.stored
            ),
            rrule: rule,
            timezone: values.zone ?? TimeZone.current.identifier,
            // `anchor` says it with its kind, and wins.
            startsAt: Timestamp(values.starts.timeIntervalSince1970 * 1000),
            endsAt: nil,
            schedulingConstraints: constraints.constraints,
            catchupPolicy: catchup,
            anchor: try dates.anchor(),
            endsAtTime: try dates.end(),
            shiftPolicy: shiftPolicy
        )
    }

    /// What the sheet shows, as the seam's form for `routine`.
    private func form(of routine: RoutineItem, rule: Recurrence) throws -> RoutineEditorForm {
        var form = routineEditorForm(routine: routine)
        // Minutes left alone post back the stored seconds, as in the task
        // editor, and the dates left alone their own kinds.
        if estimateMinutes != Int((form.estimatedDurationS ?? 0) / 60) {
            form.estimatedDurationS = estimateMinutes > 0 ? UInt64(estimateMinutes * 60) : nil
        }
        try dates.apply(to: &form)
        form.title = title.trimmed
        form.streamId = streamID
        form.priority = priority == 0 ? nil : UInt8(priority)
        form.energy = energy
        form.rrule = rule
        form.catchupPolicy = catchup
        form.shiftPolicy = shiftPolicy
        return form
    }

    /// The edit `form`, opened on `opened`, makes to the routine as it is
    /// stored now: only what the user changed. The template and the rules are
    /// each written whole, so from the copy the sheet opened on they would put
    /// back what another device changed since. Throws when the routine cannot
    /// be read, and nothing is written.
    static func edit(
        opened: RoutineItem, form: RoutineEditorForm, constraints: ConstraintsModel, bridge: CoreBridge
    ) async throws -> RoutineEdit {
        guard case let .routine(stored) = try await bridge.query(.entityById(id: opened.id)) else {
            return RoutineEdit()
        }
        var edit = try routineEditorEditOnto(opened: opened, form: form, stored: stored)
        var constraints = constraints
        constraints.rebase(onto: stored.schedulingConstraints)
        edit.schedulingConstraints = constraints.edited
        return edit
    }
}

extension NameBook {
    /// Streams as `(id, name)` pairs, by name — what a picker needs.
    var streamsByName: [(EntityRef, String)] {
        streams.map { ($0.key, $0.value) }.sorted { $0.1.localizedStandardCompare($1.1) == .orderedAscending }
    }
}
