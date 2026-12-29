import SwiftUI
import Testing

@testable import Sunrise

/// A press, as `onKeyPress` would report it.
///
/// Written out rather than taken from a real event: the point of these tests is
/// that the *spec's* table is what the app answers, and a real event would
/// bring a keyboard layout along with it.
private func press(_ key: Character, _ modifiers: KeyModifiers = []) -> KeyChord {
    KeyChord(key, modifiers)
}

extension Keymap {
    /// The table with a key for every command that can have one, those that
    /// ship without one included: what a user can make of it. What holds for
    /// each bound command must hold for each of these.
    static let everyCommandKeyed: Keymap = {
        var overrides: [KeySlot: [KeyChord]] = [:]
        let free = "abcdefghijklmnopqrstuvwxyz1234567890".flatMap { key in
            [[.command, .option], [.command, .option, .shift], [.command, .control]].map {
                KeyChord(key, $0)
            }
        }
        for slot in KeySlot.all where slot.isRebindable && slot.defaults.isEmpty {
            let keymap = Keymap(overrides: overrides)
            overrides[slot] = free.first { KeyRules.refusal(of: $0, for: slot, in: keymap) == nil }
                .map { [$0] }
        }
        return Keymap(overrides: overrides)
    }()
}

/// The symbols an iPad needs as key commands.
struct SymbolBindingTests {
    /// A U.S. keyboard's Shift-`/` is `?` and Shift-`/` alike to iOS, which
    /// runs the first: with vim's `/` before it, `?` opened Search.
    @Test
    func aSymbolThatNeedsShiftComesBeforeTheOneOnItsKey() {
        let keys = Keymap.standard.symbolBindings(in: [.list, .window], vim: true).map(\.chord)
        #expect(Set(keys) == [press("?"), press(":"), press("/")])
        #expect(keys.last == press("/"))
    }

    /// A planning key given a symbol is one of them.
    @Test
    func aPlanningKeysSymbolIsOneToo() throws {
        let slot = try #require(KeySlot.byID["block.planLater"])
        let mine = Keymap(overrides: [slot: [press("+")]])
        #expect(mine.symbolBindings(in: [.block]).map(\.action) == [.planLater])
        #expect(Keymap.standard.symbolBindings(in: [.block]).isEmpty)
    }

    /// A row of the calendar's tray registers its own commands, and the
    /// calendar around it has the `?`. With `/` for Place, the row's commands
    /// name the `?` as well, first, so it is `?` whichever set iOS asks first.
    /// (A planning key cannot be `/`: vim has it where those work.)
    @Test
    func aSlashOfARowsOwnBringsTheQuestionMarkAroundIt() throws {
        let slot = try #require(KeySlot.byID["tray.placeTask"])
        let mine = Keymap(overrides: [slot: [press("/")]])
        let keys = mine.symbolBindings(in: [slot.scope], within: [.window])
        #expect(keys.map(\.chord) == [press("?"), press("/")])
        #expect(keys.map(\.action) == [.cheatSheet, slot.action])
        #expect(keys.map(\.scope) == [.window, slot.scope])
        #expect(Keymap.standard.symbolBindings(in: [slot.scope], within: [.window]).isEmpty)
    }

    #if os(iOS)
    /// Holds what a view inside sets of symbol commands is told of them.
    @MainActor
    private final class Told { var keys: SymbolKeysAround? }

    private struct Reader: View {
        let told: Told
        @Environment(\.symbolKeysAround) private var around

        var body: some View {
            Color.clear.onAppear { told.keys = around }
        }
    }

