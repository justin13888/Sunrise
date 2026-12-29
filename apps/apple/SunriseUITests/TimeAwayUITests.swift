import XCTest

/// Time away from start to end on the Mac (#1603): the palette starts it, the
/// toolbar shows it, Today folds what it does not keep, and the mark's sheet
/// ends it into the summary.
@MainActor
final class TimeAwayUITests: SunriseUITestCase {
    private func any(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any)[identifier].firstMatch
    }

    func testItIsStartedSeenAndEnded() throws {
        createVault()
        activate(app.buttons["sidebar.stream.new"], named: "the Streams header's + button")
        enter("Trip", into: app.textFields["stream.name"], named: "the stream's name field")
        activate(app.buttons["Create"], named: "the sheet's Create button")
        capture("Slides")

        app.typeKey("p", modifierFlags: [.command, .shift])
        app.typeText("start time away")
        app.typeKey(.return, modifierFlags: [])
        enter("Tokyo", into: app.textFields["time-away.name"], named: "the name field")
        let streams = app.disclosureTriangles["time-away.streams"].firstMatch
        XCTAssertTrue(streams.appears(within: 10), "the sheet offers the streams to keep")
        // The triangle itself, which is drawn this far into the row's frame.
        streams.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0.5))
            .withOffset(CGVector(dx: 24, dy: 0))
            .click()
        // A switch in a form is named by the text beside it, so by its place:
        // after "Ends by itself" come the streams', the Inbox first.
        let trip = app.sheets.switches.element(boundBy: 2)
        activate(trip, named: "Trip's switch")
        XCTAssertTrue(waitUntil(timeout: 5) { "\(trip.value ?? "")" == "1" }, "Trip is kept in view")
        activate(app.buttons["time-away.save"].firstMatch, named: "Start")

        let mark = any("time-away.mark")
        XCTAssertTrue(mark.appears(within: 10), "the toolbar shows it")
        XCTAssertEqual(mark.label, "Time away: Tokyo", "and it is read out whole")
        let paused = any("paused-section")
        XCTAssertTrue(paused.appears(within: 10), "Today groups what it does not keep")
        XCTAssertFalse(app.staticTexts["Slides"].exists, "folded")
        activate(paused, named: "the group's heading")
        XCTAssertTrue(app.staticTexts["Slides"].appears(within: 10), "and one click away")

        activate(mark, named: "the toolbar's mark")
        activate(any("time-away.end"), named: "End time away")
        XCTAssertTrue(
            app.staticTexts["While you were away"].appears(within: 10), "ending it says what happened"
        )
        activate(app.buttons["time-away.summary.done"].firstMatch, named: "Done")
        XCTAssertTrue(waitUntil(timeout: 10) { !mark.exists && !paused.exists }, "all of it is gone")
        XCTAssertTrue(app.staticTexts["Slides"].appears(within: 10), "and the task is back in Today")
    }
}
