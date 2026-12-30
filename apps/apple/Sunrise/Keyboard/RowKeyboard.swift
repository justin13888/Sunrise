import SwiftUI

// The rule in `docs/08-features/keyboard.md` §Who has the keyboard: a row key
// acts only on a row the user can read, and the keyboard is never taken from
// someone who is typing. ``RowKeyboard`` answers for the window, ``RowSight``
// for one list in it.

extension AppAction {
    /// Whether this changes the screen itself, or puts the keyboard in it. One
    /// pressed while a sheet is over the screen does nothing: the change could
    /// not be seen, and the keyboard would leave the field being typed into.
    var needsTheScreen: Bool {
        if destination != nil || CalendarModel.commands.contains(self) { return true }
        return switch self {
        case .triage, .places, .settings, .planMyDay, .searchInView, .commandPalette, .quickCapture,
             .newStream, .toggleInspector: true
        default: false
        }
    }

    /// Whether this does something to the row under the cursor, rather than
    /// moving to another one.
    var actsOnARow: Bool {
        switch self {
        case .markDone, .deferTask, .schedule, .moveToStream, .keepWithoutStream, .focusMode,
             .openDetail, .toggleSelection: true
        default: false
        }
    }
}

/// One window's say over when its rows may have the keyboard.
///
/// It knows what is presented over the window, and runs the one hand-off that
/// gives the rows the keyboard on iOS.
@MainActor
@Observable
final class RowKeyboard: NSObject {
    #if os(iOS)
    @ObservationIgnored fileprivate(set) weak var window: UIWindow?
    @ObservationIgnored private var handOff: Task<Void, Never>?
    /// How many times a field in this window has taken the keyboard.
    @ObservationIgnored private var fieldTurn = 0
    /// What can hold the keyboard for each list, and how many came on screen.
    @ObservationIgnored private let holders = NSHashTable<RowHolder>.weakObjects()
    @ObservationIgnored private var turn = 0

    init(window: UIWindow? = nil) {
        self.window = window
        super.init()
        for began in Self.fieldBegan {
            NotificationCenter.default.addObserver(
                self, selector: #selector(fieldTookKeyboard), name: began, object: nil
            )
        }
    }

    static let fieldBegan = [
        UITextField.textDidBeginEditingNotification, UITextView.textDidBeginEditingNotification
    ]

    /// What is presented over the window: a sheet, an alert, a popover, the
    /// palette. Asked of UIKit because screens present from all over the app,
    /// each with a flag of its own.
    private var cover: UIViewController? {
        window?.rootViewController.flatMap(Self.presented)
    }

    static func presented(by controller: UIViewController) -> UIViewController? {
        if let cover = controller.presentedViewController { return cover }
        // Not `lazy.compactMap.first`, which works each answer out twice, and
        // so twice as often again at every level.
        for child in controller.children {
            if let cover = presented(by: child) { return cover }
        }
        return nil
    }

    /// Whether something is over the rows. A sheet on its way out is not.
    var isCovered: Bool { cover.map { !$0.isBeingDismissed } ?? false }

    /// The rows behind which `holder` is came on screen. If those of another
    /// list have the keyboard, these take it over: the others are about to go.
    fileprivate func cameOnScreen(_ holder: RowHolder) {
        turn += 1
        holder.turn = turn
        let isOver = holders.allObjects.contains { $0 !== holder && $0.isFirstResponder }
        holders.add(holder)
        if isOver { holder.becomeFirstResponder() }
    }

    /// Give the keyboard to the list on screen, if there is one. That is the
    /// one that came last: as tabs change, the list that goes is in the window
    /// for a moment more.
    fileprivate func holdRows() {
        guard let window else { return }
        let holder = holders.allObjects.filter { $0.window === window }.max { $0.turn < $1.turn }
        holder?.becomeFirstResponder()
    }

    /// Whether a hand-off is still trying.
    var isHandingOff: Bool { handOff != nil }

    /// Call off the hand-off: the keyboard is someone else's to place now.
    func stop() {
        handOff?.cancel()
        handOff = nil
    }

