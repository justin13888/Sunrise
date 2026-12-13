import XCTest

/// An undated task is pinned above Today's rows in the Unplanned section,
/// its heading folds it away and back, and Browse's Unplanned row opens the
/// whole list (#1386).
///
/// The task is captured into the Inbox: Today dates what is typed into its
/// own bar, so a line captured there is never unplanned.
final class UnplannedUITests: SunriseUITestCase {
    func testAnUndatedTaskIsPinnedAboveTodayFoldsAwayAndIsListedFromBrowse() {
        createVault()
        openBrowseRow("sidebar.inbox", named: "the Inbox row in Browse")
        XCTAssertTrue(
            app.textFields["capture.field"].appears(within: 10),
            "the Inbox's capture bar is on screen"
        )
        capture("Someday")
        dismissKeyboard()

        activate(app.tabBars.buttons["Today"], named: "the Today tab")
        let header = app.buttons["unplanned-header"].firstMatch
        XCTAssertTrue(header.appears(within: 10), "Today pins the Unplanned section")
        XCTAssertTrue(app.staticTexts["Someday"].appears(within: 10), "the undated task is listed in it")

        activate(header, named: "the Unplanned heading, to fold it")
        XCTAssertTrue(
            waitUntil(timeout: 10) { !self.app.staticTexts["Someday"].exists },
            "folded, the section hides its rows"
        )
        XCTAssertTrue(header.exists, "and keeps its heading")

        activate(header, named: "the Unplanned heading, to unfold it")
        XCTAssertTrue(app.staticTexts["Someday"].appears(within: 10), "unfolded, the row is back")

        openBrowseRow("sidebar.unplanned", named: "the Unplanned row in Browse")
        XCTAssertTrue(app.staticTexts["Someday"].appears(within: 10), "the Unplanned list holds the task")
    }

    private func openBrowseRow(_ identifier: String, named name: String) {
        let browse = app.tabBars.buttons["Browse"]
        activate(browse, named: "the Browse tab")
        // The cell, not the identifier's own element (`TabShellUITests`).
        let row = app.cells.containing(.staticText, identifier: identifier).firstMatch
        // A list pushed earlier may still be on Browse's stack; the tab
        // tapped again goes back to its root.
        if !row.appears(within: 3) {
            activate(browse, named: "the Browse tab, back to its root")
        }
        activate(row, named: name)
    }
}
