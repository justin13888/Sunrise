import SwiftUI

/// The views that hold the keyboard for the rows of the calendar's tray, by
/// the row's name in the calendar's focus.
///
/// UIKit makes one of them the first responder, and SwiftUI then finds the row
/// focused, as with a list (``RowHolder``). Setting the `FocusState` instead
/// goes through UIKit's focus system, which puts the change off while an
/// animation runs, and iOS 27 can have one that never ends (#1636). Traced on
/// the simulator of iOS 27.0 (24A434), after ⌘5 straight from the capture
/// field: all of 40 requests in two seconds were put off, with no first
/// responder in the window. The row held this way had the keyboard at the
/// first request. What starts that animation is not known. It still came when
/// the field was made to let go in the same turn, before the tab changed.
///
/// Not both: a focus that is set as well arrives later, and takes the keyboard
/// from the row again.
@MainActor
final class TrayRowHolders {
    #if os(iOS)
    private let views = NSMapTable<NSString, UIView>.strongToWeakObjects()

    fileprivate func add(_ view: UIView, as id: String) { views.setObject(view, forKey: id as NSString) }

    static let areUsed = true

    /// Make the row `id` the first responder, if it is drawn. SwiftUI then
    /// finds it focused.
    func hold(_ id: String) -> Bool {
        guard let view = views.object(forKey: id as NSString), view.window != nil else { return false }
        return view.becomeFirstResponder()
    }
    #else
    static let areUsed = false

    func hold(_ id: String) -> Bool { false }
    #endif
}

extension View {
    /// Put what holds the keyboard for the tray's row `id` behind it. Inside
    /// the row's own focus, which is how SwiftUI knows whose it is.
    @ViewBuilder
    func heldInTray(as id: String, by holders: TrayRowHolders) -> some View {
        #if os(iOS)
        background { TrayRowHolding(id: id, holders: holders).accessibilityHidden(true) }
        #else
        self
        #endif
    }
}

#if os(iOS)
private struct TrayRowHolding: UIViewRepresentable {
    let id: String
    let holders: TrayRowHolders

    final class Holder: UIView {
        override var canBecomeFirstResponder: Bool { true }
    }

    func makeUIView(context: Context) -> Holder {
        let view = Holder()
        view.isUserInteractionEnabled = false
        return view
    }

    func updateUIView(_ view: Holder, context: Context) { holders.add(view, as: id) }
}
#endif
