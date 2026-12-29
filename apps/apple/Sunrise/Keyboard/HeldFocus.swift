import SwiftUI

/// The focus of a screen's own places (a block of the calendar, a row of its
/// tray, the triage queue), and the one way to give the keyboard to one.
///
/// On a Mac that is setting the `FocusState`. On an iPad a view behind the
/// place takes the keyboard from UIKit, and SwiftUI then finds the place
/// focused, as with a list (``RowHolder``). Setting the `FocusState` there does
/// nothing while a hardware keyboard is attached and the person has not moved
/// the focus themselves, with Tab say. SwiftUI asks UIKit's focus system,
/// which exists only with such a keyboard, and which until then puts off every
/// request but a text field's: "Deferring focus update", with no first
/// responder in the window. Traced on the simulators of iOS 27.0 (24A434) and
/// 26.0 (23A343) (#1638). XCTest attaches its keyboard only for the length of
/// a key, so in most UI tests the same request works.
///
/// Not both: a focus that is set as well arrives later, and takes the keyboard
/// from the place again.
@MainActor
struct HeldFocus {
    let focus: FocusState<String?>.Binding
    let holders: KeyboardHolders
    /// Whether the views behind the places are what takes the keyboard.
    var usesHolders = KeyboardHolders.areUsed

    /// The place that has the keyboard.
    var place: String? { focus.wrappedValue }

    /// The same for places that iOS 26 is to find by the focus alone. SwiftUI
    /// there does not see that a view inside a scroll view has taken the
    /// keyboard while a hardware one is attached, taken again or not, and the
    /// place that Tab gave it to would lose it.
    var byFocusOnIOS26: HeldFocus {
        var held = self
        if #unavailable(iOS 27) { held.usesHolders = false }
        return held
    }

    /// Give the keyboard to `place`. `false` when it could not be: the place is
    /// not drawn, or the keyboard is not to be taken (``KeyboardHolders``).
    @discardableResult
    func give(to place: String) -> Bool {
        guard usesHolders else {
            focus.wrappedValue = place
            return true
        }
        return holders.hold(place)
    }

    /// See that `place` gets the keyboard, by the rules of
    /// ``RowKeyboard/keepAsking(_:)``. It may not be drawn, or named, yet.
    func keepGiving(to place: () -> String?, by keyboard: RowKeyboard) async {
        var asks = 0
        await keyboard.keepAsking {
            guard let place = place() else { return false }
            return ask(for: place, &asks)
        }
    }

    /// Ask for `place` once more, for the time after `asks`, and say whether
    /// that was the last: the focus is on it, or it had the keyboard and
    /// something else has it now. That its view is the first responder is not
    /// enough (``KeyboardHolders/holdAgain(_:)``).
    func ask(for place: String, _ asks: inout Int) -> Bool {
        if self.place == place { return true }
        if usesHolders, holders.isHeld(place) {
            asks += 1
            // The focus follows within a tenth of a second when it does.
            if asks.isMultiple(of: 3) { holders.holdAgain(place) }
        } else if usesHolders, asks > 0, self.place != nil {
            return true
        } else if give(to: place) {
            asks += 1
        }
        return false
    }
}

/// The views behind the places of a ``HeldFocus``, by the place's name.
@MainActor
final class KeyboardHolders {
    #if os(iOS)
    private let views = NSMapTable<NSString, KeyboardHolder>.strongToWeakObjects()

    /// Not on a phone, whose places are not the keyboard's (``KeyboardClass``).
    static var areUsed: Bool { KeyboardClass.isDesktopClass }

    fileprivate func add(_ view: KeyboardHolder) { views.setObject(view, forKey: view.place as NSString) }

    /// Make `place` the first responder, if it is drawn. Not from under a
    /// sheet, and never from a field someone types in
    /// (`docs/08-features/keyboard.md` §Who has the keyboard).
    func hold(_ place: String) -> Bool {
        guard let view = views.object(forKey: place as NSString), view.place == place,
              let window = view.window else { return false }
        let top = Self.top(of: window)
        guard view.isDescendant(of: top), !(Self.firstResponder(in: top) is UITextInput) else { return false }
        return view.becomeFirstResponder()
    }

    /// Whether `place` is the first responder.
    func isHeld(_ place: String) -> Bool {
        views.object(forKey: place as NSString)?.isFirstResponder ?? false
    }

    /// Let go of `place` and take it again.
    ///
    /// SwiftUI can miss that its view became the first responder: the focus
    /// then stays `nil` and no key reaches the place. Traced on the simulator
    /// of iOS 26.0 (23A343), as the tray opened and also in the middle of a
    /// walk. Asking a view that is the first responder already changes nothing:
    /// 36 more requests in three seconds did not help, and this did at once.
    func holdAgain(_ place: String) {
        guard isHeld(place) else { return }
        views.object(forKey: place as NSString)?.resignFirstResponder()
        _ = hold(place)
    }

    /// What is presented over everything else in `window`, or the window. A
    /// place in a sheet, as the triage queue is, is covered only by what is
    /// over that sheet, and a field under the sheet is not being typed in.
    private static func top(of window: UIWindow) -> UIView {
        var top: UIViewController?
        while let next = (top ?? window.rootViewController).flatMap(RowKeyboard.presented),
              !next.isBeingDismissed { top = next }
        return top?.view ?? window
    }

    private static func firstResponder(in view: UIView) -> UIView? {
        if view.isFirstResponder { return view }
        for child in view.subviews {
            if let found = firstResponder(in: child) { return found }
        }
        return nil
    }
    #else
    static let areUsed = false

    func hold(_ place: String) -> Bool { false }
    func isHeld(_ place: String) -> Bool { false }
    func holdAgain(_ place: String) {}
    #endif
}

extension View {
    /// Let this have the keyboard as `place`. On iOS for keys only (`.edit`),
    /// so a tap still does what it did.
    @ViewBuilder
    func canHold(_ held: HeldFocus, as place: String) -> some View {
        #if os(iOS)
        background { KeyboardHolding(place: place, holders: held.holders).accessibilityHidden(true) }
        .focusable(interactions: .edit)
        .focused(held.focus, equals: place)
        #else
        focused(held.focus, equals: place)
        #endif
    }
}

#if os(iOS)
/// What UIKit gives the keyboard to for one place.
final class KeyboardHolder: UIView {
    fileprivate(set) var place = ""
    fileprivate weak var holders: KeyboardHolders?

    override var canBecomeFirstResponder: Bool { true }

    /// Added again on screen: a place can be drawn anew before the view it had
    /// is gone.
    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { holders?.add(self) }
    }
}

private struct KeyboardHolding: UIViewRepresentable {
    let place: String
    let holders: KeyboardHolders

    func makeUIView(context: Context) -> KeyboardHolder {
        let view = KeyboardHolder()
        view.isUserInteractionEnabled = false
        return view
    }

    func updateUIView(_ view: KeyboardHolder, context: Context) {
        (view.place, view.holders) = (place, holders)
        if view.window != nil { holders.add(view) }
    }
}
#endif
