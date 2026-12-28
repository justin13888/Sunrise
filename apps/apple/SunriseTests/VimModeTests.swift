import Foundation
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

/// Vim mode: the part of the spec's motion list a list can honour.
@MainActor
struct VimModeTests {
    @Test
    func theSinglePressMotionsResolve() {
        let mode = VimNormalMode()
        #expect(mode.resolve(press("j")) == .run(.moveDown))
        #expect(mode.resolve(press("k")) == .run(.moveUp))
        #expect(mode.resolve(press("h")) == .run(.closeDetail))
        #expect(mode.resolve(press("l")) == .run(.openDetail))
        #expect(mode.resolve(press("u")) == .run(.undo))
        #expect(mode.resolve(press("r", [.control])) == .run(.redo))
        #expect(mode.resolve(press("/")) == .run(.searchInView))
        #expect(mode.resolve(press(":")) == .run(.commandPalette))
    }

    /// `G` is Shift-`g` and means the opposite end of the list from `gg`. The
    /// default keymap folds case; this one must not.
    @Test
    func caseSeparatesTheTwoEndsOfTheList() {
        let mode = VimNormalMode()
        #expect(mode.resolve(press("G", [.shift])) == .run(.listBottom))

        let second = VimNormalMode()
        #expect(second.resolve(press("g")) == .pending)
        #expect(second.resolve(press("g")) == .run(.listTop))
    }

    /// A half-typed `g` is swallowed, so it cannot also mean whatever `g` would
    /// otherwise mean — and the state is visible, so a status line can say so.
    @Test
    func aPendingPrefixIsHeldAndShown() {
        let mode = VimNormalMode()
        #expect(mode.resolve(press("g")) == .pending)
        #expect(mode.pending == "g")
        #expect(mode.resolve(press(.escape)) == .pending)
        #expect(mode.pending == nil)
    }

    /// vim throws the prefix away and re-reads the key. `gx` is a discarded `g`
    /// followed by an `x`, which the list keymap then reads as Mark done.
    @Test
    func anUnknownSecondKeyDiscardsThePrefix() {
        let mode = VimNormalMode()
        #expect(mode.resolve(press("g")) == .pending)
        #expect(mode.resolve(press("x")) == .unhandled)
        #expect(mode.pending == nil)
    }

    /// The mode is additive. Turning it on must not take Mark done, Defer,
    /// Schedule, Move or Focus away — they fall through to the list keymap,
    /// which is the only reason a vim user still has them.
    @Test
    func theDefaultRowKeysStillFallThrough() {
        let mode = VimNormalMode()
        for key in ["x", "d", "s", "m", "f"] {
            let chord = press(Character(key))
            #expect(mode.resolve(chord) == .unhandled)
            #expect(Keymap.standard.action(for: chord, scope: .list) != nil)
        }
    }

    /// Per-device, never synced, under the spec's own key: the core's
    /// `keyboard.vim_mode`, on this device's overlay, so a second object
    /// bound to the same vault reads back what the first wrote.
    @Test
    func vimModeIsOffByDefaultAndPersistsOnThisDevicesOverlay() async throws {
        let vault = try await TestVault()
        let (defaults, name) = try scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }

        #expect(KeyboardPreferences.vimModeKey == "keyboard.vim_mode")
        let preferences = KeyboardPreferences(defaults: defaults, directory: vault.directory)
        await preferences.bind(to: vault.bridge)
        #expect(!preferences.vimMode)

        preferences.vimMode = true
        await preferences.saved()
        #expect(preferences.errorMessage == nil)
        let item = try await vimModeItem(in: vault.bridge)
        #expect(item?.value == .bool(value: true))
        #expect(item?.source == .overlay, "this device's overlay, not the vault's shared value")
        #expect(defaults.object(forKey: "editor.vim_mode") == nil, "nothing in `UserDefaults`")

        let second = KeyboardPreferences(defaults: defaults, directory: vault.directory)
        #expect(!second.vimMode, "unbound, nothing is read from `UserDefaults`")
        await second.bind(to: vault.bridge)
        #expect(second.vimMode)
        await vault.bridge.shutdown()
    }

    /// The value an earlier build kept under `editor.vim_mode` moves into the
    /// core on the first bind, and its key is deleted; the next bind reads
    /// the core alone.
    @Test
    func theOldVimModeKeyMigratesOnceAndIsDeleted() async throws {
        let vault = try await TestVault()
        let (defaults, name) = try scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        defaults.set(true, forKey: "editor.vim_mode")

        let first = KeyboardPreferences(defaults: defaults, directory: vault.directory)
        #expect(first.vimMode, "before a vault opens, the old value is still this device's")
        await first.bind(to: vault.bridge)
        #expect(first.errorMessage == nil)
        #expect(first.vimMode)
        #expect(defaults.object(forKey: "editor.vim_mode") == nil, "deleted once moved")
        #expect(try await vimModeItem(in: vault.bridge)?.value == .bool(value: true))

        let second = KeyboardPreferences(defaults: defaults, directory: vault.directory)
        await second.bind(to: vault.bridge)
        #expect(second.vimMode, "read from the core, with the old key gone")
        await vault.bridge.shutdown()
    }

    private func scratchDefaults() throws -> (UserDefaults, String) {
        let name = "sunrise-tests-\(UUID().uuidString)"
        return (try #require(UserDefaults(suiteName: name)), name)
    }

    /// `keyboard.vim_mode` as `Query::Preferences` reads it.
    private func vimModeItem(in bridge: CoreBridge) async throws -> PreferenceItem? {
        guard case let .preferences(items) = try await bridge.query(.preferences) else { return nil }
        return items.first { $0.key == KeyboardPreferences.vimModeKey }
    }
}
