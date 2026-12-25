import SwiftUI
import Testing

@testable import Sunrise

/// The estimate fields of the task and routine editors, typed into in a real
/// window: the number, or that there is none, must be there while the field
/// still has the focus, as it does when Save is pressed.
@MainActor
struct MinutesFieldTests {
    @Observable
    final class Held {
        var minutes = 30
    }

    private struct Host: View {
        @Bindable var held: Held
        var body: some View { MinutesField(minutes: $held.minutes) }
    }

    @Test
    func aNumberIsHeldBeforeTheFieldLosesFocus() async throws {
        let held = Held()
        let field = try #require(await TypedField(Host(held: held)))
        field.type("45")
        #expect(held.minutes == 45)
        field.type("")
        #expect(held.minutes == 0, "an emptied field is no estimate")
        field.type("soon")
        #expect(held.minutes == 0, "what is not a number changes nothing")
        field.close()
    }
}

#if os(macOS)
/// The one text field of a view, in a window, with the focus.
@MainActor
private final class TypedField {
    private let window: NSWindow
    private let editor: NSTextView

    init?(_ view: some View) async {
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 60),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        let host = NSHostingView(rootView: view)
        window.contentView = host
        window.orderFront(nil)
        host.layoutSubtreeIfNeeded()
        try? await Task.sleep(for: .milliseconds(50))
        guard let field = Self.find(in: host), window.makeFirstResponder(field),
              let editor = field.currentEditor() as? NSTextView
        else { return nil }
        self.editor = editor
    }

    func type(_ text: String) {
        editor.selectAll(nil)
        editor.insertText(text, replacementRange: editor.selectedRange())
    }

    func close() { window.close() }

    private static func find(in view: NSView) -> NSTextField? {
        if let field = view as? NSTextField, field.isEditable { return field }
        return view.subviews.lazy.compactMap(find).first
    }
}
#else
/// The one text field of a view, in a window, with the focus.
@MainActor
private final class TypedField {
    private let window: UIWindow
    private let field: UITextField

    init?(_ view: some View) async {
        guard let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene }).first
        else { return nil }
        window = UIWindow(windowScene: scene)
        let host = UIHostingController(rootView: view)
        window.rootViewController = host
        window.makeKeyAndVisible()
        host.view.layoutIfNeeded()
        try? await Task.sleep(for: .milliseconds(50))
        guard let field = Self.find(in: host.view), field.becomeFirstResponder() else { return nil }
        self.field = field
    }

    func type(_ text: String) {
        field.selectAll(nil)
        if text.isEmpty { field.deleteBackward() } else { field.insertText(text) }
    }

    func close() { window.isHidden = true }

    private static func find(in view: UIView) -> UITextField? {
        if let field = view as? UITextField { return field }
        return view.subviews.lazy.compactMap(find).first
    }
}
#endif
