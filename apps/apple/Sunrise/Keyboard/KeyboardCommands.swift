import SwiftUI
#if os(iOS)
import UIKit
#endif

/// The things in the main window that can hold the keyboard.
///
/// One enum rather than a `@FocusState` per field: ⌘F has to be able to *move*
/// focus, and moving it means naming where it is going.
enum PaneFocus: Hashable, Sendable {
    case capture
    case rows
    case search
    /// The task inspector's title field, which `Return`, `⌘↓` or a
    /// double-click moves the keyboard into; `Esc` hands it back to `rows`.
    case inspector
}

/// The symbol keys a set of bindings needs as key commands on iOS.
///
/// `onKeyPress` cannot see them there: iOS reports the key without Shift, a
/// `/` for a `?` on a U.S. keyboard, and Shift is where most of them are. A
/// key command names the symbol, and the system finds a key for it on the
/// layout in use. With Shift, which a ``KeyChord`` drops from a symbol:
/// without it a Canadian layout had no `?`.
extension Keymap {
    /// The bindings of `scopes` that are bare symbols, each once, and the ones
    /// a U.S. keyboard types with Shift first.
    ///
    /// iOS matches a key command against that keyboard too, so Shift with its
    /// `/` key is both `?` and Shift-`/` there, and runs the first it is given.
    /// Measured on iPadOS 26.0: with vim's `/` first, `?` opened Search.
    ///
    /// That order holds within one set of commands, and what is around a view
    /// has a set of its own. So a `/` here brings the `?` of `outer` with it.
    func symbolBindings(
        in scopes: [KeyScope], vim: Bool = false, within outer: [KeyScope] = []
    ) -> [KeyBinding] {
        var seen: Set<KeyChord> = []
        let found = ((vim ? [.vim] : []) + scopes)
            .flatMap { bindings(in: $0) }
            .filter { $0.chord.isBareSymbol && seen.insert($0.chord).inserted }
        let sharing = Set(found.compactMap { Self.shiftedOnUSKey[$0.chord.key] })
        let around = outer.flatMap { bindings(in: $0) }.filter {
            $0.chord.isBareSymbol && sharing.contains($0.chord.key) && seen.insert($0.chord).inserted
        }
        return around + found.filter { Self.shiftedInUS.contains($0.chord.key) }
            + found.filter { !Self.shiftedInUS.contains($0.chord.key) }
    }
}

extension Keymap {
    private static let shiftedInUS: Set<Character> = Set("~!@#$%^&*()_+{}|:\"<>?")

    /// The symbol Shift types on each U.S. key that has a symbol without it.
    private static let shiftedOnUSKey: [Character: Character] = Dictionary(
        uniqueKeysWithValues: zip("`-=[]\\;',./", "~_+{}|:\"<>?")
    )
}

/// The symbol keys the views inside a ``SymbolKeyCommands`` have around them.
private struct SymbolKeysAround {
    var scopes: [KeyScope] = []
    var perform: (KeyBinding) -> Void = { _ in }
}

private extension EnvironmentValues {
    @Entry var symbolKeysAround = SymbolKeysAround()
}

/// Hidden key commands for ``Keymap/symbolBindings(in:vim:)``, on iOS. A Mac
/// sees a symbol as the key press it is.
struct SymbolKeyCommands: ViewModifier {
    let scopes: [KeyScope]
    var vim = false
    /// Off whenever a field may have the keyboard, so that it still types them.
    let isLive: Bool
    let perform: (AppAction) -> Void
    @Environment(\.keymap) private var keymap
    @Environment(\.symbolKeysAround) private var around

    func body(content: Content) -> some View {
        #if os(iOS)
        let inside = SymbolKeysAround(scopes: scopes + around.scopes, perform: run)
        content.environment(\.symbolKeysAround, inside).background {
            if isLive, KeyboardClass.isDesktopClass {
                let bindings = keymap.symbolBindings(in: scopes, vim: vim, within: around.scopes)
                ForEach(bindings, id: \.chord) { binding in
                    // No text: an accessibility audit reads a hidden one's
                    // contrast all the same.
                    Button { run(binding) } label: { Color.clear.frame(width: 1, height: 1) }
                        .keyboardShortcut(KeyChord.shifted(binding.chord))
                        .opacity(0)
                        .accessibilityHidden(true)
                }
            }
        }
        #else
        content
        #endif
    }

