import Foundation

extension KeyChord {
    private static let names: [(name: String, key: Character)] = [
        ("up", .upArrow), ("down", .downArrow), ("left", .leftArrow), ("right", .rightArrow),
        ("return", .returnKey), ("tab", .tab), ("space", .space), ("escape", .escape),
        ("delete", .deleteKey)
    ]

    private static let prefixes: [(name: String, modifier: KeyModifiers)] = [
        ("ctrl+", .control), ("opt+", .option), ("shift+", .shift), ("cmd+", .command)
    ]

    /// How a stored binding spells it: `opt+cmd+p`, `shift+up`, `?`.
    var stored: String {
        let modifiers = Self.prefixes.filter { self.modifiers.contains($0.modifier) }.map(\.name).joined()
        return modifiers + (Self.names.first { $0.key == key }?.name ?? String(key))
    }

    /// Read ``stored`` back, or `nil` for a spelling this build does not know.
    init?(stored: String) {
        var rest = Substring(stored)
        var modifiers = KeyModifiers()
        // `cmd++` is ⌘ and the plus key: a prefix is taken only while there
        // is something after it.
        while let prefix = Self.prefixes.first(where: {
            rest.hasPrefix($0.name) && rest.count > $0.name.count
        }) {
            modifiers.insert(prefix.modifier)
            rest = rest.dropFirst(prefix.name.count)
        }
        if let named = Self.names.first(where: { $0.name == rest }) {
            self.init(named.key, modifiers)
        } else if rest.count == 1, let key = rest.first {
            self.init(key, modifiers)
        } else {
            return nil
        }
    }
}

/// The user's bindings as `keyboard.bindings` holds them on this device: one
/// JSON object, each key a ``KeySlot/id`` and each value its list of keys. An
/// empty list is a key taken away.
///
/// Read leniently. What this build cannot make sense of has its default, one
/// binding at a time, and text that is no such object at all is no bindings.
/// A binding for a command only a newer build has is kept and written back,
/// so going back to an older build for a day loses nothing.
struct StoredBindings: Equatable {
    var overrides: [KeySlot: [KeyChord]] = [:]
    private(set) var unknown: [String: [String]] = [:]

    init(overrides: [KeySlot: [KeyChord]] = [:]) {
        self.overrides = overrides
    }

    init(text: String) {
        guard let parsed = try? JSONSerialization.jsonObject(with: Data(text.utf8)),
              let entries = parsed as? [String: Any] else { return }
        for (id, value) in entries {
            guard let spelled = value as? [String] else { continue }
            guard let slot = KeySlot.byID[id] else {
                unknown[id] = spelled
                continue
            }
            let chords = spelled.compactMap(KeyChord.init(stored:))
            // One key of several that cannot be read is a damaged entry, and
            // half of it would be a binding nobody chose.
            if chords.count == spelled.count { overrides[slot] = chords }
        }
    }

    /// The text to store, or `nil` when every binding is its default.
    var text: String? {
        var entries = unknown
        for (slot, chords) in overrides { entries[slot.id] = chords.map(\.stored) }
        guard !entries.isEmpty else { return nil }
        let options: JSONSerialization.WritingOptions = [.sortedKeys, .withoutEscapingSlashes]
        guard let data = try? JSONSerialization.data(withJSONObject: entries, options: options)
        else { return nil }
        return String(bytes: data, encoding: .utf8)
    }
}
