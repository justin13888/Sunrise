import XCTest

/// `activate` taps again when the simulator cancelled its tap, which it learns
/// from `UITestTouchWatch`. A cancel cannot be made to happen, but the watch is
/// told of a touch that lifts the same way.
@MainActor
final class TouchWatchUITests: SunriseUITestCase {
    /// A button's own recognizer acts as the finger goes down, and would stop
    /// any other that lets itself be stopped.
    func testATapOnAButtonIsTold() throws {
        let create = app.buttons["onboarding.create"]
        XCTAssertTrue(create.waitForExistence(timeout: 20), "first run is on screen")
        activate(create, named: "the button that creates a vault")
        XCTAssertTrue(waitUntil(timeout: 5) { !self.touches.isEmpty }, "the watch was told of the tap")
        let add = app.buttons["capture.add"]
        enter("Renew passport", into: app.textFields["capture.field"], named: "the capture field")
        XCTAssertTrue(waitUntil(timeout: 10) { add.isEnabled }, "Add can be pressed")
        let before = touches.count
        add.tap()
        XCTAssertTrue(waitUntil(timeout: 5) { self.touches.count > before }, "and of the one on Add")
    }
}
