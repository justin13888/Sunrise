import XCTest

/// `docs/10-cross-cutting/accessibility.md`, read off the phone's screen by
/// the system's own auditor (#353, #1353). The iOS twin of
/// `SunriseUITests/AccessibilityAuditUITests.swift`.
///
/// Each test reaches one of the main screens the way a user does and runs
/// `performAccessibilityAudit()` over it: missing names, clipped text,
/// contrast, hit regions, Dynamic Type support and the rest of what the
/// auditor checks. Today is audited a second time at the largest
/// accessibility text size. What the auditor cannot judge — whether
/// VoiceOver's reading order makes sense — is the manual pass in
/// `qa/a11y-checklist-template.md`.
///
/// A screen fails with every issue it has, not only the first, so one run
/// lists the whole of a screen's debt. Unlike the macOS file, this one runs on
/// every `mise run ios-app`, so it is a gate.
///
/// The few issues the project accepts are in ``acceptsIssue(_:)``, each one
/// issue type on one element, with the reason beside it.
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

    // MARK: - The tabs

    func testTodayPassesTheAudit() throws {
        createVault()
        XCTAssertTrue(app.textFields["capture.field"].appears(within: 10), "Today has its capture bar")
        try audit("Today")
    }

    /// Today at the largest accessibility text size (`accessibility5`), so
    /// text that clips or breaks only once it has grown shows up here rather
    /// than on a user's phone.
    func testTodayAtTheLargestTextSizePassesTheAudit() throws {
        relaunch(adding: [
            "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"
        ])
        // Onboarding scrolls at this size, and Create is below the fold.
        let create = app.buttons["onboarding.create"]
        XCTAssertTrue(create.appears(within: 20), "the app opened on first run")
        for _ in 0..<6 where !create.isHittable {
            app.swipeUp()
        }
        createVault()
        XCTAssertTrue(app.textFields["capture.field"].appears(within: 10), "Today has its capture bar")
        try audit("Today at accessibility5")
    }

    func testCalendarPassesTheAudit() throws {
        createVault()
        open("Calendar")
        XCTAssertTrue(
            app.segmentedControls["calendar-toolbar"].appears(within: 10),
            "the calendar drew its toolbar"
        )
        try audit("Calendar")
    }

    func testBrowsePassesTheAudit() throws {
        createVault()
        open("Browse")
        XCTAssertTrue(app.navigationBars["Browse"].appears(within: 10), "Browse is on screen")
        try audit("Browse")
    }

    func testFocusPassesTheAudit() throws {
        createVault()
        open("Focus")
        try audit("Focus")
    }

    // MARK: - Helpers

    /// Select a tab and wait until it is the selection, so the audit reads
    /// the screen the tab opens rather than the one it replaced.
    private func open(_ tab: String, file: StaticString = #filePath, line: UInt = #line) {
        let button = app.tabBars.buttons[tab]
        activate(button, named: "the \(tab) tab", file: file, line: line)
        XCTAssertTrue(
            waitUntil(timeout: 10) { button.isSelected },
            "tapping \(tab) made it the selected tab",
            file: file,
            line: line
        )
    }

    /// Run the full audit over the screen and fail once, listing every issue
    /// it found that ``acceptsIssue(_:)`` does not accept.
    ///
    /// The handler keeps each issue and reports it handled, so the audit
    /// walks the whole screen; the single failure afterwards carries the list.
    private func audit(_ screen: String, file: StaticString = #filePath, line: UInt = #line) throws {
        let bar = app.tabBars.firstMatch
        tabBarTop = bar.exists ? bar.frame.minY : nil
        var issues: [String] = []
        try app.performAccessibilityAudit(for: .all) { issue in
            if !self.acceptsIssue(issue) {
                issues.append(Self.describe(issue))
            }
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

    /// Where the screen's tab bar starts, read before the audit runs.
    private var tabBarTop: CGFloat?

    /// How far above the tab bar its shadow reaches, in points. Measured on
    /// the iOS 26 floating bar: about 25.
    private static let tabBarShadow: CGFloat = 32

    /// The issues the project accepts. Each case is one issue type on one
    /// element, or on one kind of element the comment names, never a type
    /// across the board.
    private func acceptsIssue(_ issue: XCUIAccessibilityAuditIssue) -> Bool {
        guard let element = issue.element else { return false }
        switch issue.auditType {
        case .contrast:
            // The capture bar's Add, while the field is empty. A disabled
            // control is greyed out on purpose, and WCAG 2.1 §1.4.3 exempts
            // "text that is part of an inactive user interface component".
            // Enabled, it is the palette's accent with white text, which
            // passes, and the exception lapses.
            if element.identifier == "capture.add" { return !element.isEnabled }
            // Scrolling content that sits under the floating tab bar, or in
            // its shadow, when the audit runs: the auditor measures the text
            // against the bar's glass rather than the surface it is drawn on.
            // The same text passes once it is scrolled clear, and content
            // pinned to the bottom of a screen is kept clear of the bar
            // instead (`FocusStatsStrip`).
            return scrollsUnderTheTabBar(element)
        case .dynamicType, .textClipped:
            // Browse's Streams and Contexts headers and its stream rows,
            // which are set in text styles and grow with them. The auditor
            // steps the text size up while it watches, and in Browse's
            // lazily built list the larger rows above push these off the
            // bottom of the screen, where their cells are let go and it can
            // no longer measure them. Nearer the top, the same rows pass.
            return ["Streams", "Contexts"].contains(element.label)
                || element.identifier.hasPrefix("sidebar.stream.")
                // The capture field while it is empty and showing its example
                // line. A one-line field shrinks a placeholder that does not
                // fit, and the example is a whole capture line; typed text is
                // set at the full size and scrolls. The field is named
                // "Capture" for VoiceOver, so nothing is lost with the
                // example. A multi-line field would remove this exception
                // (`docs/10-cross-cutting/accessibility.md`).
                || (issue.auditType == .textClipped && isShowingItsPlaceholder(element))
        default:
            return false
        }
    }

    private func scrollsUnderTheTabBar(_ element: XCUIElement) -> Bool {
        guard let top = tabBarTop, element.frame.maxY > top - Self.tabBarShadow else { return false }
        let scrolling = [app.scrollViews, app.collectionViews, app.tables]
        return scrolling.contains { container in
            container.descendants(matching: element.elementType)
                .matching(NSPredicate(format: "label == %@", element.label))
                .firstMatch.exists
        }
    }

    private func isShowingItsPlaceholder(_ element: XCUIElement) -> Bool {
        guard element.identifier == "capture.field", let placeholder = element.placeholderValue else {
            return false
        }
        let value = element.value as? String ?? ""
        return value.isEmpty || value == placeholder
    }

    private static func describe(_ issue: XCUIAccessibilityAuditIssue) -> String {
        let element = issue.element.map { element in
            let identifier = element.identifier.isEmpty ? "no identifier" : element.identifier
            return "\(identifier), label \"\(element.label)\", at \(element.frame)"
        } ?? "no element"
        return "- \(issue.compactDescription) (\(element)): \(issue.detailedDescription)"
    }
}
