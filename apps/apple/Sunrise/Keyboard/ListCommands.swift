import Foundation

/// The rows one sheet is about.
///
/// Identified by its own token rather than by the tasks in it, so that
/// scheduling the same row twice in a row opens the sheet twice.
struct TaskBatch: Identifiable {
    let id = UUID()
    let tasks: [TaskItem]

    init?(_ tasks: [TaskItem]) {
        guard !tasks.isEmpty else { return nil }
        self.tasks = tasks
    }
}

/// A request to put the keyboard in the task inspector: `Return`, `⌘↓`, a
/// double-click, a context menu's Show Details.
///
/// Identified by its own token, so asking twice for the same task asks twice.
struct DetailRequest: Identifiable, Equatable {
    let id = UUID()
    /// The task the request is about. The editor showing another task leaves
    /// it alone.
    let task: EntityRef
}

/// The sheets a row action is waiting on, and the task inspector beside the
/// list.
///
/// Owned by the window rather than by the list, because the command palette can
/// ask for "Schedule…" too — and a second copy of that sheet living inside the
/// list would mean the palette opened nothing. The inspector is here for the
/// same reason: ⌘⌥I is a menu item, and the menu is not inside the list.
@MainActor
@Observable
final class RowSheets {
    var scheduling: TaskBatch?
    var moving: TaskBatch?
    /// The rows being spread over the coming days.
    var spreading: SpreadRequest?

    /// Whether the inspector is open beside the list (macOS, and an iPad at
    /// regular width). Kept across launches: someone who closed it wants the
    /// room, and someone who opened it wants it back.
    var showsInspector: Bool {
        didSet { defaults.set(showsInspector, forKey: Self.showsInspectorKey) }
    }

    /// The inspector's width, as the user last dragged it.
    var inspectorWidth: Double {
        didSet { defaults.set(inspectorWidth, forKey: Self.inspectorWidthKey) }
    }

    /// A task a link named, shown in the inspector until the user picks a
    /// row: the task need not be in the list on screen.
    private(set) var pinned: TaskItem?

    /// The last unanswered request to move focus into the inspector.
    private(set) var detailRequest: DetailRequest?

    /// A task a link opened on a phone, which has no inspector: shown over
    /// whichever tab is up, since a push onto another tab's stack would be a
    /// page nobody sees.
    var presented: TaskItem?

    static let showsInspectorKey = "inspector.shown"
    static let inspectorWidthKey = "inspector.width"
    /// What the inspector opens at before anyone has dragged it.
    static let defaultInspectorWidth = 340.0

    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        showsInspector = defaults.object(forKey: Self.showsInspectorKey) as? Bool ?? true
        let width = defaults.double(forKey: Self.inspectorWidthKey)
        inspectorWidth = width > 0 ? width : Self.defaultInspectorWidth
    }

    /// ⌘⌥I and the toolbar button.
    func toggleInspector() {
        showsInspector.toggle()
    }

    /// Open the inspector on `task` and ask for the keyboard to follow.
    func openDetail(_ task: TaskItem) {
        showsInspector = true
        detailRequest = DetailRequest(task: task.id)
    }

    /// A link named `task`. `beside` says whether there is an inspector to
    /// show it in: there, it is pinned whether or not the list holds it, and
    /// its row (when it has one) becomes the cursor. A phone has none, and
    /// the link may land on any tab, so it is presented over whichever is up.
    func reveal(_ task: TaskItem, selection: ListSelection, beside: Bool = true) {
        guard beside else {
            presented = task
            return
        }
        selection.focus(task.id)
        pinned = task
        openDetail(task)
    }

    /// The user picked a row, by click or by key: the inspector follows the
    /// selection again, and a request for the old row is void.
    func followSelection() {
        pinned = nil
        detailRequest = nil
    }

    /// The editor took the keyboard; the request is answered.
    func detailRequestTaken(_ request: DetailRequest) {
        if detailRequest == request { detailRequest = nil }
    }

    /// What the inspector shows: a pinned task, else the row under the
    /// cursor. The list's copy wins over the pin's, because the list follows
    /// the change feed and the pin is what the link read once.
    func subject(in list: TaskListModel, cursor: EntityRef?) -> TaskItem? {
        if let pinned {
            return list.rows(for: [pinned.id]).first ?? pinned
        }
        guard let cursor else { return nil }
        return list.rows(for: [cursor]).first
    }
}

