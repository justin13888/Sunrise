import XCTest

/// While something is over the list, the rows neither take the keyboard nor
/// answer a key: `docs/08-features/keyboard.md` §Who has the keyboard.
@MainActor
final class PadCoveredRowsUITests: PadKeyboardTestCase {
    /// ⌘1 to ⌘3 while typing in the quick capture sheet do nothing: the letters
    /// after them stay in the field, and the list behind stays where it was.
    func testViewKeysLeaveASheetsFieldAlone() throws {
        openVault()
        capture("Renew passport")
        putCursorOnTheOnlyRow()

        let field = app.textFields["quick-capture.field"]
        XCTAssertTrue(
            pressing(until: { field.exists }, {
                app.typeKey("n", modifierFlags: [.command, .shift])
            }),
            "⇧⌘N opened the capture sheet"
        )
        enter("tea", into: field, named: "the sheet's field")
        for key in ["1", "2", "3"] {
            app.typeKey(key, modifierFlags: .command)
            app.typeKey("x", modifierFlags: [])
        }

        XCTAssertTrue(
            waitUntil(timeout: 5) { (field.value as? String ?? "").hasPrefix("teax") },
            "the letters went into the field, not \(String(describing: field.value))"
        )
        XCTAssertFalse(cheatSheetIsOpen())
        activate(app.buttons["quick-capture.cancel"], named: "the sheet's Cancel button")
        XCTAssertTrue(app.navigationBars["Today"].appears(within: 5), "the list behind did not change")
        XCTAssertTrue(app.staticTexts["Renew passport"].appears(within: 5), "X did not reach the row behind")
    }

    /// A sheet with no field in it, opened from the row the keyboard is on.
    func testRowKeysDoNothingBehindASheet() throws {
        openVault()
        capture("Renew passport")
        putCursorOnTheOnlyRow()

        app.typeKey("m", modifierFlags: [])
        let cancel = app.buttons["Cancel"]
        XCTAssertTrue(cancel.appears(within: 10), "M opened the Move to Stream sheet")
        app.typeKey("x", modifierFlags: [])
        app.typeKey("d", modifierFlags: [])
        app.typeKey("/", modifierFlags: .shift)

        XCTAssertFalse(waitUntil(timeout: 3) { cheatSheetIsOpen() }, "? did nothing")
        activate(cancel, named: "the sheet's Cancel button")
        XCTAssertTrue(app.staticTexts["Renew passport"].appears(within: 5), "neither X nor D reached the row")
    }

    /// The palette is typed into over a list that had the keyboard.
    func testTheRowsLetGoForThePalette() throws {
        openVault()
        capture("Renew passport")
        putCursorOnTheOnlyRow()
        let field = openPalette()

        // Not `enter`, which taps the field: it has the keyboard as it opens.
        field.typeText("x?")

        XCTAssertEqual(field.value as? String, "x?")
        XCTAssertFalse(cheatSheetIsOpen())
    }

    /// The palette's own Today still ends on the rows, though the keyboard was
    /// in the capture field before it opened and UIKit gives it back there.
    func testThePalettesTodayReachesTheRows() throws {
        openVault()
        capture("Renew passport")
        let field = openPalette()

        enter("Today", into: field, named: "the palette's field")
        activate(app.buttons["Go to Today, ⌘1"], named: "the palette's Go to Today")
        XCTAssertTrue(waitUntil(timeout: 5) { !field.exists }, "the command closed the palette")
        let opened = pressing(until: cheatSheetIsOpen) { app.typeKey("/", modifierFlags: .shift) }

        XCTAssertTrue(opened, "? in the list opened the cheat sheet")
    }

    /// A click on Upcoming's grid takes the keyboard out of the inspector's
    /// title and gives it to the rows, as a click in a `List` does.
    func testAClickOnUpcomingsGridGivesTheRowsTheKeyboard() throws {
        openVault()
        capture("Renew passport ^tomorrow", listedHere: false)
        XCTAssertTrue(
            pressing(until: { app.buttons["14 days"].exists }, {
                app.typeKey("3", modifierFlags: .command)
            }),
            "⌘3 showed Upcoming"
        )
        let chip = app.buttons.matching(NSPredicate(
            format: "identifier BEGINSWITH 'upcoming-chip-day-' AND label BEGINSWITH 'Renew passport'"
        )).firstMatch
        XCTAssertTrue(chip.appears(within: 10), "tomorrow's task is on the grid")
        activate(chip, named: "the task's chip")
        let title = app.descendants(matching: .any)["taskEditor.title"].firstMatch
        activate(title, named: "the inspector's title field")

        activate(chip, named: "the task's chip, again")
        let completed = pressing(until: { !chip.exists }, { app.typeKey("x", modifierFlags: []) })

        XCTAssertTrue(completed, "X completed the task that was clicked")
    }

    /// ⌘1, J, and proof that both arrived: the inspector follows the cursor.
    private func putCursorOnTheOnlyRow(file: StaticString = #filePath, line: UInt = #line) {
        let title = app.descendants(matching: .any)["taskEditor.title"].firstMatch
        let ready = pressing(until: { title.exists }, {
            app.typeKey("1", modifierFlags: .command)
            app.typeKey("j", modifierFlags: [])
        })
        XCTAssertTrue(ready, "J put the cursor on the row", file: file, line: line)
    }

    private func openPalette(file: StaticString = #filePath, line: UInt = #line) -> XCUIElement {
        let field = app.textFields["palette.field"]
        let opened = pressing(until: { field.exists }, {
            app.typeKey("p", modifierFlags: [.command, .shift])
        })
        XCTAssertTrue(opened, "⇧⌘P opened the palette", file: file, line: line)
        return field
    }
}
