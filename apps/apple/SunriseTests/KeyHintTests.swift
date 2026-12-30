import Foundation
import Testing

@testable import Sunrise

/// A press, written out — see the twin in `KeymapTests.swift`.
private func press(_ key: Character, _ modifiers: KeyModifiers = []) -> KeyChord {
    KeyChord(key, modifiers)
}

/// `docs/08-features/keyboard.md` Rule 1: one renderer puts the key wherever
/// the action appears.
struct KeyHintTests {
    /// The tooltip shape the spec gives, word for word.
    @Test
    func aTooltipEndsOnItsKeyInParentheses() {
        #expect(
            Keymap.standard.help("Undo complete \u{2018}Report\u{2019}", for: .undo)
                == "Undo complete \u{2018}Report\u{2019} (⌘Z)"
        )
        #expect(Keymap.standard.help("Redo", for: .redo) == "Redo (⇧⌘Z)")
    }

    /// No key, no parentheses: "Export as PDF… ()" would be a hint that
    /// teaches nothing and reads as a bug.
    @Test
    func anUnboundActionKeepsItsBareTitle() {
        #expect(Keymap.standard.help("Export", for: .exportPDF) == "Export")
        #expect(Keymap.standard.menuTitle("Defer a week", for: .listTop) == "Defer a week")
        #expect(Keymap.standard.pressHint(.exportPDF, to: "export").isEmpty)
    }

    @Test
    func aContextMenuRowSetsItsKeyApart() {
        #expect(Keymap.standard.menuTitle("Complete", for: .markDone) == "Complete   X")
    }

    @Test
    func anEmptyStateSentenceNamesTheKey() {
        #expect(Keymap.standard.pressHint(.quickCapture, to: "capture") == "Press ⌘N to capture.")
    }

    /// The note editor's table in the spec, transcribed a second time.
    @Test
    func theNoteMarksAreTheOnesTheSpecStates() {
        let expected: [(NoteMark, KeyChord)] = [
            (.bold, press("b", [.command])),
            (.italic, press("i", [.command])),
            (.underline, press("u", [.command])),
            (.strike, press("x", [.command])),
            (.code, press("e", [.command]))
        ]
        for (mark, chord) in expected {
            #expect(Keymap.standard.chords(for: mark.action) == [chord], "\(mark.label)")
        }
        #expect(Keymap.standard.help("Bold", for: .noteBold) == "Bold (⌘B)")
    }

    /// The keys nobody can move, because a field or the platform owns them.
    @Test
    func theFixedKeysAreTheConventionalOnes() {
        #expect(Keymap.fixed(.quit) == press("q", [.command]))
        #expect(Keymap.fixed(.submitCapture) == press(.returnKey))
        #expect(Keymap.fixed(.acceptSuggestion) == press(.tab))
        #expect(Keymap.fixed(.removeScope) == press(.deleteKey))
        // `docs/08-features/search.md` §Saved searches: ⌘S saves the search.
        #expect(Keymap.standard.help("Save Search", for: .saveSearch) == "Save Search (⌘S)")
    }
}

/// Rule 2's second half: every action with a chord is listed everywhere a
/// user would look for it. A binding that only the keymap knows about is a
/// binding only the people who read the source have.
@MainActor
struct KeymapReachTests {
    /// The iPad's More menu and the triage queue's name a row with its key. A
    /// phone, held to no key, names the row alone.
    @Test @MainActor
    func aRowOfAMenuNamesTheKeyInForce() throws {
        let inbox = try #require(KeySlot.byID["application.inbox"])
        let mine = Keymap(overrides: [inbox: [KeyChord("j", [.command])]])
        let hasKeys = KeyboardClass.isDesktopClass
        #expect(mine.rowTitle("Inbox", for: .inbox) == (hasKeys ? "Inbox   ⌘J" : "Inbox"))
        #expect(mine.rowTitle(to: .review).hasPrefix(Destination.review.title))
        #expect(Keymap.standard.rowTitle(to: .list(.inbox)) == (hasKeys ? "Inbox   ⌘2" : "Inbox"))
    }

    /// Every action this platform offers that has a key, or can be given one.
    private var bound: [AppAction] {
        AppAction.allCases.filter { $0.isOffered && !Keymap.everyCommandKeyed.chords(for: $0).isEmpty }
    }

