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

    /// Each side of another device is a step further away, and none is offered as the safe
    /// one. The confirmation says what is known of the device, and leaving things as they
    /// are changes nothing. The tablet is chosen after a confirmation that names it with its
    /// id. The choice then stays open to review.
    func chooseBetweenIdentities(reveal: (XCUIElement, String) -> Void) {
        XCTAssertTrue(says("More than one device renewed the list"), "Settings asks")
        let follow = app.buttons["identitySides.follow"].firstMatch
        XCTAssertFalse(follow.exists, "no other device is offered at once")
        takeUp("Old laptop (01d101d101d101d1)", reveal: reveal)
        XCTAssertTrue(
            says("Be sure that you still have Old laptop (01d101d101d101d1)", "You removed it"),
            "the confirmation says what is known of it"
        )
        leaveConfirmation()

        takeUp("Tablet (7ab17ab17ab17ab1)", reveal: reveal)
        XCTAssertTrue(says("Tablet (7ab17ab17ab17ab1) can add"), "the confirmation names the device")
        let go = "Go with Tablet (7ab17ab17ab17ab1)"
        activate(answer(go), named: "the confirmation's button")
        XCTAssertTrue(says("now goes with Tablet"), "the report names it too")
        XCTAssertTrue(
            says("A recovery code made before this choice no longer works"),
            "and says that the code is dead"
        )
        XCTAssertFalse(follow.exists, "there is nothing left to answer")
        let review = app.buttons["identitySides.showAll"]
        reveal(review, "Review the Choice")
        activate(review, named: "Review the Choice")
        let back = side("have", "Old laptop (01d101d101d101d1)")
        XCTAssertTrue(back.appears(within: 10), "the way back is there")
    }

    /// The tablet's list changes while the question about it is open. The first answer does
    /// nothing, and the list says so. The second is taken, though the list changed again.
    func chooseASideThatChanges(reveal: (XCUIElement, String) -> Void) {
        let tablet = "Tablet (7ab17ab17ab17ab1)"
        let again = "changed while you were reading. This is how it is now."
        takeUp(tablet, reveal: reveal)
        XCTAssertTrue(says("\(tablet) can add"), "the question is put")
        XCTAssertFalse(says(again, within: 1), "for the first time")
        activate(answer("Go with \(tablet)"), named: "the confirmation's button")
        XCTAssertTrue(says("Nothing was changed yet", tablet), "the list says that nothing was done")
        XCTAssertFalse(says("now goes with Tablet", within: 1), "and nothing was")

        let follow = side("follow", tablet)
        reveal(follow, "the same button")
        activate(follow, named: "the same button")
        XCTAssertTrue(says(again, "It removed Phone 1"), "the question is put again, of what is new")
        activate(answer("Go with \(tablet)"), named: "the second confirmation's button")
        XCTAssertTrue(says("now goes with Tablet"), "the second answer is taken")
    }

    /// The button `id` of the side that `name` made, by what a screen reader says of it.
    private func side(_ id: String, _ name: String) -> XCUIElement {
        let named = NSPredicate(format: "identifier == %@ AND label ENDSWITH %@", "identitySides.\(id)", name)
        return app.buttons.matching(named).element(boundBy: 0)
    }

    /// Say that the person still has and trusts `name`, and ask to go with it.
    private func takeUp(_ name: String, reveal: (XCUIElement, String) -> Void) {
        for id in ["have", "follow"] {
            let button = side(id, name)
            reveal(button, "\(id): \(name)")
            activate(button, named: "\(id): \(name)")
        }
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
        let newCode = app.buttons.matching(identifier: "Make a New Recovery Code").element(boundBy: 0)
        reveal(newCode, "the report's way to a new code")
    }
}
