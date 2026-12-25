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

#if os(iOS)
extension Keymap {
    /// `?`, as a key command for the rows to answer: see
    /// ``SwiftUI/View/holdsRowFocus(_:asList:cheatSheet:)``. With Shift, which
    /// a ``KeyChord`` drops from a symbol: the system then finds a key for it
    /// on the layout in use, and without it a Canadian layout had none.
    static let questionMark = KeyboardShortcut("?", modifiers: .shift)
}
#endif

extension FocusState<PaneFocus?>.Binding {
    /// Move the keyboard to the rows.
    ///
    /// On the Mac that is one assignment. On iOS it is not. A text field that
    /// has the keyboard clears this value as it lets go, over whatever was
    /// just asked for, and a list on another tab cannot take the keyboard
    /// until it is on screen. Neither reports when it is done, so this asks
    /// again until the rows have the keyboard. It stops when something else
    /// takes it, and gives up after about two seconds: an empty list draws no
    /// rows to give it to.
    ///
    /// The task is returned for a caller that may have to call it off.
    @MainActor
    @discardableResult
    func handToRows() -> Task<Void, Never>? {
        #if os(iOS)
        wrappedValue = nil
        return Task {
            var released = false
            for _ in 0..<40 {
                try? await Task.sleep(for: .milliseconds(50))
                guard !Task.isCancelled, wrappedValue != .rows else { return }
                if wrappedValue == nil {
                    released = true
                    wrappedValue = .rows
                } else if released {
                    return
                }
            }
        }
        #else
        wrappedValue = .rows
        return nil
        #endif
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
    /// `?` is a key command there because `onKeyPress` cannot see it: iOS
    /// reports the key without Shift, a `/` on a U.S. keyboard. It is off
    /// whenever the rows do not have the keyboard, so a field still types it.
    @ViewBuilder
    func holdsRowFocus(
        _ focus: FocusState<PaneFocus?>.Binding,
        asList: Bool,
        cheatSheet: @escaping () -> Void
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
        .background {
            Button(AppAction.cheatSheet.title, action: cheatSheet)
                .keyboardShortcut(Keymap.questionMark)
                .disabled(focus.wrappedValue != .rows || !KeyboardClass.isDesktopClass)
                .opacity(0)
                .accessibilityHidden(true)
        }
        #else
        focused(focus, equals: .rows)
        #endif
    }

    /// Bind a menu item to whatever `docs/08-features/keyboard.md` gives this
    /// action.
    ///
    /// Read from the keymap rather than written at the call site, so the menu,
    /// the palette and the cheat sheet cannot end up printing three different
    /// answers for the same command. Only chords carrying ⌘ are eligible: a
    /// menu key equivalent with no modifier fires while somebody is typing into
    /// a text field, which is how `X` would start completing tasks mid-word.
    @ViewBuilder
    func keyboardShortcut(for action: AppAction) -> some View {
        if let chord = Keymap.chords(for: action).first(where: { $0.modifiers.contains(.command) }) {
            keyboardShortcut(chord)
        } else {
            self
        }
    }

    /// Bind one of `Keymap`'s chords that is not an action — Quit, a field's
    /// Return, a note mark. The only other way a view in this app binds a key.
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
    /// the planning keys a list answers while a plan is on screen, which are
    /// not app actions (``PlanKey``).
    func onKeyChord(
        scope: KeyScope,
        vim: VimNormalMode? = nil,
        intercept: ((KeyChord) -> Bool)? = nil,
        perform: @escaping (AppAction) -> Bool
    ) -> some View {
        onKeyPress(phases: .down) { press in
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
            guard let action = Keymap.action(for: chord, scope: scope) else { return .ignored }
            return perform(action) ? .handled : .ignored
        }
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

/// Which menu carries each bound action, as data.
///
/// The Mac's menu bar (`macOS/AppCommands.swift`) and the iPad's key commands
/// (``KeyCommandMenus``) both draw from these lists, so "every action with a
/// chord is in at least one menu" — `docs/08-features/keyboard.md` Rule 2 — is
/// something a test can read rather than something a reviewer has to notice.
enum CommandMenus {
    /// File, top: capture into this window, and a new stream.
    static let newItem: [AppAction] = [.quickCapture, .newStream]
    /// File → Import Calendar….
    static let importExport: [AppAction] = [.importCalendar]
    /// File → Print… / Export as PDF….
    static let printing: [AppAction] = [.printView, .exportPDF]
    /// The app menu: capture from anywhere, and the two daily briefs.
    static let app: [AppAction] = [.quickCaptureGlobal, .morningSummary, .endOfDay]
    /// View: the three fixed lists, both searches, the palette, and the task
    /// inspector.
    static let go: [AppAction] = [
        .today, .inbox, .upcoming, .searchInView, .searchGlobal, .commandPalette, .toggleInspector
    ]
    /// Help: the cheat sheet, on ⌘/ because `?` cannot be a menu key.
    static let help: [AppAction] = [.cheatSheet]
    /// Undo and Redo. On the Mac they are ``UndoMenu``'s two toolbar buttons,
    /// titled after the step they would take; on the iPad, Edit's own items.
    static let edit: [AppAction] = [.undo, .redo]

    static let all: [AppAction] = newItem + importExport + printing + app + go + help + edit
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
            items(CommandMenus.newItem + CommandMenus.importExport + CommandMenus.printing)
        }
        CommandGroup(replacing: .undoRedo) {
            items(CommandMenus.edit)
        }
        CommandMenu(L10n.Keyboard.menuGo) {
            items(CommandMenus.app + CommandMenus.go + CommandMenus.help)
        }
    }

    private func items(_ actions: [AppAction]) -> some View {
        ForEach(actions.filter(\.isOffered), id: \.self) { action in
            Button(action.title) { surfaces.request(action) }
                .keyboardShortcut(for: action)
        }
    }
}
