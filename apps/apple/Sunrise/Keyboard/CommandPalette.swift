import Foundation

/// What choosing a palette row does.
enum PaletteTarget: Hashable, Sendable {
    case command(AppAction)
    /// A stream's or a context's list. The fixed screens are commands.
    case screen(Destination)
    /// One of the saved views, by the name it is saved under.
    case savedView(name: String)
    /// A task, shown where it lives.
    case task(EntityRef)
}

/// One row of the palette.
struct PaletteEntry: Identifiable, Hashable, Sendable {
    let target: PaletteTarget
    let title: String
    let symbol: String
    /// What a row that is not a command is: "Stream", "Saved view", "Task".
    /// A stream called "Undo" must not read as the command.
    var kind: String?
    /// Whether it can run right now. A command that needs a row and has none
    /// is shown greyed rather than hidden: the palette is also the app's answer
    /// to "what can this thing do", and a list that changes length depending on
    /// what is selected answers that question differently every time it is
    /// asked.
    var isEnabled = true

    var id: PaletteTarget { target }

    /// The command, for a row that is one.
    var action: AppAction? {
        if case let .command(action) = target { return action }
        return nil
    }

    init(action: AppAction, isEnabled: Bool) {
        target = .command(action)
        title = action.title
        symbol = action.symbol
        self.isEnabled = isEnabled
    }

    init(_ target: PaletteTarget, title: String, symbol: String, kind: String) {
        self.target = target
        self.title = title
        self.symbol = symbol
        self.kind = kind
    }
}

extension PaletteEntry {
    /// The places the vault itself adds: its streams, its contexts and the
    /// saved views. The Inbox is left out, being a command already.
    static func places(
        streams: [StreamListRow], contexts: [ContextListRow], views: [SavedView]
    ) -> [PaletteEntry] {
        streams.map {
            PaletteEntry(
                .screen(.list(.stream(id: $0.id, name: $0.name))),
                title: $0.name, symbol: "number", kind: L10n.Palette.kindStream
            )
        } + contexts.map {
            PaletteEntry(
                .screen(.list(.context(id: $0.id, name: $0.name))),
                title: "@\($0.name)", symbol: "at", kind: L10n.Palette.kindContext
            )
        } + views.map {
            PaletteEntry(
                .savedView(name: $0.name), title: $0.name, symbol: "bookmark", kind: L10n.Palette.kindView
            )
        }
    }

    init(task: TaskItem) {
        self.init(.task(task.id), title: task.title, symbol: "circle", kind: L10n.Palette.kindTask)
    }
}

/// Ranking a typed query against a command name.
///
/// A subsequence match, not a prefix one: people type `gti` for "Go to Inbox".
/// Pure and separate from the model so the ranking — the part that decides
/// whether Return runs the command someone meant — is testable on its own.
enum PaletteMatch {
    /// Higher is better; `nil` is no match at all.
    static func score(_ query: String, against title: String) -> Int? {
        let needle = Array(query.lowercased().filter { !$0.isWhitespace })
        guard !needle.isEmpty else { return 0 }
        let haystack = Array(title.lowercased())
        var score = 0
        var cursor = 0
        var lastMatch: Int?
        for character in needle {
            guard let found = haystack[cursor...].firstIndex(of: character) else { return nil }
            if found == 0 {
                score += 8
            } else if isWordStart(haystack, found) {
                score += 6
            }
            if let last = lastMatch, found == last + 1 { score += 4 }
            score += 1
            lastMatch = found
            cursor = found + 1
        }
        // A tie between "Open" and "Open Command Palette" goes to the shorter
        // name, which is the one the query described more completely.
        return score - haystack.count / 8
    }

    private static func isWordStart(_ characters: [Character], _ index: Int) -> Bool {
        guard index > 0 else { return true }
        return !characters[index - 1].isLetter && !characters[index - 1].isNumber
    }
}

/// The command palette: every action the app has, and every place and task the
/// vault has, findable by typing.
///
/// It exists for two reasons and the second is the load-bearing one. It is a
/// fast way to run a command — and it is the *visible affordance* that
/// `docs/10-cross-cutting/accessibility.md` requires every keyboard shortcut to
/// have. A binding that appears nowhere on screen is a binding only the people
/// who read the manual have.
@MainActor
@Observable
final class CommandPaletteModel {
    var query: String = "" {
        didSet { highlighted = 0 }
    }

    private(set) var isPresented = false
    /// Where Return would land.
    private(set) var highlighted = 0

