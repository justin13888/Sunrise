#if os(macOS)
import Carbon.HIToolbox
#endif
import Foundation
import Testing

@testable import Sunrise

private func press(_ key: Character, _ modifiers: KeyModifiers = []) -> KeyChord {
    KeyChord(key, modifiers)
}

private let today = KeySlot(action: .today, scope: .application)
private let inbox = KeySlot(action: .inbox, scope: .application)
private let done = KeySlot(action: .markDone, scope: .list)
private let hotkey = KeySlot(action: .quickCaptureGlobal, scope: .application)

/// The one table (`docs/08-features/keyboard.md` §One keymap source).
struct CommandTableTests {
    @Test
    func everyCommandHasExactlyOneRow() {
        let actions = CommandTable.specs.map(\.action)
        #expect(Set(actions).count == actions.count)
        #expect(Set(actions) == Set(AppAction.allCases))
    }

    /// The table as it ships breaks none of its own rules: no two keys clash
    /// where both would be live, so every default is really bound.
    @Test
    func noDefaultClashesWithAnother() {
        for slot in KeySlot.all where slot.action.isOffered {
            #expect(Keymap.standard.chords(for: slot) == slot.defaults, "\(slot.id)")
            for chord in slot.defaults where slot.isRebindable {
                #expect(
                    KeyRules.refusal(of: chord, for: slot, in: .standard) == nil,
                    "\(slot.id) clashes on \(chord.display)"
                )
            }
        }
    }

    /// A key that works while somebody types has ⌘ in it.
    @Test
    func everyKeyOnAMenuOrAButtonHasCommand() {
        for slot in KeySlot.all where slot.scope.needsCommand && slot.isRebindable {
            #expect(slot.defaults.allSatisfy { $0.modifiers.contains(.command) }, "\(slot.id)")
            #expect(slot.defaults.count <= 1, "\(slot.id) is on one control")
        }
    }
}

/// Which keys Settings takes (`keyboard.md` §Changing a binding).
struct KeyRuleTests {
    private func refusal(_ chord: KeyChord, _ slot: KeySlot, _ keymap: Keymap = .standard) -> KeyRefusal? {
        KeyRules.refusal(of: chord, for: slot, in: keymap)
    }

    /// The other command is named. A row's bare key and a menu's never meet,
    /// and two screens that never overlap may share one.
    @Test
    func aClashNamesTheOtherCommand() {
        #expect(refusal(press("2", [.command]), today) == .taken(.inbox))
        #expect(refusal(press("d"), done) == .taken(.deferTask))
        #expect(refusal(press("D", [.shift]), done) == .taken(.deferTask), "a row reads both cases alike")
        #expect(refusal(press("t", [.command]), today) == .taken(.calendarToday), "a menu key is live there")
        #expect(refusal(press("k", [.shift]), done) == .taken(.moveUp))
        #expect(refusal(press("y"), done) == nil)
        let keep = KeySlot(action: .triageKeep, scope: .triage)
        #expect(refusal(press("d"), keep) == .taken(.triageDefer))
        #expect(refusal(press("s"), keep) == nil, "Schedule is a row's")
        #expect(refusal(press("u"), done) == .taken(.undo), "vim's, with vim off")
        #expect(refusal(press("g"), done) == .taken(.listTop), "half of vim's gg")
    }

    @Test
    func theSystemsKeysAreRefused() {
        for chord in [
            press("q", [.command]), press("w", [.command]), press("h", [.command]), press("m", [.command]),
            press("4", [.command, .shift]), press(.space, [.command]), press("f", [.command, .control])
        ] {
            #expect(refusal(chord, today) != nil, "\(chord.display)")
        }
        #expect(refusal(press("w", [.command]), today) == .system)
        #expect(refusal(press("s", [.command, .control]), today) == .system, "Show Sidebar")
        #expect(refusal(press("t", [.command, .option]), today) == .system, "Show Toolbar")
        #expect(refusal(press(.tab), done) == .system)
        #expect(refusal(press("\u{F704}"), done) == .unusable, "F1")
        #expect(refusal(press("å", [.option]), done) == .unusable)
    }

