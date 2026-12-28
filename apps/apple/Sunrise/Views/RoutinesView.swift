import SwiftUI

/// The routines list.
struct RoutinesView: View {
    @Bindable var model: RoutineModel

    @State private var editing: Editing?
    @State private var creating = false
    @State private var confirmingDelete: RoutineItem?
    /// A routine whose next occurrence can be changed on its own, while the
    /// question which of the two to edit is up.
    @State private var asking: (routine: RoutineItem, next: TaskItem)?
    /// The one occurrence being edited.
    @State private var occurrence: TaskItem?
    #if os(macOS)
    @State private var selected: EntityRef?
    #endif

    /// The routine in the editor.
    private struct Editing: Identifiable {
        let routine: RoutineItem
        /// Whether it opened without the question, having no coming task to
        /// edit alone.
        var alone = false
        var id: EntityRef { routine.id }
    }

    var body: some View {
        VStack(spacing: 0) {
            if let note = model.undoNote {
                NoteBanner(text: note) { model.dismissUndoNote() }
            }
            if let message = model.errorMessage {
                Label(message, systemImage: "exclamationmark.triangle")
                    .font(.callout)
                    .foregroundStyle(.orange)
                    .padding(12)
            }
            if model.visible.isEmpty, model.lapsed.isEmpty {
                ContentUnavailableView(
                    L10n.Routines.emptyTitle,
                    systemImage: "repeat",
                    description: Text(L10n.Routines.emptyDescription)
                )
            } else {
                list.listStyle(.inset)
            }
        }
        .navigationTitle(L10n.Routines.title)
        .toolbar {
            ToolbarItem {
                Button(L10n.Routines.newRoutine, systemImage: "plus") { creating = true }
                    .disabledUnlessEditable(.routine, .task)
            }
            ToolbarItem {
                Menu(L10n.Routines.more, systemImage: "ellipsis.circle") {
                    Toggle(L10n.Routines.showArchived, isOn: $model.showsArchived)
                    Button(L10n.Routines.generateNow) { Task { await model.materializeNow() } }
                        .disabledUnlessEditable(.task)
                }
            }
        }
        .task { await model.refresh() }
        .task { await model.follow() }
        .onChange(of: model.showsArchived) { Task { await model.refresh() } }
        .sheet(isPresented: $creating) {
            RoutineEditorView(routine: nil, streams: model.names, bridge: model.bridge) { draft, _ in
                guard let draft, await !model.create(draft) else { return nil }
                return model.takeError()
            }
        }
        .sheet(item: $editing) { editing in
            RoutineEditorView(
                routine: editing.routine, streams: model.names, bridge: model.bridge,
                onlyRoutine: editing.alone
            ) { _, edit in
                guard let edit, await !model.update(editing.routine, edit) else { return nil }
                return model.takeError()
            }
        }
        .sheet(item: $occurrence) { task in
            TaskEditorView(
                task: task,
                bridge: model.bridge,
                apply: { await model.apply($0, to: $1) },
                delete: { await model.delete(task) }
            )
        }
        .confirmationDialog(
            L10n.Routines.editWhich(title: asking?.routine.template.title ?? ""),
            isPresented: Binding(get: { asking != nil }, set: { if !$0 { asking = nil } }),
            titleVisibility: .visible,
            presenting: asking
        ) { asked in
            if let at = asked.routine.next?.at {
                Button(L10n.Routines.editOccurrence(
                    occurrence: RoutineModel.moment(at, of: asked.routine)
                )) { occurrence = asked.next }
            }
            Button(L10n.Routines.editRoutine) { editing = Editing(routine: asked.routine) }
        } message: { _ in
            Text(L10n.Routines.editWhichMessage)
        }
        .confirmationDialog(
            L10n.Routines.deleteConfirmTitle(title: confirmingDelete?.template.title ?? ""),
            isPresented: Binding(
                get: { confirmingDelete != nil },
                set: { if !$0 { confirmingDelete = nil } }
            ),
            titleVisibility: .visible
        ) {
            Button(L10n.Action.delete, role: .destructive) {
                guard let routine = confirmingDelete else { return }
                confirmingDelete = nil
                Task { await model.delete(routine) }
            }
        } message: {
            Text(L10n.Routines.deleteConfirmMessage)
        }
    }

