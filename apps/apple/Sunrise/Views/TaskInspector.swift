import SwiftUI

/// The task inspector: the selected task, in a panel beside the list, edited
/// in place.
///
/// On the Mac and on an iPad at regular width, the panel follows the list's
/// selection: a click or an arrow key picks a row and the panel shows it, with
/// nothing to open. It can be closed for the room (⌘⌥I, or the toolbar
/// button), can be dragged wider or narrower, and both are remembered.
/// `Return`, `⌘↓`, a double-click and a row's context menu move the keyboard
/// into it; `Esc` hands it back to the list.
///
/// A phone has no room beside the list, so there the row itself pushes the
/// same editor as a page (``TaskDetailPage``, from `TaskRows`).
///
/// Applied by every screen whose rows are `TaskRows` — a list and Search — so
/// a task found anywhere edits the same way.
struct TaskInspector: ViewModifier {
    let list: TaskListModel
    let selection: ListSelection
    @Bindable var sheets: RowSheets
    var focus: FocusState<PaneFocus?>.Binding
    @Environment(RowKeyboard.self) private var keyboard: RowKeyboard?
    @Environment(\.keymap) private var keymap

    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    func body(content: Content) -> some View {
        #if os(iOS)
        if sizeClass == .compact {
            content
        } else {
            beside(content)
        }
        #else
        beside(content)
        #endif
    }

    private func beside(_ content: Content) -> some View {
        content
            .inspector(isPresented: $sheets.showsInspector) {
                panel
                    .inspectorColumnWidth(min: 260, ideal: sheets.inspectorWidth, max: 560)
                    // The width the user dragged it to, kept for the next
                    // launch. Read back as the ideal, which is where the
                    // panel opens.
                    .onGeometryChange(for: Double.self) { Double($0.size.width) } action: { width in
                        if width > 0 { sheets.inspectorWidth = width }
                    }
            }
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    Button(
                        AppAction.toggleInspector.title,
                        systemImage: AppAction.toggleInspector.symbol
                    ) {
                        sheets.toggleInspector()
                    }
                    .help(keymap.help(AppAction.toggleInspector.title, for: .toggleInspector))
                    .accessibilityIdentifier("inspector.toggle")
                }
            }
    }

    private var panel: some View {
        Group {
            if let task = sheets.subject(in: list, cursor: selection.cursor) {
                TaskEditorView(
                    task: task,
                    bridge: list.bridge,
                    presentation: .inspector,
                    focusRequest: sheets.detailRequest,
                    focusTaken: { sheets.detailRequestTaken($0) },
                    returnFocus: { focus.handToRows(by: keyboard) },
                    apply: { await list.apply($0, to: task) },
                    delete: { await list.delete(task) }
                )
                // A new editor for each task, so one task's half-typed title
                // is never written to the next: the old editor saves what it
                // holds as it goes away.
                .id(task.id)
            } else {
                // `EmptyStateView` rather than `ContentUnavailableView`, whose
                // description is the system's grey: at the largest text
                // sizes the iPad audit measured it under 4.5:1 here (#1438).
                EmptyStateView(
                    title: L10n.TaskEditor.inspectorEmptyTitle,
                    systemImage: AppAction.toggleInspector.symbol,
                    description: L10n.TaskEditor.inspectorEmpty
                )
            }
        }
        // VoiceOver names the panel, so a user moving out of the list knows
        // where they have landed.
        .accessibilityElement(children: .contain)
        .accessibilityLabel(L10n.TaskEditor.inspector)
        .accessibilityIdentifier("task-inspector")
    }
}

/// The task editor's size: a sheet's fixed width on the Mac, and whatever room
/// the inspector or a pushed page gives it elsewhere.
struct EditorFrame: ViewModifier {
    let isSheet: Bool

    func body(content: Content) -> some View {
        if isSheet {
            content
                .macSheetFrame(width: 460)
                .padding(.vertical, 8)
        } else {
            content
        }
    }
}

/// Esc in the inspector hands the keyboard back to the list, wherever in the
/// editor it is. A sheet keeps Esc for itself.
struct EscapeToList: ViewModifier {
    let enabled: Bool
    let perform: () -> Void
    #if os(iOS)
    @FocusState private var hasKeyboard: Bool
    #endif

    func body(content: Content) -> some View {
        if enabled {
            #if os(macOS)
            content.onExitCommand(perform: perform)
            #else
            // ⌘. as well, which `onExitCommand` already hears on a Mac. Live
            // only while the editor has the keyboard: the list beside it has
            // no use for a way out of a field.
            content
                .onKeyPress(.escape) {
                    perform()
                    return .handled
                }
                .focused($hasKeyboard)
                .modifier(CommandPeriod(isLive: hasKeyboard, perform: perform))
            #endif
        } else {
            content
        }
    }
}

/// A task, as a page of its own: what a phone pushes when a row is tapped.
struct TaskDetailPage: View {
    let pushed: TaskItem
    let list: TaskListModel

    /// The list's copy when it still holds the task, since that one follows
    /// the change feed and a save diffs against it; the pushed one otherwise.
    private var task: TaskItem { list.rows(for: [pushed.id]).first ?? pushed }

    var body: some View {
        let task = task
        return TaskEditorView(
            task: task,
            bridge: list.bridge,
            presentation: .page,
            apply: { await list.apply($0, to: task) },
            delete: { await list.delete(task) }
        )
        .navigationTitle(L10n.TaskEditor.pageTitle)
        .accessibilityIdentifier("task-detail")
    }
}
