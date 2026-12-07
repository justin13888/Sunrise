import XCTest

/// `docs/08-features/keyboard.md` Rule 1, read off the real window: a toolbar
/// button's tooltip names its key after its title.
///
/// The tooltip is shown as macOS draws it — hover, then the tooltip element —
/// rather than taken from the view's source, because the claim is about what
/// a user hovering the icon is shown. What it says is not read here: macOS
/// exposes a help tag with no label, value or title, and no text inside it
/// (measured on #1353's first run). The words, the step and then its key, are
/// `Keymap.help`'s, pinned in `KeyHintTests`; this test pins that hovering
/// Undo shows them, and that the button is named after the step.
@MainActor
final class KeyboardHintUITests: SunriseUITestCase {
    func testTheUndoTooltipNamesItsKey() throws {
        createVault()
        capture("Renew passport")

        let undo = app.buttons["toolbar.undo"]
        XCTAssertTrue(undo.waitForExistence(timeout: 10), "the toolbar has an Undo button")
        XCTAssertTrue(
            waitUntil(timeout: 10) { undo.isEnabled },
            "the capture left something to undo"
        )
        XCTAssertTrue(
            undo.label.hasPrefix("Undo") && undo.label.contains("Renew passport"),
            "the button is named after the step it undoes: \(undo.label)"
        )
        undo.hover()

        // A tooltip is a help tag to the accessibility tree.
        let tip = app.helpTags.firstMatch
        XCTAssertTrue(tip.waitForExistence(timeout: 10), "hovering Undo shows its tooltip")
        XCTAssertGreaterThan(tip.frame.width, 0, "the tooltip is drawn")
    }
}