/// The requests a list cannot grant itself.
///
/// Starting a focus session is a write the list can make; *showing* the Focus
/// screen afterwards is the window's business, and so are the palette, the
/// cheat sheet and the search view. Passing them as closures keeps the list
/// ignorant of navigation — which is why the same rows can be drawn by Today,
/// by a stream and by Search without any of them growing a special case.
struct ListEscapes {
    var showFocus: () -> Void = {}
    var openSearch: () -> Void = {}
    var openPalette: () -> Void = {}
    var openCheatSheet: () -> Void = {}
}

/// What a row-scoped action *does*.
///
/// One function, called from two places — the key handler on the list, and the
/// command palette. Two copies would be two answers to "what does `X` do", and
/// the palette's copy is the one nobody would notice had drifted.
///
/// Returns `false` for a press this layer has no use for, so the key handler can
/// let it fall through to SwiftUI rather than swallowing it.
@MainActor
enum ListCommand {
    /// Four layers, tried in order: move the cursor, open a sheet over the
    /// selection, write to the vault, or hand the request up to the window.
    /// Anything none of them claims falls through as `false` — those are the
    /// ⌘-chords the menu bar already carries.
    static func perform(
        _ action: AppAction,
        list: TaskListModel,
        selection: ListSelection,
        sheets: RowSheets,
        escapes: ListEscapes
    ) -> Bool {
        if moveCursor(action, selection: selection) {
            // Esc keeps the row it is on, so the inspector keeps what it shows.
            if action != .closeDetail { sheets.followSelection() }
            return true
        }
        let targets = list.rows(for: selection.targets)
        if openSheet(action, targets: targets, sheets: sheets) { return true }
        if write(action, list: list, targets: targets, escapes: escapes) { return true }
        return escape(action, escapes: escapes)
    }

    /// The keys that only move the cursor. They work on an empty list too —
    /// they simply do nothing there — so they never fall through.
    private static func moveCursor(_ action: AppAction, selection: ListSelection) -> Bool {
        switch action {
        case .moveUp: selection.move(.up)
        case .moveDown: selection.move(.down)
        case .listTop: selection.moveToEdge(.first)
        case .listBottom: selection.moveToEdge(.last)
        case .extendSelectionUp: selection.extend(.up)
        case .extendSelectionDown: selection.extend(.down)
        case .toggleSelection: selection.toggleAtCursor()
        case .closeDetail: selection.clearSelection()
        default: return false
        }
        return true
    }

    /// The keys that ask a question before writing anything.
    private static func openSheet(
        _ action: AppAction,
        targets: [TaskItem],
        sheets: RowSheets
    ) -> Bool {
        guard let batch = TaskBatch(targets) else { return false }
        switch action {
        // The cursor's row, which is the one the inspector already shows:
        // this moves the keyboard into it, opening it first if it was shut.
        case .openDetail: sheets.openDetail(batch.tasks[0])
        case .schedule: sheets.scheduling = batch
        case .moveToStream: sheets.moving = batch
        default: return false
        }
        return true
    }

    /// The keys that write straight through.
    private static func write(
        _ action: AppAction,
        list: TaskListModel,
        targets: [TaskItem],
        escapes: ListEscapes
    ) -> Bool {
        guard let first = targets.first else { return false }
        switch action {
        case .markDone: Task { await list.complete(targets) }
        case .deferTask: Task { await list.defer_(targets, byDays: 1) }
        case .keepWithoutStream:
            let kept = targets.filter { $0.state != .done && $0.state != .cancelled }
            guard list.kind == .inbox, !kept.isEmpty else { return false }
            Task { await list.keepWithoutStream(kept) }
        case .focusMode:
            // One task, even with several ticked. A focus session is a
            // commitment to one thing, which is the entire point of it.
            Task {
                await list.startFocus(first)
                escapes.showFocus()
            }
        default: return false
        }
        return true
    }

    /// What Undo calls keeping `tasks` without a stream.
    static func keptLabel(_ tasks: [TaskItem]) -> String {
        guard tasks.count == 1, let only = tasks.first else {
            return L10n.Undo.keepManyWithoutStream(count: tasks.count)
        }
        return L10n.Undo.keepWithoutStream(title: only.title)
    }

    /// The keys a list can only pass upward.
    private static func escape(_ action: AppAction, escapes: ListEscapes) -> Bool {
        switch action {
        case .searchInView: escapes.openSearch()
        case .commandPalette: escapes.openPalette()
        case .cheatSheet: escapes.openCheatSheet()
        default: return false
        }
        return true
    }
}
