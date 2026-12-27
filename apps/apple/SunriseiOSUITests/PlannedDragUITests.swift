import XCTest

/// A block dragged across a second block moves the second out of its way,
/// and the drop lands as one undo step that names both (#344).
///
/// On the phone because `SunriseUITests` is `skipped: true` in the Mac
/// scheme, so a Mac-side test would be a test nothing runs (see
/// `BlockSheetUITests`).
///
/// What this can and cannot see. XCUITest's drag is one blocking call, so
/// nothing can be queried between the press and the release: the ghosts a
/// drag draws while it is in flight are not observable from here. What is
/// observable is what the drop committed, and the drop commits exactly the
/// diff the ghosts were drawn from (`CalendarModel.drop`), so the Undo item
/// naming "moved 2" is the displaced block's ghost made permanent. The
/// ghosts themselves, and that the committed positions equal them, are
/// asserted against a real vault in `PlannedDragTests`.
final class PlannedDragUITests: SunriseUITestCase {
    func testDraggingABlockOntoAnotherRipplesItAndUndoesInOneStep() {
        createVault()
        activate(app.tabBars.buttons["Calendar"], named: "the Calendar tab")
        XCTAssertTrue(
            app.segmentedControls["calendar-toolbar"].appears(within: 10),
            "the calendar is on screen before anything is dragged on it"
        )
        // Tomorrow, so neither block is in the past, which the planner holds
        // fixed and would never move out of the way. By label among the
        // toolbar's controls: the toolbar's `calendar-toolbar` identifier is
        // carried down onto every control in it, replacing any identifier the
        // button sets on itself.
        let next = app.buttons.matching(identifier: "calendar-toolbar")
            .matching(NSPredicate(format: "label == %@", "Next")).firstMatch
        activate(next, named: "the calendar's Next button")

        drawBlock("Standup", from: Self.firstTop, to: Self.firstBottom)
        drawBlock("Focus", from: Self.secondTop, to: Self.secondBottom)

        // Standup's middle, dragged down by the distance between the two
        // blocks' tops, so it lands on Focus. Held for less than the chip's
        // context menu takes to open: a press as long as `drawBlock`'s lifts
        // the chip into that menu instead, and the move never starts. Held at
        // all, so the scroll view's pan does not claim the drag first.
        let middle = (Self.firstTop + Self.firstBottom) / 2
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: Self.dragX, dy: middle))
        let to = app.coordinate(
            withNormalizedOffset: CGVector(dx: Self.dragX, dy: middle + Self.secondTop - Self.firstTop)
        )
        from.press(forDuration: 0.2, thenDragTo: to, withVelocity: .slow, thenHoldForDuration: 1.0)

        XCTAssertTrue(
            waitUntil(timeout: 10) { !self.app.descendants(matching: .any)["calendar-plan-summary"].exists },
            "the drop committed the plan and cleared it from the grid"
        )
        let undoMove = "Undo move ‘Standup’ (moved 2)"
        openOverflow()
        XCTAssertTrue(
            app.buttons[undoMove].appears(within: 10),
            "the drop is one undo step that moved Standup and Focus both"
        )
        activate(app.buttons[undoMove], named: "the Undo item")

        openOverflow()
        XCTAssertTrue(
            app.buttons["Undo create a block"].appears(within: 10),
            "one undo took the whole drop back, both blocks, to the step before it"
        )
    }

    /// Drag down the day column to draw a block, name it, and add it.
    private func drawBlock(_ title: String, from top: CGFloat, to bottom: CGFloat) {
        let start = app.coordinate(withNormalizedOffset: CGVector(dx: Self.dragX, dy: top))
        let end = app.coordinate(withNormalizedOffset: CGVector(dx: Self.dragX, dy: bottom))
        start.press(forDuration: 0.6, thenDragTo: end)

        let field = app.textFields["block-title"]
        enter(title, into: field, named: "the draft sheet's title field")
        activate(app.buttons["Add block"], named: "the draft sheet's Add block")
        // By the label's title rather than a static text of it: on iOS a
        // block is one element whose label is "title, time range, stream"
        // (`BlockChip.spokenLabel`), so its title is no element of its own.
        let block = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", "\(title), "))
            .firstMatch
        XCTAssertTrue(block.appears(within: 10), "\(title) reached the grid")
    }

    /// The overflow menu, from Browse, where the phone keeps Undo.
    ///
    /// The selection is checked before the menu is looked for, because the
    /// simulator can lose a tap (#1586). In CI run 52029719760 `backboardd`
    /// registered the test's touch device twice: one copy took the finger
    /// going down and the other took it lifting, so the app was sent a touch
    /// that was cancelled 0.19 s later, not a tap. The bar slid to Browse with
    /// the finger and back again, and nothing in the app had moved it. The tap
    /// is not made again, so an app that undoes a selection fails here too.
    private func openOverflow() {
        let browse = app.tabBars.buttons["Browse"]
        activate(browse, named: "the Browse tab")
        XCTAssertTrue(
            waitUntil(timeout: 10) { browse.isSelected },
            "Browse is the selected tab after a tap on it. If the bar moved to Browse and back, look "
                + "in the simulator's log for \"digitizer did disappear\" with a contact still "
                + "touching: the simulator cancelled the tap"
        )
        activate(app.buttons["more"], named: "Browse's More menu")
    }

    private static let dragX: CGFloat = 0.6
    private static let firstTop: CGFloat = 0.40
    private static let firstBottom: CGFloat = 0.47
    private static let secondTop: CGFloat = 0.52
    private static let secondBottom: CGFloat = 0.59
}
