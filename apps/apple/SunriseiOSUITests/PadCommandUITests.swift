import XCTest

/// The commands an iPad's keyboard runs beyond the lists: the palette, the
/// ways out of a field, the calendar and its tray, and keys the user changed.
/// `docs/08-features/keyboard.md`.
@MainActor
final class PadCommandUITests: PadKeyboardTestCase {
    /// Return on the hardware keyboard runs the command the palette has
    /// highlighted.
    func testReturnRunsThePalettesCommand() throws {
        openVault()
        let field = openPalette()
        field.typeText("gti")

        pressReturn()

        XCTAssertTrue(waitUntil(timeout: 10) { !field.exists }, "Return closed the palette")
        XCTAssertTrue(app.navigationBars["Inbox"].appears(within: 10), "and went to the Inbox")
    }

    /// A stream and a task are in the palette by name.
    func testThePaletteFindsATask() throws {
        openVault()
        capture("Renew passport")
        showInbox()
        let field = openPalette()
        field.typeText("passp")
        XCTAssertTrue(app.buttons["Renew passport, Task"].appears(within: 10), "the task is listed")

        pressReturn()

        let title = app.descendants(matching: .any)["taskEditor.title"].firstMatch
        XCTAssertTrue(title.appears(within: 10), "Return opened the task")
    }

    /// Vim's `:` on the rows. It is Shift with another key, which iOS does not
    /// report as `:`, so it is a key command there.
    func testColonOpensThePaletteInVimMode() throws {
        openVault()
        capture("Renew passport")
        XCTAssertTrue(
            pressing(until: cheatSheetIsOpen, { app.typeKey("/", modifierFlags: .command) }),
            "⌘/ opened the sheet"
        )
        let toggle = app.switches["cheatsheet.vim"]
        reveal(toggle, named: "the vim switch")
        toggle.switches.firstMatch.tap()
        XCTAssertTrue(waitUntil(timeout: 5) { toggle.value as? String == "1" }, "vim mode is on")
        closeCheatSheet()

        let field = app.textFields["palette.field"]
        let opened = pressing(until: { field.exists }, {
            app.typeKey("1", modifierFlags: .command)
            app.typeKey(";", modifierFlags: .shift)
        })
        XCTAssertTrue(opened, ": opened the palette")
    }

    /// ⌘. gives the keyboard from the capture field to the rows, where `?`
    /// then answers.
    func testCommandPeriodLeavesTheCaptureField() throws {
        openVault()
        capture("Renew passport")
        let field = app.textFields["capture.field"]
        activate(field, named: "the capture field")

        let left = pressing(until: { !self.hasKeyboard(field) }, {
            app.typeKey(".", modifierFlags: .command)
        })
        XCTAssertTrue(left, "⌘. took the keyboard out of the field")
        XCTAssertTrue(
            pressing(until: cheatSheetIsOpen, { app.typeKey("/", modifierFlags: .shift) }),
            "and gave it to the rows"
        )
    }

    /// The same from the inspector's title.
    func testCommandPeriodLeavesTheInspector() throws {
        openVault()
        capture("Renew passport")
        let title = app.descendants(matching: .any)["taskEditor.title"].firstMatch
        let ready = pressing(until: { title.exists }, {
            app.typeKey("1", modifierFlags: .command)
            app.typeKey("j", modifierFlags: [])
        })
        XCTAssertTrue(ready, "J put the cursor on the row")
        activate(title, named: "the inspector's title field")

        let opened = pressing(until: cheatSheetIsOpen, {
            app.typeKey(".", modifierFlags: .command)
            app.typeKey("/", modifierFlags: .shift)
        })
        XCTAssertTrue(opened, "⌘. gave the keyboard back to the rows, where ? answers")
    }

    /// A key changed in Settings is the key at once, and one that is taken is
    /// refused by name.
    func testAKeyIsChangedInSettings() throws {
        openVault()
        let customize = app.buttons["account.keys"]
        XCTAssertTrue(
            pressing(until: { self.app.buttons["Done"].exists }, {
                app.typeKey(",", modifierFlags: .command)
            }),
            "⌘, opened Settings"
        )
        reveal(customize, named: "Customize Shortcuts")
        activate(customize, named: "Customize Shortcuts")
        let change = app.buttons["keys.application.inbox.change"]
        reveal(change, named: "the Inbox's Change button")
        activate(change, named: "the Inbox's Change button")

        app.typeKey("1", modifierFlags: .command)
        let refusal = app.descendants(matching: .any)["keys.refusal"].firstMatch
        XCTAssertTrue(refusal.appears(within: 5), "⌘1 is taken")
        XCTAssertTrue(refusal.label.contains("Go to Today"), "and it says by what: \(refusal.label)")
        app.typeKey("j", modifierFlags: .command)
        let label = app.staticTexts["keys.application.inbox.label"]
        XCTAssertTrue(waitUntil(timeout: 5) { label.exists && label.label == "⌘J" }, "⌘J is its key now")

        activate(app.buttons["keys.done"], named: "the sheet's Done")
        activate(app.buttons["Done"].firstMatch, named: "Settings' Done")
        let inbox = app.navigationBars["Inbox"]
        XCTAssertTrue(
            pressing(until: { inbox.exists }, { app.typeKey("j", modifierFlags: .command) }),
            "⌘J shows the Inbox"
        )
    }

