import SwiftUI

/// Everything the keyboard can put on screen, attached to the window once.
///
/// A modifier rather than six `.sheet`s written into the shell's body: they
/// are one feature, they all read the same selection, and a sheet that lived
/// inside the list would be a sheet the command palette could not open — the
/// palette is not inside the list.
struct KeyboardSurfaces: ViewModifier {
    let models: VaultModels
    @Bindable var sheets: RowSheets
    let palette: CommandPaletteModel
    @Bindable var preferences: KeyboardPreferences
    /// The list the row sheets write to. Today, a stream, or Search's results.
    let list: TaskListModel
    /// The screen behind, which decides what `?` prints.
    let screen: KeyScreen
    @Binding var showingCheatSheet: Bool
    @Binding var creatingStream: Bool
    let perform: (AppAction) -> Void
    /// Put a screen up: the shell's own way of getting to one.
    let show: (Destination) -> Void
    /// Show a task where it lives.
    let reveal: (EntityRef) -> Void
    let createStream: (String, StreamEdit) async -> Void

    func body(content: Content) -> some View {
        content
            // A task is edited in the inspector beside the list, or on a
            // phone in a page pushed over it (`TaskInspector`). This sheet is
            // the one exception: a link that names a task on a phone, which
            // may arrive on any tab, so it is shown over whichever is up.
            .sheet(item: $sheets.presented) { task in
                TaskEditorView(
                    task: task,
                    bridge: list.bridge,
                    apply: { await list.apply($0, to: $1) },
                    delete: { await list.delete(task) }
                )
            }
            .sheet(item: $sheets.scheduling) { batch in
                ScheduleSheet(tasks: batch.tasks, list: list)
            }
            .sheet(item: $sheets.moving) { batch in
                MoveToStreamSheet(count: batch.tasks.count, streams: list.streamChoices) { stream in
                    await list.move(batch.tasks, toStream: stream)
                }
            }
            .sheet(item: $sheets.spreading) { Self.spreadSheet($0) }
            .sheet(isPresented: paletteBinding) {
                CommandPaletteView(model: palette, search: tasks) { target in
                    palette.dismiss()
                    choose(target)
                }
                .task { await listPlaces() }
            }
            .sheet(isPresented: $showingCheatSheet) {
                CheatSheetView(preferences: preferences, screen: screen) {
                    showingCheatSheet = false
                }
            }
            .sheet(isPresented: $creatingStream) {
                StreamEditorView(stream: nil, commit: createStream)
            }
    }

    /// The spread sheet. Evaluated again on every change to the window, so it
    /// makes nothing of its own: the plan is the request's.
    static func spreadSheet(_ request: SpreadRequest) -> PlanDaySheet {
        PlanDaySheet(model: request.model, spreading: request.tasks)
    }

    private func choose(_ target: PaletteTarget) {
        switch target {
        case let .command(action): perform(action)
        case let .screen(destination): show(destination)
        case let .savedView(name):
            guard let view = models.savedViews.views.first(where: { $0.name == name }) else { return }
            show(models.savedViews.recall(view, contexts: models.list.names))
        case let .task(task): reveal(task)
        }
    }

    /// Read afresh each time: the sidebar that otherwise reads the streams may
    /// never have been on screen.
    private func listPlaces() async {
        func list() {
            palette.places = PaletteEntry.places(
                streams: models.browse.orderableStreams,
                contexts: models.browse.visibleContexts,
                views: models.savedViews.views
            )
        }
        list()
        await models.browse.refresh()
        list()
    }

    private func tasks(matching query: String) async -> [TaskItem] {
        let read = CoreQuery.search(text: query, limit: CommandPaletteModel.taskLimit, prefix: true)
        return (try? await list.bridge.query(read))?.taskRows ?? []
    }

    /// The palette owns whether it is up, because it also owns clearing the
    /// query on the way down — a palette that reopened still holding last
    /// week's search would run the wrong command on the first Return.
    private var paletteBinding: Binding<Bool> {
        Binding(
            get: { palette.isPresented },
            set: { if !$0 { palette.dismiss() } }
        )
    }
}
