import XCTest

/// On a phone, a tapped task row pushes the task's own page (#1382): one tap,
/// no sheet, and an edit made there is in the list when the page is popped,
/// with no Save button. The iPad's inspector is the Mac's, which the macOS
/// `TaskInspectorUITests` drives.
@MainActor
final class TaskDetailPageUITests: SunriseUITestCase {
    func testATapPushesTheTaskPageAndItsEditsAreSaved() throws {
        createVault()
        capture("Renew passport")
        dismissKeyboard()

        activate(app.staticTexts["Renew passport"], named: "the Renew passport row")
        let title = app.textFields["taskEditor.title"]
        XCTAssertTrue(title.appears(within: 10), "one tap pushed the task's page")
        XCTAssertTrue(app.navigationBars["Task"].exists, "as a page on the stack, not a sheet")
        XCTAssertFalse(app.buttons["Save"].exists, "there is no Save button")

        activate(title, named: "the page's title field")
        title.typeText(" today")
        activate(app.navigationBars["Task"].buttons.firstMatch, named: "the page's back button")

        // Wherever the tap left the caret, the word is in the title now.
        let edited = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'today'")).firstMatch
        XCTAssertTrue(edited.appears(within: 10), "the list shows the edited title")
    }
}
