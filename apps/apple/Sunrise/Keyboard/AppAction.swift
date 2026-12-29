import Foundation

/// Everything the keyboard can ask the app to do.
///
/// Names only. What each one is called, where it works, which keys it has and
/// which menu carries it is one row of ``CommandTable``, because the same
/// facts are needed several times over: to resolve a key press, to draw the
/// menus, the command palette and the `?` sheet, and to list the bindings in
/// Settings. Separate lists would be chances for ⌘2 to open the Inbox, be
/// described as opening Today, and be missing from the palette.
enum AppAction: String, CaseIterable, Hashable, Sendable {
    // Capture.
    case quickCaptureGlobal
    case quickCapture
    case submitCapture
    /// Out of a field and back to the rows.
    case leaveField

    // Going places.
    case today
    case upcoming
    case inbox
    case triage
    case calendar
    case unplanned
    case planMyDay
    case morningSummary
    case endOfDay
    case focusScreen
    case routines
    case review
    case places
    /// Time away: a context shift (``ShiftModel``).
    case startTimeAway
    case editTimeAway
    case endTimeAway
    case searchInView
    case searchGlobal
    case commandPalette
    case toggleInspector
    case settings
    case newStream

    // Moving through a list.
    case moveUp
    case moveDown
    /// `gg` and `G`. No key in the default keymap, so these reach the keyboard
    /// through vim mode or a binding of the user's own, and the palette
    /// otherwise.
    case listTop
    case listBottom
    case openDetail
    case closeDetail
    case toggleSelection
    case extendSelectionUp
    case extendSelectionDown

    // Acting on what is selected.
    case markDone
    case deferTask
    case schedule
    case moveToStream
    /// Out of the Inbox, with no stream: only on an open row there.
    case keepWithoutStream
    case focusMode

    // The calendar.
    case calendarToday
    case calendarPrevious
    case calendarNext
    case calendarDay
    case calendarWeek
    case calendarNextBlock
    case calendarPreviousBlock
    case taskTray
    /// The tray's row onto the grid, without a drag.
    case placeTask

    // A plan in progress (``PlanKey``).
    case planEarlier
    case planLater
    case planShorter
    case planLonger
    case planPreviousDay
    case planNextDay
    case planCommit
    case planCancel

    // The triage queue.
    case triageDefer
    case triageDeferTo
    case triageDone
    case triageDoneAt
    case triageDrop
    case triageKeep
    case triageNever

    // The search field.
    case saveSearch
    case acceptSuggestion
    case removeScope
    case searchResults

    // The note editor (``NoteMark``).
    case noteBold
    case noteItalic
    case noteUnderline
    case noteStrike
    case noteCode

    // Undo, files and help.
    case undo
    case redo
    case printView
    case exportPDF
    case importCalendar
    case cheatSheet
    case quit
}

extension AppAction {
    private var spec: CommandSpec { CommandTable.spec(for: self) }

    /// What the palette, the `?` sheet, Settings and the menu all call it.
    var title: String { spec.title }
    var symbol: String { spec.symbol }
    var section: KeySection { spec.section }
    /// The screen it goes to, for the ones that go to one.
    var destination: Destination? { spec.destination }
    /// Whether it takes something away. Nothing destructive may run from a
    /// key alone: it asks first, or it can be undone.
    var isDestructive: Bool { spec.isDestructive }

    /// Whether the action needs a row under the cursor.
    ///
    /// The palette reads this to grey an entry out rather than hide it: a
    /// command that vanishes when it cannot run teaches nobody that it exists.
    var needsSelection: Bool { section == .task }

    /// Whether it changes or ends the time away that runs, and so waits for
    /// one to.
    var needsTimeAway: Bool { self == .editTimeAway || self == .endTimeAway }

    /// Whether the palette lists it: every command that can run from
    /// anywhere. One that acts on the text, the block or the queue row that
    /// has the keyboard has nothing to act on while the palette has it.
    var runsFromPalette: Bool { spec.runsFromPalette && isOffered }

    /// Whether this platform can run the action at all.
    ///
    /// Export as PDF is the Mac's alone: iOS prints through
    /// `UIPrintInteractionController` (`iOS/PrintController.swift`), whose
    /// sheet already saves the same pages to Files, so a second command for it
    /// would be the same sheet under another name. Quit is the Mac's too. They
    /// are left out of the palette, the `?` sheet and the key commands rather
    /// than offered greyed: unlike a row command waiting for a selection,
    /// there is nothing the user could do here to make them work.
    var isOffered: Bool {
        #if os(macOS)
        true
        #else
        self != .exportPDF && self != .quit
        #endif
    }
}

/// What a planning key asks of the calendar block, or the tray's task, that
/// has the keyboard. Each is one ``AppAction`` too, which is where its key and
/// its name are.
enum PlanKey: CaseIterable, Hashable, Sendable {
    /// Move it one snap earlier.
    case earlier
    /// Move it one snap later.
    case later
    /// Move its end one snap earlier.
    case shorter
    /// Move its end one snap later.
    case longer
    /// Move it to the day before.
    case previousDay
    /// Move it to the day after.
    case nextDay
    /// Commit the plan on screen.
    case commit
    /// Drop the plan on screen.
    case cancel

    var action: AppAction {
        switch self {
        case .earlier: .planEarlier
        case .later: .planLater
        case .shorter: .planShorter
        case .longer: .planLonger
        case .previousDay: .planPreviousDay
        case .nextDay: .planNextDay
        case .commit: .planCommit
        case .cancel: .planCancel
        }
    }

    init?(_ action: AppAction) {
        guard let key = PlanKey.allCases.first(where: { $0.action == action }) else { return nil }
        self = key
    }
}

extension NoteMark {
    /// The command whose key toggles this mark.
    var action: AppAction {
        switch self {
        case .bold: .noteBold
        case .italic: .noteItalic
        case .underline: .noteUnderline
        case .strike: .noteStrike
        case .code: .noteCode
        }
    }
}
