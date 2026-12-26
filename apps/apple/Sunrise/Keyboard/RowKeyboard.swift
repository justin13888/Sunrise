import SwiftUI

// The rule in `docs/08-features/keyboard.md` §Who has the keyboard: a row key
// acts only on a row the user can see, and the keyboard is never taken from
// someone who is typing. ``RowKeyboard`` answers for the window, ``RowSight``
// for one list in it.

extension AppAction {
    /// Whether this changes the screen itself, or puts the keyboard in it. One
    /// pressed while a sheet is over the screen does nothing: the change could
    /// not be seen, and the keyboard would leave the field being typed into.
    var needsTheScreen: Bool {
        switch self {
        case .today, .inbox, .upcoming, .searchInView, .searchGlobal, .quickCapture,
             .toggleInspector, .morningSummary, .endOfDay: true
        default: false
        }
    }

    /// Whether this does something to the row under the cursor, rather than
    /// moving to another one.
    var actsOnARow: Bool {
        switch self {
        case .markDone, .deferTask, .schedule, .moveToStream, .focusMode,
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

    private static func presented(by controller: UIViewController) -> UIViewController? {
        controller.presentedViewController ?? controller.children.lazy.compactMap(presented).first
    }

    /// Whether something is over the rows. A sheet on its way out is not.
    var isCovered: Bool { cover.map { !$0.isBeingDismissed } ?? false }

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
    #else
    /// Whether a sheet or an alert has the keyboard. Nothing else can be typed
    /// into over a Mac window without a window, and so keys, of its own.
    var isCovered: Bool { NSApp.keyWindow?.sheetParent != nil }
    #endif

    /// Whether a key for `action` runs now.
    func runs(_ action: AppAction) -> Bool { !(action.needsTheScreen && isCovered) }
}

extension FocusState<PaneFocus?>.Binding {
    /// Move the keyboard to the rows: one assignment on the Mac, and on iOS
    /// the window's one hand-off (``RowKeyboard/handOff(read:write:)``).
    @MainActor
    func handToRows(by keyboard: RowKeyboard?) {
        #if os(iOS)
        if let keyboard {
            keyboard.handOff(read: { wrappedValue }, write: { wrappedValue = $0 })
            return
        }
        #endif
        wrappedValue = .rows
    }
}

#if os(iOS)
/// Gives the shell's views their window's ``RowKeyboard``, and it the window.
struct RowKeyboardHost: ViewModifier {
    let keyboard: RowKeyboard

    func body(content: Content) -> some View {
        content
            .background { WindowReader(keyboard: keyboard).accessibilityHidden(true) }
            .environment(keyboard)
    }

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
}
#endif

/// Which of one list's rows are on screen, and which one to scroll to.
///
/// The cursor can be on a row that is not: after a scroll by hand, or in a
/// list just switched to. A key that acts on it then scrolls to it instead,
/// and the next press acts.
@MainActor
@Observable
final class RowSight {
    struct Request: Equatable {
        let id = UUID()
        let row: EntityRef
    }

    /// The last row the list was asked to scroll to.
    private(set) var request: Request?
    /// A marker behind each row drawn, and more than one for a task that
    /// Upcoming draws on two days.
    @ObservationIgnored private let markers = NSHashTable<RowMarker>.weakObjects()

    func add(_ marker: RowMarker) { markers.add(marker) }

    func canSee(_ row: EntityRef) -> Bool {
        markers.allObjects.contains { $0.row == row && $0.isInSight }
    }

    func scroll(to row: EntityRef) { request = Request(row: row) }

    /// Whether a key may act on the cursor's row. If the row is out of sight,
    /// it may not, and the list scrolls to it.
    func admits(cursor: EntityRef?) -> Bool {
        guard let cursor, !canSee(cursor) else { return true }
        scroll(to: cursor)
        return false
    }
}

/// Marks a row to its list's ``RowSight``.
///
/// A platform view, measured when a key is pressed. SwiftUI's own
/// `onScrollVisibilityChange` never says that a row left a Mac `List`, and
/// calls the rows it draws ahead of the scroll visible.
struct RowSighting: ViewModifier {
    let row: EntityRef
    let sight: RowSight

    func body(content: Content) -> some View {
        content.background { Marker(row: row, sight: sight).accessibilityHidden(true) }
    }
}

#if os(macOS)
/// The view behind a row that can say whether the row is on screen.
final class RowMarker: NSView {
    fileprivate(set) var row: EntityRef = ""

    /// At least half of the row, or a screenful of a taller one.
    var isInSight: Bool {
        guard window != nil, !isHiddenOrHasHiddenAncestor else { return false }
        let room = enclosingScrollView?.contentView.bounds.height ?? .infinity
        return visibleRect.height > 0 && visibleRect.height >= min(bounds.height, room) / 2
    }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

private struct Marker: NSViewRepresentable {
    let row: EntityRef
    let sight: RowSight

    func makeNSView(context: Context) -> RowMarker {
        let marker = RowMarker()
        sight.add(marker)
        return marker
    }

    func updateNSView(_ marker: RowMarker, context: Context) { marker.row = row }
}
#else
/// The view behind a row that can say whether the row is on screen.
final class RowMarker: UIView {
    fileprivate(set) var row: EntityRef = ""

    /// At least half of the row, or of a screenful of a taller one, clear of
    /// the bars and the software keyboard its scroll views are inset for.
    var isInSight: Bool {
        guard let window else { return false }
        var seen = convert(bounds, to: window).intersection(window.bounds)
        var room = window.bounds.height
        var ancestor: UIView? = self
        while let view = ancestor {
            if view.isHidden { return false }
            if let scroll = view as? UIScrollView {
                let clear = scroll.bounds.inset(by: scroll.adjustedContentInset)
                room = min(room, clear.height)
                seen = seen.intersection(scroll.convert(clear, to: window))
            }
            ancestor = view.superview
        }
        return seen.height > 0 && seen.height >= min(bounds.height, room) / 2
    }
}

private struct Marker: UIViewRepresentable {
    let row: EntityRef
    let sight: RowSight

    func makeUIView(context: Context) -> RowMarker {
        let marker = RowMarker()
        marker.isUserInteractionEnabled = false
        sight.add(marker)
        return marker
    }

    func updateUIView(_ marker: RowMarker, context: Context) { marker.row = row }
}
#endif
