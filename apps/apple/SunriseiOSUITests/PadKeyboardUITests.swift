import UIKit
import XCTest

/// An iPad with a hardware keyboard gets the desktop keyboard set —
/// `docs/08-features/keyboard.md` Rule 3.
///
/// The keys are typed through `typeKey`, which the simulator delivers as
/// hardware-keyboard events: the same path a Magic Keyboard takes, and the one
/// a `UIKeyCommand` answers. On an iPhone simulator these skip, because a
/// phone leaves the palette and the cheat sheet inert by design; the
/// `ios-app` task runs an iPhone, so these run on an iPad destination only.
@MainActor
final class PadKeyboardUITests: SunriseUITestCase {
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
    private func openVault(file: StaticString = #filePath, line: UInt = #line) {
        createVault(file: file, line: line)
        XCTAssertTrue(
            app.textFields["capture.field"].appears(within: 20),
            "the vault opened on Today",
            file: file,
            line: line
        )
    }

    /// ⇧⌘P is a key command on the scene, so it works with nothing focused.
    func testShiftCommandPOpensThePalette() throws {
        openVault()

        let field = app.textFields["palette.field"]
        let opened = pressing(until: { field.exists }, {
            app.typeKey("p", modifierFlags: [.command, .shift])
        })

        XCTAssertTrue(opened, "⇧⌘P opened the command palette")
    }

    /// `?` is a list key, so it needs the rows to hold the keyboard — which
    /// ⌘1 gives them, as it does on the Mac. A row has to exist first: an
    /// empty list draws its empty state, not a list that can take focus.
    ///
    /// Shift-/ is a key position, and `?` on a U.S. layout only. The app binds
    /// `?` as a localized key command, which the system puts on that same key
    /// on the Canadian layout this simulator can also have.
    func testQuestionMarkInAListOpensTheCheatSheet() throws {
        openVault()
        capture("Renew passport")

        let opened = pressing(until: cheatSheetIsOpen) {
            app.typeKey("1", modifierFlags: .command)
            app.typeKey("/", modifierFlags: .shift)
        }

        XCTAssertTrue(opened, "? in the list opened the cheat sheet")
    }

    /// The letters a row answers, after ⌘1 on the list a line was just typed
    /// into: the field has to let go of the keyboard and the rows take it.
    func testRowKeysWorkAfterACapture() throws {
        openVault()
        capture("Renew passport")

        assertViewKeyThenRowKeysComplete("Renew passport")
    }

    /// The same from another tab, whose list is only drawn once ⌘1 shows it.
    func testRowKeysWorkAfterSwitchingToAnotherList() throws {
        openVault()
        capture("Renew passport")
        showInbox()

        assertViewKeyThenRowKeysComplete("Renew passport")
    }

    /// Down out of the search field puts the keyboard on the results.
    func testDownFromSearchReachesTheResults() throws {
        openVault()
        capture("Renew passport")
        let field = showSearch()
        activate(field, named: "the search field")
        field.typeText("passport")
        XCTAssertTrue(app.staticTexts["Renew passport"].appears(within: 10), "the search found the task")

        app.typeKey(.downArrow, modifierFlags: [])
        let opened = pressing(until: cheatSheetIsOpen) { app.typeKey("/", modifierFlags: .shift) }

        XCTAssertTrue(opened, "? in the results opened the cheat sheet")
    }

    /// ⌘1, then `J` onto the first row and `X` to complete it, which takes it
    /// out of Today.
    private func assertViewKeyThenRowKeysComplete(
        _ title: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        let row = app.staticTexts[title]
        var wasListed = false
        let completed = pressing(until: { wasListed && !row.exists }, {
            app.typeKey("1", modifierFlags: .command)
            guard app.navigationBars["Today"].appears(within: 5), row.appears(within: 5) else { return }
            wasListed = true
            app.typeKey("j", modifierFlags: [])
            app.typeKey("x", modifierFlags: [])
        })
        XCTAssertTrue(wasListed, "⌘1 showed Today with the task in it", file: file, line: line)
        XCTAssertTrue(completed, "J and X in the list completed the task", file: file, line: line)
    }

    private func showInbox(file: StaticString = #filePath, line: UInt = #line) {
        let inbox = app.navigationBars["Inbox"]
        let shown = pressing(until: { inbox.exists }, { app.typeKey("2", modifierFlags: .command) })
        XCTAssertTrue(shown, "⌘2 showed the Inbox", file: file, line: line)
    }

    private func showSearch(file: StaticString = #filePath, line: UInt = #line) -> XCUIElement {
        let field = app.textFields["search.field"]
        let shown = pressing(until: { field.exists }, { app.typeKey("k", modifierFlags: .command) })
        XCTAssertTrue(shown, "⌘K showed Search", file: file, line: line)
        return field
    }

    private func cheatSheetIsOpen() -> Bool {
        app.descendants(matching: .any)["cheatsheet"].exists
    }

    /// Press until it answers, a few times at most. Nothing on screen says
    /// when the rows have taken the keyboard, and a key pressed before that
    /// goes nowhere. The simulator also loses a chord now and then, the first
    /// one most of all, or only its ⌘, which types a plain `1`.
    private func pressing(until answered: () -> Bool, _ press: () -> Void) -> Bool {
        (0..<4).contains { _ in
            press()
            return waitUntil(timeout: 3, answered)
        }
    }

    /// ⌘K from Search itself — the empty state's own advice — starts a fresh
    /// query in the field, rather than leaving the old one standing because
    /// the tab was already on screen.
    func testCommandKOnSearchClearsTheQueryAndFocusesTheField() throws {
        openVault()

        let field = showSearch()
        field.tap()
        field.typeText("ferry")
        app.typeKey(.return, modifierFlags: []) // the field hands the keyboard to the results

        app.typeKey("k", modifierFlags: .command)

        let cleared = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "value != %@", "ferry"),
            object: field
        )
        wait(for: [cleared], timeout: 10)
        XCTAssertEqual(
            field.value(forKey: "hasKeyboardFocus") as? Bool,
            true,
            "⌘K put the keyboard in the field"
        )
    }

    /// ⌘/ is the menu's way to the same sheet, from anywhere.
    func testCommandSlashOpensTheCheatSheet() throws {
        openVault()

        let opened = pressing(until: cheatSheetIsOpen) { app.typeKey("/", modifierFlags: .command) }

        XCTAssertTrue(opened, "⌘/ opened the cheat sheet")
    }

    /// ⌘2 and ⌘3 both land on Browse's stack, so the second key swaps the
    /// pushed list for another at the same depth. What is on screen has to
    /// follow the title, not merely the title follow the key.
    func testAViewKeySwitchesFromOneListToAnother() throws {
        openVault()
        showInbox()

        app.typeKey("3", modifierFlags: .command)

        XCTAssertTrue(app.buttons["14 days"].waitForExistence(timeout: 10), "⌘3 showed Upcoming")
    }

    /// A capture leaves the keyboard in the field, ready for the next line;
    /// the view keys still move to another view from there.
    func testAViewKeyWorksRightAfterACapture() throws {
        openVault()
        showInbox()
        capture("Renew passport")

        app.typeKey("3", modifierFlags: .command)

        XCTAssertTrue(app.buttons["14 days"].waitForExistence(timeout: 10), "⌘3 showed Upcoming")
    }
}