    /// Whether a row is under the list cursor, which decides what is runnable.
    private(set) var hasSelection = false
    /// Whether that row is in the Inbox, the one list a task is kept out of.
    private(set) var inInbox = false
    /// Whether time away runs, to be changed or ended.
    private(set) var isAway = false

    /// The vault's streams, contexts and saved views.
    var places: [PaletteEntry] = []
    /// The tasks the last search found, and what it searched for. The core
    /// ranks them, so they keep its order, under everything the palette
    /// matched by name.
    private var found: (query: String, tasks: [PaletteEntry]) = ("", [])
    /// How many tasks a search may add. Search is the screen for more.
    static let taskLimit: UInt32 = 12

    init() {}

    /// Every command that can run from here, in the `?` sheet's order.
    static let catalogue: [AppAction] = KeySection.allCases.flatMap { section in
        CommandTable.specs.map(\.action).filter { $0.section == section && $0.runsFromPalette }
    }

    /// The tasks a search for `query` found, unless the user has typed on.
    func found(_ tasks: [TaskItem], for query: String) {
        guard query == self.query.trimmed else { return }
        found = (query, tasks.map(PaletteEntry.init(task:)))
    }

    var results: [PaletteEntry] {
        let trimmed = query.trimmed
        let commands = CommandPaletteModel.catalogue.map {
            PaletteEntry(action: $0, isEnabled: canRun($0))
        }
        let ranked = (commands + places).compactMap { entry -> (PaletteEntry, Int)? in
            PaletteMatch.score(trimmed, against: entry.title).map { (entry, $0) }
        }
        let tasks = trimmed.isEmpty || found.query != trimmed ? [] : found.tasks
        // A stable sort on the catalogue order, so an empty query shows the
        // commands grouped the way the cheat sheet groups them rather than in
        // whatever order a hash gave.
        let ordered = trimmed.isEmpty
            ? ranked
            : ranked.enumerated()
                .sorted { left, right in
                    left.element.1 == right.element.1
                        ? left.offset < right.offset
                        : left.element.1 > right.element.1
                }
                .map(\.element)
        return ordered.map(\.0) + tasks
    }

    /// What Return would run, or `nil` when the query matches nothing runnable.
    var chosen: PaletteTarget? {
        let rows = results
        guard rows.indices.contains(highlighted) else { return nil }
        let entry = rows[highlighted]
        return entry.isEnabled ? entry.target : nil
    }

    private func canRun(_ action: AppAction) -> Bool {
        if action == .keepWithoutStream { return hasSelection && inInbox }
        if action.needsTimeAway { return isAway }
        return hasSelection || !action.needsSelection
    }

    func present(hasSelection: Bool, inInbox: Bool = false, isAway: Bool = false) {
        self.hasSelection = hasSelection
        self.inInbox = inInbox
        self.isAway = isAway
        query = ""
        found = ("", [])
        highlighted = 0
        isPresented = true
    }

    /// Over a shell showing `screen`, whose row keys act on `rows` of `list`.
    func present(on screen: KeyScreen, rows: ListSelection, list: TaskListModel, shifts: ShiftModel) {
        present(
            hasSelection: !rows.isEmpty && screen.hasRows, inInbox: list.kind == .inbox,
            isAway: shifts.active != nil
        )
    }

    func dismiss() {
        isPresented = false
        query = ""
        highlighted = 0
    }

    /// Move the highlight, clamped rather than wrapped. A palette that wrapped
    /// from the last row to the first would move the highlight off screen on a
    /// key that everywhere else means "further down".
    func moveHighlight(_ direction: SelectionMove) {
        guard !results.isEmpty else {
            highlighted = 0
            return
        }
        switch direction {
        case .up: highlighted = max(0, highlighted - 1)
        case .down: highlighted = min(results.count - 1, highlighted + 1)
        }
    }

    /// Scroll to the highlighted row each time the highlight moves, until
    /// cancelled. `start` is the highlight the list was drawn with.
    ///
    /// Not a view's `onChange`: SwiftUI runs one of those only once in a frame
    /// and drops what changes later in it, so a held arrow key could leave the
    /// highlight out of sight.
    func followHighlight(from start: Int, scroll: (PaletteEntry.ID) -> Void) async {
        let (changes, change) = AsyncStream.makeStream(of: Void.self, bufferingPolicy: .bufferingNewest(1))
        var last = start
        change.yield()
        for await _ in changes {
            // Watched again before it is read, so that no move falls between.
            let now = withObservationTracking { highlighted } onChange: { change.yield() }
            guard now != last else { continue }
            last = now
            let rows = results
            if rows.indices.contains(now) { scroll(rows[now].id) }
        }
    }
}
