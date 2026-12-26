#if os(iOS)
import SwiftUI
import Testing
import UIKit

@testable import Sunrise

/// The sheets that refuse a swipe, on the smallest iPhone iOS 26 runs on, at
/// the largest text size there is and the largest short of the accessibility
/// ones (#1534). What is longer than the screen has to scroll, and the buttons
/// have to be on it.
@MainActor
struct SheetScaffoldTests {
    /// A 375x667 iPhone, less the strip a sheet leaves at the top.
    private static let sheet = CGSize(width: 375, height: 637)
    /// The same with the keyboard up.
    private static let aboveKeyboard = CGSize(width: 375, height: 377)
    private nonisolated static let sizes: [UIContentSizeCategory] = [
        .large, .extraExtraExtraLarge, .accessibilityExtraExtraExtraLarge
    ]
    private nonisolated static let words = Array(repeating: "mountain", count: 24)

    @Test(arguments: sizes)
    func everyRecoveryWordIsPassedBeforeTheCodeIsConfirmed(size: UIContentSizeCategory) async throws {
        let model = RecoveryCodeModel(publish: { Self.words.joined(separator: " ") })
        await model.start()
        let host = try Host(RecoveryCodeView(model: model, dismiss: {}), in: Self.sheet, at: size)
        defer { host.close() }
        try await host.settle { host.element("sheet.more") != nil || host.element("recovery.written") != nil }

        let scroll = try host.scrollView()
        #expect(scroll.contentSize.width <= Self.sheet.width)
        #expect(scroll.frameInWindow.maxY < Self.sheet.height, "the buttons are under the words")

        // A page at a time, by the button that stands in for the real one.
        var pages = 0
        var seen = scroll.visible.maxY
        while let more = host.element("sheet.more") {
            #expect(host.element("recovery.written") == nil, "not offered above the end")
            #expect(host.shows(more))
            let before = scroll.visible
            #expect(more.accessibilityActivate())
            try await host.settle {
                guard scroll.visible.minY > before.minY else { return false }
                // At the end the real button takes over, a moment later.
                return host.element("sheet.more") == nil
                    ? host.element("recovery.written") != nil
                    : scroll.visible.maxY < scroll.contentSize.height - 1
            }
            #expect(scroll.visible.minY > before.minY, "it scrolls")
            #expect(scroll.visible.minY < before.maxY, "and past nothing unseen")
            // As tall as before the real button, which is taller, took over.
            seen = scroll.visible.minY + before.height
            pages += 1
            try #require(pages < 20)
        }
        #expect(seen >= scroll.contentSize.height - 1, "the last word was on screen")
        #expect((pages > 0) == (size != .large), "the code fits at the size most people read at")

        let written = try #require(host.element("recovery.written"))
        #expect(host.shows(written))
        #expect(written.accessibilityActivate())
        #expect(model.phase == .verify)
    }

    /// Typing the words back, with the keyboard over the lower half.
    @Test(arguments: sizes)
    func theCheckLeavesRoomForItsField(size: UIContentSizeCategory) async throws {
        let model = RecoveryCodeModel(publish: { Self.words.joined(separator: " ") })
        await model.start()
        model.beginVerification()
        let host = try Host(RecoveryCodeView(model: model, dismiss: {}), in: Self.aboveKeyboard, at: size)
        defer { host.close() }
        try await host.expectRoom(over: ["recovery.again", "recovery.confirm"])
        model.confirm("abandon")
        try await host.expectRoom(over: ["recovery.again", "recovery.retry"])
    }

    @Test(arguments: sizes)
    func theRestoreSheetReachesItsButton(size: UIContentSizeCategory) async throws {
        let model = RestoreFromCodeModel(signIn: { "" }, restore: { _, _, _ in })
        model.text = Self.words.joined(separator: " ")
        let view = RestoreFromCodeView(model: model, bridge: nil, dismiss: {})
        let host = try Host(view, in: Self.aboveKeyboard, at: size)
        defer { host.close() }
        try await host.expectRoom(over: ["restore.submit"])
    }

    /// The aftercare's device list is as tall as its rows, so the sheet is the
    /// one thing that scrolls and "rotate" is under the last of them.
    @Test(arguments: sizes)
    func theAftercareScrollsAsOne(size: UIContentSizeCategory) async throws {
        let vault = try await TestVault()
        let code = Array(repeating: "abandon", count: 23).joined(separator: " ") + " art"
        let model = RestoreFromCodeModel(signIn: { "" }, restore: { _, _, _ in })
        model.text = code
        await model.restoreAccount()
        #expect(model.phase == .restored)
        let view = RestoreFromCodeView(model: model, bridge: vault.bridge, dismiss: {})
        let host = try Host(view, in: Self.sheet, at: size)
        defer { host.close() }
        try await host.expectRoom(over: ["restore.done", "restore.rotate"])
        let form = try #require(host.scrollViews().dropFirst().first, "the device list")
        try await host.settle { form.contentSize.height <= form.bounds.height + 1 }
        #expect(form.contentSize.height <= form.bounds.height + 1)
        await vault.bridge.shutdown()
    }