    /// Every command that runs from anywhere is in the palette. The palette
    /// does not list itself: it is already open.
    @Test
    func everyApplicationActionIsInThePalette() {
        for binding in Keymap.everyCommandKeyed.bindings(in: .application)
        where binding.action.isOffered && binding.action != .commandPalette && binding.action != .quit {
            #expect(
                CommandPaletteModel.catalogue.contains(binding.action),
                "\(binding.action.title) has a key and no palette row"
            )
        }
    }

    @Test
    func everyBoundActionIsOnSomeCheatSheet() {
        let titles = Set(
            KeyScreen.all.map { KeyboardContext(screen: $0, keymap: .everyCommandKeyed) }
                .flatMap(CheatSheet.sections(for:)).flatMap(\.rows).map(\.title)
        )
        for action in bound {
            #expect(titles.contains(action.title), "\(action.title) has a key and no cheat-sheet row")
        }
    }

    /// Application-scope actions are menu commands. The row keys are not —
    /// they are bare letters, and a menu key equivalent with no modifier would
    /// fire mid-word — so their menu is the row's context menu, which prints
    /// them through ``Keymap/menuTitle(_:for:)``.
    @Test
    func everyApplicationActionIsInAMenu() {
        for binding in Keymap.everyCommandKeyed.bindings(in: .application) where binding.action.isOffered {
            #expect(
                CommandTable.spec(for: binding.action).menu != nil,
                "\(binding.action.title) is bound to \(binding.chord.display) and in no menu"
            )
        }
    }

    /// What takes something away asks first or can be undone, and the table
    /// says which those are.
    @Test
    func droppingATaskIsTheDestructiveCommand() {
        #expect(AppAction.allCases.filter(\.isDestructive) == [.triageDrop])
    }

    /// Every action the triage queue offers is a command of its own in the
    /// table, called there what its button is called, and has a key of its own
    /// or a slot for one.
    @Test
    func everyTriageActionIsACommand() {
        let commands = TriageView.Action.allCases.map(\.command)
        #expect(Set(commands).count == commands.count)
        for action in TriageView.Action.allCases {
            #expect(action.command.title == action.title)
            #expect(KeySlot.all.contains { $0.action == action.command && $0.scope == .triage })
        }
        #expect(Keymap.standard.chords(for: .triageNever).isEmpty)
    }

    /// Print is offered on both platforms; Export as PDF on the Mac only,
    /// because iOS's print sheet already saves the PDF. Offered greyed on an
    /// iPad it would be a command nothing on that device can ever make work.
    @Test
    func printingIsOfferedEverywhereAndExportOnTheMacOnly() {
        #expect(AppAction.printView.isOffered)
        #expect(CommandPaletteModel.catalogue.contains(.printView))
        #if os(macOS)
        #expect(AppAction.exportPDF.isOffered)
        #else
        #expect(!AppAction.exportPDF.isOffered)
        #expect(!CommandPaletteModel.catalogue.contains(.exportPDF))
        #endif
    }
}

/// Rule 2's first half: no view binds a key with a literal chord.
///
/// Read from source, the way `TabDropTargetTests` reads the iOS shell: the
/// claim is about what the code says, and a behavioural test would need every
/// view on screen at once to make it.
struct NoLiteralChordTests {
    /// `apps/apple`, found relative to this file.
    private static let root = URL(filePath: #filePath)
        .deletingLastPathComponent()
        .deletingLastPathComponent()

    /// What may follow `.keyboardShortcut(`. An action, a chord read from the
    /// table, or a role — `.defaultAction` and `.cancelAction` name
    /// what the button *is*, and the platform picks the key.
    private static let allowed = [
        "for:", "Keymap.", "_ chord:", "chord", "KeyChord.shifted(", ".defaultAction", ".cancelAction"
    ]

    @Test
    func everyKeyboardShortcutIsReadFromTheKeymap() throws {
        let sites = try Self.sites(of: ".keyboardShortcut(")
        // The anchor: a scan that found nothing would be green over nothing.
        #expect(sites.count >= 10, "found only \(sites.count) `.keyboardShortcut(` sites")
        #expect(sites.contains { $0.file == "SavedViewsMenu.swift" })
        for site in sites where !Self.allowed.contains(where: { site.argument.hasPrefix($0) }) {
            Issue.record(
                """
                \(site.file):\(site.line) binds `.keyboardShortcut(\(site.argument)`.

                Every chord lives in `CommandTable` (docs/08-features/keyboard.md \
                Rule 2). Add an `AppAction` with its row in `CommandTable` and \
                use `.boundKey(for:)`.
                """
            )
        }
    }

    /// Every key read with `onKeyPress(` rather than from the keymap is a
    /// field's own, and the table has it: so it is on the `?` sheet too. The
    /// palette's and the capture sheet's own are the two exceptions, each a
    /// field in a sheet with nothing else on it.
    @Test
    func everyLiteralKeyPressIsAFixedKeyInTheTable() throws {
        let documented: [String: AppAction] = [
            "CaptureBar.swift .escape": .leaveField, "TaskInspector.swift .escape": .leaveField,
            "SearchView.swift .downArrow": .searchResults, "SearchView.swift .return": .searchResults
        ]
        let sheets: Set = [
            "CommandPaletteView.swift .upArrow", "CommandPaletteView.swift .downArrow",
            "CommandPaletteView.swift .return", "QuickCaptureView.swift .escape"
        ]
        let sites = try Self.sites(of: "onKeyPress(")
            .filter { !$0.argument.hasPrefix("phases:") && !$0.argument.hasPrefix("Keymap.fixed(") }
        #expect(!sites.isEmpty)
        for site in sites {
            let key = "\(site.file) \(site.argument.prefix { $0 != ")" })"
            if sheets.contains(key) { continue }
            let action = try #require(documented[key], "\(key) is read outside the keymap")
            #expect(CommandTable.spec(for: action).isFixed)
        }
    }