    /// UIKit names a key with no character of its own: a press of F1 has
    /// `UIKeyInputF1` for its characters, which is not the letter U.
    @Test
    func aKeyWithANameForACharacterIsUnusable() throws {
        for name in ["UIKeyInputF1", "UIKeyInputHome", "UIKeyInputPageUp"] {
            let chord = try #require(KeyChord(characters: name, modifiers: []))
            #expect(refusal(chord, done) == .unusable, "\(name)")
        }
        #expect(KeyChord(characters: "", modifiers: []) == nil, "a modifier on its own is no key")
    }

    @Test
    func theKeysTextNeedsAreRefused() {
        #expect(refusal(press("c", [.command]), today) == .editing)
        #expect(refusal(press("c", [.command]), done) == .editing, "Copy is the Edit menu's everywhere")
        #expect(refusal(press(.deleteKey, [.command]), today) == .editing)
        #expect(refusal(press("y"), today) == .needsCommand)
        #expect(refusal(press("j", [.command]), today) == nil)
    }

    /// Its own default is always a command's to have back.
    @Test
    func aDefaultIsAlwaysAllowed() {
        for slot in KeySlot.all where slot.isRebindable {
            for chord in slot.defaults {
                #expect(KeyRules.refusal(of: chord, for: slot) == nil, "\(slot.id)")
            }
        }
    }
}

/// The user's bindings over the table, and what is stored of them.
@MainActor
struct RebindingTests {
    /// The new key works, the old one does not, and every hint follows.
    @Test
    func aBindingMovesTheKeyAndEveryHint() {
        let keymap = Keymap(overrides: [today: [press("j", [.command])]])
        #expect(keymap.action(for: press("j", [.command]), scope: .application) == .today)
        #expect(keymap.action(for: press("1", [.command]), scope: .application) == nil)
        #expect(keymap.shortcutLabel(for: .today) == "⌘J")
        #expect(keymap.help("Today", for: .today) == "Today (⌘J)")
        #expect(keymap.shortcutLabel(for: .inbox) == "⌘2")
    }

    /// Settings refuses a taken key, frees one that was cleared, and refuses
    /// a reset that would clash, naming who has it. Reset All always works.
    @Test
    func changingClearingAndResetting() {
        let keys = KeyboardPreferences(defaults: scratch())
        #expect(keys.bind(today, to: [press("2", [.command])]) == .taken(.inbox))
        #expect(keys.keymap == .standard, "a refusal changes nothing")

        keys.clear(inbox)
        #expect(keys.keymap.chords(for: inbox).isEmpty)
        #expect(keys.bind(today, to: [press("2", [.command])]) == nil)
        #expect(keys.reset(inbox) == .taken(.today))
        #expect(keys.keymap.chords(for: inbox).isEmpty)

        #expect(keys.reset(today) == nil)
        #expect(keys.reset(inbox) == nil)
        #expect(keys.keymap == .standard)

        keys.clear(hotkey)
        #expect(keys.keymap.chords(for: .quickCaptureGlobal).isEmpty)
        keys.resetAll()
        #expect(keys.keymap == .standard)
    }

    /// While Settings listens for a key, no menu has one, and the change is
    /// announced to the Mac's system-wide shortcut.
    @Test
    func theMenusAreSilentWhileAKeyIsRecorded() {
        let keys = KeyboardPreferences(defaults: scratch())
        var told = 0
        keys.keysChanged = { told += 1 }
        let editor = KeyBindingEditor()
        editor.record(today, adding: false, keys)
        #expect(keys.menuKeymap.bindings(in: .application).isEmpty)

        editor.heard(press("2", [.command]), keys)
        #expect(editor.recording == today, "still waiting, with the reason beside it")
        #expect(editor.refusal?.why == .taken(.inbox))

        editor.heard(press("j", [.command]), keys)
        #expect(editor.recording == nil)
        #expect(keys.menuKeymap.shortcutLabel(for: .today) == "⌘J")
        #expect(told > 0)

        editor.record(done, adding: true, keys)
        editor.heard(press("e"), keys)
        #expect(keys.keymap.chords(for: done) == [press("x"), press("e")])
    }

