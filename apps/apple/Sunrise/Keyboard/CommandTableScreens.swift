import Foundation

// The rest of ``CommandTable``: the commands that belong to one screen or one
// editor, and undo, files and help.
extension CommandTable {
    private typealias Words = L10n.Keyboard.Command

    /// Bound on the calendar's own controls, not on a menu, so a sheet over
    /// the calendar keeps ⌘← and ⌘→ for its text. From the palette each shows
    /// the calendar first.
    static let calendar: [CommandSpec] = [
        CommandSpec(
            .calendarToday, Words.calendarToday, "calendar.circle", .calendar,
            keys(.calendar, KeyChord("t", [.command]))
        ),
        CommandSpec(
            .calendarPrevious, Words.calendarPrevious, "chevron.left", .calendar,
            keys(.calendar, KeyChord(.leftArrow, [.command]))
        ),
        CommandSpec(
            .calendarNext, Words.calendarNext, "chevron.right", .calendar,
            keys(.calendar, KeyChord(.rightArrow, [.command]))
        ),
        CommandSpec(
            .calendarDay, Words.calendarDay, "calendar.day.timeline.left", .calendar,
            keys(.calendar, KeyChord("1", [.command, .option]))
        ),
        CommandSpec(
            .calendarWeek, Words.calendarWeek, "calendar", .calendar,
            keys(.calendar, KeyChord("2", [.command, .option]))
        ),
        CommandSpec(
            .calendarNextBlock, Words.calendarNextBlock, "arrow.down.square", .calendar,
            keys(.calendar, KeyChord(.downArrow, [.command])), runsFromPalette: false
        ),
        CommandSpec(
            .calendarPreviousBlock, Words.calendarPreviousBlock, "arrow.up.square", .calendar,
            keys(.calendar, KeyChord(.upArrow, [.command])), runsFromPalette: false
        ),
        CommandSpec(
            .taskTray, Words.taskTray, "tray.and.arrow.up", .calendar,
            keys(.calendar, KeyChord("t", [.command, .shift])), keys(.tray, KeyChord(.escape))
        ),
        CommandSpec(
            .placeTask, Words.placeTask, "calendar.badge.plus", .calendar,
            keys(.tray, KeyChord(.returnKey)), runsFromPalette: false
        )
    ]

    /// The keyboard path of every drag, `docs/08-features/planner.md` §Client
    /// contract. Each previews the plan the same drag would, and nothing is
    /// written until Return.
    static let planning: [CommandSpec] = [
        plan(.planEarlier, L10n.Calendar.actionEarlier, "arrow.up", KeyChord(.upArrow, [.option])),
        plan(.planLater, L10n.Calendar.actionLater, "arrow.down", KeyChord(.downArrow, [.option])),
        plan(
            .planShorter, L10n.Calendar.actionShorter, "arrow.up.to.line",
            KeyChord(.upArrow, [.shift, .option])
        ),
        plan(
            .planLonger, L10n.Calendar.actionLonger, "arrow.down.to.line",
            KeyChord(.downArrow, [.shift, .option])
        ),
        plan(
            .planPreviousDay, L10n.Calendar.actionPreviousDay, "arrow.left",
            KeyChord(.leftArrow, [.option])
        ),
        plan(
            .planNextDay, L10n.Calendar.actionNextDay, "arrow.right", KeyChord(.rightArrow, [.option])
        ),
        plan(
            .planCommit, L10n.Calendar.actionCommit, "checkmark", KeyChord(.returnKey), isFixed: true
        ),
        plan(.planCancel, L10n.Calendar.actionCancel, "xmark", KeyChord(.escape), isFixed: true)
    ]

    private static func plan(
        _ action: AppAction,
        _ title: String,
        _ symbol: String,
        _ chord: KeyChord,
        isFixed: Bool = false
    ) -> CommandSpec {
        CommandSpec(
            action, title, symbol, .planning, keys(.block, chord),
            isFixed: isFixed, runsFromPalette: false
        )
    }

