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
    /// One of the two is non-nil: a draft for a creation, an edit otherwise.
    let commit: (RoutineDraftIn?, RoutineEdit?) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var title: String
    @State private var recurrence: RecurrenceField
    @State private var streamID: EntityRef
    @State private var timeZone: String
    @State private var priority: Int
    @State private var energy: Energy?
    @State private var estimateMinutes: Int
    @State private var catchup: RoutineCatchupPolicy
    @State private var hasEnd: Bool
    @State private var endsAt: Date
    /// When and where each task it makes may be done.
    @State private var constraints: ConstraintsModel
    @State private var catalogue: [PlaceItem] = []
    /// Why the last save was not made.
    @State private var saveError: String?

    init(
        routine: RoutineItem?,
        streams: NameBook,
        bridge: CoreBridge,
        commit: @escaping (RoutineDraftIn?, RoutineEdit?) async -> Void
    ) {
        self.routine = routine
        self.streams = streams
        self.bridge = bridge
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
            ?? RecurrenceField(text: "every day"))
        _streamID = State(initialValue: template?.streamId ?? inboxStreamId())
        _timeZone = State(initialValue: routine?.timezone ?? TimeZone.current.identifier)
        _priority = State(initialValue: Int(template?.priority ?? 0))
        _energy = State(initialValue: template?.energy)
        _estimateMinutes = State(initialValue: Int((template?.estimatedDurationS ?? 0) / 60))
        _catchup = State(initialValue: routine?.catchupPolicy ?? .skip)
        _hasEnd = State(initialValue: routine?.endsAt != nil)
        _endsAt = State(
            initialValue: routine?.endsAt
                .map { Date(timeIntervalSince1970: Double($0) / 1000) } ?? Date()
        )
    }

    private var isCreating: Bool { routine == nil }

    var body: some View {
        Form {
            TextField(
                L10n.RoutineEditor.titleField,
                text: $title,
                prompt: Text(L10n.RoutineEditor.titlePrompt)
            )

            Section(L10n.RoutineEditor.cadence) {
                TextField(
                    L10n.RoutineEditor.repeats,
                    text: $recurrence.text,
                    // Grammar the core parses, not prose: it stays English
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
                        .foregroundStyle(.muted)
                } else if let problem = recurrence.problem {
                    Label(problem, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundStyle(.orange)
                }
                Picker(L10n.RoutineEditor.timezone, selection: $timeZone) {
                    ForEach(Self.zones, id: \.self) { Text($0).tag($0) }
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
                Toggle(L10n.RoutineEditor.stopsOnDate, isOn: $hasEnd)
                if hasEnd {
                    DatePicker(L10n.RoutineEditor.until, selection: $endsAt, displayedComponents: [.date])
                }
            }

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
                            .foregroundStyle(.muted)
                    }
                }
            }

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

    /// The device's zone first, then the rest. A routine is nearly always in
    /// the zone of the person setting it up, and scrolling six hundred names
    /// to find that one is not a feature.
    private static let zones: [String] = {
        let current = TimeZone.current.identifier
        let rest = TimeZone.knownTimeZoneIdentifiers.filter { $0 != current }.sorted()
        return [current] + rest
    }()

    private var canSave: Bool {
        !title.trimmed.isEmpty && recurrence.isValid && constraints.isValid
    }

    private func save() {
        guard let rule = recurrence.rule else { return }
        let end = hasEnd ? Timestamp((endsAt.timeIntervalSince1970 * 1000).rounded()) : nil
        Task {
            if let routine {
                do {
                    let form = form(of: routine, rule: rule, end: end)
                    await commit(nil, try await Self.edit(
                        opened: routine, form: form, constraints: constraints, bridge: bridge
                    ))
                } catch {
                    saveError = error.localizedDescription
                    return
                }
            } else {
                await commit(RoutineDraftIn(
                    template: Template(
                        title: title.trimmed,
                        streamId: streamID,
                        contexts: [],
                        energy: energy,
                        priority: priority == 0 ? nil : UInt8(priority),
                        estimatedDurationS: estimateMinutes > 0 ? UInt64(estimateMinutes * 60) : nil,
                        body: nil,
                        extra: nil
                    ),
                    rrule: rule,
                    timezone: timeZone,
                    // The anchor is now: a routine created today starts today,
                    // and the rule decides which days it fires on.
                    startsAt: Timestamp(Date().timeIntervalSince1970 * 1000),
                    endsAt: end,
                    schedulingConstraints: constraints.constraints,
                    catchupPolicy: catchup
                ), nil)
            }
            dismiss()
        }
    }

    /// What the sheet shows, as the seam's form for `routine`.
    private func form(of routine: RoutineItem, rule: Recurrence, end: Timestamp?) -> RoutineEditorForm {
        var form = routineEditorForm(routine: routine)
        // Minutes left alone post back the stored seconds, as in the task
        // editor, and an end left alone its own kind.
        if estimateMinutes != Int((form.estimatedDurationS ?? 0) / 60) {
            form.estimatedDurationS = estimateMinutes > 0 ? UInt64(estimateMinutes * 60) : nil
        }
        if routine.endsAt != end { (form.endsAt, form.endsAtTime) = (end, nil) }
        form.title = title.trimmed
        form.streamId = streamID
        form.priority = priority == 0 ? nil : UInt8(priority)
        form.energy = energy
        form.rrule = rule
        form.timezone = timeZone
        form.catchupPolicy = catchup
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
