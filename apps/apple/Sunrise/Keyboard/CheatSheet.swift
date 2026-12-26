import Foundation

/// What the keyboard can reach from where the user is standing.
///
/// The `?` sheet is specified as *contextual*, so it has to know what "here"
/// is: the screen, which says which scopes are live, the keys in force, and
/// whether vim mode adds its own.
struct KeyboardContext: Hashable, Sendable {
    var screen: KeyScreen = .other
    var keymap = Keymap.standard
    var vimMode: Bool = false
}

struct CheatSheetRow: Identifiable, Hashable, Sendable {
    let title: String
    let keys: String
    var id: String { title + keys }
}

struct CheatSheetSection: Identifiable, Hashable, Sendable {
    let title: String
    let rows: [CheatSheetRow]
    var id: String { title }
}

/// The `?` sheet.
///
/// Built from the same ``Keymap`` the resolver reads, for the scopes
/// ``KeyScreen`` says are live, so a key that works on a screen is on that
/// screen's sheet and one that does not is not.
enum CheatSheet {
    static func sections(for context: KeyboardContext) -> [CheatSheetSection] {
        // Grouped once, over every live scope. Grouping them separately would
        // print "Help" twice — ⌘/ under one heading and `?` under an identical
        // one — which is how a reader learns to distrust the sheet.
        let live = KeySlot.all
            .filter { context.screen.scopes.contains($0.scope) }
            .flatMap { slot in
                context.keymap.chords(for: slot).map {
                    KeyBinding(chord: $0, action: slot.action, scope: slot.scope)
                }
            }
            .filter(context.screen.answers)
        var built = grouped(live)
        if context.vimMode, context.screen.hasRows {
            built.append(vimSection)
        }
        return built
    }

    /// The vim motions this client honours. Printed as its own section rather
    /// than folded into the others, because they are only live with the
    /// setting on and a sheet that mixed them in would read as though `h` and
    /// `←` were both always bound.
    static var vimSection: CheatSheetSection {
        let single = VimKeymap.motions
            .sorted { $0.value.title < $1.value.title }
            .map { CheatSheetRow(title: $0.value.title, keys: $0.key.display) }
        let prefixed = VimKeymap.prefixed
            .sorted { $0.key < $1.key }
            .map { CheatSheetRow(title: $0.value.title, keys: $0.key) }
        return CheatSheetSection(title: L10n.Keyboard.vimSection, rows: single + prefixed)
    }

    /// Group a keymap by section, keeping each section's bindings in the order
    /// the spec's table lists them.
    private static func grouped(_ bindings: [KeyBinding]) -> [CheatSheetSection] {
        KeySection.allCases.compactMap { section in
            var seen: [AppAction] = []
            for binding in bindings where binding.action.section == section {
                if !seen.contains(binding.action) { seen.append(binding.action) }
            }
            guard !seen.isEmpty else { return nil }
            return CheatSheetSection(
                title: section.title,
                rows: seen.map { action in
                    var chords: [KeyChord] = []
                    for binding in bindings where binding.action == action {
                        if !chords.contains(binding.chord) { chords.append(binding.chord) }
                    }
                    return CheatSheetRow(
                        title: action.title,
                        keys: chords.map(\.display).joined(separator: "  /  ")
                    )
                }
            )
        }
    }
}