    /// The `?` a row registers for the calendar around it runs the calendar's
    /// command, through any set in between, and the row's own key the row's.
    @Test @MainActor
    func aSymbolRunsWhereItsScopeIs() async throws {
        let told = Told()
        var ran: [String] = []
        func commands(_ scope: KeyScope) -> SymbolKeyCommands {
            SymbolKeyCommands(scopes: [scope], isLive: true) { ran.append("\(scope) \($0)") }
        }
        let stage = Stage {
            Reader(told: told)
                .modifier(commands(.tray)).modifier(commands(.block)).modifier(commands(.window))
        }
        defer { stage.close() }
        #expect(await Stage.eventually { told.keys != nil })
        let keys = try #require(told.keys)
        #expect(keys.scopes == [.tray, .block, .window])

        let place = try #require(KeySlot.byID["tray.placeTask"])
        let mine = Keymap(overrides: [place: [press("/")]])
        for binding in mine.symbolBindings(in: [.tray], within: [.block, .window]) { keys.perform(binding) }
        #expect(ran == ["window \(AppAction.cheatSheet)", "tray \(place.action)"])
    }
    #endif
}

/// Chord normalisation, which is where a layout-dependent bug would live.
struct KeyChordTests {
    /// `?` is Shift-`/` here and Shift-`,` in France. The character already
    /// says which key was pressed, so carrying the Shift bit as well would make
    /// a binding that matched on one layout and missed on the other.
    @Test
    func shiftIsDroppedWhereTheCharacterAlreadyCarriesIt() {
        #expect(press("?", [.shift]) == press("?"))
        #expect(press(":", [.shift]) == press(":"))
        #expect(press("!", [.shift, .command]) == press("!", [.command]))
    }

    /// An arrow has one glyph whatever is held with it, so `⇧↓` and `↓` are two
    /// different presses — and the spec binds both.
    @Test
    func shiftIsKeptOnKeysThatHaveNoShiftedGlyph() {
        #expect(press(.downArrow, [.shift]) != press(.downArrow))
        #expect(press(.upArrow, [.shift]) != press(.upArrow))
        #expect(press(.returnKey, [.shift]) != press(.returnKey))
    }

    /// A letter keeps its Shift bit and loses its case. Both halves matter:
    /// keeping Shift is what makes `⇧⌘Z` a different binding from `⌘Z`, and
    /// dropping case is what makes the binding survive Caps Lock.
    @Test
    func aLetterKeepsItsShiftAndLosesItsCase() {
        #expect(press("Z", [.command, .shift]) != press("z", [.command]))
        #expect(press("Z", [.command]) == press("z", [.command]))
        #expect(press("G", [.shift]) != press("g"))
    }

    /// Folding is on request, and only for letters. Applied generally it would
    /// turn `⇧↓` into `↓` and lose range selection entirely.
    @Test
    func foldingDropsShiftFromLettersOnly() {
        #expect(press("G", [.shift]).caseFolded == press("g"))
        #expect(press(.downArrow, [.shift]).caseFolded == press(.downArrow, [.shift]))
        #expect(press("?").caseFolded == press("?"))
    }

    /// What a menu, the palette and the cheat sheet print. Modifier order is
    /// Apple's — ⌃⌥⇧⌘ — so two rows of the same sheet cannot disagree.
    @Test
    func chordsPrintInTheOrderApplePrintsThem() {
        #expect(press("p", [.command, .shift]).display == "⇧⌘P")
        #expect(press("r", [.control]).display == "⌃R")
        #expect(press(.upArrow, [.shift]).display == "⇧↑")
        #expect(press(.space).display == "space")
        #expect(press(.escape).display == "esc")
    }
}

