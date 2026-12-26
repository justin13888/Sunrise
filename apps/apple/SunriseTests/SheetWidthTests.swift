#if os(iOS)
import SwiftUI
import Testing
import UIKit

@testable import Sunrise

/// The Schedule sheet fits the narrowest windows iOS gives it: 375 points on
/// the smallest iPhone iOS 26 runs on, and 320 on an iPad sharing its screen
/// (#1534). Every device in CI is wider, so the window is made that width here.
///
/// The lint rule `wide_fixed_frame` refuses the next sheet with a fixed width;
/// this measures the one every task row opens. It is hosted here rather than
/// opened by a UI test because XCUITest waits two minutes for a row's context
/// menu to report its animations done.
@MainActor
struct SheetWidthTests {
    /// The sheet's own padding: anything nearer an edge was pushed there.
    private static let margin: CGFloat = 16

    @Test(arguments: [320, 375] as [CGFloat])
    func theScheduleSheetKeepsItsMargins(width: CGFloat) async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let scene = try #require(scenes.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: width, height: 667)
        window.rootViewController = UIHostingController(rootView: ScheduleSheet(tasks: [], list: list))
        window.isHidden = false
        defer { window.isHidden = true }

        // The form replaces a progress view once the core's clock is read.
        var time: CGRect?
        for _ in 0 ..< 100 where time == nil {
            try await Task.sleep(for: .milliseconds(50))
            time = Self.frame(of: UISwitch.self, in: window)
        }
        // The switch is `schedule.time`, and ends the form's widest row. The
        // calendar starts at the form's left edge.
        let right = try #require(time, "the sheet drew its time switch").maxX
        let left = try #require(Self.frame(of: UIDatePicker.self, in: window), "and its calendar").minX
        #expect(left >= Self.margin, "the calendar starts at \(left)")
        #expect(right <= width - Self.margin, "the time switch ends at \(right) of \(width)")
        await vault.bridge.shutdown()
    }

    /// Where the first view of a kind is laid out, in the window's
    /// coordinates. By its alignment rectangle, which is what layout places: a
    /// `UISwitch` draws two points past it.
    private static func frame(of kind: UIView.Type, in view: UIView) -> CGRect? {
        if view.isKind(of: kind) {
            return view.convert(view.alignmentRect(forFrame: view.bounds), to: nil)
        }
        for child in view.subviews {
            if let found = frame(of: kind, in: child) { return found }
        }
        return nil
    }
}
#endif
