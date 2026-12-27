import XCTest

/// The task page on a phone sets what #1479 added: a target apart from the
/// deadline, a rule about when, and a task to wait on, each saved with no Save
/// button and shown on the row.
@MainActor
final class TaskEditorRulesUITests: SunriseUITestCase {
    func testATargetARuleAndABlockerAreSetFromTheTaskPage() throws {
        createVault()
        capture("Buy paint")
        capture("Paint the fence")
        dismissKeyboard()

        activate(app.staticTexts["Paint the fence"], named: "the Paint the fence row")
        XCTAssertTrue(app.textFields["taskEditor.title"].appears(within: 10), "the task's page")
        shot("40-task-page")

        activate(reveal(app.switches["taskEditor.hasTarget"].switches.firstMatch), named: "the Target switch")
        activate(
            reveal(app.switches["taskEditor.targetTime"].switches.firstMatch),
            named: "the time switch"
        )
        shot("41-task-page-target")

        activate(reveal(app.buttons["taskEditor.blockers.add"]), named: "Wait on a Task")
        let choice = app.buttons["Buy paint"].firstMatch
        XCTAssertTrue(choice.appears(within: 10), "the picker lists the other task")
        shot("42-blocker-picker")
        activate(choice, named: "Buy paint in the picker")
        XCTAssertTrue(app.buttons["Stop waiting on Buy paint"].appears(within: 10), "it is listed")

        activate(reveal(app.buttons["constraints.add"]), named: "Add a Rule")
        activate(app.buttons["Days of the Week"], named: "Days of the Week in the menu")
        let rule = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS[c] 'weekdays'")).firstMatch
        XCTAssertTrue(rule.appears(within: 10), "the rule says what it means")
        // The task is planned for today, so on a weekend "weekdays" is held,
        // not saved, until it allows today too.
        for day in ["Saturday", "Sunday"] {
            activate(reveal(app.buttons[day]), named: "\(day) in the rule")
        }
        app.swipeUp()
        shot("43-task-page-rule")

        activate(app.navigationBars["Task"].buttons.firstMatch, named: "the page's back button")
        let row = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'aim for'")).firstMatch
        // The target is 5 PM today. Later than that the task is late, and
        // Today keeps its late section folded. The heading takes a tap on its
        // words, not on the empty middle of its row.
        let late = app.staticTexts["Late"]
        if !row.appears(within: 5), late.exists { activate(late, named: "the Late section") }
        XCTAssertTrue(row.appears(within: 10), "the row shows the target, and not as a deadline")
        shot("44-inbox-row")
    }

    /// `element`, scrolled to: a form builds its rows as they come on screen.
    private func reveal(_ element: XCUIElement) -> XCUIElement {
        for _ in 0..<6 where !(element.exists && element.isHittable) { app.swipeUp() }
        return element
    }
}
