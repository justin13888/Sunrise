import XCTest

/// A photo picked in the system's picker ends up on the task (#1489), and the
/// task's row says that it has a file.
///
/// Only a running app can show this: `PhotosPickerItem` cannot be made in a
/// unit test, and the picker is another process. Every simulator comes with
/// a few photos. The page gives its own identifier to all that is on it, so
/// its controls are found by their labels.
@MainActor
final class AttachPhotosUITests: SunriseUITestCase {
    func testAPickedPhotoIsAttachedAndMarksTheRow() throws {
        createVault()
        capture("Renew passport")
        dismissKeyboard()
        activate(app.staticTexts["Renew passport"], named: "the Renew passport row")
        activate(app.segmentedControls.buttons["Attachments"], named: "the page's Attachments pane")

        XCTAssertTrue(
            app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Photos keep their location'"))
                .firstMatch.appears(within: 10),
            "the page says that a photo's location goes along"
        )
        activate(app.buttons["Attach…"].firstMatch, named: "the Attach menu")
        XCTAssertTrue(app.buttons["Choose Files…"].appears(within: 10), "the menu offers files too")
        activate(app.buttons["Choose Photos…"], named: "Choose Photos in the menu")

        // The picker is another process, whose elements can be seen but report
        // that they cannot be hit, so they are pressed by where they are.
        let photo = app.images.matching(NSPredicate(format: "label BEGINSWITH 'Photo, '")).firstMatch
        XCTAssertTrue(photo.appears(within: 60), "the picker shows the library")
        press(photo)
        // It is called Done until something is picked.
        let add = app.buttons.matching(NSPredicate(format: "label IN {'Add', 'Done'}")).firstMatch
        XCTAssertTrue(waitUntil(timeout: 10) { add.exists && add.isEnabled }, "a photo is picked")
        press(add)

        XCTAssertTrue(
            app.buttons["Open in…"].firstMatch.appears(within: 60),
            "the photo is in the list, on this device"
        )
        activate(app.navigationBars["Task"].buttons.firstMatch, named: "the page's back button")
        let row = app.descendants(matching: .any).matching(
            NSPredicate(format: "label CONTAINS '1 attachment' OR value CONTAINS '1 attachment'")
        ).firstMatch
        XCTAssertTrue(row.appears(within: 10), "the row says it has a file")
    }

    private func press(_ element: XCUIElement) {
        element.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
    }
}