    @Test
    func everyChordSurvivesBeingStored() {
        for binding in KeyScope.allCases.flatMap({ Keymap.standard.bindings(in: $0) }) {
            #expect(KeyChord(stored: binding.chord.stored) == binding.chord, "\(binding.chord.stored)")
        }
        #expect(press("p", [.command, .option]).stored == "opt+cmd+p")
        #expect(KeyChord(stored: "cmd++") == press("+", [.command]))
        #expect(KeyChord(stored: "hyper+x") == nil)
        #expect(KeyChord(stored: "") == nil)
    }

    /// Damage costs the binding it is in and no other.
    @Test
    func whatCannotBeReadHasItsDefault() {
        for text in ["", "not json", "[]", "7", #"{"application.today": 3}"#] {
            #expect(Keymap(overrides: StoredBindings(text: text).overrides) == .standard, "\(text)")
        }
        let stored = StoredBindings(text: """
        {"application.today": ["hyper+j"], "application.inbox": ["cmd+j"], "future.warp": ["cmd+u"],
         "application.upcoming": ["cmd+q"], "list.markDone": []}
        """)
        let keymap = Keymap(overrides: stored.overrides)
        #expect(keymap.shortcutLabel(for: .today) == "⌘1", "a key this build cannot spell")
        #expect(keymap.shortcutLabel(for: .inbox) == "⌘J")
        #expect(keymap.shortcutLabel(for: .upcoming) == "⌘3", "a key Settings would refuse")
        #expect(keymap.chords(for: done).isEmpty)
        #expect(stored.text?.contains("future.warp") == true, "a newer build's binding is written back")
    }

    /// A default gives way to a key the user chose for something else, and two
    /// stored entries that clash leave the first in the table with its key.
    @Test
    func aStoredClashIsSettledTheSameWayEachTime() {
        let taken = Keymap(overrides: [today: [press("2", [.command])]])
        #expect(taken.shortcutLabel(for: .today) == "⌘2")
        #expect(taken.shortcutLabel(for: .inbox).isEmpty)

        let both = Keymap(overrides: [today: [press("j", [.command])], inbox: [press("j", [.command])]])
        #expect(both.shortcutLabel(for: .today) == "⌘J")
        #expect(both.shortcutLabel(for: .inbox) == "⌘2")
    }

    /// Kept on this device's overlay, and gone from it once everything is as
    /// it ships.
    @Test
    func bindingsPersistOnThisDevice() async throws {
        let vault = try await TestVault()
        let first = KeyboardPreferences(defaults: scratch(), directory: vault.directory)
        await first.bind(to: vault.bridge)
        #expect(first.bind(today, to: [press("j", [.command])]) == nil)
        await first.saved()
        #expect(first.errorMessage == nil)
        let item = try await item(in: vault.bridge)
        #expect(item?.value == .text(value: #"{"application.today":["cmd+j"]}"#))
        #expect(item?.source == .overlay, "this device's, not the vault's")

        let second = KeyboardPreferences(defaults: scratch(), directory: vault.directory)
        await second.bind(to: vault.bridge)
        #expect(second.keymap.shortcutLabel(for: .today) == "⌘J")
        second.resetAll()
        await second.saved()
        #expect(try await self.item(in: vault.bridge)?.source != .overlay)
        await vault.bridge.shutdown()
    }

    private func item(in bridge: CoreBridge) async throws -> PreferenceItem? {
        guard case let .preferences(items) = try await bridge.query(.preferences) else { return nil }
        return items.first { $0.key == KeyboardPreferences.bindingsKey }
    }

    private func scratch() -> UserDefaults {
        UserDefaults(suiteName: "sunrise-tests-\(UUID().uuidString)") ?? .standard
    }
}

