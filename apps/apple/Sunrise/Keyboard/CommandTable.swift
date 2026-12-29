import Foundation

/// Which menu carries a command. The Mac's menu bar (`macOS/AppCommands.swift`)
/// and the iPad's key commands (``KeyCommandMenus``) both draw from this.
enum KeyMenu: Hashable, Sendable {
    /// The app menu: capture from anywhere, and the two daily briefs.
    case app
    /// The app menu's Settings….
    case settings
    /// The app menu, by the system's own hand.
    case system
    /// File, top: capture into this window, and a new stream.
    case newItem
    /// File → Import Calendar….
    case importExport
    /// File → Print… / Export as PDF….
    case printing
    /// View: the screens, both searches, the palette and the inspector.
    case go
    /// Undo and Redo. On the Mac they are ``UndoMenu``'s two toolbar buttons,
    /// titled after the step they would take; on the iPad, Edit's own items.
    case edit
    /// Help: the `?` sheet, on ⌘/ because `?` cannot be a menu key.
    case help

    /// The commands in this menu, in the table's order.
    var actions: [AppAction] {
        CommandTable.specs.filter { $0.menu == self }.map(\.action)
    }
}

/// The keys a command starts with in one scope.
struct KeyDefault: Hashable, Sendable {
    let scope: KeyScope
    let chords: [KeyChord]
}

/// One row of ``CommandTable``.
struct CommandSpec: Sendable {
    let action: AppAction
    let title: String
    let symbol: String
    let section: KeySection
    let keys: [KeyDefault]
    let menu: KeyMenu?
    let destination: Destination?
    let isDestructive: Bool
    /// Whether the keys are the platform's or the field's own (Return, Esc,
    /// ⌘Q), which nobody can move.
    let isFixed: Bool
    let runsFromPalette: Bool

    init(
        _ action: AppAction,
        _ title: String,
        _ symbol: String,
        _ section: KeySection,
        _ keys: KeyDefault...,
        menu: KeyMenu? = nil,
        to destination: Destination? = nil,
        isDestructive: Bool = false,
        isFixed: Bool = false,
        runsFromPalette: Bool = true
    ) {
        self.action = action
        self.title = title
        self.symbol = symbol
        self.section = section
        self.keys = keys
        self.menu = menu
        self.destination = destination
        self.isDestructive = isDestructive
        self.isFixed = isFixed
        self.runsFromPalette = runsFromPalette
    }
}

/// The one table of commands and destinations: what each is called, where it
/// works, the keys it starts with, the menu that carries it and whether it
/// takes something away.
///
/// `docs/08-features/keyboard.md` holds the same table in prose and is the
/// source of truth, so the tests assert *the spec*, chord by chord. Menus, the
/// palette, the `?` sheet, control hints, iPad key commands, row keys and
/// Settings › Keyboard are all read from here, through a ``Keymap``, which is
/// this table with the user's own bindings over it.
enum CommandTable {
    static let specs: [CommandSpec] =
        capture + going + list + task + calendar + planning + triage + search + note + rest

    static func spec(for action: AppAction) -> CommandSpec {
        guard let spec = byAction[action] else {
            preconditionFailure("\(action.rawValue) has no row in CommandTable")
        }
        return spec
    }

    private static let byAction = Dictionary(uniqueKeysWithValues: specs.map { ($0.action, $0) })

    private typealias Words = L10n.Keyboard.Command

    private static let capture: [CommandSpec] = [
        // Also the Mac's system-wide shortcut (`HotkeyCenter`), which follows
        // this binding.
        CommandSpec(
            .quickCaptureGlobal, Words.quickCaptureGlobal, "plus.circle", .capture,
            app("n", [.command, .shift]), menu: .app
        ),
        CommandSpec(
            .quickCapture, Words.quickCapture, "plus.circle", .capture,
            app("n", [.command]), menu: .newItem
        ),
        CommandSpec(
            .submitCapture, Words.submitCapture, "return", .capture,
            keys(.capture, KeyChord(.returnKey)), isFixed: true, runsFromPalette: false
        ),
        // ⌘. is the platform's other Esc, and the only one an iPad keyboard
        // without an Esc key has.
        CommandSpec(
            .leaveField, Words.leaveField, "escape", .capture,
            keys(.capture, KeyChord(.escape), KeyChord(".", [.command])),
            keys(.note, KeyChord(.escape), KeyChord(".", [.command])),
            isFixed: true, runsFromPalette: false
        )
    ]

