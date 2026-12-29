#if DEBUG && os(iOS)
import UIKit

/// Counts, for a UI test, the touches the system cancelled in this process.
///
/// The simulator can lose a tap (#1586). `backboardd` registers the test's
/// touch device twice, one copy takes the finger going down and the other
/// takes it lifting, and the app is sent a touch that is cancelled and never
/// ends. In CI runs 52029719760 and 52083287316 it happened to one of about
/// 350 touches, and the test failed on the screen the tap should have opened.
/// `SunriseUITestCase.activate` taps again when this count went up, and only
/// then: a tap the app took and ignored still fails the test.
///
/// It is attached to every window and never recognizes anything, so it takes
/// no touch from the app.
final class UITestTouchWatch: UIGestureRecognizer {
    private let log: URL

    /// Count into `log`, one byte a touch.
    init(log: URL) {
        self.log = log
        super.init(target: nil, action: nil)
        cancelsTouchesInView = false
        delaysTouchesEnded = false
    }

    /// Watch every window this process shows from here on.
    ///
    /// The log is beside the test's `scratch` directory, and that it is there
    /// at all tells the test that this process has its arguments: the system
    /// can start the app too, without them (`SunriseUITestCase.launchInFront()`).
    static func start(scratch: URL) {
        let log = scratch.deletingLastPathComponent()
            .appending(path: scratch.lastPathComponent + ".launched")
        try? Data().write(to: log)
        let shown = UIWindow.didBecomeVisibleNotification
        NotificationCenter.default.addObserver(forName: shown, object: nil, queue: nil) { note in
            let window = note.object as? UIWindow
            MainActor.assumeIsolated {
                guard let window, !(window.gestureRecognizers ?? []).contains(where: { $0 is Self })
                else { return }
                window.addGestureRecognizer(Self(log: log))
            }
        }
    }

    override func touchesEnded(_: Set<UITouch>, with _: UIEvent) {
        state = .failed
    }

    override func touchesCancelled(_: Set<UITouch>, with _: UIEvent) {
        if let file = try? FileHandle(forWritingTo: log) {
            _ = try? file.seekToEnd()
            try? file.write(contentsOf: Data([0]))
            try? file.close()
        }
        state = .failed
    }
}
#endif
