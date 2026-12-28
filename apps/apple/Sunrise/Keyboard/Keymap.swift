import SwiftUI

/// One place a command can have keys of its own: the command, in one scope.
/// The `?` sheet has two, ⌘/ on a menu and a bare `?`.
struct KeySlot: Hashable, Sendable {
    let action: AppAction
    let scope: KeyScope

    /// How a stored binding names it (`docs/08-features/keyboard.md`
    /// §Changing a binding).
    var id: String { "\(scope.rawValue).\(action.rawValue)" }

    /// Every slot, in ``CommandTable``'s order.
    static let all: [KeySlot] = CommandTable.specs.flatMap { spec in
        spec.keys.map { KeySlot(action: spec.action, scope: $0.scope) }
    }

    static let byID = Dictionary(uniqueKeysWithValues: all.map { ($0.id, $0) })

    /// The keys it starts with.
    var defaults: [KeyChord] {
        CommandTable.spec(for: action).keys.first { $0.scope == scope }?.chords ?? []
    }

    /// Whether the user may give it other keys: not one that belongs to a
    /// field or to the platform, and not vim's, which are vim's.
    var isRebindable: Bool {
        scope != .vim && action.isOffered && !CommandTable.spec(for: action).isFixed
    }

    /// Whether it can have several keys. A menu item or a button carries one.
    var takesSeveral: Bool { !scope.needsCommand }
}

struct KeyBinding: Hashable, Sendable {
    let chord: KeyChord
    let action: AppAction
    let scope: KeyScope
}

/// Which key does what, here and now: ``CommandTable`` with the user's own
/// bindings over it.
///
/// A value. The one in force is ``KeyboardPreferences/keymap``, handed to the
/// views in the environment and to the menus by name, so a binding changed in
/// Settings changes every key, hint and menu at once. Nothing reads
/// ``standard`` to answer a press.
struct Keymap: Hashable, Sendable {
    /// The user's own bindings. A slot that is not here has its defaults, and
    /// an empty list is a key taken away.
    let overrides: [KeySlot: [KeyChord]]
    /// The keys of every slot, defaults and overrides together.
    private let chords: [KeySlot: [KeyChord]]

    /// The table as it ships.
    static let standard = Keymap(overrides: [:])

    /// No keys at all: what the menus carry while Settings waits for the user
    /// to press a new one, so that pressing ⌘1 is not also asking for Today.
    static let silent = Keymap(unchecked: Dictionary(uniqueKeysWithValues: KeySlot.all.map { ($0, []) }))

    /// The table with `overrides` over it.
    ///
    /// Each is checked again here, because a stored one may be damaged, or
    /// from another build: one this build cannot use falls back to the
    /// default. Between two that clash, the first in the table keeps its key.
    /// A default whose key the user has given to something else gives way.
    init(overrides: [KeySlot: [KeyChord]]) {
        let vim = KeySlot.all.filter { $0.scope == .vim }
        var kept = Dictionary(uniqueKeysWithValues: vim.map { ($0, $0.defaults) })
        for slot in KeySlot.all where slot.isRebindable {
            guard let wanted = overrides[slot], wanted != slot.defaults,
                  wanted.allSatisfy({ KeyRules.refusal(of: $0, for: slot) == nil }),
                  slot.takesSeveral || wanted.count <= 1,
                  !wanted.contains(where: { KeyRules.holder(of: $0, for: slot, in: kept) != nil })
            else { continue }
            kept[slot] = wanted
        }
        var all = kept
        for slot in KeySlot.all where kept[slot] == nil {
            all[slot] = slot.defaults.filter { KeyRules.holder(of: $0, for: slot, in: kept) == nil }
        }
        self.overrides = kept.filter { $0.key.scope != .vim }
        chords = all
    }

    private init(unchecked chords: [KeySlot: [KeyChord]]) {
        overrides = chords
        self.chords = chords
    }

    /// The key of a command whose keys are its field's own, which nobody can
    /// change (``CommandSpec/isFixed``).
    static func fixed(_ action: AppAction) -> KeyChord {
        guard let chord = standard.chords(for: action).first else {
            preconditionFailure("\(action.rawValue) has no fixed key")
        }
        return chord
    }

    // MARK: - Reading

    func chords(for slot: KeySlot) -> [KeyChord] { chords[slot] ?? [] }

    func chords(for action: AppAction, in scope: KeyScope) -> [KeyChord] {
        chords(for: KeySlot(action: action, scope: scope))
    }