/// The macOS column of `docs/08-features/keyboard.md`, asserted row by row.
/// Deliberately literal. These are not tests that the app agrees with itself —
/// they are the spec, transcribed a second time by a different hand, and they
/// fail if either copy drifts.
struct KeymapTests {
    @Test
    func theApplicationBindingsAreTheOnesTheSpecStates() {
        let expected: [(KeyChord, AppAction)] = [
            (press("n", [.command, .shift]), .quickCaptureGlobal),
            (press("n", [.command]), .quickCapture),
            (press("1", [.command]), .today),
            (press("2", [.command]), .inbox),
            (press("3", [.command]), .upcoming),
            (press("4", [.command]), .triage),
            (press("5", [.command]), .calendar),
            (press("p", [.command, .option]), .planMyDay),
            (press(",", [.command]), .settings),
            (press("f", [.command]), .searchInView),
            (press("k", [.command]), .searchGlobal),
            (press("p", [.command, .shift]), .commandPalette),
            (press("s", [.command, .shift]), .newStream),
            (press("z", [.command]), .undo),
            (press("z", [.command, .shift]), .redo),
            (press("i", [.command, .shift]), .importCalendar),
            (press("p", [.command]), .printView),
            (press("m", [.command, .option]), .morningSummary),
            (press("e", [.command, .option]), .endOfDay),
            (press("p", [.command, .option]), .planMyDay),
            (press("/", [.command]), .cheatSheet)
        ]
        for (chord, action) in expected {
            #expect(
                Keymap.standard.action(for: chord, scope: .application) == action,
                "\(chord.display) should be \(action.title)"
            )
        }
    }

    @Test
    func theRowBindingsAreTheOnesTheSpecStates() {
        let expected: [(KeyChord, AppAction)] = [
            (press("x"), .markDone),
            (press("d"), .deferTask),
            (press("s"), .schedule),
            (press("m"), .moveToStream),
            (press("f"), .focusMode),
            (press(.upArrow), .moveUp),
            (press("k"), .moveUp),
            (press(.downArrow), .moveDown),
            (press("j"), .moveDown),
            (press(.returnKey), .openDetail),
            (press(.rightArrow), .openDetail),
            (press(.escape), .closeDetail),
            (press(.leftArrow), .closeDetail),
            (press(.space), .toggleSelection),
            (press(.upArrow, [.shift]), .extendSelectionUp),
            (press(.downArrow, [.shift]), .extendSelectionDown)
        ]
        for (chord, action) in expected {
            #expect(
                Keymap.standard.action(for: chord, scope: .list) == action,
                "\(chord.display) should be \(action.title)"
            )
        }
    }

    /// The keys of one screen: the calendar and its tray, the triage queue
    /// and the search field.
    @Test
    func theScreensOwnBindingsAreTheOnesTheSpecStates() {
        let expected: [KeyBinding] = [
            KeyBinding(chord: press("?"), action: .cheatSheet, scope: .window),
            KeyBinding(chord: press("t", [.command]), action: .calendarToday, scope: .calendar),
            KeyBinding(chord: press(.leftArrow, [.command]), action: .calendarPrevious, scope: .calendar),
            KeyBinding(chord: press(.rightArrow, [.command]), action: .calendarNext, scope: .calendar),
            KeyBinding(chord: press("1", [.command, .option]), action: .calendarDay, scope: .calendar),
            KeyBinding(chord: press("2", [.command, .option]), action: .calendarWeek, scope: .calendar),
            KeyBinding(chord: press(.downArrow, [.command]), action: .calendarNextBlock, scope: .calendar),
            KeyBinding(chord: press(.upArrow, [.command]), action: .calendarPreviousBlock, scope: .calendar),
            KeyBinding(chord: press("t", [.command, .shift]), action: .taskTray, scope: .calendar),
            KeyBinding(chord: press(.returnKey), action: .placeTask, scope: .tray),
            KeyBinding(chord: press(.escape), action: .taskTray, scope: .tray),
            KeyBinding(chord: press("d"), action: .triageDefer, scope: .triage),
            KeyBinding(chord: press("d", [.shift]), action: .triageDeferTo, scope: .triage),
            KeyBinding(chord: press("x"), action: .triageDone, scope: .triage),
            KeyBinding(chord: press("x", [.shift]), action: .triageDoneAt, scope: .triage),
            KeyBinding(chord: press(.deleteKey), action: .triageDrop, scope: .triage),
            KeyBinding(chord: press("k", [.shift]), action: .triageKeep, scope: .triage),
            KeyBinding(chord: press("s", [.command]), action: .saveSearch, scope: .search),
            KeyBinding(chord: press(".", [.command]), action: .leaveField, scope: .capture),
            KeyBinding(chord: press(.escape), action: .leaveField, scope: .capture)
        ]
        for binding in expected {
            #expect(
                Keymap.standard.action(for: binding.chord, scope: binding.scope) == binding.action,
                "\(binding.chord.display) in \(binding.scope) should be \(binding.action.title)"
            )
        }
    }

    /// The spec writes the row keys as capitals. Somebody with caps lock on is
    /// still asking for the same thing.
    @Test
    func rowKeysAnswerToEitherCase() {
        #expect(Keymap.standard.action(for: press("X", [.shift]), scope: .list) == .markDone)
        #expect(Keymap.standard.action(for: press("D", [.shift]), scope: .list) == .deferTask)
        #expect(Keymap.standard.action(for: press("J"), scope: .list) == .moveDown)
    }

    /// The two scopes do not fall through to one another. A list that also
    /// answered ⌘Z would run undo twice — once here and once from the menu item
    /// carrying the same chord — and an undo that went back two steps is worse
    /// than one that went back none.
    @Test
    func theScopesDoNotLeakIntoEachOther() {
        #expect(Keymap.standard.action(for: press("z", [.command]), scope: .list) == nil)
        #expect(Keymap.standard.action(for: press("x"), scope: .application) == nil)
        #expect(Keymap.standard.action(for: press(.downArrow), scope: .application) == nil)
    }

    /// A bare letter must never reach a *menu*: a menu key equivalent fires
    /// while somebody is typing, which is how `X` would start completing tasks
    /// mid-word. Every application binding therefore carries ⌘.
    @Test
    func everyApplicationBindingCarriesCommand() {
        for binding in Keymap.standard.bindings(in: .application) {
            #expect(
                binding.chord.modifiers.contains(.command),
                "\(binding.chord.display) would fire while typing"
            )
        }
    }

    /// One chord, one meaning, within a scope. A duplicate would resolve to
    /// whichever entry came first and silently drop the other.
    @Test
    func noChordIsBoundTwiceInOneScope() {
        for scope in KeyScope.allCases {
            let chords = Keymap.standard.bindings(in: scope).map(\.chord)
            #expect(Set(chords).count == chords.count, "\(scope)")
        }
    }

    /// Every action has a name a human can read, so the palette and the cheat
    /// sheet can never show a raw case name.
    @Test
    func everyActionIsNamedAndIllustrated() {
        for action in AppAction.allCases {
            #expect(!action.title.isEmpty)
            #expect(!action.symbol.isEmpty)
        }
    }

    /// The planning keys on a calendar block, `docs/08-features/planner.md`
    /// §Client contract.
    @Test
    func thePlanningKeysAreTheOnesThePlannerSpecStates() {
        let expected: [(KeyChord, PlanKey)] = [
            (press(.upArrow, [.option]), .earlier),
            (press(.downArrow, [.option]), .later),
            (press(.upArrow, [.option, .shift]), .shorter),
            (press(.downArrow, [.option, .shift]), .longer),
            (press(.leftArrow, [.option]), .previousDay),
            (press(.rightArrow, [.option]), .nextDay),
            (press(.returnKey), .commit),
            (press(.escape), .cancel)
        ]
        for (chord, key) in expected {
            #expect(Keymap.standard.planKey(for: chord) == key, "\(chord.display) should be \(key)")
        }
        #expect(Keymap.standard.bindings(in: .block).count == expected.count, "and nothing else")
        #expect(Keymap.standard.planKey(for: press(.downArrow)) == nil, "a bare arrow is not a nudge")
        #expect(Keymap.standard.planningLabel == "⌥↑ ⌥↓ ⌥⇧↑ ⌥⇧↓ ⌥← ⌥→ ↩ esc")
    }

    /// The label the palette prints. Alternates are joined rather than one of
    /// them being chosen, because `↑` and `K` are both true.
    @Test
    func alternatesAreBothPrinted() {
        #expect(Keymap.standard.shortcutLabel(for: .moveDown) == "↓ / J")
        #expect(Keymap.standard.shortcutLabel(for: .cheatSheet) == "⌘/ / ?")
        #expect(Keymap.standard.shortcutLabel(for: .listTop).isEmpty)
    }
}