    /// Every other way to hear a key, and the only files that may use it. Each
    /// asks the keymap what it heard: `onKeyChord` and ``PlanningKeys`` for
    /// every press, and the recorder to hand it to Settings. ``HeldFocus`` asks
    /// nothing itself: its stand-in passes the press on to those. The two
    /// `onExitCommand`s are Esc in a field, which the table has as Leave Field,
    /// and Esc in the capture sheet.
    @Test(arguments: [
        ("onKeyPress(phases:", ["KeyboardCommands.swift", "BlockChip.swift", "HeldFocus.swift"]),
        ("onKeyPress(keys:", []), ("onKeyPress(characters:", []), ("onKeyPress {", []),
        ("onExitCommand", ["TaskInspector.swift", "QuickCaptureView.swift"]),
        ("onDeleteCommand", []), ("onMoveCommand", []), ("onCommand(", []),
        ("onPlayPauseCommand", []), ("onCutCommand", []),
        // ⌘V, which is the system's and which Settings gives to nothing else.
        ("onPasteCommand", ["AttachmentIntake.swift"]),
        ("UIKeyCommand(", []), ("performKeyEquivalent", []), ("func keyDown", []),
        ("addLocalMonitor", ["KeyRecorder.swift"]), ("addGlobalMonitor", []),
        ("func pressesBegan", ["KeyRecorder.swift"])
    ] as [(String, Set<String>)])
    func aKeyIsHeardOnlyWhereTheKeymapIsAsked(call: String, files: Set<String>) throws {
        let found = Set(try Self.sites(of: call).map(\.file))
        #expect(found == files, "\(call)")
    }

    /// And no view decides for itself what a key it was handed means: a chord
    /// is written out only in the table and in the rules about keys, and a
    /// press is compared with one only by the keymaps.
    @Test
    func noViewComparesAKeyWithALiteral() throws {
        let table: Set = [
            "CommandTable.swift", "CommandTableScreens.swift", "KeyChord.swift", "KeyRules.swift",
            "KeyRecorder.swift", "Keymap.swift", "StoredBindings.swift", "VimMode.swift"
        ]
        for call in ["KeyChord(", "KeyEquivalent(", ".characters ==", ".key ==", "case KeyEquivalent."] {
            for site in try Self.sites(of: call) where !table.contains(site.file) {
                // A press turned into a chord, for the keymap; the key of a
                // stored setting or of a search filter, which is a word.
                let isRead = ["press)", "self)", "key", "Self."].contains { site.argument.hasPrefix($0) }
                    || site.argument.prefixMatch(of: /"\w{2,}"/) != nil
                #expect(isRead, "\(site.file):\(site.line) \(call)\(site.argument)")
            }
        }
    }