    /// Every key of an action, in the order the table lists them. Vim's are
    /// left out: they are live only with its switch on, and the `?` sheet
    /// gives them a section of their own.
    func chords(for action: AppAction) -> [KeyChord] {
        var seen: [KeyChord] = []
        for key in CommandTable.spec(for: action).keys where key.scope != .vim {
            for chord in chords(for: action, in: key.scope) where !seen.contains(chord) { seen.append(chord) }
        }
        return seen
    }

    /// Every binding in a scope, in the table's order.
    func bindings(in scope: KeyScope) -> [KeyBinding] {
        KeySlot.all.filter { $0.scope == scope }.flatMap { slot in
            chords(for: slot).map { KeyBinding(chord: $0, action: slot.action, scope: scope) }
        }
    }

    /// Resolve a press in one scope.
    ///
    /// Scopes are looked up separately rather than one falling back to
    /// another. A list that also answered the application chords would run ⌘Z
    /// twice — once here and once from the Undo menu item — and an undo that
    /// went back two steps is worse than one that went back none.
    func action(for chord: KeyChord, scope: KeyScope) -> AppAction? {
        let found = bindings(in: scope)
        if let exact = found.first(where: { $0.chord == chord }) { return exact.action }
        // `X` and `x` are one request to a row, unless `X` is a key of its
        // own. A menu key already says which modifiers it wants, and the
        // triage queue and vim both tell the two apart.
        guard scope == .list else { return nil }
        return found.first { $0.chord == chord.caseFolded }?.action
    }

    /// The planning key a press on a calendar block means, if any.
    func planKey(for chord: KeyChord) -> PlanKey? {
        action(for: chord, scope: .block).flatMap(PlanKey.init)
    }
}

// MARK: - Hints

/// Rendering a binding into the places an action appears.
///
/// `docs/08-features/keyboard.md` Rule 1: every surface that offers a bound
/// action shows its key, and no surface formats a chord by hand. Each helper
/// reads ``Keymap/shortcutLabel(for:)``, so a tooltip, a context menu and an
/// empty state cannot name a key the app does not answer.
extension Keymap {
    /// What the palette prints beside a command. Alternates are joined so
    /// `↑ / K` reads as one row.
    func shortcutLabel(for action: AppAction) -> String {
        Self.label(chords(for: action))
    }

    static func label(_ chords: [KeyChord]) -> String {
        chords.map(\.display).joined(separator: " / ")
    }

    /// A tooltip: the title, then the key in parentheses — "Undo complete
    /// ‘Report’ (⌘Z)". The bare title when the action has no binding.
    func help(_ title: String, for action: AppAction) -> String {
        let keys = shortcutLabel(for: action)
        return keys.isEmpty ? title : "\(title) (\(keys))"
    }

    /// A menu row whose platform draws no key equivalent — a context menu,
    /// whose keys are bare letters bound on the list rather than menu
    /// equivalents. The key is set after the title, apart from it.
    func menuTitle(_ title: String, for action: AppAction) -> String {
        let keys = shortcutLabel(for: action)
        return keys.isEmpty ? title : "\(title)   \(keys)"
    }

    /// The sentence an empty state ends on: "Press ⌘N to capture." Empty when
    /// the action has no binding, so the caller never prints "Press  to".
    func pressHint(_ action: AppAction, to purpose: String) -> String {
        pressHint(action) { L10n.Keyboard.pressHint(keys: $0, purpose: purpose) }
    }

    /// The same, worded whole by the caller: `sentence` is handed the keys
    /// and returns the catalog's sentence for them, so a translation can put
    /// the keys wherever its grammar wants them.
    func pressHint(_ action: AppAction, _ sentence: (String) -> String) -> String {
        let keys = shortcutLabel(for: action)
        return keys.isEmpty ? "" : sentence(keys)
    }

    /// The planning keys, printed for a block's spoken hint and tooltip:
    /// "⌥↑ ⌥↓ ⌥⇧↑ ⌥⇧↓ ⌥← ⌥→ ↩ esc".
    var planningLabel: String {
        PlanKey.allCases.flatMap { chords(for: $0.action) }.map(\.display).joined(separator: " ")
    }
}

extension EnvironmentValues {
    /// The keys in force. The shell sets it from ``KeyboardPreferences``.
    @Entry var keymap = Keymap.standard
}