/// The `?` sheet.
struct CheatSheetTests {
    /// Away from a list — the Calendar, Focus, a brief — the row keys are not
    /// merely inert, they are unbound. A sheet that listed them would be lying.
    @Test
    func theRowSectionOnlyAppearsWhereThereAreRows() {
        let bare = CheatSheet.sections(for: KeyboardContext(screen: .calendar))
        let withRows = CheatSheet.sections(for: KeyboardContext(screen: .list(capture: true)))

        #expect(!bare.contains { $0.title == KeySection.task.title })
        #expect(withRows.contains { $0.title == KeySection.task.title })
    }

    /// `?` and ⌘/ are one command, and the sheet says so on one line. Grouping
    /// the two keymaps separately would print "Help" twice.
    @Test
    func oneCommandGetsOneRowEvenWithTwoBindings() {
        let sections = CheatSheet.sections(for: KeyboardContext(screen: .list(capture: true)))
        let help = sections.filter { $0.title == KeySection.help.title }

        #expect(help.count == 1)
        let rows = help.flatMap(\.rows).filter { $0.title == AppAction.cheatSheet.title }
        #expect(rows.count == 1)
        #expect(rows.first?.keys.contains("⌘/") == true)
        #expect(rows.first?.keys.contains("?") == true)
    }

