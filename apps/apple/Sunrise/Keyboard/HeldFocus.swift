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

    /// The view that takes the keyboard for the places of one scroll view on
    /// iPadOS 26 (``standing(as:)``).
    var stand: String?

    /// The place that has the keyboard, by itself or through a stand-in.
    var place: String? { focus.wrappedValue.map { holders.cursors[$0] ?? $0 } }

    /// The same for the places of a scroll view, which has a stand-in called
    /// `name` behind it (``SwiftUI/View/standIn(for:)``). Only iPadOS 26 needs
    /// one. With a hardware keyboard attached SwiftUI there does not see that a
    /// view inside a scroll view has taken the keyboard, and it does see one
    /// outside. So the stand-in takes it, knows which place it stands for, and
    /// passes on the keys.
    func standing(as name: String) -> HeldFocus {
        var held = self
        if #unavailable(iOS 27), usesHolders { held.stand = name }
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
        guard let stand else { return holders.hold(place) }
        guard holders.hold(stand) else { return false }
        if holders.cursors[stand] != place { holders.cursors[stand] = place }
        return true
    }

    /// Let nothing have it.
    func drop() {
        if let stand { holders.letGo(stand) }
        focus.wrappedValue = nil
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
        let view = stand ?? place
        if usesHolders, holders.isHeld(view), stand.map({ holders.cursors[$0] == place }) ?? true {
            asks += 1
            // The focus follows within a tenth of a second when it does.
            if asks.isMultiple(of: 3) { holders.holdAgain(view) }
        } else if usesHolders, asks > 0, self.place != nil || holders.isTaken(from: view) {
            return true
        } else if give(to: place) {
            asks += 1
        }
        return false
    }
}

/// The views behind the places of a ``HeldFocus``, by the place's name.
@MainActor
@Observable
final class KeyboardHolders: NSObject {
    /// The place each stand-in has the keyboard for, or had it last.
    fileprivate(set) var cursors: [String: String] = [:]

    #if os(iOS)
    @ObservationIgnored private let views = NSMapTable<NSString, KeyboardHolder>.strongToWeakObjects()

    /// Not on a phone, whose places are not the keyboard's (``KeyboardClass``).
    static var areUsed: Bool { KeyboardClass.isDesktopClass }

    /// Whether a hardware keyboard is attached: UIKit has a focus system only
    /// then. Asked through the window the views are in, for a stand-in marks a
    /// place that may not be drawn yet.
    private(set) var hasHardwareKeyboard = false
    @ObservationIgnored private weak var window: UIWindow?

    fileprivate func add(_ view: KeyboardHolder) {
        views.setObject(view, forKey: view.place as NSString)
        guard let now = view.window, now !== window else { return }
        if window == nil {
            NotificationCenter.default.addObserver(
                self, selector: #selector(keyboardMayHaveChanged),
                name: UIFocusSystem.didUpdateNotification, object: nil
            )
        }
        window = now
        keyboardMayHaveChanged()
    }

    /// UIKit says nothing public of a hardware keyboard as such. As one goes it
    /// takes the focus away, and as one comes it asks the first responder where
    /// the focus is to go (``KeyboardHolder/preferredFocusEnvironments``). Both
    /// are just before the change, so look now and twice more. Traced on the
    /// simulators of iOS 27.0 (24A434) and 26.0 (23A343).
    @objc fileprivate nonisolated func keyboardMayHaveChanged() {
        Task { @MainActor [weak self] in
            for wait in [0, 100, 400] {
                try? await Task.sleep(for: .milliseconds(wait))
                self?.lookForKeyboard()
            }
        }
    }

    private func lookForKeyboard() {
        let isAttached = window.flatMap { UIFocusSystem.focusSystem(for: $0) } != nil
        if hasHardwareKeyboard != isAttached { hasHardwareKeyboard = isAttached }
    }

    /// Make `place` the first responder, if it is drawn. Not from under a
    /// sheet, and never from a field someone types in
    /// (`docs/08-features/keyboard.md` §Who has the keyboard).
    func hold(_ place: String) -> Bool {
        guard let view = views.object(forKey: place as NSString), view.place == place,
              let window = view.window else { return false }
        lookForKeyboard()
        let top = Self.top(of: window)
        guard view.isDescendant(of: top), !(Self.firstResponder(in: top) is UITextInput) else { return false }
        return view.becomeFirstResponder()
    }

    /// Whether `place` is the first responder.
    func isHeld(_ place: String) -> Bool {
        views.object(forKey: place as NSString)?.isFirstResponder ?? false
    }

