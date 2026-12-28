import UIKit
import XCTest

/// What the suites that drive an iPad's hardware keyboard share.
///
/// The keys are typed through `typeKey`, which the simulator delivers as
/// hardware-keyboard events: the same path a Magic Keyboard takes, and the one
/// a `UIKeyCommand` answers. On an iPhone simulator these suites skip, because
/// a phone leaves the palette and the cheat sheet inert by design. The
/// `ios-app` task runs some of them in its iPad pass (`ipad_tests`).
@MainActor
class PadKeyboardTestCase: SunriseUITestCase {
    override func setUp() async throws {
        try XCTSkipUnless(
            UIDevice.current.userInterfaceIdiom == .pad,
            "the palette and the cheat sheet are an iPad's; a phone leaves them inert"
        )
        try await super.setUp()
        spendTheFirstHardwareKey()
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

    /// Return on the hardware keyboard. `typeKey(.return)` types a carriage
    /// return, which iOS answers as no key at all; a line feed is the key.
    func pressReturn() { app.typeKey("\n", modifierFlags: []) }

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

/// Whether this run has met the alert ``SunriseUITestCase/spendTheFirstHardwareKey()``
/// waits for.
@MainActor private var metTheKeyboardAlert = false

extension SunriseUITestCase {
    /// Press a hardware key where it means nothing, before a test on an iPad
    /// presses one that matters.
    ///
    /// The simulator loses the first hardware key of a test: measured on an
    /// iPadOS 26.0 one, whatever the wait before it, and gone once another app
    /// had taken a key.
    ///
    /// The first one a simulator ever takes can also put up a system alert,
    /// "French (Canada) Keyboard Detected" on a Mac typing in that layout. It
    /// comes 0.4 s after the key and goes by itself within a second, and a tap
    /// made meanwhile is lost: it was onboarding's Create, so no vault opened
    /// (#1546). So the first test of a run waits for it, and until it is gone.
    func spendTheFirstHardwareKey() {
        app.typeKey(.escape, modifierFlags: [])
        guard !metTheKeyboardAlert else { return }
        metTheKeyboardAlert = true
        let alert = XCUIApplication(bundleIdentifier: "com.apple.springboard").alerts.firstMatch
        guard waitUntil(timeout: 2, { alert.exists }) else { return }
        let refuse = alert.buttons["Not Now"]
        if !waitUntil(timeout: 3, { !alert.exists }), refuse.exists { refuse.tap() }
        XCTAssertTrue(waitUntil(timeout: 5) { !alert.exists }, "the system's keyboard alert has gone")
    }
}
