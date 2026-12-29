import SwiftUI
import UIKit

/// What every tab's content needs from the shell: the accent, which the bar
/// around it darkens, and the user's text size, which the bar and the sidebar it
/// expands into do not follow.
///
/// An iPad's floating tab bar has three heights, one for each range of text
/// sizes. When one changes while the app runs, `-[_UIFloatingTabBar
/// layoutSubviews]` finds the selected tab off the bar's middle and asks for
/// layout again from inside layout, until the tab has moved. In 4 of 60
/// accessibility audits of Browse it never did, and the app hung (#1585). So
/// the bar keeps the text size it appeared with, and its height. The size is
/// held on the tab bar controller, so the sidebar keeps it too, until the next
/// launch.
struct TabContent: ViewModifier {
    /// Only the iPad's bar grows with the text.
    var holdsBar = UIDevice.current.userInterfaceIdiom == .pad

    func body(content: Content) -> some View {
        content
            .tint(ThemedColor.accent)
            .background { if holdsBar { BarTextSizeHolder() } }
    }
}

/// Holds the text size of the tab bar controller it is put in, and gives the
/// tab it is in the window's.
///
/// By traits and not `dynamicTypeSize(_:)`: the content then changes size in
/// the same update as the rest of the app, not one of SwiftUI's later.
private struct BarTextSizeHolder: UIViewControllerRepresentable {
    func makeUIViewController(context _: Context) -> Holder { Holder() }
    func updateUIViewController(_: Holder, context _: Context) {}

    final class Holder: UIViewController {
        private weak var window: UIWindow?
        private var watching: (any UITraitChangeRegistration)?

        override func viewIsAppearing(_ animated: Bool) {
            super.viewIsAppearing(animated)
            guard let tabs = tabBarController, let window = view.window else { return }
            if !tabs.traitOverrides.contains(UITraitPreferredContentSizeCategory.self) {
                tabs.traitOverrides.preferredContentSizeCategory =
                    tabs.traitCollection.preferredContentSizeCategory
            }
            follow(window)
            guard window !== self.window else { return }
            if let watching { self.window?.unregisterForTraitChanges(watching) }
            self.window = window
            watching = window.registerForTraitChanges(
                [UITraitPreferredContentSizeCategory.self]
            ) { [weak self] (window: UIWindow, _) in self?.follow(window) }
        }

        /// Give the whole of this tab the window's text size.
        private func follow(_ window: UIWindow) {
            var tab: UIViewController = self
            while let parent = tab.parent, !(parent is UITabBarController) { tab = parent }
            guard tab.parent != nil else { return }
            tab.traitOverrides.preferredContentSizeCategory =
                window.traitCollection.preferredContentSizeCategory
        }
    }
}