    private func run(_ binding: KeyBinding) {
        if scopes.contains(binding.scope) || binding.scope == .vim {
            perform(binding.action)
        } else {
            around.perform(binding)
        }
    }
}

#if os(iOS)
extension KeyChord {
    /// A symbol as iOS takes it in a key command.
    static func shifted(_ chord: KeyChord) -> KeyboardShortcut {
        KeyboardShortcut(chord.keyEquivalent, modifiers: .shift)
    }
}
#endif

/// ⌘. as a way out: the platform's other Esc, and the only one on an iPad
/// keyboard with no Esc key. Read as ``AppAction/leaveField``'s second key, so
/// the `?` sheet and this cannot disagree.
struct CommandPeriod: ViewModifier {
    let isLive: Bool
    let perform: () -> Void
    @Environment(\.keymap) private var keymap

    func body(content: Content) -> some View {
        content.background {
            if isLive, let chord = keymap.chords(for: .leaveField, in: .capture)
                .first(where: { $0.modifiers.contains(.command) }) {
                Button(AppAction.leaveField.title, action: perform)
                    .keyboardShortcut(chord)
                    .opacity(0)
                    .accessibilityHidden(true)
            }
        }
    }
}

extension View {
    /// Let the rows hold the keyboard, as ``PaneFocus/rows``.
    ///
    /// An iOS `List` (`asList`) refuses a `FocusState` until it is made
    /// focusable, and leaves the keyboard where it was; Upcoming's stack is
    /// focusable already. `.edit` is focus for keys alone, so a tap does what
    /// it did, and the row under the cursor is the focus mark.
    ///
    /// The rows' symbols, `?` and vim's `:` among them, are key commands
    /// there (``SymbolKeyCommands``), and so are the planning keys' where the
    /// rows answer those.
    @ViewBuilder
    func holdsRowFocus(
        _ focus: FocusState<PaneFocus?>.Binding,
        asList: Bool,
        vim: Bool,
        planning: Bool = false,
        perform: @escaping (AppAction) -> Void
    ) -> some View {
        #if os(iOS)
        Group {
            if asList {
                focusable(interactions: .edit).focusEffectDisabled()
            } else {
                self
            }
        }
        .focused(focus, equals: .rows)
        .modifier(SymbolKeyCommands(
            scopes: [.list, .window] + (planning ? [.block] : []), vim: vim,
            isLive: focus.wrappedValue == .rows, perform: perform
        ))
        #else
        focused(focus, equals: .rows)
        #endif
    }

    /// Bind a menu item or a button to whatever the keymap gives this action.
    ///
    /// Read from the keymap rather than written at the call site, so the menu,
    /// the palette and the `?` sheet cannot end up printing three different
    /// answers for the same command. Only chords carrying ⌘ are eligible: a
    /// menu key equivalent with no modifier fires while somebody is typing into
    /// a text field, which is how `X` would start completing tasks mid-word.
    @ViewBuilder
    func keyboardShortcut(for action: AppAction, in keymap: Keymap) -> some View {
        if let chord = keymap.chords(for: action).first(where: { $0.modifiers.contains(.command) }) {
            keyboardShortcut(chord)
        } else {
            self
        }
    }

    /// The same, with the keymap of the screen it is on, and its key in the
    /// tooltip after `title`.
    func boundKey(for action: AppAction, help title: String? = nil) -> some View {
        modifier(BoundKey(action: action, title: title ?? action.title))
    }

    /// Bind one chord. The only other way a view in this app binds a key.
    func keyboardShortcut(_ chord: KeyChord) -> some View {
        keyboardShortcut(chord.keyEquivalent, modifiers: chord.modifiers.eventModifiers)
    }