#if os(macOS)
/// The key a chord is on, for the system-wide shortcut.
@MainActor
struct KeyCodeTests {
    @Test
    func everyDefaultKeyIsOnTheKeyboard() {
        #expect(KeyCode.typing("n") != nil)
        #expect(KeyCode.typing(.upArrow) == 0x7E)
        #expect(KeyCode.typing("\u{F8FF}") == nil)
        #expect(KeyModifiers([.command, .shift]).carbon == 0x0300)
    }

    /// No key types an `n` on a Russian, Greek or Hebrew keyboard. The place
    /// is then the one it has on the keyboard that types ASCII there.
    @Test
    func aLatinLetterIsFoundOnANonLatinKeyboard() throws {
        let american = try layout("com.apple.keylayout.US")
        for name in ["Russian", "Greek", "Hebrew"] {
            let own = try layout("com.apple.keylayout.\(name)")
            #expect(KeyCode.typing("n", on: [own]) == nil, "\(name)")
            #expect(KeyCode.typing("n", on: [own, american]) == UInt16(kVK_ANSI_N), "\(name)")
        }
        let dvorak = try layout("com.apple.keylayout.Dvorak")
        #expect(KeyCode.typing("n", on: [dvorak, american]) == UInt16(kVK_ANSI_L), "the layout in use first")
        #expect(KeyCode.layouts().count == 2, "the one in use, and the one for ASCII")
    }

    private func layout(_ id: String) throws -> Data {
        let wanted = [kTISPropertyInputSourceID as String: id] as CFDictionary
        let found = TISCreateInputSourceList(wanted, true)?.takeRetainedValue() as? [TISInputSource]
        let source = try #require(found?.first, "\(id)")
        return try #require(KeyCode.layout(of: source))
    }
}

/// When the system-wide shortcut is reserved, with nothing reserved for real.
@MainActor
struct HotkeyCenterTests {
    private final class Reservation: HotkeyReservation {
        var taken: [UInt16] = []
        /// Where the layout in use has the key.
        var place: UInt16? = 45
        override func take(_ keyCode: UInt16, modifiers: UInt32) -> OSStatus {
            taken.append(keyCode)
            return noErr
        }
        override func release() {}
    }

    /// The same key on another layout is another place on the keyboard.
    @Test
    func theKeyIsReservedAgainWhenTheLayoutMovesIt() {
        let reservation = Reservation()
        let center = HotkeyCenter(reservation: reservation) { _ in reservation.place }
        let chord = press("n", [.command, .shift])
        center.register(chord)
        center.register(chord)
        #expect(reservation.taken == [45], "once while nothing changes")
        reservation.place = 37
        center.register(chord)
        #expect(reservation.taken == [45, 37])
        #expect(center.status == .active)
        reservation.place = nil
        center.register(chord)
        #expect(!center.status.isActive && center.status.needsAttention)
    }

    /// Taking the key away is a choice and not a failure.
    @Test
    func aClearedKeyIsOffAndNotAProblem() {
        let center = HotkeyCenter(reservation: Reservation()) { _ in 45 }
        center.register(press("n", [.command, .shift]))
        center.register(nil)
        #expect(center.status == .off)
        #expect(!center.status.isActive && !center.status.needsAttention)
        center.unregister()
        #expect(center.status == .idle)
    }

    @Test
    func aChangeOfLayoutIsHeardWhileAnotherAppIsInFront() async throws {
        let name = "net.justinchung.sunrise.test.\(UUID().uuidString)"
        var heard = 0
        let watcher = KeyLayoutWatcher(named: name) { heard += 1 }
        DistributedNotificationCenter.default().postNotificationName(
            Notification.Name(name), object: nil, userInfo: nil, deliverImmediately: false
        )
        for _ in 0..<250 where heard == 0 { try await Task.sleep(for: .milliseconds(20)) }
        #expect(heard == 1)
        watcher.stop()
    }
}
#endif
