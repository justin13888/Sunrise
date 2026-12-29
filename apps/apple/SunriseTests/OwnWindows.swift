#if os(macOS)
import AppKit

@testable import Sunrise

/// This process's own windows, whichever Space the Mac is showing.
///
/// A test's window opens on the desktop. While somebody has a full-screen app in
/// front, that is another Space: the window is ordered in, but
/// `NSApplication.orderedWindows` no longer tells the order, and the
/// accessibility API lists no window at all. A test that needs either asks here
/// (#1609).
@MainActor
enum OwnWindows {
    /// From the front to the back.
    static var ordered: [NSWindow] { NSApplication.shared.windowsFrontFirst }

    /// Whether `window` is in front of `other`, once the window server says so:
    /// it keeps the order, and a busy one tells of a change only later.
    static func comesInFront(_ window: NSWindow, of other: NSWindow) async -> Bool {
        await Stage.eventually { isInFront(window, of: other) }
    }

    private static func isInFront(_ window: NSWindow, of other: NSWindow) -> Bool {
        let order = ordered
        guard let first = order.firstIndex(of: window),
              let second = order.firstIndex(of: other) else { return false }
        return first < second
    }

    /// Each one as the accessibility API hands it to VoiceOver.
    static var elements: [AXUIElement] {
        let app = NSApplication.shared
        app.setAccessibilityWindows(ordered)
        defer { app.setAccessibilityWindows(nil) }
        var windows: AnyObject?
        AXUIElementCopyAttributeValue(
            AXUIElementCreateApplication(getpid()), kAXWindowsAttribute as CFString, &windows
        )
        return windows as? [AXUIElement] ?? []
    }
}
#endif