    @Test(arguments: sizes)
    func aSharedStreamReachesAccept(size: UIContentSizeCategory) async throws {
        let offer = ShareOffer(
            stream: "str_01ARZ3NDEKTSV4RRFFQ69G5FAV",
            granterIdentityId: String(repeating: "ab", count: 16),
            name: "Garden",
            color: "green",
            expiresAtMs: nil
        )
        let view = ShareAcceptView(
            invite: ShareInvite(token: DeepLinkTests.shareToken),
            calls: ShareCalls(open: { _ in .offered(offer: offer) }, accept: { _ in nil }),
            done: {}
        )
        let host = try Host(view, in: Self.sheet, at: size)
        defer { host.close() }
        try await host.expectRoom(over: ["share.acceptButton"])
    }

    @Test
    func aPageKeepsAFifthOfTheLastOne() {
        #expect(!SheetReach().isAtEnd, "nothing is measured yet")
        #expect(!SheetReach(bottom: 100, page: 100, content: 190).isAtEnd)
        #expect(SheetReach(bottom: 100, page: 100, content: 190).nextTop == 80)
        #expect(SheetReach(bottom: 190, page: 100, content: 190).isAtEnd)
        // Under a status bar, the last lines seen come out below it.
        #expect(SheetReach(bottom: 100, page: 100, content: 190, topInset: 20).nextTop == 60)
    }
}

/// A view in a window of its own, at one text size.
@MainActor
private struct Host {
    private let window: UIWindow

    /// SwiftUI builds the elements VoiceOver reads only while something asks
    /// for them. This is the switch XCUITest turns on; a hosted test has no
    /// public one.
    private static let elementsAreBuilt: Bool = {
        guard let library = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW),
              let symbol = dlsym(library, "_AXSSetAutomationEnabled")
        else { return false }
        typealias Switch = @convention(c) (Int32) -> Void
        unsafeBitCast(symbol, to: Switch.self)(1)
        return true
    }()

    init(_ view: some View, in size: CGSize, at category: UIContentSizeCategory) throws {
        try #require(Self.elementsAreBuilt)
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        window = UIWindow(windowScene: try #require(scenes.first))
        window.frame = CGRect(origin: .zero, size: size)
        window.traitOverrides.preferredContentSizeCategory = category
        window.rootViewController = UIHostingController(rootView: view)
        window.isHidden = false
    }

    func close() { window.isHidden = true }

    /// Until the condition holds and nothing has moved for a third of a
    /// second, or ten seconds: a CI runner can take over one to draw a sheet.
    /// What was waited for is then the caller's to assert.
    func settle(until isReady: () -> Bool) async throws {
        var last: [CGRect] = []
        var still = 0
        for _ in 0 ..< 200 where still < 7 {
            try await Task.sleep(for: .milliseconds(50))
            window.layoutIfNeeded()
            let now = scrollViews().flatMap { [$0.visible, CGRect(origin: .zero, size: $0.contentSize)] }
            still = now == last && isReady() ? still + 1 : 0
            last = now
        }
    }

    func scrollViews() -> [UIScrollView] { Self.scrollViews(in: window) }

    func scrollView() throws -> UIScrollView { try #require(scrollViews().first) }

    /// The content has room, and the buttons are whole: on screen under it, or
    /// inside it for a scroll to reach.
    func expectRoom(over buttons: [String]) async throws {
        try await settle { buttons.allSatisfy { element($0) != nil } }
        let scroll = try scrollView()
        #expect(scroll.frameInWindow.height >= 180, "\(scroll.frameInWindow)")
        #expect(scroll.contentSize.width <= window.bounds.width)
        for id in buttons {
            let button = try #require(element(id), "\(id)")
            let frame = button.accessibilityFrame
            if frame.minY >= scroll.frameInWindow.maxY, shows(button) { continue }
            let inside = scroll.convert(frame, from: nil)
            let content = CGRect(origin: .zero, size: scroll.contentSize)
            #expect(!frame.isEmpty && content.contains(inside), "\(id) at \(inside) of \(content)")
        }
    }

    func shows(_ element: NSObject) -> Bool {
        !element.accessibilityFrame.isEmpty && window.bounds.contains(element.accessibilityFrame)
    }

    func element(_ identifier: String) -> NSObject? { Self.element(identifier, in: window) }

    private static func element(_ identifier: String, in root: NSObject) -> NSObject? {
        if name(of: root) == identifier { return root }
        let count = root.accessibilityElementCount()
        let listed = count == NSNotFound ? [] : (0 ..< count).compactMap { root.accessibilityElement(at: $0) }
        let children = listed + ((root as? UIView)?.subviews ?? [])
        for case let child as NSObject in children {
            if let found = element(identifier, in: child) { return found }
        }
        return nil
    }

    /// SwiftUI's elements have an identifier without declaring the protocol.
    private static func name(of element: NSObject) -> String? {
        let getter = #selector(getter: UIAccessibilityIdentification.accessibilityIdentifier)
        guard element.responds(to: getter) else { return nil }
        return element.perform(getter)?.takeUnretainedValue() as? String
    }

    private static func scrollViews(in view: UIView) -> [UIScrollView] {
        let own = (view as? UIScrollView).map { [$0] } ?? []
        return own + view.subviews.flatMap { scrollViews(in: $0) }
    }
}

private extension UIScrollView {
    var visible: CGRect { CGRect(origin: contentOffset, size: bounds.size) }
    var frameInWindow: CGRect { convert(bounds, to: nil) }
}
#endif
