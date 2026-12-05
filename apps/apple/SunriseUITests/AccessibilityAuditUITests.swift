import XCTest

/// `docs/10-cross-cutting/accessibility.md`, read off the real window by the
/// system's own auditor (#353).
///
/// Each test reaches one of the main screens the way a user does and runs
/// `performAccessibilityAudit()` over it: missing names, clipped text,
/// contrast, hit regions, traits and the rest of what the auditor checks.
/// What the auditor cannot judge — whether VoiceOver's reading order makes
/// sense, whether a keyboard-only walk finishes a flow — is the manual pass in
/// `qa/a11y-checklist-template.md`.
///
/// A screen fails with every issue it has, not only the first, so one run
/// lists the whole of a screen's debt. Like the rest of this target it is
/// compiled on every `mise run macos-app` and run by `mise run macos-uitest`.
@MainActor
final class AccessibilityAuditUITests: SunriseUITestCase {
    // MARK: - Before a vault

    func testOnboardingPassesTheAudit() throws {
        XCTAssertTrue(
            app.buttons["onboarding.create"].appears(within: 20),
            "the app opened on first run"
        )
        try audit("Onboarding")
    }

    func testPairingPassesTheAudit() throws {
        activate(app.buttons["onboarding.pair"], named: "onboarding's Pair button", timeout: 20)
        XCTAssertTrue(
            app.buttons["pairing.cancel"].appears(within: 10),
            "the pairing sheet opened"
        )
        try audit("Pairing")
    }

    // MARK: - The window

    func testTodayPassesTheAudit() throws {
        createVault()
        capture("Renew passport")
        try audit("Today")
    }

    func testInboxPassesTheAudit() throws {
        createVault()
        open("inbox")
        try audit("Inbox")
    }

    func testSearchPassesTheAudit() throws {
        createVault()
        open("search")
        XCTAssertTrue(app.textFields["search.field"].appears(within: 10), "Search has its field")
        try audit("Search")
    }

    func testCalendarPassesTheAudit() throws {
        createVault()
        open("calendar")
        XCTAssertTrue(
            app.descendants(matching: .any)["calendar-toolbar"].firstMatch.appears(within: 10),
            "the calendar drew its toolbar"
        )
        try audit("Calendar")
    }

    func testFocusPassesTheAudit() throws {
        createVault()
        open("focus")
        try audit("Focus")
    }

    func testAStreamPassesTheAudit() throws {
        createVault()
        activate(app.buttons["sidebar.stream.new"], named: "the Streams header's + button")
        let name = app.textFields["stream.name"]
        activate(name, named: "the new stream sheet's name field")
        name.typeText("Travel")
        activate(app.buttons["Create"], named: "the new stream sheet's Create button")
        open("stream.travel")
        try audit("A stream")
    }

    func testTheTaskEditorPassesTheAudit() throws {
        createVault()
        capture("Renew passport")
        let row = taskRow("Renew passport")
        XCTAssertTrue(row.appears(within: 10), "the captured row is on screen")
        row.doubleClick()
        XCTAssertTrue(app.sheets.firstMatch.appears(within: 10), "double-clicking the row opened the editor")
        try audit("Task editor")
    }

    func testSettingsPassesTheAudit() throws {
        createVault()
        activate(app.buttons["Settings"].firstMatch, named: "the toolbar's Settings button")
        XCTAssertTrue(app.sheets.firstMatch.appears(within: 10), "Settings opened as a sheet")
        try audit("Settings")
    }

    // MARK: - Names VoiceOver reads

    /// A task row is one element VoiceOver reads by the task's title, with
    /// its state and chips as the value (#1352). Its completion circle is
    /// folded into it, so there is no separate unnamed button to land on.
    ///
    /// XCUITest has no query for an element's custom actions, so Complete,
    /// Defer, Schedule and Move are pinned in `TaskRowAccessibilityTests`,
    /// and each runs its context-menu entry's handler.
    func testATaskRowIsOneElementNamedByItsTitle() throws {
        createVault()
        capture("Renew passport")

        let row = taskRow("Renew passport")
        XCTAssertTrue(row.appears(within: 10), "the row is one element named by the task's title")
        XCTAssertFalse(
            app.buttons["Complete “Renew passport”"].exists,
            "the completion button is folded into the row, which completes through its action"
        )
        try audit("Today with a task")
    }

