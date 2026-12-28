import Foundation

/// Where a binding is live.
enum KeyScope: String, CaseIterable, Hashable, Sendable {
    /// Bound on a menu item, so it fires wherever focus happens to be — which
    /// is what makes ⌘Z work while a title is being typed.
    case application
    /// Any screen while no field has the keyboard: the bare `?`.
    case window
    /// Bound on the task list, so it fires only while a row holds key focus.
    ///
    /// This is what lets `d` mean Defer and still be a letter you can type into
    /// the capture field: a focused text field consumes the press before the
    /// list ever sees it.
    case list
    /// Vim's additions to the list, while vim mode is on.
    case vim
    /// The calendar screen, wherever the keyboard is on it.
    case calendar
    /// The calendar block that has the keyboard.
    case block
    /// The row of the calendar's task tray that has the keyboard.
    case tray
    /// The triage queue.
    case triage
    /// The capture field.
    case capture
    /// The search field.
    case search
    /// The note being edited.
    case note

    /// Whether a binding here lives on a menu item or a button, which carries
    /// one key, and which fires while somebody is typing unless it has ⌘.
    var needsCommand: Bool {
        switch self {
        case .application, .calendar, .note, .search: true
        case .window, .list, .vim, .block, .tray, .triage, .capture: false
        }
    }

    /// Whether text may have the keyboard while this scope is live, so that a
    /// key text editing needs cannot be taken here.
    var hasText: Bool {
        switch self {
        case .application, .note, .search, .capture: true
        case .window, .list, .vim, .calendar, .block, .tray, .triage: false
        }
    }

    /// Whether one press could mean something in both scopes.
    ///
    /// A menu key is live on every screen. The rest overlap where one screen
    /// has both. A note and the search field count with the rows, because
    /// their ⌘ keys are buttons', which answer wherever the keyboard is.
    func overlaps(_ other: KeyScope) -> Bool {
        if self == other || self == .application || other == .application { return true }
        if self == .capture || other == .capture { return false }
        if self == .window || other == .window { return true }
        let grid: Set<KeyScope> = [.calendar, .block, .tray]
        let rows: Set<KeyScope> = [.list, .vim, .block, .search, .note]
        return Set([self, other]).isSubset(of: grid) || Set([self, other]).isSubset(of: rows)
    }
}

/// How the `?` sheet and Settings group the commands.
enum KeySection: String, CaseIterable, Hashable, Sendable {
    case capture
    case navigation
    case list
    case task
    case calendar
    case planning
    case triage
    case search
    case note
    case edit
    case document
    case help

    var title: String {
        switch self {
        case .capture: L10n.Keyboard.Heading.capture
        case .navigation: L10n.Keyboard.Heading.navigation
        case .list: L10n.Keyboard.Heading.list
        case .task: L10n.Keyboard.Heading.task
        case .calendar: L10n.Keyboard.Heading.calendar
        case .planning: L10n.Keyboard.Heading.planning
        case .triage: L10n.Keyboard.Heading.triage
        case .search: L10n.Keyboard.Heading.search
        case .note: L10n.Keyboard.Heading.note
        case .edit: L10n.Keyboard.Heading.edit
        case .document: L10n.Keyboard.Heading.document
        case .help: L10n.Keyboard.Heading.help
        }
    }
}

/// What is on screen, as the keyboard sees it: which scopes are live there.
///
/// The `?` sheet lists exactly the bindings of the scopes named here, so a
/// key that works on a screen cannot be missing from that screen's sheet.
enum KeyScreen: Hashable, Sendable {
    /// Rows, and the capture field over them where the list takes a capture.
    case list(capture: Bool)
    /// Upcoming, whose rows also answer the planning keys that move a day.
    case upcoming
    case search
    case calendar
    case triage
    /// Focus, Routines, Review and the two briefs: no rows, no grid.
    case other

    static let all: [KeyScreen] = [
        .list(capture: true), .list(capture: false), .upcoming, .search, .calendar, .triage, .other
    ]

    init(_ destination: Destination?) {
        switch destination {
        case let .list(kind): self = kind.isUpcoming ? .upcoming : .list(capture: kind.acceptsCapture)
        case .search: self = .search
        case .calendar: self = .calendar
        case .focus, .routines, .review, .morning, .evening, nil: self = .other
        }
    }

    /// Whether there are rows, which decides whether the palette offers the
    /// commands that act on one.
    var hasRows: Bool {
        switch self {
        case .list, .upcoming, .search: true
        case .calendar, .triage, .other: false
        }
    }

    /// The scopes live here. A list's inspector edits a note beside it.
    var scopes: [KeyScope] {
        switch self {
        case let .list(capture): [.application, .window, .list, .note] + (capture ? [.capture] : [])
        case .upcoming: [.application, .window, .list, .block, .note]
        case .search: [.application, .window, .list, .search, .note]
        case .calendar: [.application, .window, .calendar, .block, .tray]
        case .triage: [.application, .window, .triage]
        #if os(macOS)
        case .other: [.application, .window]
        #else
        // iOS hands a bare `?` to the rows, the grid and the queue only: the
        // shell under the other screens is not told of it.
        case .other: [.application]
        #endif
        }
    }

    /// The planning keys Upcoming's rows answer. A row there has a day and no
    /// hours, so the keys that move an hour or an end are not live.
    static let upcomingPlanning: Set<AppAction> = [
        .planPreviousDay, .planNextDay, .planCommit, .planCancel
    ]

    /// Whether `binding` works here.
    func answers(_ binding: KeyBinding) -> Bool {
        guard scopes.contains(binding.scope), binding.action.isOffered else { return false }
        return self != .upcoming || binding.scope != .block
            || Self.upcomingPlanning.contains(binding.action)
    }
}
