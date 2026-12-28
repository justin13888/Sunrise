import SwiftUI

/// Start time away, or change or end the one that runs.
struct ShiftEditorView: View {
    let model: ShiftModel
    /// The one in force, or `nil` to start one.
    let shift: ShiftItem?

    @Environment(\.dismiss) private var dismiss
    @State private var form: ShiftForm
    @State private var saving = SheetSave()
    @State private var names = NameBook()
    @State private var places: [PlaceItem] = []
    @State private var streamsOpen = false
    @State private var contextsOpen = false
    private let start: Date

    init(model: ShiftModel, shift: ShiftItem?) {
        self.model = model
        self.shift = shift
        let now = Date()
        start = shift.map { ShiftForm.date($0.startsAt) } ?? now
        _form = State(initialValue: shift.map { ShiftForm($0, now: now) } ?? ShiftForm(now: now))
    }

    var body: some View {
        Form {
            if let shift { running(shift) }
            Section {
                TextField(L10n.TimeAway.name, text: $form.name, prompt: Text(L10n.TimeAway.namePrompt))
                    .accessibilityIdentifier("time-away.name")
                Toggle(L10n.TimeAway.hasEnd, isOn: $form.hasEnd)
                    .accessibilityIdentifier("time-away.has-end")
                if form.hasEnd {
                    DatePicker(L10n.TimeAway.ends, selection: $form.ends)
                    if form.ends <= start {
                        Label(L10n.TimeAway.endsInPast, systemImage: "exclamationmark.triangle")
                            .font(.caption)
                            .foregroundStyle(.orange)
                    }
                }
            }
            keep
            whereTo
            Section {
                Text(L10n.TimeAway.routinesCaption).font(.caption).foregroundStyle(.formMuted)
            }
        }
        .formStyle(.grouped)
        .refusal(of: saving)
        .macSheetFrame(width: 440, height: shift == nil ? 520 : 600)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button(L10n.Action.cancel) { dismiss() }
                    .accessibilityIdentifier("time-away.cancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                Button(shift == nil ? L10n.TimeAway.start : L10n.Action.save, action: save)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!form.canSave(startedAt: start) || saving.isBusy)
                    .disabledUnlessEditable(.shift)
                    .accessibilityIdentifier("time-away.save")
            }
        }
        .sheetCommitBar(title: shift == nil ? L10n.TimeAway.startTitle : L10n.TimeAway.editTitle)
        .task {
            names = await NameBook.load(from: model.bridge)
            places = (try? await model.bridge.places()) ?? []
        }
    }

    private func save() {
        Task {
            await saving.run({
                if let shift { await model.update(shift, form) } else { await model.start(form) }
            }, close: { dismiss() })
        }
    }

    /// Since when, and the way out, before anything else.
    private func running(_ shift: ShiftItem) -> some View {
        Section {
            Text(L10n.TimeAway.started(when: start.formatted(date: .abbreviated, time: .shortened)))
            Button(L10n.TimeAway.end, systemImage: "flag.checkered") {
                // The summary takes this sheet's place, so nothing closes it.
                Task { await saving.run({ await model.end(shift) }, close: nil) }
            }
            .disabled(saving.isBusy)
            .disabledUnlessEditable(.shift)
            .accessibilityIdentifier("time-away.end")
            Text(L10n.TimeAway.endCaption).font(.caption).foregroundStyle(.formMuted)
        }
    }

    private var keep: some View {
        Section(L10n.TimeAway.keep) {
            choices(L10n.TimeAway.keepStreams, names.streamsByName, $form.streams, $streamsOpen)
                .accessibilityIdentifier("time-away.streams")
            if !names.contexts.isEmpty {
                choices(L10n.TimeAway.keepContexts, names.contextsByName, $form.contexts, $contextsOpen)
                    .accessibilityIdentifier("time-away.contexts")
            }
            Text(form.keepsSome ? L10n.TimeAway.keepCaption(heading: heading) : L10n.TimeAway.keepCaptionNone)
                .font(.caption)
                .foregroundStyle(.formMuted)
        }
    }

    private var heading: String {
        L10n.TimeAway.pausedFor(name: form.name.nilIfBlank ?? L10n.TimeAway.namePrompt)
    }

    private func choices(
        _ title: String,
        _ all: [(EntityRef, String)],
        _ chosen: Binding<Set<EntityRef>>,
        _ isOpen: Binding<Bool>
    ) -> some View {
        FoldingGroup(isExpanded: isOpen) {
            ForEach(all, id: \.0) { id, name in
                Toggle(name, isOn: Binding(
                    get: { chosen.wrappedValue.contains(id) },
                    set: { if $0 { chosen.wrappedValue.insert(id) } else { chosen.wrappedValue.remove(id) } }
                ))
            }
        } label: {
            LabeledContent(title, value: L10n.TimeAway.keepCount(count: chosen.wrappedValue.count))
                .accessibilityElement(children: .combine)
        }
    }

    private var whereTo: some View {
        Section(L10n.TimeAway.where) {
            Picker(L10n.TimeAway.zone, selection: $form.zone) {
                Text(L10n.TimeAway.zoneSame).tag(nil as String?)
                ForEach(zones, id: \.self) { Text($0).tag($0 as String?) }
            }
            .accessibilityIdentifier("time-away.zone")
            Text(L10n.TimeAway.zoneCaption).font(.caption).foregroundStyle(.formMuted)
            if !places.isEmpty || form.place != nil {
                Picker(L10n.TimeAway.place, selection: $form.place) {
                    Text(L10n.TimeAway.placeNone).tag(nil as EntityRef?)
                    ForEach(places, id: \.id) { Text($0.name).tag($0.id as EntityRef?) }
                    if let held = form.place, !places.contains(where: { $0.id == held }) {
                        Text(L10n.TimeAway.placeDeleted).tag(held as EntityRef?)
                    }
                }
                .accessibilityIdentifier("time-away.place")
                Text(L10n.TimeAway.placeCaption).font(.caption).foregroundStyle(.formMuted)
            }
        }
    }

    /// Every zone this device knows, and the one it holds if that is not one.
    private var zones: [String] {
        let known = TimeZone.knownTimeZoneIdentifiers.sorted()
        guard let held = shift?.zone, !known.contains(held) else { return known }
        return [held] + known
    }
}

extension NameBook {
    /// Contexts as `(id, name)` pairs, by name.
    var contextsByName: [(EntityRef, String)] {
        contexts.map { ($0.key, $0.value) }
            .sorted { $0.1.localizedStandardCompare($1.1) == .orderedAscending }
    }
}
