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

    /// A task's rule, whose label is two lines (#1474).
    private struct RuleHost: View {
        @State private var model = {
            var model = ConstraintsModel(constraints: [])
            model.addRule(.weekdays)
            return model
        }()

        var body: some View {
            Form { ConstraintSections(model: $model, catalogue: []) }
                .formStyle(.grouped)
                .frame(width: 400, height: 300)
        }
    }

    @Test
    func aPressUnfoldsTheGroup() async throws {
        try await expectAPressUnfolds(Host()) { element in
            SpokenElements.attribute(element, kAXValueAttribute) as? String == "Inside"
        }
    }

    @Test
    func aPressUnfoldsARule() async throws {
        try await expectAPressUnfolds(RuleHost()) { element in
            SpokenElements.attribute(element, kAXDescriptionAttribute) as? String == L10n.Constraints.remove
                || SpokenElements.attribute(element, kAXTitleAttribute) as? String == L10n.Constraints.remove
        }
    }

    private func expectAPressUnfolds(
        _ host: some View,
        isInside: (AXUIElement) -> Bool
    ) async throws {
        let title = "FoldingGroupTests \(UUID().uuidString)"
        let window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        window.title = title
        window.contentView = NSHostingView(rootView: host)
        window.orderFrontRegardless()
        defer { window.close() }

        let triangle = try await Self.element("the disclosure triangle", in: title) { element in
            SpokenElements.attribute(element, kAXRoleAttribute) as? String == kAXDisclosureTriangleRole
        }
        var actions: CFArray?
        AXUIElementCopyActionNames(triangle, &actions)
        #expect((actions as? [String])?.contains(kAXPressAction) == true)

        AXUIElementPerformAction(triangle, kAXPressAction as CFString)
        _ = try await Self.element("the group's content, which the press draws", in: title, where: isInside)
    }

    private struct Missing: Error, CustomStringConvertible {
        let description: String
    }

    /// The first element of the titled window that matches, once there is one.
    /// The error says whether it was the window or the element that never came.
    private static func element(
        _ name: String,
        in title: String,
        where matches: (AXUIElement) -> Bool
    ) async throws -> AXUIElement {
        var isListed = false
        for _ in 0 ..< 100 {
            for window in SpokenElements.windows
            where SpokenElements.attribute(window, kAXTitleAttribute) as? String == title {
                isListed = true
                if let found = SpokenElements.first(in: window, where: matches) { return found }
            }
            try await Task.sleep(for: .milliseconds(50))
        }
        throw Missing(description: isListed
            ? "the window came without \(name)"
            : "the window never came, and so not \(name)")
    }
}
#endif
