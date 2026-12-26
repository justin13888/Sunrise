import UIKit
import XCTest

/// What the suites that drive an iPad's hardware keyboard share.
///
/// The keys are typed through `typeKey`, which the simulator delivers as
/// hardware-keyboard events: the same path a Magic Keyboard takes, and the one
/// a `UIKeyCommand` answers. On an iPhone simulator these suites skip, because
/// a phone leaves the palette and the cheat sheet inert by design; the
/// `ios-app` task runs an iPhone, so they run on an iPad destination only.
@MainActor
class PadKeyboardTestCase: SunriseUITestCase {
    override func setUp() async throws {
        try XCTSkipUnless(
            UIDevice.current.userInterfaceIdiom == .pad,
            "the palette and the cheat sheet are an iPad's; a phone leaves them inert"
        )
        try await super.setUp()
        // The simulator loses the first hardware key of a test: measured on an
        // iPadOS 26.0 one, whatever the wait before it, and gone once another
        // app had taken a key. So spend one where it means nothing.
        app.typeKey(.escape, modifierFlags: [])
    }

    /// Create the vault, and wait for the shell that takes the key commands.
    /// One pressed before that is never taken, and the same key then does
    /// nothing for the rest of the test.
    func openVault(file: StaticString = #filePath, line: UInt = #line) {
        createVault(file: file, line: line)
        XCTAssertTrue(
            app.textFields["capture.field"].appears(within: 20),
            "the vault opened on Today",
            file: file,
            line: line
        )
    }

    func showInbox(file: StaticString = #filePath, line: UInt = #line) {
        let inbox = app.navigationBars["Inbox"]
        let shown = pressing(until: { inbox.exists }, { app.typeKey("2", modifierFlags: .command) })
        XCTAssertTrue(shown, "⌘2 showed the Inbox", file: file, line: line)
    }

    func showSearch(file: StaticString = #filePath, line: UInt = #line) -> XCUIElement {
        let field = app.textFields["search.field"]
        let shown = pressing(until: { field.exists }, { app.typeKey("k", modifierFlags: .command) })
        XCTAssertTrue(shown, "⌘K showed Search", file: file, line: line)
        return field
    }

    /// Scroll the sheet in front until `element` can be pressed.
    func reveal(
        _ element: XCUIElement, named name: String, file: StaticString = #filePath, line: UInt = #line
    ) {
        for _ in 0..<10 {
            if element.exists, element.isHittable { return }
            app.swipeUp(velocity: .slow)
        }
        XCTAssertTrue(element.exists && element.isHittable, "\(name) can be reached", file: file, line: line)
    }

    func cheatSheetIsOpen() -> Bool {
        app.descendants(matching: .any)["cheatsheet"].exists
    }

    /// Press until it answers, a few times at most. Nothing on screen says
    /// when the rows have taken the keyboard, and a key pressed before that
    /// goes nowhere. The simulator also loses a chord now and then, the first
    /// one most of all, or only its ⌘, which types a plain `1`.
    func pressing(until answered: () -> Bool, _ press: () -> Void) -> Bool {
        (0..<4).contains { _ in
            press()
            return waitUntil(timeout: 3, answered)
        }
    }
}