    /// The scopes a view asks the keymap about are its screen's: with one more
    /// a key would work there that the `?` sheet leaves out, and with one less
    /// the sheet would name a key that does nothing.
    @Test
    func aViewReadsTheScopesOfItsScreen() throws {
        let expected: [String: (scopes: Set<KeyScope>, screens: [KeyScreen])] = [
            // And the planning keys, asked for on Upcoming alone.
            "KeyboardCommands.swift": ([.list, .window], [.list(capture: true), .upcoming, .search]),
            "TaskListView.swift": ([.list, .window], [.list(capture: true), .upcoming, .search]),
            "TriageView.swift": ([.triage, .window], [.triage]),
            "CalendarTaskTray.swift": ([.tray], [.calendar]),
            "BlockChip.swift": ([.block], [.calendar]),
            "VaultTabs.swift": ([.window], [.calendar]),
            "VaultWindow.swift": ([.window], [.calendar])
        ]
        var seen: Set<String> = []
        for site in try Self.sites(of: "scopes: [") where !site.argument.hasPrefix("KeyScope]") {
            let names = site.argument.prefix { $0 != "]" }.split(separator: ",")
                .map { $0.trimmingCharacters(in: CharacterSet(charactersIn: " .")) }
            let scopes = Set(names.compactMap(KeyScope.init(rawValue:)))
            #expect(scopes.count == names.count, "\(site.file):\(site.line) \(site.argument)")
            let mine = try #require(expected[site.file], "\(site.file) asks the keymap for keys")
            #expect(scopes == mine.scopes, "\(site.file):\(site.line)")
            for screen in mine.screens {
                #expect(scopes.isSubset(of: Set(screen.scopes)), "\(site.file) on \(screen)")
            }
            seen.insert(site.file)
        }
        #expect(seen == Set(expected.keys))
        // And no other way to ask: these take one scope, or the block's. The
        // tray's is for the keys its stand-in passes on.
        let asked = try Self.sites(of: ".action(for:")
        #expect(Set(asked.map(\.file)) == ["KeyboardCommands.swift", "CalendarTaskTray.swift"])
        for site in asked where site.file == "CalendarTaskTray.swift" {
            #expect(site.argument.hasPrefix("chord, scope: .tray)"), "\(site.line) \(site.argument)")
        }
        let planning = Set(try Self.sites(of: ".planKey(for:").map(\.file))
        #expect(planning == ["BlockChip.swift", "UpcomingViews.swift"])
    }

    private struct Site {
        let file: String
        let line: Int
        let argument: String
    }

    /// Every use of `call` in the app's own sources, comments
    /// stripped so a sentence about a shortcut is not mistaken for one.
    private static func sites(of call: String) throws -> [Site] {
        var found: [Site] = []
        for folder in ["Sunrise", "macOS", "iOS"] {
            let directory = root.appending(path: folder)
            let paths = try FileManager.default
                .subpathsOfDirectory(atPath: directory.path(percentEncoded: false))
            for path in paths where path.hasSuffix(".swift") {
                let file = directory.appending(path: path)
                let lines = try String(contentsOf: file, encoding: .utf8)
                    .components(separatedBy: .newlines)
                for (index, raw) in lines.enumerated() {
                    let code = raw.components(separatedBy: "//").first ?? raw
                    // Not the tail of a longer name: `KeyChord(` in `onKeyChord(`.
                    guard let use = code.range(of: call),
                          !(call.first?.isLetter == true && code[..<use.lowerBound].last?.isLetter == true)
                    else { continue }
                    let argument = code[use.upperBound...].trimmingCharacters(in: .whitespaces)
                    found.append(Site(file: file.lastPathComponent, line: index + 1, argument: argument))
                }
            }
        }
        return found
    }
}

/// Empty states name the key that fills them.
struct EmptyStateHintTests {
    @Test
    func aListCaptureCanFillNamesTheCaptureKey() {
        let hint = "Press ⌘N to capture."
        let stream = TaskListKind.stream(id: "str_1", name: "Home")
        #expect(TaskListKind.todayAll.emptyDescription(hinted: true, .standard).hasSuffix(hint))
        let inbox = TaskListKind.inbox.emptyDescription(hinted: true, .standard)
        #expect(inbox == "Your Inbox is empty. \(hint)")
        #expect(stream.emptyDescription(hinted: true, .standard).hasSuffix(hint))
    }

    @Test
    func searchNamesItsField() {
        let blank = TaskListKind.search(text: "").emptyDescription(hinted: true, .standard)
        let missed = TaskListKind.search(text: "ferry").emptyDescription(hinted: true, .standard)
        #expect(blank.hasSuffix("Press ⌘F to jump to the field."))
        #expect(missed == "Nothing matches \u{201c}ferry\u{201d}. Press ⌘K to start a new search.")
    }

    /// A list nothing typed can land in names no capture key: a capture there
    /// would be written and filtered straight back out.
    @Test
    func aListThatRefusesCaptureTeachesNoCaptureKey() {
        #expect(TaskListKind.today(contexts: ["ctx_1"]).emptyHint(.standard).isEmpty)
        #expect(TaskListKind.context(id: "ctx_1", name: "errands").emptyHint(.standard).isEmpty)
    }

    /// A phone has no key to press, so its empty state is the bare sentence.
    @Test
    func withoutAKeyboardTheSentenceStandsAlone() {
        let inbox = TaskListKind.inbox
        #expect(inbox.emptyDescription(hinted: false, .standard) == inbox.emptyMessage)
    }
}