    /// A field in this window took the keyboard, whether or not it is one
    /// ``PaneFocus`` names. A sheet on its way out does not count: UIKit then
    /// gives the keyboard back to the field that had it before the sheet.
    @objc private func fieldTookKeyboard(_ note: Notification) {
        guard let window, (note.object as? UIView)?.window === window,
              cover?.isBeingDismissed != true else { return }
        fieldTurn += 1
        stop()
    }

    /// Ask for the rows until they have the keyboard.
    ///
    /// A text field that has the keyboard clears the focus as it lets go, over
    /// whatever was just asked for, and a list on another tab cannot take the
    /// keyboard until it is on screen. Neither reports when it is done. So the
    /// field is made to let go, and then the rows are asked for again and
    /// again, for about two seconds: an empty list draws no rows to give it to.
    /// It ends sooner once anything else has the keyboard.
    ///
    /// While something covers the window it only waits. That is how the
    /// palette's Today, or a click in a popover, still ends on the rows.
    func handOff(read: @escaping () -> PaneFocus?, write: @escaping (PaneFocus?) -> Void) {
        stop()
        handOff = Task { [weak self] in
            var tries = 0
            var asked = false
            var released = false
            while tries < 40, let self, !Task.isCancelled {
                if cover != nil {
                    asked = false
                } else {
                    tries += 1
                    if !asked {
                        (asked, released) = (true, false)
                        write(nil)
                    } else if read() == .rows {
                        break
                    } else if read() == nil {
                        released = true
                        write(.rows)
                    } else if released {
                        break
                    }
                }
                try? await Task.sleep(for: .milliseconds(50))
            }
            if !Task.isCancelled { self?.handOff = nil }
        }
    }
    /// Ask for a field until it has the keyboard, by the rules of
    /// ``keepAsking(_:)``. iPadOS 26 ignores a request made while the screen the
    /// field is on is still coming, and what was typed next went nowhere. A
    /// hand-off to the rows is off, and this ends as one does: at the next
    /// command, or once something else has the focus.
    func askForField(
        _ field: PaneFocus, read: @escaping () -> PaneFocus?, write: @escaping (PaneFocus?) -> Void
    ) {
        stop()
        handOff = Task { [weak self] in
            var last = read()
            await self?.keepAsking {
                let now = read()
                if now == field || last == nil && now != nil { return true }
                last = now
                write(field)
                return false
            }
            if !Task.isCancelled { self?.handOff = nil }
        }
    }
    #else
    @ObservationIgnored fileprivate(set) weak var window: NSWindow?

    init(window: NSWindow? = nil) {
        self.window = window
        super.init()
    }

    /// Whether a sheet or an alert is over the window, or has the keyboard.
    /// Nothing else can be typed into over a Mac window without a window, and
    /// so keys, of its own.
    var isCovered: Bool { window?.attachedSheet != nil || NSApp.keyWindow?.sheetParent != nil }

    private let fieldTurn = 0
    #endif

    /// Ask with `ask` until it has worked, for two seconds. Like the hand-off
    /// it waits while something covers the window, and is over once a field in
    /// the window takes the keyboard.
    func keepAsking(_ ask: () -> Bool) async {
        let turn = fieldTurn
        var tries = 0
        while tries < 40, fieldTurn == turn, !Task.isCancelled {
            if !isCovered {
                if ask() { return }
                tries += 1
            }
            try? await Task.sleep(for: .milliseconds(50))
        }
    }

    /// Whether a key for `action` runs now.
    func runs(_ action: AppAction) -> Bool { !(action.needsTheScreen && isCovered) }
}

#if os(iOS)
/// What holds the keyboard for the rows of one list, as ``PaneFocus/rows``.
///
/// UIKit makes it the first responder, and SwiftUI then finds the rows focused.
/// Asked the other way round, by setting the `FocusState`, iOS does nothing
/// while a hardware keyboard is attached, and no key reaches the rows (#1599).
/// ``HeldFocus`` says why.
final class RowHolder: UIView {
    fileprivate weak var keyboard: RowKeyboard?
    /// Which to come on screen this was.
    fileprivate var turn = 0

    override var canBecomeFirstResponder: Bool { true }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { keyboard?.cameOnScreen(self) }
    }
}

