import SwiftUI

@testable import Sunrise

/// A window with one view in it, for what only a laid-out view can answer:
/// where a row is, and what is over it. The same on both platforms.
@MainActor
final class Stage {
    let window: PlatformWindow

    #if os(macOS)
    /// A window that says how many pixels a point is, whatever its screen has.
    private final class ScaledWindow: NSWindow {
        var scale: CGFloat?
        override var backingScaleFactor: CGFloat { scale ?? super.backingScaleFactor }
    }
    #endif

    /// `scale` is for a test that reads pixels: a Mac's screen, and CI's, can
    /// have one to a point, where a thin stroke is blended with what is behind it.
    init(
        width: CGFloat = 400,
        height: CGFloat = 400,
        scale: CGFloat? = nil,
        @ViewBuilder _ content: () -> some View
    ) {
        #if os(macOS)
        let frame = CGRect(x: 100, y: 100, width: width, height: height)
        let scaled = ScaledWindow(
            contentRect: frame, styleMask: [.titled], backing: .buffered, defer: false
        )
        scaled.scale = scale
        window = scaled
        window.isReleasedWhenClosed = false
        // The test host is not the app in front, so no window of it is active.
        let view = NSHostingView(rootView: content().environment(\.appearsActive, true))
        view.sceneBridgingOptions = .title
        window.contentView = view
        window.setContentSize(frame.size)
        window.orderFrontRegardless()
        #else
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        guard let scene = scenes.first else { preconditionFailure("the test host has a scene") }
        window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 100, width: width, height: height)
        let controller = UIHostingController(rootView: content())
        window.rootViewController = controller
        window.isHidden = false
        // A window is inset for the status bar and the home indicator even
        // where it is not under them. Undone, so the room is the window.
        window.layoutIfNeeded()
        let insets = controller.view.safeAreaInsets
        controller.additionalSafeAreaInsets = UIEdgeInsets(
            top: -insets.top, left: -insets.left, bottom: -insets.bottom, right: -insets.right
        )
        #endif
    }

    var root: PlatformView? {
        #if os(macOS)
        window.contentView
        #else
        window.rootViewController?.view
        #endif
    }

    /// Every view of one type in the window, the outermost first.
    func all<Wanted: PlatformView>(_: Wanted.Type = Wanted.self) -> [Wanted] {
        var (found, next): ([Wanted], [PlatformView]) = ([], root.map { [$0] } ?? [])
        while !next.isEmpty {
            let view = next.removeFirst()
            if let wanted = view as? Wanted { found.append(wanted) }
            next += view.subviews
        }
        return found
    }

    /// Scroll the first list by hand, as a wheel or a finger does: `y` points
    /// of its content are above its top edge.
    func scroll(to y: CGFloat) {
        #if os(macOS)
        guard let scroller = all(NSScrollView.self).first else { return }
        let clip = scroller.contentView
        clip.scroll(to: CGPoint(x: clip.bounds.minX, y: y - clip.contentInsets.top))
        scroller.reflectScrolledClipView(clip)
        #else
        guard let scroller = all(UIScrollView.self).first else { return }
        scroller.setContentOffset(CGPoint(x: 0, y: y - scroller.adjustedContentInset.top), animated: false)
        #endif
    }

    /// Scroll it `distance` further down by hand.
    func scroll(by distance: CGFloat) {
        #if os(macOS)
        guard let clip = all(NSScrollView.self).first?.contentView else { return }
        scroll(to: clip.bounds.minY + clip.contentInsets.top + distance)
        #else
        guard let scroller = all(UIScrollView.self).first else { return }
        scroll(to: scroller.contentOffset.y + scroller.adjustedContentInset.top + distance)
        #endif
    }

    /// How much of the first list's bottom edge something else covers.
    var roomUnderList: CGFloat {
        #if os(macOS)
        all(NSScrollView.self).first?.contentInsets.bottom ?? 0
        #else
        all(UIScrollView.self).first?.adjustedContentInset.bottom ?? 0
        #endif
    }

    /// Put a view that is no part of the list over part of it, as a sidebar is.
    func cover(_ frame: CGRect) {
        guard let root else { return }
        let cover = PlatformView(frame: frame)
        #if os(iOS)
        window.addSubview(cover)
        #else
        root.superview?.addSubview(cover, positioned: .above, relativeTo: root)
        #endif
    }

    func close() {
        #if os(macOS)
        window.contentView = nil
        window.close()
        #else
        window.isHidden = true
        window.rootViewController = nil
        #endif
    }

    /// Whether `holds` within four seconds.
    static func eventually(_ holds: () -> Bool) async -> Bool {
        for _ in 0..<200 where !holds() { try? await Task.sleep(for: .milliseconds(20)) }
        return holds()
    }

    /// Long enough for a scroll to have been laid out.
    static func settle() async { try? await Task.sleep(for: .milliseconds(200)) }
}
