import SwiftUI
import UIKit

/// What every tab's content needs from the shell: the accent, which the bar
/// around it darkens, and the user's text size, which the bar does not follow.
///
/// An iPad's floating tab bar has three heights, one for each range of text
/// sizes. When one changes while the app runs, `-[_UIFloatingTabBar
/// layoutSubviews]` finds the selected tab off the bar's middle and asks for
/// layout again from inside layout, until the tab has moved. In 4 of 60
/// accessibility audits of Browse it never did, and the app hung (#1585). So
/// the bar keeps the text size it appeared with, and its height.
struct TabContent: ViewModifier {
    /// The text size outside the tab view, where nothing holds it.
    let textSize: DynamicTypeSize
    /// Only the iPad's bar grows with the text.
    var holdsBar = UIDevice.current.userInterfaceIdiom == .pad

    func body(content: Content) -> some View {
        content
            .tint(ThemedColor.accent)
            .dynamicTypeSize(textSize)
            .background { if holdsBar { BarTextSizeHolder() } }
    }
}

/// Holds the text size of the tab bar controller it is put in.
private struct BarTextSizeHolder: UIViewControllerRepresentable {
    func makeUIViewController(context _: Context) -> Holder { Holder() }
    func updateUIViewController(_: Holder, context _: Context) {}

    final class Holder: UIViewController {
        override func viewWillAppear(_ animated: Bool) {
            super.viewWillAppear(animated)
            guard let tabs = tabBarController,
                  !tabs.traitOverrides.contains(UITraitPreferredContentSizeCategory.self)
            else { return }
            tabs.traitOverrides.preferredContentSizeCategory =
                tabs.traitCollection.preferredContentSizeCategory
        }
    }
}