    /// The palette over the calendar takes a `?` as text, though the grid
    /// answers it as a key.
    func testTheCalendarAnswersAQuestionMarkAndThePaletteTypesIt() throws {
        openVault()
        showCalendar()
        XCTAssertTrue(
            pressing(until: cheatSheetIsOpen, { app.typeKey("/", modifierFlags: .shift) }),
            "? on the calendar"
        )
        XCTAssertTrue(app.staticTexts["Next Block"].exists || label("Next Block").exists, "with its own keys")
        closeCheatSheet()

        let field = openPalette()
        field.typeText("x?")
        XCTAssertEqual(field.value as? String, "x?")
    }

    /// Plan My Day opens the tray beside today. Return places the first task
    /// in a free slot, a planning key moves it, Return writes it.
    func testATaskIsPlacedFromTheTrayByKeyboard() throws {
        openVault()
        // From the Inbox, so it has no day and is in the tray whatever is shown.
        showInbox()
        capture("Renew passport")
        XCTAssertTrue(
            pressing(until: { self.tray.exists }, { app.typeKey("p", modifierFlags: [.command, .option]) }),
            "⌥⌘P opened the calendar with its tray"
        )
        // Tomorrow, whose every slot is still free.
        app.typeKey(.rightArrow, modifierFlags: .command)
        let row = trayRow("Renew passport")
        XCTAssertTrue(row.appears(within: 10), "the task is in the tray")

        let apply = app.buttons["calendar-tray.apply"]
        XCTAssertTrue(
            pressing(until: { apply.exists }, { pressReturn() }),
            "Return planned it"
        )
        let when = app.staticTexts["calendar-tray.when"]
        let first = when.label
        app.typeKey(.downArrow, modifierFlags: .option)
        XCTAssertTrue(waitUntil(timeout: 5) { when.label != first }, "⌥↓ moved the plan from \(first)")
        pressReturn()

        XCTAssertTrue(waitUntil(timeout: 10) { !row.exists }, "it has a time, so it left the tray")
        XCTAssertTrue(label("Renew passport").appears(within: 10), "and is on the grid")
        XCTAssertTrue(
            pressing(until: { !self.tray.exists }, { app.typeKey("t", modifierFlags: [.command, .shift]) }),
            "⇧⌘T closed the tray"
        )
    }

    /// The same by dragging the row onto the grid.
    func testATaskIsDraggedFromTheTray() throws {
        openVault()
        // From the Inbox, so it has no day and is in the tray whatever is shown.
        showInbox()
        capture("Renew passport")
        XCTAssertTrue(
            pressing(until: { self.tray.exists }, { app.typeKey("p", modifierFlags: [.command, .option]) }),
            "⌥⌘P opened the calendar with its tray"
        )
        app.typeKey(.rightArrow, modifierFlags: .command)
        let row = trayRow("Renew passport")
        XCTAssertTrue(row.appears(within: 10), "the task is in the tray")

        let from = row.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.5))
        let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
        from.press(forDuration: 1.0, thenDragTo: to, withVelocity: .slow, thenHoldForDuration: 1.0)

        XCTAssertTrue(waitUntil(timeout: 10) { !row.exists }, "the drop gave it a time")
        XCTAssertTrue(app.descendants(matching: .any)["calendar-task"].firstMatch.appears(within: 10))
    }

    /// By its button: Escape does not reach an app in the simulator (#1537).
    private func closeCheatSheet() {
        activate(app.buttons["Done"].firstMatch, named: "the sheet's Done")
        XCTAssertTrue(waitUntil(timeout: 10) { !self.cheatSheetIsOpen() }, "the sheet closed")
    }

    private var tray: XCUIElement { app.descendants(matching: .any)["calendar-tray"].firstMatch }

    private func trayRow(_ title: String) -> XCUIElement {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'calendar-tray.task' AND label == %@", title))
            .firstMatch
    }

    private func label(_ start: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH %@", start)).firstMatch
    }

    private func hasKeyboard(_ element: XCUIElement) -> Bool {
        element.value(forKey: "hasKeyboardFocus") as? Bool == true
    }

    private func showCalendar(file: StaticString = #filePath, line: UInt = #line) {
        let bar = app.navigationBars["Calendar"]
        let shown = pressing(until: { bar.exists }, { app.typeKey("5", modifierFlags: .command) })
        XCTAssertTrue(shown, "⌘5 showed the calendar", file: file, line: line)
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
