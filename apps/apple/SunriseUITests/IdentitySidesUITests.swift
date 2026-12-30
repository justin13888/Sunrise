import XCTest

/// The choice between two account identities, through the Mac's Settings (ADR-0089).
@MainActor
final class IdentitySidesUITests: SunriseUITestCase {
    func testAnAccountIdentityIsChosenAndNoOtherDeviceIsTheSafeAnswer() {
        relaunch(adding: ["-sunrise-ui-test-identity-sides"])
        createVault()
        activate(app.buttons["Settings"].firstMatch, named: "the toolbar's Settings button", timeout: 20)
        chooseBetweenIdentities(reveal: reveal)
    }

    func testASideThatChangesBeforeTheAnswerIsAskedAboutOnceMore() {
        relaunch(adding: ["-sunrise-ui-test-identity-sides", "-sunrise-ui-test-identity-side-changes"])
        createVault()
        activate(app.buttons["Settings"].firstMatch, named: "the toolbar's Settings button", timeout: 20)
        chooseASideThatChanges(reveal: reveal)
    }
}

extension SunriseUITestCase {
    /// Settings is a sheet taller than its window: scroll until all of `element` is
    /// inside the form. By frame, because a row under the sheet's footer still reports
    /// itself hittable.
    func reveal(_ element: XCUIElement, _ name: String) {
        XCTAssertTrue(element.appears(within: 10), "\(name) is in Settings")
        let form = app.sheets.firstMatch.scrollViews.firstMatch
        for _ in 0 ..< 20 where element.frame.maxY > form.frame.maxY - 20 {
            form.scroll(byDeltaX: 0, deltaY: -120)
        }
    }
}