    @Test
    func theVimSectionIsGatedOnTheSetting() {
        let off = CheatSheet.sections(for: KeyboardContext(screen: .list(capture: true), vimMode: false))
        let on = CheatSheet.sections(for: KeyboardContext(screen: .list(capture: true), vimMode: true))

        #expect(!off.contains { $0.title == "Vim mode" })
        #expect(on.contains { $0.title == "Vim mode" })
    }

    /// Nothing on the sheet is unlabelled or keyless. A row with a blank
    /// right-hand column is a row that teaches nobody anything.
    @Test
    func everyRowNamesACommandAndAKey() {
        let sections = CheatSheet.sections(
            for: KeyboardContext(screen: .list(capture: true), vimMode: true)
        )
        #expect(!sections.isEmpty)
        for section in sections {
            #expect(!section.rows.isEmpty)
            for row in section.rows {
                #expect(!row.title.isEmpty)
                #expect(!row.keys.isEmpty, "\(row.title) has no key")
            }
        }
    }

    /// Every key that works on a screen is on that screen's sheet. The
    /// resolver is asked, not the sheet's own list: a binding answered in a
    /// scope that is live there, and missing here, fails.
    @Test(arguments: [Keymap.standard, .everyCommandKeyed])
    func everyKeyThatWorksOnAScreenIsOnItsSheet(keymap: Keymap) {
        for slot in KeySlot.all where slot.isRebindable && keymap != .standard {
            #expect(!keymap.chords(for: slot).isEmpty, "\(slot.id) has a key to be walked with")
        }
        for screen in KeyScreen.all {
            let here = KeyboardContext(screen: screen, keymap: keymap, vimMode: true)
            let rows = CheatSheet.sections(for: here).flatMap(\.rows)
            for binding in screen.scopes.flatMap({ keymap.bindings(in: $0) })
            where screen.answers(binding) {
                let (title, key) = (binding.action.title, binding.chord.display)
                #expect(
                    rows.contains { $0.title == title && $0.keys.contains(key) },
                    "\(key) (\(title)) works on \(screen) and is not on its sheet"
                )
            }
        }
    }

    /// And every scope belongs to some screen, or its keys are on no sheet.
    @Test
    func everyScopeIsLiveSomewhere() {
        let live = Set(KeyScreen.all.flatMap(\.scopes))
        #expect(live.union([.vim]) == Set(KeyScope.allCases))
    }

    /// The sheet prints the user's own key, and not the one they took away.
    @Test
    func theSheetFollowsARebinding() throws {
        let slot = KeySlot(action: .markDone, scope: .list)
        let keymap = Keymap(overrides: [slot: [press("e")]])
        let rows = CheatSheet.sections(for: KeyboardContext(screen: .search, keymap: keymap)).flatMap(\.rows)
        #expect(try #require(rows.first { $0.title == AppAction.markDone.title }).keys == "E")
    }
}
