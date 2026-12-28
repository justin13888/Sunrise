import SwiftUI

/// Hears the next key pressed, for Settings › Keyboard: invisible, and in
/// place only while a key is being changed.
///
/// Esc is not a key anybody can choose, so it is the way out; `heard` is told
/// of every other press, and decides whether it will do.
#if os(macOS)
struct KeyRecorder: NSViewRepresentable {
    let heard: (KeyChord) -> Void
    let stop: () -> Void

    func makeNSView(context: Context) -> NSView {
        context.coordinator.start()
        return NSView()
    }

    func updateNSView(_: NSView, context: Context) {
        context.coordinator.recorder = self
    }

    static func dismantleNSView(_: NSView, coordinator: Coordinator) { coordinator.finish() }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    /// Watches this app's own key events before the menus see them, so that a
    /// key a menu has is heard and not run.
    @MainActor
    final class Coordinator {
        var recorder: KeyRecorder
        private var monitor: Any?

        init(_ recorder: KeyRecorder) { self.recorder = recorder }

        func start() {
            monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
                guard let self else { return event }
                // Held down is one press, not many.
                if !event.isARepeat { take(event) }
                return nil
            }
        }

        func finish() {
            if let monitor { NSEvent.removeMonitor(monitor) }
            monitor = nil
        }

        private func take(_ event: NSEvent) {
            guard let chord = KeyChord(
                characters: event.charactersIgnoringModifiers ?? "",
                modifiers: KeyModifiers(event.modifierFlags)
            ) else { return }
            if chord == KeyChord(.escape) { recorder.stop() } else { recorder.heard(chord) }
        }
    }
}

extension KeyModifiers {
    init(_ flags: NSEvent.ModifierFlags) {
        var set = KeyModifiers()
        if flags.contains(.control) { set.insert(.control) }
        if flags.contains(.option) { set.insert(.option) }
        if flags.contains(.shift) { set.insert(.shift) }
        if flags.contains(.command) { set.insert(.command) }
        self = set
    }
}
#else
struct KeyRecorder: UIViewRepresentable {
    let heard: (KeyChord) -> Void
    let stop: () -> Void

    func makeUIView(context: Context) -> Listener { Listener() }

    func updateUIView(_ view: Listener, context: Context) {
        view.recorder = self
    }

    /// The first responder while a key is being changed. The menus carry no
    /// key meanwhile (``KeyboardPreferences/menuKeymap``), so every press
    /// reaches it.
    final class Listener: UIView {
        var recorder: KeyRecorder?

        override var canBecomeFirstResponder: Bool { true }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            if window != nil { becomeFirstResponder() }
        }

        override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            guard let chord = presses.lazy.compactMap({ $0.key.flatMap { KeyChord(key: $0) } }).first else {
                super.pressesBegan(presses, with: event)
                return
            }
            if chord == KeyChord(.escape) { recorder?.stop() } else { recorder?.heard(chord) }
        }
    }
}

extension KeyModifiers {
    init(_ flags: UIKeyModifierFlags) {
        var set = KeyModifiers()
        if flags.contains(.control) { set.insert(.control) }
        if flags.contains(.alternate) { set.insert(.option) }
        if flags.contains(.shift) { set.insert(.shift) }
        if flags.contains(.command) { set.insert(.command) }
        self = set
    }
}

extension KeyChord {
    private static let positions: [UIKeyboardHIDUsage: Character] = [
        .keyboardUpArrow: .upArrow, .keyboardDownArrow: .downArrow,
        .keyboardLeftArrow: .leftArrow, .keyboardRightArrow: .rightArrow,
        .keyboardReturnOrEnter: .returnKey, .keypadEnter: .returnKey, .keyboardTab: .tab,
        .keyboardSpacebar: .space, .keyboardEscape: .escape, .keyboardDeleteOrBackspace: .deleteKey
    ]

    /// `nil` for a modifier pressed on its own.
    @MainActor
    init?(key: UIKey) {
        let modifiers = KeyModifiers(key.modifierFlags)
        if let position = Self.positions[key.keyCode] {
            self.init(position, modifiers)
            return
        }
        // A symbol's Shift is in the character; with ⌘ held, iOS leaves the
        // character out of `characters`.
        let plain = modifiers.subtracting(.shift).isEmpty
        self.init(
            characters: plain ? key.characters : key.charactersIgnoringModifiers, modifiers: modifiers
        )
    }
}
#endif

extension KeyChord {
    /// A press as the system describes it, or `nil` for one with no character:
    /// a dead key, or a modifier on its own.
    ///
    /// UIKit describes a function key, Home and the like by a name, such as
    /// `UIKeyInputF1`. That is no character either, but it is a key somebody
    /// chose, so it is one ``KeyRules`` refuses rather than none.
    init?(characters: String, modifiers: KeyModifiers) {
        guard let character = characters.first else { return nil }
        guard characters.count == 1 else {
            self.init("\u{F8FF}", modifiers)
            return
        }
        // The Delete key and Shift-Tab each have a character of their own that
        // no key equivalent uses.
        switch character {
        case "\u{7F}": self.init(.deleteKey, modifiers)
        case "\u{19}": self.init(.tab, modifiers)
        case "\u{3}": self.init(.returnKey, modifiers)
        default: self.init(character, modifiers)
        }
    }
}