    /// Whether something in the window has the keyboard, or UIKit's focus, and
    /// it is not `place`: the person moved on. A place that was drawn anew
    /// lost it to nobody.
    func isTaken(from place: String) -> Bool {
        guard !isHeld(place), let view = views.object(forKey: place as NSString),
              let window = view.window else { return false }
        return Self.firstResponder(in: window) != nil
            || UIFocusSystem.focusSystem(for: window)?.focusedItem != nil
    }

    func letGo(_ place: String) { views.object(forKey: place as NSString)?.resignFirstResponder() }

    /// Do what `place` does with a key its stand-in was sent.
    fileprivate func press(_ key: KeyPress, for place: String?) -> Bool {
        place.flatMap { views.object(forKey: $0 as NSString) }?.press(key) ?? false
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
    func isTaken(from place: String) -> Bool { false }
    func letGo(_ place: String) {}
    #endif
}

extension View {
    /// Let this have the keyboard as `place`. On iOS for keys only (`.edit`),
    /// so a tap still does what it did. `press` is what the place does with a
    /// key sent to its stand-in, and says whether it did.
    @ViewBuilder
    func canHold(
        _ held: HeldFocus, as place: String, press: @escaping (KeyPress) -> Bool = { _ in false }
    ) -> some View {
        #if os(iOS)
        background {
            KeyboardHolding(place: place, holders: held.holders, press: press).accessibilityHidden(true)
        }
        .focusable(interactions: .edit)
        .focused(held.focus, equals: place)
        // Its own mark instead (``keyboardMark()``): the system draws none on a
        // place that a view behind it took the keyboard for, and after Tab one
        // where a block would be if it were not moved to its hour.
        .focusEffectDisabled()
        .environment(\.isKeyboardPlace, held.place == place && held.holders.hasHardwareKeyboard)
        #else
        focused(held.focus, equals: place)
        #endif
    }

    /// Mark this while its place has the hardware keyboard, on an iPad. Put it
    /// on what is drawn, before that is moved and after it is faded, so that the
    /// ring keeps its contrast. A Mac draws its own ring.
    func keyboardMark() -> some View { modifier(KeyboardMark()) }

    /// Put the stand-in of a scroll view behind it, where it has one
    /// (``HeldFocus/standing(as:)``).
    @ViewBuilder
    func standIn(for held: HeldFocus) -> some View {
        #if os(iOS)
        background {
            if let stand = held.stand {
                KeyboardHolding(place: stand, holders: held.holders, press: { _ in false })
                    // No stop for Tab while it stands for nothing.
                    .focusable(held.holders.cursors[stand] != nil, interactions: .edit)
                    .focused(held.focus, equals: stand)
                    .onChange(of: held.focus.wrappedValue) { _, now in
                        if let now, now != stand { held.holders.cursors[stand] = nil }
                    }
                    .focusEffectDisabled()
                    .onKeyPress(phases: .down) { key in
                        held.holders.press(key, for: held.holders.cursors[stand]) ? .handled : .ignored
                    }
                    .accessibilityHidden(true)
            }
        }
        #else
        self
        #endif
    }
}

extension EnvironmentValues {
    /// Whether this is in the place with the hardware keyboard.
    @Entry fileprivate var isKeyboardPlace = false
}

private struct KeyboardMark: ViewModifier {
    @Environment(\.isKeyboardPlace) private var isMarked

    func body(content: Content) -> some View {
        content.overlay {
            if isMarked {
                RoundedRectangle(cornerRadius: 6).strokeBorder(Color.accentColor, lineWidth: 3)
                    .allowsHitTesting(false).accessibilityHidden(true)
            }
        }
    }
}

#if os(iOS)
/// What UIKit gives the keyboard to for one place.
final class KeyboardHolder: UIView {
    fileprivate(set) var place = ""
    fileprivate weak var holders: KeyboardHolders?
    fileprivate var press: (KeyPress) -> Bool = { _ in false }

    override var canBecomeFirstResponder: Bool { true }

    /// Added again on screen: a place can be drawn anew before the view it had
    /// is gone.
    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { holders?.add(self) }
    }

    /// Asked of the first responder as a hardware keyboard is attached.
    override var preferredFocusEnvironments: [any UIFocusEnvironment] {
        holders?.keyboardMayHaveChanged()
        return super.preferredFocusEnvironments
    }
}

private struct KeyboardHolding: UIViewRepresentable {
    let place: String
    let holders: KeyboardHolders
    let press: (KeyPress) -> Bool

    func makeUIView(context: Context) -> KeyboardHolder {
        let view = KeyboardHolder()
        view.isUserInteractionEnabled = false
        return view
    }

    func updateUIView(_ view: KeyboardHolder, context: Context) {
        (view.place, view.holders, view.press) = (place, holders, press)
        if view.window != nil { holders.add(view) }
    }
}
#endif