    private var routines: some View {
        ForEach(model.visible, id: \.id) { routine in
            row(routine)
                .contextMenu { menu(for: routine) }
        }
    }

    #if os(macOS)
    /// A double-click, or Return on the selected row, edits it. No menu here:
    /// each row carries its own.
    private var list: some View {
        List(selection: $selected) {
            routines
            LapsedSection(model: model)
        }
        .contextMenu(forSelectionType: EntityRef.self) { _ in
            EmptyView()
        } primaryAction: { ids in
            guard let routine = model.visible.first(where: { ids.contains($0.id) }) else { return }
            edit(routine)
        }
    }

    private func row(_ routine: RoutineItem) -> some View { label(routine) }
    #else
    private var list: some View {
        List {
            routines
            LapsedSection(model: model)
        }
    }

    /// A tap on the row edits it.
    private func row(_ routine: RoutineItem) -> some View {
        Button { edit(routine) } label: { label(routine).contentShape(.rect) }
            .buttonStyle(.plain)
    }
    #endif

    private func label(_ routine: RoutineItem) -> some View {
        RoutineRowView(
            routine: routine,
            cadence: model.cadence(of: routine),
            next: model.nextLabel(for: routine),
            streamName: model.names.stream(routine.template.streamId)
        )
    }

    /// Ask which to edit when the next occurrence is there to be edited alone;
    /// otherwise there is only the routine.
    private func edit(_ routine: RoutineItem) {
        Task {
            if let next = await model.nextTask(of: routine) {
                asking = (routine, next)
            } else {
                editing = Editing(routine: routine, alone: true)
            }
        }
    }

    @ViewBuilder
    private func menu(for routine: RoutineItem) -> some View {
        Button(L10n.Routines.editEllipsis) { edit(routine) }
        // Skipping can tombstone the occurrence's task, and pausing or
        // archiving is an update, which re-materializes: each writes tasks.
        Group {
            Button(L10n.Routines.skipNext) { Task { await model.skipNext(routine) } }
                .disabled(routine.next == nil)
            let skipped = model.givesBack(routine)
            if !skipped.isEmpty {
                Menu(L10n.Routines.unskip) {
                    ForEach(skipped, id: \.key) { occurrence in
                        Button(RoutineModel.moment(occurrence.at, of: routine)) {
                            Task { await model.unskip(occurrence, of: routine) }
                        }
                    }
                }
            }
            Button(routine.paused ? L10n.Routines.resume : L10n.Routines.pause) {
                Task { await model.setPaused(routine, !routine.paused) }
            }
            Button(routine.archived ? L10n.Routines.unarchive : L10n.Routines.archive) {
                Task { await model.setArchived(routine, !routine.archived) }
            }
        }
        .disabledUnlessEditable(.routine, .task)
        Divider()
        Button(L10n.Routines.deleteEllipsis, role: .destructive) { confirmingDelete = routine }
            .disabledUnlessEditable(.routine)
    }
}

/// One routine: what it makes, how often, and when it next fires.
struct RoutineRowView: View {
    let routine: RoutineItem
    /// From `recurrence_summary` — the inverse of the phrase that made it.
    let cadence: String
    let next: DayLabel?
    let streamName: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(routine.template.title)
                        .foregroundStyle(
                            routine.paused || routine.archived
                                ? AnyShapeStyle(.muted)
                                : AnyShapeStyle(.primary)
                        )
                    if routine.paused {
                        Image(systemName: "pause.circle")
                            .foregroundStyle(.muted)
                            .help(L10n.Routines.pausedHelp)
                    }
                }
                HStack(spacing: 8) {
                    Text(cadence).font(.caption).foregroundStyle(.muted)
                    if let streamName {
                        Text("#\(streamName)").font(.caption).foregroundStyle(.muted)
                    }
                    if let next {
                        Text(L10n.Routines.next(day: next.text))
                            .font(.caption)
                            .foregroundStyle(next.isPast ? AnyShapeStyle(.orange) : AnyShapeStyle(.muted))
                    }
                    if routine.streakCounter > 0 {
                        Text(L10n.Routines.streak(count: Int(routine.streakCounter)))
                            .font(.caption)
                            .foregroundStyle(.muted)
                            .monospacedDigit()
                    }
                }
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, 3)
    }
}

extension RoutineItem: Identifiable {}
