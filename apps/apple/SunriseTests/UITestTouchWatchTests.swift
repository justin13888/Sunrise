#if DEBUG && os(iOS)
import Foundation
import Testing
import UIKit

@testable import Sunrise

/// What tells a UI test that the simulator cancelled its tap (#1586).
@MainActor
struct UITestTouchWatchTests {
    /// Both are told, so that the test knows when to stop waiting.
    @Test
    func aTouchIsToldAsLiftedOrCancelled() throws {
        let log = FileManager.default.temporaryDirectory.appending(path: "touches-\(UUID().uuidString)")
        try Data().write(to: log)
        defer { try? FileManager.default.removeItem(at: log) }
        let watch = UITestTouchWatch(log: log)

        watch.touchesEnded([], with: UIEvent())
        watch.touchesCancelled([], with: UIEvent())
        watch.touchesEnded([], with: UIEvent())
        // `SunriseUITestCase.activate` reads the 0 as a cancelled one.
        #expect(try Data(contentsOf: log) == Data([1, 0, 1]))
    }

    /// Or it would not hear how a touch on a button went.
    @Test
    func noOtherRecognizerStopsIt() {
        let watch = UITestTouchWatch(log: FileManager.default.temporaryDirectory)
        #expect(!watch.canBePrevented(by: UILongPressGestureRecognizer()))
    }
}
#endif