/// A ``RowHolder`` behind the rows.
struct RowHolding: UIViewRepresentable {
    @Environment(RowKeyboard.self) private var keyboard: RowKeyboard?

    func makeUIView(context: Context) -> RowHolder { RowHolder() }

    func updateUIView(_ view: RowHolder, context: Context) {
        guard view.keyboard !== keyboard else { return }
        view.keyboard = keyboard
        if view.window != nil { keyboard?.cameOnScreen(view) }
    }
}
#endif

extension FocusState<PaneFocus?>.Binding {
    /// Move the keyboard to the rows: one assignment on the Mac, and on iOS
    /// the window's one hand-off (``RowKeyboard/handOff(read:write:)``).
    @MainActor
    func handToRows(by keyboard: RowKeyboard?) {
        #if os(iOS)
        if let keyboard {
            keyboard.handOff(read: { wrappedValue }, write: { pane in
                // Both: the first alone does nothing while a hardware keyboard
                // is attached (``HeldFocus``).
                wrappedValue = pane
                if pane == .rows { keyboard.holdRows() }
            })
            return
        }
        #endif
        wrappedValue = .rows
    }

    /// Move the keyboard to a field on screen, or on one that is coming: on an
    /// iPad by asking until it has it (``RowKeyboard/askForField(_:read:write:)``).
    @MainActor
    func giveToField(_ field: PaneFocus, by keyboard: RowKeyboard?) {
        wrappedValue = field
        #if os(iOS)
        guard KeyboardClass.isDesktopClass else { return }
        keyboard?.askForField(field, read: { wrappedValue }, write: { wrappedValue = $0 })
        #endif
    }
}

/// Gives the shell's views their window's ``RowKeyboard`` and the keys in
/// force, and the keyboard its window.
struct RowKeyboardHost: ViewModifier {
    let keyboard: RowKeyboard
    let keymap: Keymap

    func body(content: Content) -> some View {
        content
            .background { WindowReader(keyboard: keyboard).accessibilityHidden(true) }
            .environment(keyboard)
            .environment(\.keymap, keymap)
    }

    #if os(macOS)
    private struct WindowReader: NSViewRepresentable {
        let keyboard: RowKeyboard

        func makeNSView(context: Context) -> Reader {
            let view = Reader()
            view.keyboard = keyboard
            return view
        }

        func updateNSView(_ view: Reader, context: Context) {}
    }

    private final class Reader: NSView {
        weak var keyboard: RowKeyboard?

        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            keyboard?.window = window
        }
    }
    #else
    private struct WindowReader: UIViewRepresentable {
        let keyboard: RowKeyboard

        func makeUIView(context: Context) -> Reader {
            let view = Reader()
            view.keyboard = keyboard
            view.isUserInteractionEnabled = false
            return view
        }

        func updateUIView(_ view: Reader, context: Context) {}
    }

    private final class Reader: UIView {
        weak var keyboard: RowKeyboard?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            keyboard?.window = window
        }
    }
    #endif
}

#if os(iOS)
/// Where the software keyboard is, while it is up. The lists are inset for it,
/// but only once they have been laid out again, and not for one that floats.
@MainActor
final class SoftwareKeyboard: NSObject {
    static let shared = SoftwareKeyboard()
    /// In the screen's coordinates.
    private(set) var frame = CGRect.zero

    override private init() {
        super.init()
        let moves = [
            UIResponder.keyboardWillShowNotification, UIResponder.keyboardWillChangeFrameNotification
        ]
        for name in moves {
            NotificationCenter.default.addObserver(self, selector: #selector(moved), name: name, object: nil)
        }
        let ends = [UIResponder.keyboardWillHideNotification, UIResponder.keyboardDidHideNotification]
        for name in ends {
            NotificationCenter.default.addObserver(self, selector: #selector(left), name: name, object: nil)
        }
    }

    @objc private func moved(_ note: Notification) {
        frame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect ?? .zero
    }

    /// With a hardware keyboard the last frame said before it goes is not the
    /// one it goes to: a strip along the bottom that is not on screen.
    @objc private func left(_ note: Notification) {
        frame = .zero
    }
}
#endif
