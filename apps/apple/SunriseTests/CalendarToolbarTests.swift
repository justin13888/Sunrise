#if os(iOS)
import SwiftUI
import Testing

@testable import Sunrise

/// The calendar's toolbar as the text size changes under it.
@MainActor
struct CalendarToolbarTests {
    /// Text that has grown a step at a time and shrunk again leaves the toolbar
    /// as it was, so the hours below it are back in their places too. The menu
    /// picker kept the size it had at the largest text, and on a phone's width
    /// the toolbar stayed 43 points too tall (#1575). The accessibility auditor
    /// steps the size this way, and then read text where it no longer was.
    @Test(arguments: [CGFloat(400), 1_000])
    func theToolbarTakesTheSameRoomOnceTheTextIsSmallAgain(_ width: CGFloat) async throws {
        let vault = try await TestVault()
        let model = CalendarModel(bridge: vault.bridge)
        await model.refresh()
        let stage = Stage(width: width, height: 700) { CalendarView(model: model) }
        await Stage.settle()
        // The grid starts where the toolbar ends. Its day is the tallest thing
        // there is to scroll; the task tray's list is another scroll view.
        let top = {
            stage.all(UIScrollView.self).max { $0.contentSize.height < $1.contentSize.height }
                .map { $0.convert($0.bounds, to: nil).minY }
        }
        let resize = { (size: UIContentSizeCategory) in
            stage.window.traitOverrides.preferredContentSizeCategory = size
            stage.window.updateTraitsIfNeeded()
            stage.window.layoutIfNeeded()
        }
        resize(.large)
        await Stage.settle()
        let before = try #require(top())

        // One after the other, with no turn of the run loop between them.
        for size in Self.sizes { resize(size) }
        #expect(try #require(top()) > before, "larger text makes a taller toolbar")
        resize(.large)
        await Stage.settle()
        #expect(top() == before)

        stage.close()
        await vault.bridge.shutdown()
    }

    private static let sizes: [UIContentSizeCategory] = [
        .extraSmall, .small, .medium, .large, .extraLarge, .extraExtraLarge, .extraExtraExtraLarge,
        .accessibilityMedium, .accessibilityLarge, .accessibilityExtraLarge,
        .accessibilityExtraExtraLarge, .accessibilityExtraExtraExtraLarge
    ]
}
#endif
