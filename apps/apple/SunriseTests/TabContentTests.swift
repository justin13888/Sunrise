#if os(iOS)
import SwiftUI
import Testing
import UIKit

@testable import Sunrise

/// An iPad's tab bar keeps its height while the app runs, because UIKit can
/// hang laying it out at a new one (#1585).
@MainActor
struct TabContentTests {
    @Test
    func theBarKeepsItsTextSizeAndTheContentFollowsTheUsers() async throws {
        let seen = Seen()
        let scene = try #require(UIApplication.shared.connectedScenes.first as? UIWindowScene)
        let window = UIWindow(windowScene: scene)
        window.traitOverrides.preferredContentSizeCategory = .extraLarge
        window.rootViewController = UIHostingController(rootView: Shell(seen: seen))
        window.isHidden = false
        defer { window.isHidden = true }
        await Stage.settle()
        let tabs = try #require(Self.tabs(in: window.rootViewController))
        #expect(seen.size == .xLarge)

        // The content's controller has the size as soon as the window does. The
        // accessibility auditor waits a fixed tenth of a second after each size,
        // and on a slow machine missed one that came by way of SwiftUI.
        window.traitOverrides.preferredContentSizeCategory = .accessibilityExtraLarge
        window.updateTraitsIfNeeded()
        let content = try #require(tabs.selectedViewController)
        #expect(content.traitCollection.preferredContentSizeCategory == .accessibilityExtraLarge)
        await Stage.settle()

        #expect(tabs.traitCollection.preferredContentSizeCategory == .extraLarge)
        #expect(seen.size == .accessibility3)
    }

    private static func tabs(in controller: UIViewController?) -> UITabBarController? {
        if let tabs = controller as? UITabBarController { return tabs }
        return controller?.children.lazy.compactMap { Self.tabs(in: $0) }.first
    }

    @MainActor
    private final class Seen {
        var size: DynamicTypeSize?
    }

    private struct Shell: View {
        let seen: Seen

        var body: some View {
            TabView {
                Tab("One", systemImage: "1.circle") {
                    Probe(seen: seen).modifier(TabContent(holdsBar: true))
                }
                Tab("Two", systemImage: "2.circle") { Text(verbatim: "Two") }
            }
            .tabViewStyle(.sidebarAdaptable)
        }
    }

    private struct Probe: View {
        let seen: Seen
        @Environment(\.dynamicTypeSize) private var size

        var body: some View {
            Text(verbatim: "One").onChange(of: size, initial: true) { seen.size = size }
        }
    }
}
#endif
