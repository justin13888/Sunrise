import Foundation

/// Why Settings will not take a key.
enum KeyRefusal: Equatable, Sendable {
    /// Another command has it where this one would be live too.
    case taken(AppAction)
    /// The system needs it, or acts on it before the app hears of it.
    case system
    /// Editing text needs it.
    case editing
    /// It would fire while somebody is typing: it needs ⌘.
    case needsCommand
    /// A key this app cannot tell apart on every keyboard layout.
    case unusable

    var explanation: String {
        switch self {
        case let .taken(action): L10n.Keyboard.Editor.refusedTaken(command: action.title)
        case .system: L10n.Keyboard.Editor.refusedSystem
        case .editing: L10n.Keyboard.Editor.refusedEditing
        case .needsCommand: L10n.Keyboard.Editor.refusedNeedsCommand
        case .unusable: L10n.Keyboard.Editor.refusedUnusable
        }
    }
}

/// Which keys a command may be given (`docs/08-features/keyboard.md`
/// §Changing a binding). A command's own defaults are always allowed.
enum KeyRules {
    /// Why `chord` cannot be `slot`'s, whatever else is bound.
    static func refusal(of chord: KeyChord, for slot: KeySlot) -> KeyRefusal? {
        if slot.defaults.contains(chord) { return nil }
        if isUnusable(chord) { return .unusable }
        if isSystems(chord) { return .system }
        let hasCommand = chord.modifiers.contains(.command)
        if slot.scope.needsCommand, !hasCommand { return .needsCommand }
        if isClipboard(chord) || (slot.scope.hasText && movesText(chord)) { return .editing }
        return nil
    }

    /// Why `chord` cannot be `slot`'s in `keymap`, naming the command that
    /// has it.
    static func refusal(of chord: KeyChord, for slot: KeySlot, in keymap: Keymap) -> KeyRefusal? {
        let held = Dictionary(uniqueKeysWithValues: KeySlot.all.map { ($0, keymap.chords(for: $0)) })
        if let holder = holder(of: chord, for: slot, in: held) { return .taken(holder.action) }
        return refusal(of: chord, for: slot)
    }

    /// The other slot in `held` that `chord` already means something in.
    ///
    /// Vim's keys count even with vim mode off, or switching it on would
    /// silently take a key away.
    static func holder(of chord: KeyChord, for slot: KeySlot, in held: [KeySlot: [KeyChord]]) -> KeySlot? {
        if let vim = vimHolder(of: chord, for: slot) { return vim }
        return KeySlot.all.first { other in
            guard other.action != slot.action, other.action.isOffered, overlap(slot, other),
                  let chords = held[other] else { return false }
            return chords.contains { same($0, chord, slot, other) }
        }
    }

    private static func vimHolder(of chord: KeyChord, for slot: KeySlot) -> KeySlot? {
        guard slot.scope == .list || slot.scope == .window, chord.modifiers.isEmpty,
              VimKeymap.prefixes.contains(chord.key) else { return nil }
        return KeySlot(action: .listTop, scope: .vim)
    }

    /// Whether `one` and `other` can both be waiting for the same press.
    ///
    /// A fixed key belongs to one field, or to the plan on screen, and means
    /// what it always means the rest of the time: Return commits a plan while
    /// there is one, and opens a row when there is not.
    private static func overlap(_ one: KeySlot, _ other: KeySlot) -> Bool {
        if one.scope == other.scope { return true }
        let isFixed = [one, other].contains { CommandTable.spec(for: $0.action).isFixed }
        if isFixed, one.scope != .application, other.scope != .application { return false }
        return one.scope.overlaps(other.scope)
    }

    /// A row answers `X` and `x` alike, so to a row they are one key, except
    /// to vim, whose `G` is not its `g`.
    private static func same(_ one: KeyChord, _ two: KeyChord, _ slot: KeySlot, _ other: KeySlot) -> Bool {
        if one == two { return true }
        guard slot.scope == .list, other.scope == .list else { return false }
        return one.caseFolded == two.caseFolded
    }

    /// Keys whose glyph differs from layout to layout, or that no glyph
    /// names: ⌥ with a letter types a character on a Mac, and a function key
    /// is a private code point.
    private static func isUnusable(_ chord: KeyChord) -> Bool {
        if KeyChord.positional.contains(chord.key) { return false }
        guard let scalar = chord.key.unicodeScalars.first else { return true }
        if [.control, .privateUse].contains(scalar.properties.generalCategory) { return true }
        return chord.modifiers.contains(.option) && !chord.modifiers.contains(.command)
    }

    /// Keys macOS or iPadOS acts on itself, or that a window or a menu of
    /// theirs answers.
    private static func isSystems(_ chord: KeyChord) -> Bool {
        if systems.contains(chord) { return true }
        // Moving between controls, and Esc's own meaning of "out of here".
        if chord.key == .tab || chord.key == .escape { return true }
        // Mission Control and Spaces.
        return chord.modifiers.contains(.control) && KeyChord.positional.contains(chord.key)
    }

    private static let systems: Set<KeyChord> = [
        KeyChord("q", [.command]), KeyChord("w", [.command]), KeyChord("h", [.command]),
        KeyChord("m", [.command]), KeyChord(".", [.command]), KeyChord("`", [.command]),
        KeyChord("?", [.command]), KeyChord(",", [.command]), KeyChord(.space, [.command]),
        KeyChord("q", [.command, .shift]), KeyChord("w", [.command, .shift]),
        KeyChord("q", [.command, .control]), KeyChord("f", [.command, .control]),
        KeyChord("h", [.command, .option]), KeyChord("m", [.command, .option]),
        KeyChord("w", [.command, .option]), KeyChord("d", [.command, .option]),
        KeyChord(.space, [.command, .option]),
        // Show Sidebar and Show Toolbar, in the Mac's own View menu.
        KeyChord("s", [.command, .control]), KeyChord("t", [.command, .option]),
        // The screenshot keys, as a U.S. keyboard types them.
        KeyChord("#", [.command]), KeyChord("$", [.command]), KeyChord("%", [.command]),
        KeyChord("3", [.command, .shift]), KeyChord("4", [.command, .shift]),
        KeyChord("5", [.command, .shift])
    ]

    /// Select All, Copy, Paste and Cut, which the Edit menu answers on every
    /// screen.
    private static func isClipboard(_ chord: KeyChord) -> Bool {
        ["a", "c", "v", "x"].contains(chord.key) && chord.modifiers.subtracting(.shift) == .command
    }

    /// Moving, deleting and breaking a line, a word or a page at a time.
    private static func movesText(_ chord: KeyChord) -> Bool {
        [.upArrow, .downArrow, .leftArrow, .rightArrow, .deleteKey, .returnKey, .space].contains(chord.key)
    }
}