    /// `docs/08-features/planning-views.md` §Needs decision.
    static let triage: [CommandSpec] = [
        CommandSpec(
            .triageDefer, L10n.Triage.deferAction, "arrow.turn.up.right", .triage,
            keys(.triage, KeyChord("d")), runsFromPalette: false
        ),
        // ⇧ asks for the date first, as it does for Already done.
        CommandSpec(
            .triageDeferTo, L10n.Triage.deferToDate, "calendar.badge.clock", .triage,
            keys(.triage, KeyChord("d", [.shift])), runsFromPalette: false
        ),
        CommandSpec(
            .triageDone, Words.triageDone, "checkmark.circle", .triage,
            keys(.triage, KeyChord("x")), runsFromPalette: false
        ),
        CommandSpec(
            .triageDoneAt, L10n.Triage.alreadyDone, "clock.badge.checkmark", .triage,
            keys(.triage, KeyChord("x", [.shift])), runsFromPalette: false
        ),
        // It asks for a reason before it cancels anything, and Undo brings
        // the task back.
        CommandSpec(
            .triageDrop, L10n.Triage.drop, "xmark.circle", .triage,
            keys(.triage, KeyChord(.deleteKey)), isDestructive: true, runsFromPalette: false
        ),
        CommandSpec(
            .triageKeep, L10n.Triage.keep, "hand.raised", .triage,
            keys(.triage, KeyChord("k", [.shift])), runsFromPalette: false
        ),
        // No key to begin with: later than Undo, only the task's editor takes
        // it back.
        CommandSpec(
            .triageNever, L10n.Triage.never, "bell.slash", .triage, keys(.triage), runsFromPalette: false
        )
    ]

    static let search: [CommandSpec] = [
        // `docs/08-features/search.md` §Saved searches.
        CommandSpec(
            .saveSearch, L10n.Search.save, "bookmark", .search,
            keys(.search, KeyChord("s", [.command])), runsFromPalette: false
        ),
        CommandSpec(
            .acceptSuggestion, Words.acceptSuggestion, "text.insert", .search,
            keys(.search, KeyChord(.tab)), isFixed: true, runsFromPalette: false
        ),
        // Takes the scope token a list prefilled, and nothing the user typed.
        CommandSpec(
            .removeScope, Words.removeScope, "delete.backward", .search,
            keys(.search, KeyChord(.deleteKey)), isFixed: true, runsFromPalette: false
        ),
        CommandSpec(
            .searchResults, Words.searchResults, "arrow.down", .search,
            keys(.search, KeyChord(.downArrow), KeyChord(.returnKey)),
            isFixed: true, runsFromPalette: false
        )
    ]

    /// `docs/08-features/keyboard.md` §Note editor.
    static let note: [CommandSpec] = [
        mark(.noteBold, L10n.Notes.Mark.bold, "bold", "b"),
        mark(.noteItalic, L10n.Notes.Mark.italic, "italic", "i"),
        mark(.noteUnderline, L10n.Notes.Mark.underline, "underline", "u"),
        mark(.noteStrike, L10n.Notes.Mark.strike, "strikethrough", "x"),
        mark(.noteCode, L10n.Notes.Mark.code, "chevron.left.forwardslash.chevron.right", "e")
    ]

    private static func mark(
        _ action: AppAction, _ title: String, _ symbol: String, _ key: Character
    ) -> CommandSpec {
        CommandSpec(
            action, title, symbol, .note, keys(.note, KeyChord(key, [.command])), runsFromPalette: false
        )
    }

    static let rest: [CommandSpec] = [
        CommandSpec(
            .undo, Words.undo, "arrow.uturn.backward", .edit,
            keys(.application, KeyChord("z", [.command])), keys(.vim, KeyChord("u")), menu: .edit
        ),
        CommandSpec(
            .redo, Words.redo, "arrow.uturn.forward", .edit,
            keys(.application, KeyChord("z", [.command, .shift])),
            keys(.vim, KeyChord("r", [.control])), menu: .edit
        ),
        CommandSpec(
            .importCalendar, Words.importCalendar, "square.and.arrow.down", .document,
            keys(.application, KeyChord("i", [.command, .shift])), menu: .importExport
        ),
        // `docs/07-clients/parity-matrix.md` marks Print / PDF export a macOS
        // SHOULD, and ⌘P is the chord every Mac user already has for it.
        CommandSpec(
            .printView, Words.printView, "printer", .document,
            keys(.application, KeyChord("p", [.command])), menu: .printing
        ),
        // The same document, written rather than printed. No key: ⇧⌘P is the
        // palette, and taking it for an export nobody runs daily would be the
        // wrong trade.
        CommandSpec(
            .exportPDF, Words.exportPdf, "doc.richtext", .document, keys(.application), menu: .printing
        ),
        // Bare `?` cannot be a menu key equivalent — it would fire while
        // somebody typed a question mark into a title — so the menu carries
        // ⌘/ and the screens carry `?`.
        CommandSpec(
            .cheatSheet, Words.cheatSheet, "keyboard", .help,
            keys(.application, KeyChord("/", [.command])), keys(.window, KeyChord("?")), menu: .help
        ),
        CommandSpec(
            .quit, L10n.Menu.quitApp, "power", .help,
            keys(.application, KeyChord("q", [.command])),
            menu: .system, isFixed: true, runsFromPalette: false
        )
    ]
}
