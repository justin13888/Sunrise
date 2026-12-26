#if os(macOS)
import AppKit
import SwiftUI
import Testing

@testable import Sunrise

/// A folded group opens when VoiceOver presses it (#1539), asked the way
/// VoiceOver asks: through the accessibility API, on the element macOS builds
/// in a grouped form, where SwiftUI's own group offers no press.
@MainActor
struct FoldingGroupTests {
    private struct Host: View {
        @State private var isExpanded = false

        var body: some View {
            Form {
                FoldingGroup(title: "Snapshots", isExpanded: $isExpanded) { Text(verbatim: "Inside") }
            }
            .formStyle(.grouped)
            .frame(width: 400, height: 300)
        }
    }

    @Test
    func aPressUnfoldsTheGroup() async throws {
        let title = "FoldingGroupTests \(UUID().uuidString)"
        let window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        window.title = title
        window.contentView = NSHostingView(rootView: Host())
        window.orderFrontRegardless()
        defer { window.close() }

        let triangle = try #require(await Self.element(in: title) { element in
            Self.attribute(element, kAXRoleAttribute) as? String == kAXDisclosureTriangleRole
        })
        var actions: CFArray?
        AXUIElementCopyActionNames(triangle, &actions)
        #expect((actions as? [String])?.contains(kAXPressAction) == true)

        AXUIElementPerformAction(triangle, kAXPressAction as CFString)
        let inside = await Self.element(in: title) { element in
            Self.attribute(element, kAXValueAttribute) as? String == "Inside"
        }
        #expect(inside != nil, "the press drew the group's content")
    }

    /// The first element of the titled window that matches, once there is one.
    private static func element(
        in title: String,
        where matches: (AXUIElement) -> Bool
    ) async -> AXUIElement? {
        let app = AXUIElementCreateApplication(getpid())
        for _ in 0 ..< 100 {
            let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
            for window in windows where attribute(window, kAXTitleAttribute) as? String == title {
                if let found = first(in: window, where: matches) { return found }
            }
            try? await Task.sleep(for: .milliseconds(50))
        }
        return nil
    }

    private static func first(
        in element: AXUIElement,
        where matches: (AXUIElement) -> Bool
    ) -> AXUIElement? {
        if matches(element) { return element }
        for child in attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
            if let found = first(in: child, where: matches) { return found }
        }
        return nil
    }

    private static func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
        var value: AnyObject?
        AXUIElementCopyAttributeValue(element, name as CFString, &value)
        return value
    }
}
#endif