    private static let going: [CommandSpec] = [
        CommandSpec(
            .today, Words.today, "sun.max", .navigation,
            app("1", [.command]), menu: .go, to: .list(.todayAll)
        ),
        CommandSpec(
            .inbox, Words.inbox, "tray", .navigation,
            app("2", [.command]), menu: .go, to: .list(.inbox)
        ),
        CommandSpec(
            .upcoming, Words.upcoming, "calendar.day.timeline.left", .navigation,
            app("3", [.command]), menu: .go, to: .list(.upcomingDefault)
        ),
        CommandSpec(
            .triage, Words.triage, "tray.full", .navigation, app("4", [.command]), menu: .go
        ),
        CommandSpec(
            .calendar, Words.calendar, "calendar", .navigation,
            app("5", [.command]), menu: .go, to: .calendar
        ),
        CommandSpec(
            .planMyDay, Words.planMyDay, "calendar.badge.clock", .navigation,
            app("p", [.command, .option]), menu: .go
        ),
        CommandSpec(
            .unplanned, Words.unplanned, "calendar.badge.exclamationmark", .navigation,
            app(), menu: .go, to: .list(.unplanned)
        ),
        CommandSpec(.focusScreen, Words.focusScreen, "timer", .navigation, app(), menu: .go, to: .focus),
        CommandSpec(.routines, Words.routines, "repeat", .navigation, app(), menu: .go, to: .routines),
        CommandSpec(
            .review, Words.review, "chart.line.uptrend.xyaxis", .navigation, app(), menu: .go, to: .review
        ),
        CommandSpec(.places, Words.places, "mappin.and.ellipse", .navigation, app(), menu: .go),
        CommandSpec(.startTimeAway, Words.startTimeAway, "suitcase", .navigation, app(), menu: .go),
        CommandSpec(.editTimeAway, Words.editTimeAway, "suitcase", .navigation, app(), menu: .go),
        CommandSpec(.endTimeAway, Words.endTimeAway, "flag.checkered", .navigation, app(), menu: .go),
        CommandSpec(
            .searchInView, Words.searchInView, "magnifyingglass", .navigation,
            app("f", [.command]), keys(.vim, KeyChord("/")), menu: .go
        ),
        CommandSpec(
            .searchGlobal, Words.searchGlobal, "magnifyingglass", .navigation,
            app("k", [.command]), menu: .go, to: .search
        ),
        // It does not list itself: it is already open.
        CommandSpec(
            .commandPalette, Words.commandPalette, "command", .navigation,
            app("p", [.command, .shift]), keys(.vim, KeyChord(":")), menu: .go, runsFromPalette: false
        ),
        // The system's own Show Inspector chord (Xcode, Pages, Keynote).
        CommandSpec(
            .toggleInspector, Words.toggleInspector, "sidebar.trailing", .navigation,
            app("i", [.command, .option]), menu: .go
        ),
        CommandSpec(
            .morningSummary, Words.morningSummary, "sunrise", .navigation,
            app("m", [.command, .option]), menu: .app, to: .morning
        ),
        CommandSpec(
            .endOfDay, Words.endOfDay, "moon.stars", .navigation,
            app("e", [.command, .option]), menu: .app, to: .evening
        ),
        CommandSpec(
            .settings, Words.settings, "gearshape", .navigation, app(",", [.command]), menu: .settings
        ),
        CommandSpec(
            .newStream, Words.newStream, "number", .navigation,
            app("s", [.command, .shift]), menu: .newItem
        )
    ]

    private static let list: [CommandSpec] = [
        CommandSpec(
            .moveUp, Words.moveUp, "arrow.up", .list,
            row(KeyChord(.upArrow), KeyChord("k")), keys(.vim, KeyChord("k")),
            keys(.tray, KeyChord(.upArrow)), keys(.triage, KeyChord(.upArrow))
        ),
        CommandSpec(
            .moveDown, Words.moveDown, "arrow.down", .list,
            row(KeyChord(.downArrow), KeyChord("j")), keys(.vim, KeyChord("j")),
            keys(.tray, KeyChord(.downArrow)), keys(.triage, KeyChord(.downArrow))
        ),
        CommandSpec(.listTop, Words.listTop, "arrow.up.to.line", .list, row()),
        CommandSpec(
            .listBottom, Words.listBottom, "arrow.down.to.line", .list,
            row(), keys(.vim, KeyChord("g", [.shift]))
        ),
        CommandSpec(
            .openDetail, Words.openDetail, "square.and.pencil", .list,
            row(KeyChord(.returnKey), KeyChord(.rightArrow), KeyChord(.downArrow, [.command])),
            keys(.vim, KeyChord("l"))
        ),
        CommandSpec(
            .closeDetail, Words.closeDetail, "xmark", .list,
            row(KeyChord(.escape), KeyChord(.leftArrow)), keys(.vim, KeyChord("h"))
        ),
        CommandSpec(
            .toggleSelection, Words.toggleSelection, "checklist", .list, row(KeyChord(.space))
        ),
        CommandSpec(
            .extendSelectionUp, Words.extendSelectionUp, "arrow.up", .list,
            row(KeyChord(.upArrow, [.shift]))
        ),
        CommandSpec(
            .extendSelectionDown, Words.extendSelectionDown, "arrow.down", .list,
            row(KeyChord(.downArrow, [.shift]))
        )
    ]

    private static let task: [CommandSpec] = [
        CommandSpec(.markDone, Words.markDone, "checkmark.circle", .task, row(KeyChord("x"))),
        CommandSpec(.deferTask, Words.deferTask, "clock.arrow.circlepath", .task, row(KeyChord("d"))),
        CommandSpec(.schedule, Words.schedule, "calendar", .task, row(KeyChord("s"))),
        CommandSpec(.moveToStream, Words.moveToStream, "arrow.right.circle", .task, row(KeyChord("m"))),
        CommandSpec(.keepWithoutStream, Words.keepWithoutStream, "tray.and.arrow.up", .task, row()),
        CommandSpec(.focusMode, Words.focusMode, "timer", .task, row(KeyChord("f")))
    ]

    private static func app(_ key: Character, _ modifiers: KeyModifiers) -> KeyDefault {
        KeyDefault(scope: .application, chords: [KeyChord(key, modifiers)])
    }

    /// No key to begin with, and room for one of the user's own.
    private static func app() -> KeyDefault { KeyDefault(scope: .application, chords: []) }

    private static func row(_ chords: KeyChord...) -> KeyDefault { KeyDefault(scope: .list, chords: chords) }

    static func keys(_ scope: KeyScope, _ chords: KeyChord...) -> KeyDefault {
        KeyDefault(scope: scope, chords: chords)
    }
}
