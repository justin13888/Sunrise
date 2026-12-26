import XCTest

/// A list taller than the screen: the cursor stays in sight, and a key never
/// acts on a row that is not (`docs/08-features/keyboard.md` §Who has the
/// keyboard). Text at the largest size makes a few tasks a long list.
@MainActor
final class PadLongListUITests: PadKeyboardTestCase {
    override static var extraLaunchArguments: [String] {
        ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
    }

    func testTheListFollowsTheCursorAndNoKeyActsUnseen() throws {
        openVault()
        showInbox()
        let titles = (1...14).map { "Task \($0)" }
        for title in titles { capture(title, listedHere: false) }
        showInbox()
        // The cursor is on no row yet, so the first J takes the top one.
        let inspector = app.descendants(matching: .any)["taskEditor.title"].firstMatch
        XCTAssertTrue(pressing(until: { inspector.exists }, { app.typeKey("j", modifierFlags: []) }))
        for _ in titles { app.typeKey("k", modifierFlags: []) }
        let top = settled(titles)
        XCTAssertLessThan(top.count, titles.count, "the list is taller than the screen")

        // Down to the end: the list followed, so X completes a row in sight.
        for _ in titles { app.typeKey("j", modifierFlags: []) }
        let end = settled(titles)
        XCTAssertTrue(Set(end).isDisjoint(with: top), "the list scrolled to the cursor: \(top), then \(end)")
        let last = try XCTUnwrap(end.last)
        app.typeKey("x", modifierFlags: [])
        XCTAssertTrue(waitUntil(timeout: 10) { !visible(titles).contains(last) }, "X completed \(last)")

        // Scrolled away by hand, the cursor's row is out of sight. X brings it
        // back and completes nothing; the next X completes it.
        let cursor = try XCTUnwrap(settled(titles).last)
        let list = app.collectionViews["Inbox"]
        XCTAssertTrue(
            waitUntil(timeout: 30) {
                list.swipeDown(velocity: .fast)
                return visible(titles).first == top.first
            },
            "the list scrolled back to the top"
        )
        XCTAssertFalse(visible(titles).contains(cursor))
        app.typeKey("x", modifierFlags: [])
        XCTAssertTrue(waitUntil(timeout: 10) { visible(titles).contains(cursor) }, "X scrolled to \(cursor)")
        XCTAssertFalse(waitUntil(timeout: 3) { !visible(titles).contains(cursor) }, "and left it alone")
        app.typeKey("x", modifierFlags: [])
        XCTAssertTrue(waitUntil(timeout: 10) { !visible(titles).contains(cursor) }, "the next X completed it")
    }

    /// The titles on screen from the top down, once they stop moving.
    private func settled(_ titles: [String]) -> [String] {
        var before = visible(titles)
        _ = waitUntil(timeout: 10) {
            let now = visible(titles)
            defer { before = now }
            return now == before && !now.isEmpty
        }
        return before
    }

    /// The rows on screen with their middles in the window, from the top down.
    private func visible(_ titles: [String]) -> [String] {
        let window = app.windows.firstMatch.frame
        return app.cells.staticTexts.allElementsBoundByIndex
            .filter { titles.contains($0.label) }
            .filter { window.contains(CGPoint(x: $0.frame.midX, y: $0.frame.midY)) }
            .sorted { $0.frame.minY < $1.frame.minY }
            .map(\.label)
    }
}