    /// The window's icon-only toolbar buttons and every fixed sidebar row
    /// carry a name, the spec's "every interactive element has an accessible
    /// name" checked where it is easiest to lose: a `systemImage` with no
    /// title beside it.
    func testTheToolbarAndSidebarAreNamed() throws {
        createVault()

        for name in ["Settings", "Here Now", "Triage"] {
            XCTAssertTrue(
                app.buttons[name].firstMatch.appears(within: 10),
                "the toolbar has a button VoiceOver reads as \(name)"
            )
        }
        for name in ["inbox", "search", "calendar", "focus", "routines", "review"] {
            let row = app.descendants(matching: .any)["sidebar.\(name)"].firstMatch
            XCTAssertTrue(row.appears(within: 10), "the sidebar has a \(name) row")
            XCTAssertFalse(row.label.isEmpty, "the sidebar's \(name) row has a name")
        }
    }

    /// A calendar block reads its title, its time range and its stream, and
    /// the grid with a block on it passes the audit too. The block is the
    /// harness's weekly series (`-sunrise-ui-test-weekly-block`): "Studio
    /// hours", 04:00 to 05:00 on the wall clock, today.
    ///
    /// XCUITest has no query for an element's custom actions, so the move
    /// and resize actions are pinned in `BlockChipAccessibilityTests`, and
    /// what they do is the planning keys' path `PlannedDragTests` covers.
    func testACalendarBlockReadsTitleTimeAndStream() throws {
        relaunch(adding: ["-sunrise-ui-test-weekly-block"])
        createVault()
        open("calendar")
        let chip = app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier == 'calendar-block' AND label BEGINSWITH 'Studio hours, '")
        ).firstMatch
        XCTAssertTrue(chip.appears(within: 15), "the block is one element named by its title first")
        XCTAssertTrue(chip.label.contains("4:00"), "the label says when the block runs: \(chip.label)")
        XCTAssertEqual(
            chip.label.components(separatedBy: ", ").count,
            3,
            "the label is title, time range and stream: \(chip.label)"
        )
        try audit("Calendar with a block")
    }

    // MARK: - Helpers

    /// A task row in the list, found as the one element it is: identified as
    /// a row and labelled with the task's title alone.
    private func taskRow(_ title: String) -> XCUIElement {
        app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier == 'task-row' AND label == %@", title)
        ).firstMatch
    }

    /// Select a sidebar row and wait until it is the selection, so the audit
    /// reads the screen the row opens rather than the one it replaced.
    ///
    /// Unproven: this suite has never run (#1353), so whether a sidebar row
    /// reports `isSelected` once clicked is untested. If its first run fails
    /// here, wait on an element of the opened screen instead.
    private func open(_ sidebarRow: String, file: StaticString = #filePath, line: UInt = #line) {
        let row = app.descendants(matching: .any)["sidebar.\(sidebarRow)"].firstMatch
        activate(row, named: "the \(sidebarRow) row in the sidebar", file: file, line: line)
        XCTAssertTrue(
            waitUntil(timeout: 10) { row.isSelected },
            "selecting \(sidebarRow) made it the sidebar's selection",
            file: file,
            line: line
        )
    }

    /// Run the full audit over the frontmost window and fail once, listing
    /// every issue it found.
    ///
    /// The handler keeps each issue and reports it handled, so the audit
    /// walks the whole screen; the single failure afterwards carries the list.
    private func audit(_ screen: String, file: StaticString = #filePath, line: UInt = #line) throws {
        var issues: [String] = []
        try app.performAccessibilityAudit(for: .all) { issue in
            issues.append(Self.describe(issue))
            return true
        }
        if !issues.isEmpty {
            XCTFail(
                "\(screen) has \(issues.count) accessibility issue(s):\n"
                    + issues.joined(separator: "\n"),
                file: file,
                line: line
            )
        }
    }

    private static func describe(_ issue: XCUIAccessibilityAuditIssue) -> String {
        let element = issue.element.map { element in
            let identifier = element.identifier.isEmpty ? "no identifier" : element.identifier
            return "\(identifier), label \"\(element.label)\""
        } ?? "no element"
        return "- \(issue.compactDescription) (\(element)): \(issue.detailedDescription)"
    }
}
