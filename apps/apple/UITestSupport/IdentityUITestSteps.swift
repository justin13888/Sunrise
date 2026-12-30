import XCTest

/// What the Mac's and the phone's suites do alike on the device list: the choice between
/// two account identities, and the removal of a device (ADR-0089). Settings is open.
extension SunriseUITestCase {
    /// Whether some text on screen has each of `parts` in it.
    func says(_ parts: String..., within timeout: TimeInterval = 10) -> Bool {
        let all = parts.map { NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", $0, $0) }
        let text = app.staticTexts.matching(NSCompoundPredicate(andPredicateWithSubpredicates: all))
        return text.firstMatch.appears(within: timeout)
    }

    /// The removed laptop is a step further away, its confirmation says why, and leaving
    /// things as they are changes nothing. The tablet is chosen after a confirmation that
    /// names it with its id. The choice then stays open to review.
    func chooseBetweenIdentities(reveal: (XCUIElement, String) -> Void) {
        XCTAssertTrue(says("More than one device renewed the list"), "Settings asks which device is yours")
        let anyway = app.buttons["identitySides.anyway"].firstMatch
        XCTAssertFalse(anyway.exists, "a removed device is not offered at once")
        let known = app.buttons["identitySides.doubted"].firstMatch
        reveal(known, "I Know This Device")
        activate(known, named: "I Know This Device")
        reveal(anyway, "Go with It Anyway")
        activate(anyway, named: "Go with It Anyway")
        XCTAssertTrue(
            says("Be sure that Old laptop (01d101d101d101d1) is yours", "You removed it"),
            "the confirmation says why to doubt it"
        )
        leaveConfirmation()

        let follow = app.buttons["identitySides.follow"].firstMatch
        reveal(follow, "This One Is Mine")
        activate(follow, named: "This One Is Mine")
        XCTAssertTrue(says("Tablet (7ab17ab17ab17ab1) can add"), "the confirmation names the device")
        let go = "Go with Tablet (7ab17ab17ab17ab1)"
        activate(answer(go), named: "the confirmation's button")
        XCTAssertTrue(says("now goes with Tablet"), "the report names it too")
        XCTAssertTrue(
            says("A recovery code made before this choice no longer works"),
            "and says that the code is dead"
        )
        XCTAssertFalse(follow.exists, "there is nothing left to answer")
        let review = app.buttons["identitySides.showAll"].firstMatch
        reveal(review, "Review the Choice")
        activate(review, named: "Review the Choice")
        XCTAssertTrue(follow.appears(within: 10), "the way back is there")
    }

    /// A button of the question on screen. A Mac shows it on the Touch Bar as well, where
    /// a test cannot press it.
    private func answer(_ label: String) -> XCUIElement {
        #if os(macOS)
        app.sheets.buttons[label].firstMatch
        #else
        app.buttons[label].firstMatch
        #endif
    }

    /// Answer the confirmation on screen with its cancelling button. iOS leaves that
    /// button out where it shows the question beside its control, and a tap beside it is it.
    private func leaveConfirmation() {
        let stay = answer("Leave as It Is")
        if stay.appears(within: 3) { return activate(stay, named: "Leave as It Is") }
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.8)).press(forDuration: 0.05)
    }

    /// With the question of a removal open: it says that the recovery code ends, and so
    /// does the report after it.
    func confirmTheRemovalThatEndsTheCode(reveal: (XCUIElement, String) -> Void) {
        XCTAssertTrue(says("also ends your recovery code"), "the question says that the code ends")
        activate(answer("I lost it"), named: "the reason in the question")
        XCTAssertTrue(
            says("Your old recovery code no longer opens this account", within: 30),
            "the report says that the code has ended"
        )
        reveal(app.buttons["Make a New Recovery Code"].firstMatch, "the report's way to a new code")
    }
}
