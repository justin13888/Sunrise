import XCTest

/// Time away from start to end on the phone (#1603): More starts it, the bar
/// across the top shows it, Today folds what it does not keep, and the bar's
/// sheet ends it into the summary.
final class TimeAwayUITests: SunriseUITestCase {
    func testItIsStartedSeenAndEnded() {
        createVault()
        activate(app.tabBars.buttons["Browse"], named: "the Browse tab")
        activate(app.buttons["sidebar.add"], named: "Browse's Add menu")
        activate(app.buttons["New stream"], named: "New stream")
        enter("Trip", into: app.textFields["stream.name"], named: "the stream's name field")
        activate(app.buttons["Create"], named: "the sheet's Create button")

        activate(app.tabBars.buttons["Today"], named: "the Today tab")
        capture("Slides")
        dismissKeyboard()

        activate(app.tabBars.buttons["Browse"], named: "the Browse tab")
        activate(app.buttons["more"], named: "Browse's More menu")
        activate(app.buttons["Start Time Away…"], named: "Start Time Away")
        enter("Tokyo", into: app.textFields["time-away.name"], named: "the name field")
        app.typeText("\n")
        let streams = app.descendants(matching: .any)["time-away.streams"].firstMatch
        activate(streams, named: "the streams to keep")
        let trip = app.switches["Trip"].firstMatch
        XCTAssertTrue(trip.appears(within: 10), "each stream has a switch")
        trip.switches.firstMatch.tap()
        XCTAssertTrue(waitUntil(timeout: 5) { trip.value as? String == "1" }, "Trip is kept in view")
        activate(app.buttons["time-away.save"], named: "Start")

        let mark = app.buttons["time-away.mark"]
        XCTAssertTrue(mark.appears(within: 10), "the bar shows it")
        XCTAssertEqual(mark.label, "Time away: Tokyo")
        assertCoversNothing(mark)
        XCTAssertTrue(app.buttons["more"].isHittable, "Browse's own buttons are still there to press")

        activate(app.tabBars.buttons["Today"], named: "the Today tab")
        let paused = app.buttons["paused-section"].firstMatch
        XCTAssertTrue(paused.appears(within: 10), "Today groups what it does not keep")
        XCTAssertFalse(app.staticTexts["Slides"].exists, "folded")
        assertCoversNothing(mark)
        // Far from its words, which is where a thumb lands.
        paused.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)).tap()
        XCTAssertTrue(app.staticTexts["Slides"].appears(within: 10), "and one tap away")

        activate(mark, named: "the bar")
        activate(app.buttons["time-away.end"], named: "End time away")
        XCTAssertTrue(
            app.navigationBars["While you were away"].appears(within: 10), "ending it says what happened"
        )
        activate(app.buttons["time-away.summary.done"], named: "Done")
        XCTAssertTrue(waitUntil(timeout: 10) { !mark.exists && !paused.exists }, "all of it is gone")
        XCTAssertTrue(app.staticTexts["Slides"].appears(within: 10), "and the task is back in Today")
    }

    /// At the largest text size every control is still there to press, and
    /// neither the sheet, the bar nor the summary cuts its words off.
    func testItHoldsAtTheLargestTextSize() throws {
        try startAtTheLargestTextSize("Tokyo") { try self.audit("the sheet") }
        let mark = app.buttons["time-away.mark"]
        activate(app.tabBars.buttons["Today"], named: "the Today tab")
        try audit("the bar")
        activate(mark, named: "the bar")
        let end = app.buttons["time-away.end"]
        XCTAssertTrue(end.appears(within: 10), "the sheet offers the end first")
        try audit("the sheet of one that runs")
        activate(end, named: "End time away")
        XCTAssertTrue(app.buttons["time-away.summary.done"].appears(within: 10), "the summary opened")
        try audit("the summary")
        activate(app.buttons["time-away.summary.done"], named: "Done")
        XCTAssertTrue(waitUntil(timeout: 10) { !mark.exists }, "the bar is gone")
    }

    /// Plan My Day says what it leaves out in full, however long the name: at
    /// this size it is taller than the phone, and the button under it and the
    /// plan are a scroll away.
    func testThePlanHoldsALongNameAtTheLargestTextSize() throws {
        try startAtTheLargestTextSize(
            "Walking the old post road from Kyoto to Tokyo "
                + "with my sister and her two children in the last weeks of autumn"
        )
        activate(app.tabBars.buttons["Browse"], named: "the Browse tab")
        activate(app.buttons["more"], named: "Browse's More menu")
        reach(app.buttons["Morning"])
        activate(app.buttons["Morning"], named: "Morning")
        XCTAssertTrue(app.navigationBars["Morning"].appears(within: 10), "the morning's screen opened")
        activate(app.buttons["brief.plan-my-day"].firstMatch, named: "Plan My Day")
        XCTAssertTrue(app.navigationBars["Plan My Day"].appears(within: 20), "the plan opened")
        try audit("the plan")

        let takeIn = app.buttons["plan-day.paused"]
        reach(takeIn)
        picture("the plan's button")
        activate(takeIn, named: "Plan Them Too")
        XCTAssertTrue(waitUntil(timeout: 10) { takeIn.label == "Leave Them Out" }, "and plans it when asked")
        let slides = app.staticTexts["Slides"].firstMatch
        reach(slides)
        XCTAssertTrue(slides.exists && slides.isHittable, "the plan itself can be reached")
        activate(app.buttons["Cancel"], named: "Cancel")
    }

    /// At the largest text size, start time away that keeps Trip in view and so
    /// sets Slides, in no stream, aside. `opened` runs on the empty sheet.
    private func startAtTheLargestTextSize(_ name: String, opened: () throws -> Void = {}) rethrows {
        relaunch(adding: ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
        // Onboarding scrolls at this size, and Create is below the fold.
        XCTAssertTrue(app.buttons["onboarding.create"].appears(within: 20), "the app opened on first run")
        reach(app.buttons["onboarding.create"])
        createVault()
        capture("Slides")
        dismissKeyboard()

        activate(app.tabBars.buttons["Browse"], named: "the Browse tab")
        activate(app.buttons["sidebar.add"], named: "Browse's Add menu")
        activate(app.buttons["New stream"], named: "New stream")
        enter("Trip", into: app.textFields["stream.name"], named: "the stream's name field")
        reach(app.buttons["Create"])
        activate(app.buttons["Create"], named: "the sheet's Create button")
        activate(app.buttons["more"], named: "Browse's More menu")
        let start = app.buttons["Start Time Away…"]
        // The menu scrolls at this size, and builds a row as it comes near.
        XCTAssertTrue(app.buttons["Morning"].appears(within: 10), "the menu opened")
        reach(start)
        activate(start, named: "Start Time Away")
        XCTAssertTrue(app.textFields["time-away.name"].appears(within: 10), "the sheet opened")
        try opened()
        enter(name, into: app.textFields["time-away.name"], named: "the name field")
        app.typeText("\n")
        let streams = app.descendants(matching: .any)["time-away.streams"].firstMatch
        activate(streams, named: "the streams to keep")
        let trip = app.switches["Trip"].firstMatch
        reach(trip)
        trip.switches.firstMatch.tap()
        activate(app.buttons["time-away.save"], named: "Start")
        XCTAssertTrue(app.buttons["time-away.mark"].appears(within: 10), "the bar shows it")
    }

    /// Browse's More menu is taller than a small phone, so what is below the
    /// fold has to be chosen: never Undo or Settings, and nothing out of reach,
    /// with time away running and without.
    func testTheMoreMenuKeepsUndoAndSettingsAboveTheFold() {
        createVault()
        checkTheMoreMenu(timeAway: "Start Time Away…")
        activate(app.buttons["more"], named: "Browse's More menu")
        reach(app.buttons["Start Time Away…"])
        activate(app.buttons["Start Time Away…"], named: "Start Time Away")
        enter("Tokyo", into: app.textFields["time-away.name"], named: "the name field")
        activate(app.buttons["time-away.save"], named: "Start")
        XCTAssertTrue(app.buttons["time-away.mark"].appears(within: 10), "the bar shows it")
        checkTheMoreMenu(timeAway: "Time away")
        activate(app.buttons["more"], named: "Browse's More menu")
        reach(app.buttons["Time away"])
        activate(app.buttons["Time away"], named: "Time away")
        for row in ["Change Time Away…", "End Time Away", "Start Time Away…"] {
            XCTAssertTrue(app.buttons[row].appears(within: 10), "\(row) is one level down")
        }
    }

    func testTheMoreMenuKeepsUndoAndSettingsAboveTheFoldAtTheLargestTextSize() {
        relaunch(adding: ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
        XCTAssertTrue(app.buttons["onboarding.create"].appears(within: 20), "the app opened on first run")
        reach(app.buttons["onboarding.create"])
        createVault()
        checkTheMoreMenu(timeAway: "Start Time Away…")
    }

    /// Open the menu, look at what shows before anything is scrolled, reach
    /// every row from the top down, and close it.
    private func checkTheMoreMenu(timeAway: String) {
        activate(app.tabBars.buttons["Browse"], named: "the Browse tab")
        activate(app.buttons["more"], named: "Browse's More menu")
        let undo = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Undo'")).firstMatch
        XCTAssertTrue(undo.appears(within: 10), "the menu opened")
        picture("the menu")
        for (row, name) in [(undo, "Undo"), (app.buttons["Settings"], "Settings")] {
            XCTAssertTrue(waitUntil(timeout: 5) { row.isHittable }, "\(name) shows without scrolling")
        }
        for name in [
            "Morning", "Evening", "Triage", "Here Now", "Routines", "Review", timeAway,
            "Import calendar…", "Export calendar"
        ] {
            let row = app.buttons[name].firstMatch
            reach(row)
            XCTAssertTrue(row.exists && row.isHittable, "\(name) can be reached")
        }
        picture("the menu's end")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.97, dy: 0.6)).tap()
        XCTAssertTrue(waitUntil(timeout: 10) { !app.buttons["Export calendar"].exists }, "the menu closed")
    }

    /// The bar is beside what the screen shows, and not over any of it.
    private func assertCoversNothing(_ mark: XCUIElement) {
        picture("beside the bar")
        for (name, bar) in [("navigation", app.navigationBars), ("tab", app.tabBars)] {
            let frame = bar.firstMatch.frame
            XCTAssertFalse(mark.frame.intersects(frame), "over the \(name) bar: \(mark.frame), \(frame)")
        }
    }

    /// Scroll until `element` can be pressed: at this size most of a sheet or a
    /// menu is below the fold, and some of it is not built before it is near.
    /// The drag stays in the upper half: `swipeUp` starts on the keyboard when
    /// there is one, and moves nothing.
    private func reach(_ element: XCUIElement) {
        let low = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.55))
        let high = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.25))
        for _ in 0..<12 where !(element.exists && element.isHittable) {
            low.press(forDuration: 0.05, thenDragTo: high)
        }
    }

    private func picture(_ screen: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = screen
        picture.lifetime = .keepAlways
        add(picture)
    }

    /// In two parts, since XCTest stops one after about 15 s. The first audit
    /// after a launch takes some seconds more than the same one later, and the
    /// clipped text nearly all the rest: on CI the sheet took 13 to 15 s in one.
    private func audit(_ screen: String) throws {
        picture(screen)
        let quick: XCUIAccessibilityAuditType = [.sufficientElementDescription, .hitRegion]
        for types in [quick, .textClipped] {
            try onceMoreIfTheAuditTimedOut {
                try app.performAccessibilityAudit(for: types) { issue in
                    XCTFail("\(screen): \(issue.compactDescription) \(issue.element?.debugDescription ?? "")")
                    return true
                }
            }
        }
    }
}
