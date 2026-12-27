#if DEBUG && os(iOS)
import Foundation
import Testing
import UIKit

@testable import Sunrise

/// What tells a UI test that the simulator cancelled its tap (#1586).
@MainActor
struct UITestTouchWatchTests {
    @Test
    func onlyACancelledTouchIsCounted() throws {
        let log = FileManager.default.temporaryDirectory.appending(path: "touches-\(UUID().uuidString)")
        try Data().write(to: log)
        defer { try? FileManager.default.removeItem(at: log) }
        let watch = UITestTouchWatch(log: log)

        watch.touchesEnded([], with: UIEvent())
        #expect(try Data(contentsOf: log).isEmpty)

        watch.touchesCancelled([], with: UIEvent())
        watch.touchesCancelled([], with: UIEvent())
        #expect(try Data(contentsOf: log).count == 2)
    }
}
#endif
