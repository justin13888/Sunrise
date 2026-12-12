import XCTest

/// The task inspector beside the list (#1382): a click shows a task, the
/// keyboard moves in and out of it, ⌘⌥I closes and reopens it, and an edit is
/// written with no Save button.
///
/// The open state is kept across launches in the app's defaults, so every test
/// that closes the panel opens it again before it ends: the next test, and the
/// audit suites, expect it open.
@MainActor
final class TaskInspectorUITests: SunriseUITestCase {
    private var titleField: XCUIElement { app.textFields["taskEditor.title"] }
    private var panel: XCUIElement { app.descendants(matching: .any)["task-inspector"].firstMatch }

    /// One click on a row, and the inspector shows that task. No double-click.
    func testAClickShowsTheTaskInTheInspector() throws {
        createVault()
        ensureOpen()
        capture("Renew passport")

        activate(taskRow("Renew passport"), named: "the Renew passport row")
        XCTAssertTrue(titleField.appears(within: 10), "the inspector shows the selected task")
        XCTAssertEqual(titleField.value as? String, "Renew passport")
        XCTAssertFalse(app.sheets.firstMatch.exists, "no sheet opened")
    }

    /// ⌘⌥I closes the panel and opens it again, and so does the toolbar.
    func testCommandOptionITogglesTheInspector() throws {
        createVault()
        ensureOpen()
        addTeardownBlock { [self] in ensureOpen() }

        app.typeKey("i", modifierFlags: [.command, .option])
        XCTAssertTrue(waitUntil(timeout: 10) { !self.panel.exists }, "⌘⌥I closed the inspector")
        app.typeKey("i", modifierFlags: [.command, .option])
        XCTAssertTrue(panel.appears(within: 10), "⌘⌥I opened it again")

        activate(app.buttons["inspector.toggle"].firstMatch, named: "the toolbar's inspector button")
        XCTAssertTrue(waitUntil(timeout: 10) { !self.panel.exists }, "the toolbar button closed it")
    }

    /// Return moves the keyboard into the inspector's title field, and Esc
    /// hands it back to the list.
    func testReturnEntersTheInspectorAndEscapeLeavesIt() throws {
        createVault()
        ensureOpen()
        capture("Renew passport")

        activate(taskRow("Renew passport"), named: "the Renew passport row")
        XCTAssertTrue(titleField.appears(within: 10), "the inspector shows the task")

        app.typeKey(.return, modifierFlags: [])
        XCTAssertTrue(
            waitUntil(timeout: 10) { self.hasFocus(self.titleField) },
            "Return put the keyboard in the title field"
        )

        app.typeKey(.escape, modifierFlags: [])
        XCTAssertTrue(
            waitUntil(timeout: 10) { !self.hasFocus(self.titleField) },
            "Esc took the keyboard back out of the inspector"
        )
    }

    /// A title typed into the inspector reaches the list with no Save button.
    func testAnEditIsSavedAsItIsMade() throws {
        createVault()
        ensureOpen()
        capture("Renew passport")

        activate(taskRow("Renew passport"), named: "the Renew passport row")
        activate(titleField, named: "the inspector's title field")
        titleField.typeKey(.rightArrow, modifierFlags: .command)
        titleField.typeText(" today")
        XCTAssertFalse(app.buttons["Save"].exists, "there is no Save button")

        XCTAssertTrue(
            taskRow("Renew passport today").appears(within: 10),
            "the list shows the edited title without a save"
        )
    }

    /// The row keeps its own context menu beside the list's double-click.
    func testARowStillHasItsContextMenu() throws {
        createVault()
        capture("Renew passport")

        let row = taskRow("Renew passport")
        XCTAssertTrue(row.appears(within: 10), "the row is on screen")
        row.rightClick()
        // The title is followed by the item's keys, so it is matched by prefix.
        let edit = app.menuItems.matching(NSPredicate(format: "title BEGINSWITH 'Edit…'")).firstMatch
        XCTAssertTrue(edit.appears(within: 10), "the row's menu opened")
        app.typeKey(.escape, modifierFlags: [])
    }

    // MARK: - Helpers

    /// A task row, found as the one element it is.
    private func taskRow(_ title: String) -> XCUIElement {
        app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier == 'task-row' AND label == %@", title)
        ).firstMatch
    }

    private func hasFocus(_ element: XCUIElement) -> Bool {
        element.exists && (element.value(forKey: "hasKeyboardFocus") as? Bool ?? false)
    }

    /// Open the inspector if an earlier run left it closed.
    private func ensureOpen() {
        guard app.buttons["inspector.toggle"].firstMatch.appears(within: 10) else { return }
        if !panel.exists {
            app.typeKey("i", modifierFlags: [.command, .option])
            XCTAssertTrue(panel.appears(within: 10), "the inspector opened")
        }
    }
}