    /// Resolve a press against one of the keymaps and act on it.
    ///
    /// The view's whole share of the keyboard is this modifier: matching is
    /// `Keymap`'s, and what an action *does* is the caller's. Neither is in a
    /// view body, which is what makes both testable.
    ///
    /// `intercept` sees each press first and claims it by returning `true`:
    /// the planning keys a list answers while a plan is on screen.
    ///
    /// Nothing is read while `isLive` says no: something is over the rows.
    func onKeyChord(
        scopes: [KeyScope],
        in keymap: Keymap,
        vim: VimNormalMode? = nil,
        intercept: ((KeyChord) -> Bool)? = nil,
        isLive: @escaping () -> Bool = { true },
        perform: @escaping (AppAction) -> Bool
    ) -> some View {
        onKeyPress(phases: .down) { press in
            guard isLive(), !press.isMisreportedSymbol else { return .ignored }
            let chord = KeyChord(press)
            if let intercept, intercept(chord) { return .handled }
            if let vim {
                switch vim.resolve(chord) {
                case let .run(action):
                    return perform(action) ? .handled : .ignored
                case .pending:
                    // Half a motion. Swallowed so the `g` of `gg` does not also
                    // fall through to whatever `g` would otherwise mean.
                    return .handled
                case .unhandled:
                    break
                }
            }
            guard let action = scopes.lazy.compactMap({ keymap.action(for: chord, scope: $0) }).first
            else { return .ignored }
            return perform(action) ? .handled : .ignored
        }
    }
}

/// ``SwiftUI/View/boundKey(for:help:)``.
private struct BoundKey: ViewModifier {
    let action: AppAction
    let title: String
    @Environment(\.keymap) private var keymap

    func body(content: Content) -> some View {
        content
            .keyboardShortcut(for: action, in: keymap)
            .help(keymap.help(title, for: action))
    }
}

extension KeyPress {
    /// A symbol typed with Shift, as iOS reports it: the key's other
    /// character. ``SymbolKeyCommands`` answers those, and reading this one
    /// would take `?` for `/`.
    var isMisreportedSymbol: Bool {
        #if os(iOS)
        modifiers.contains(.shift) && KeyChord(self).isSymbol
        #else
        false
        #endif
    }
}

/// Whether this device is held to the desktop keyboard set.
///
/// `docs/08-features/keyboard.md` Rule 3: the Mac, and an iPad — whose
/// hardware keyboard is the expected way to drive it at a desk — get the
/// palette, the cheat sheet and every hint. A phone is exempt, and stays
/// inert: a palette or an empty state that teaches a ⌘ chord is noise on a
/// device that almost never has a key to press it with.
enum KeyboardClass {
    @MainActor
    static var isDesktopClass: Bool {
        #if os(macOS)
        true
        #else
        UIDevice.current.userInterfaceIdiom == .pad
        #endif
    }
}

extension Keymap {
    /// A row of a menu that is no menu command: with its key on a device held
    /// to the keyboard set, and the bare title on a phone.
    @MainActor
    func rowTitle(_ title: String, for action: AppAction) -> String {
        KeyboardClass.isDesktopClass ? menuTitle(title, for: action) : title
    }

    /// The same for a row that goes to a screen.
    @MainActor
    func rowTitle(to destination: Destination) -> String {
        guard let action = AppAction.allCases.first(where: { $0.destination == destination })
        else { return destination.title }
        return rowTitle(destination.title, for: action)
    }

    /// A row that runs a command.
    @MainActor
    func menuRow(
        _ title: String, _ symbol: String, _ action: AppAction, run: @escaping () -> Void
    ) -> some View {
        Button(rowTitle(title, for: action), systemImage: symbol, action: run)
    }
}

/// The iPad's application-scope keys, as `UIKeyCommand`-backed menu commands.
///
/// `docs/08-features/keyboard.md` Rule 3 holds a tablet with a hardware
/// keyboard to the desktop set. SwiftUI turns each of these into a key command
/// — listed in the ⌘-hold overlay and the iPadOS menu bar, which is the
/// visible affordance the accessibility spec asks of every shortcut — and each
/// hands its action to the window through ``AppSurfaces/request(_:)``, the same
/// door the Mac's menu bar uses.
///
/// Undo and Redo replace the system's pair rather than sit beside them: two
/// menu items on ⌘Z is one of them silently never firing.
struct KeyCommandMenus: Commands {
    let surfaces: AppSurfaces

    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            items(.newItem, .importExport, .printing)
        }
        CommandGroup(replacing: .undoRedo) {
            items(.edit)
        }
        CommandMenu(L10n.Keyboard.menuGo) {
            items(.go, .app, .help)
        }
        // iPadOS gives ⌘, to the system's own page for the app otherwise.
        CommandGroup(replacing: .appSettings) {
            items(.settings)
        }
    }

    private func items(_ menus: KeyMenu...) -> some View {
        ForEach(menus.flatMap(\.actions).filter(\.isOffered), id: \.self) { action in
            Button(action.title) { surfaces.request(action) }
                .keyboardShortcut(for: action, in: surfaces.keyboard.menuKeymap)
        }
    }
}
