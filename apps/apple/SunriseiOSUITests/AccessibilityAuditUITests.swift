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

    /// Today with a task row on screen (#1417): the row every list draws,
    /// with its Complete button and its facet chips, which an empty Today
    /// never puts in front of the auditor.
    func testTodayWithATaskPassesTheAudit() throws {
        createVault()
        XCTAssertTrue(app.textFields["capture.field"].appears(within: 10), "Today has its capture bar")
        capture("Water the plants")
        dismissKeyboard()
        try audit("Today with a task")
    }

    /// Today with its Unplanned section pinned above the rows (#1386): an
    /// undated task captured into the Inbox, since Today dates what is typed
    /// into its own bar.
    ///
    /// Captured through Calendar's capture sheet, which files an undated line
    /// into the Inbox, rather than through the Inbox in Browse. A tab once
    /// opened stays loaded behind the others, and with Browse loaded the
    /// auditor's Dynamic Type check on Today is timing-dependent: on a slow
    /// runner it reads every line of text on Today, the capture bar
    /// included, as "partially unsupported", although each one grows at
    /// every step in the run's screen recording (CI runs 49209884148,
    /// 49240258809 and 49247268315). Reproduced locally with the simulator
    /// held to loaded efficiency cores: Today with a task fails the same way
    /// after a visit to Browse, and passes after a visit to Calendar.
    func testTodayWithUnplannedTasksPassesTheAudit() throws {
        createVault()
        open("Calendar")
        activate(app.buttons["capture"], named: "Calendar's Capture button")
        let field = app.textFields["quick-capture.field"]
        enter("Someday", into: field, named: "the capture sheet's field")
        let add = app.buttons["quick-capture.add"]
        XCTAssertTrue(waitUntil(timeout: 10) { add.isEnabled }, "the capture preview enables Add")
        activate(add, named: "the capture sheet's Add button")
        // The sheet clears its field once it has taken the line, which
        // disables Add again.
        XCTAssertTrue(waitUntil(timeout: 10) { !add.isEnabled }, "the sheet took the line")
        activate(app.buttons["quick-capture.cancel"], named: "the capture sheet's Cancel button")
        XCTAssertTrue(
            waitUntil(timeout: 10) { tabButton("Today").isHittable },
            "dismissing the sheet freed the tab bar"
        )
        open("Today")
        XCTAssertTrue(
            app.buttons["unplanned-header"].firstMatch.appears(within: 10),
            "Today pins the Unplanned section"
        )
        // Unfolded, so the auditor reads the section's heading and its row.
        XCTAssertTrue(app.staticTexts["Someday"].appears(within: 10), "the section shows its row")
        try audit("Today with Unplanned")
    }

    /// Today at the largest accessibility text size (`accessibility5`), so
    /// text that clips or breaks only once it has grown shows up here rather
    /// than on a user's phone.
    func testTodayAtTheLargestTextSizePassesTheAudit() throws {
        relaunch(adding: ["-UIPreferredContentSizeCategoryName", Self.largest])
        // Onboarding scrolls at this size, and Create is below the fold.
        let create = app.buttons["onboarding.create"]
        XCTAssertTrue(create.appears(within: 20), "the app opened on first run")
        for _ in 0..<6 where !create.isHittable { app.swipeUp() }
        createVault()
        XCTAssertTrue(app.textFields["capture.field"].appears(within: 10), "Today has its capture bar")
        try audit("Today at accessibility5")
    }

    func testCalendarPassesTheAudit() throws {
        createVault()
        open("Calendar")
        XCTAssertTrue(app.segmentedControls["calendar-toolbar"].appears(within: 10), "it drew its toolbar")
        let tray = app.descendants(matching: .any)["calendar-tray"]
        XCTAssertFalse(tray.appears(within: 2), "nobody opened the task tray")
        try audit("Calendar")
    }

    func testBrowsePassesTheAudit() throws {
        createVault()
        open("Browse")
        XCTAssertTrue(app.navigationBars["Browse"].appears(within: 10), "Browse is on screen")
        // The sidebar's rows read from the vault, so the audit waits for
        // them rather than starting on a list still filling in under it.
        XCTAssertTrue(
            app.cells.containing(.staticText, identifier: "sidebar.inbox").firstMatch.appears(within: 10),
            "Browse lists the Inbox"
        )
        acceptsUnplacedClip = true
        routinesRowMisreads = UIDevice.current.userInterfaceIdiom == .pad ? 1 : 0
        try audit("Browse")
    }

    func testFocusPassesTheAudit() throws {
        createVault()
        open("Focus")
        try audit("Focus")
    }

    /// Upcoming's week, two-week and month grids (#1387), each audited with a
    /// task's chip on it. An iPad only: a phone draws the agenda, which
    /// ``testTodayPassesTheAudit()``'s rows already cover, so this skips
    /// there and runs in `ios-app`'s iPad pass.
    func testOnAnIPadUpcomingsGridsPassTheAudit() throws {
        try XCTSkipUnless(
            UIDevice.current.userInterfaceIdiom == .pad,
            "the grids are a regular-width layout; a phone keeps the agenda"
        )
        createVault()
        capture("Write report ^tomorrow", listedHere: false)
        dismissKeyboard()
        // One grid's findings do not hide the next grid's.
        continueAfterFailure = true
        // By touch and not ⌘3: the simulator loses a chord now and then.
        open("Browse")
        let row = app.cells.containing(.staticText, identifier: "sidebar.upcoming").firstMatch
        activate(row, named: "Browse's Upcoming row")
        let grids = ["upcoming-grid-week", "upcoming-grid-fortnight", "upcoming-grid-month"]
        let spans = ["7 days", "14 days", "30 days"]
        for (grid, span) in zip(grids, spans) {
            activate(app.buttons[span], named: "the \(span) chip")
            XCTAssertTrue(
                app.descendants(matching: .any)[grid].appears(within: 10),
                "the \(span) chip draws \(grid)"
            )
            try audit("Upcoming, \(span)")
        }
    }

    /// The screens of the keyboard, which only an iPad has, each at the
    /// default text size and at the largest, where a row puts its key under
    /// its name. A test each: an audit can take a minute.
    func testOnAnIPadThePalettePassesTheAudit() throws { try auditPalette() }
    func testOnAnIPadThePaletteAtTheLargestTextSizePassesTheAudit() throws {
        try auditPalette(at: Self.largest)
    }

    func testOnAnIPadTheCheatSheetPassesTheAudit() throws { try auditCheatSheet() }
    func testOnAnIPadTheCheatSheetAtTheLargestTextSizePassesTheAudit() throws {
        try auditCheatSheet(at: Self.largest)
    }

    func testOnAnIPadTheShortcutsPassTheAudit() throws { try auditShortcuts() }
    func testOnAnIPadTheShortcutsAtTheLargestTextSizePassTheAudit() throws {
        try auditShortcuts(at: Self.largest)
    }

    func testOnAnIPadTheTaskTrayPassesTheAudit() throws { try auditTaskTray() }
    func testOnAnIPadTheTaskTrayAtTheLargestTextSizePassesTheAudit() throws {
        try auditTaskTray(at: Self.largest)
    }

    private static let largest = "UICTContentSizeCategoryAccessibilityXXXL"

    private func auditPalette(at size: String? = nil) throws {
        try openOnAnIPad(at: size)
        press("p", [.command, .shift], for: app.textFields["palette.field"])
        try audit("The palette", for: Self.sheetTypes)
    }

    private func auditCheatSheet(at size: String? = nil) throws {
        try openOnAnIPad(at: size)
        press("/", .command, for: app.descendants(matching: .any)["cheatsheet"].firstMatch)
        try audit("The ? sheet", for: Self.sheetTypes)
    }

    private func auditShortcuts(at size: String? = nil) throws {
        try openOnAnIPad(at: size)
        press(",", .command, for: app.navigationBars["Settings"])
        let customize = app.buttons["account.keys"]
        reveal(customize, named: "Customize Shortcuts")
        activate(customize, named: "Customize Shortcuts")
        XCTAssertTrue(app.buttons["keys.done"].appears(within: 10), "the shortcuts are listed")
        try audit("The shortcuts", for: Self.sheetTypes)
    }

    private func auditTaskTray(at size: String? = nil) throws {
        try openOnAnIPad(at: size)
        // From the Inbox, so it has no day and is in the tray.
        press("2", .command, for: app.navigationBars["Inbox"])
        capture("Renew passport")
        dismissKeyboard()
        press("5", .command, for: app.navigationBars["Calendar"])
        press("t", [.command, .shift], for: app.descendants(matching: .any)["calendar-tray"].firstMatch)
        try audit("The calendar with its task tray")
    }

    private func openOnAnIPad(at size: String?) throws {
        try XCTSkipUnless(
            UIDevice.current.userInterfaceIdiom == .pad, "a phone has none of these screens"
        )
        if let size {
            relaunch(adding: ["-UIPreferredContentSizeCategoryName", size])
            let create = app.buttons["onboarding.create"]
            XCTAssertTrue(create.appears(within: 20), "the app opened on first run")
            for _ in 0..<6 where !create.isHittable { app.swipeUp() }
        }
        spendTheFirstHardwareKey()
        createVault()
        XCTAssertTrue(app.textFields["capture.field"].appears(within: 20), "the vault opened on Today")
    }

    // MARK: - Helpers

    /// Press a key until it puts `element` on screen: the simulator loses one at times.
    private func press(_ key: String, _ modifiers: XCUIElement.KeyModifierFlags, for element: XCUIElement) {
        for _ in 0..<4 where !element.exists {
            app.typeKey(key, modifierFlags: modifiers)
            _ = element.appears(within: 3)
        }
        XCTAssertTrue(element.exists, "\(key) showed its screen")
    }

    /// Select a tab and wait until it is the selection, so the audit reads
    /// the screen the tab opens rather than the one it replaced.
    private func open(_ tab: String, file: StaticString = #filePath, line: UInt = #line) {
        let button = tabButton(tab)
        activate(button, named: "the \(tab) tab", file: file, line: line)
        XCTAssertTrue(
            waitUntil(timeout: 10) { button.isSelected },
            "tapping \(tab) made it the selected tab",
            file: file,
            line: line
        )
    }

    /// The button that selects `tab`, wherever the layout draws it.
    ///
    /// A phone's `.sidebarAdaptable` tab view is a tab bar. An iPad's is
    /// UIKit's floating tab bar across the top of the window, which the
    /// accessibility tree does not expose as a tab bar at all: each tab is a
    /// plain button named by its title, ahead of the screen's own buttons in
    /// the tree, so the first button with that name is the tab.
    private func tabButton(_ tab: String) -> XCUIElement {
        guard UIDevice.current.userInterfaceIdiom == .pad else { return app.tabBars.buttons[tab] }
        return app.buttons.matching(NSPredicate(format: "label == %@", tab)).firstMatch
    }

    /// Run the full audit over the screen and fail once, listing every issue
    /// it found that ``acceptsIssue(_:)`` does not accept.
    ///
    /// The handler keeps each issue and reports it handled, so the audit
    /// walks the whole screen; the single failure afterwards carries the list.
    private func audit(
        _ screen: String,
        for types: XCUIAccessibilityAuditType = .all,
        file: StaticString = #filePath,
        line: UInt = #line
    ) throws {
        let bar = app.tabBars.firstMatch
        tabBarTop = bar.exists ? bar.frame.minY : nil
        floatingTabTitles = UIDevice.current.userInterfaceIdiom == .pad
            ? Self.titledTabs.filter { tabButton($0).exists }.count
            : 0
        let issues = try auditScreen(for: types)
        if !issues.isEmpty {
            // What a contrast finding is measured from.
            let picture = XCTAttachment(screenshot: app.screenshot())
            picture.name = screen
            add(picture)
            XCTFail(
                "\(screen) has \(issues.count) accessibility issue(s):\n"
                    + issues.joined(separator: "\n"),
                file: file,
                line: line
            )
        }
    }

    /// One full run of the auditor: the issues it found that
    /// ``acceptsIssue(_:)`` does not accept.
    ///
    /// A run the auditor gives up on as out of time is run once more, from
    /// the start. "Audit failed to complete in time" (code -56) is the
    /// auditor's verdict on its own run, not a finding about the screen, and
    /// the caller cannot set its limit. CI run 49247268315 threw it on Browse
    /// after about 18 s of auditing; the passing run before it took 17 s on
    /// the same kind of runner. A run cut short has reported only part of
    /// the screen, so what it found is dropped and the iPad counters it spent
    /// are restored before the second run. A second timeout fails the test,
    /// as one did before.
    ///
    /// Text that did not grow is measured once more, by that type alone, and
    /// only what the second run finds is reported. The auditor steps the text
    /// size down and up and reads the screen after each step, and an app on a
    /// busy machine has not always drawn the new size by then. CI run
    /// 52443743751 failed all five texts of the `?` sheet at accessibility5 so,
    /// though its recording shows each of them following every step. The same
    /// five fail here with the app's process stopped nine tenths of the time,
    /// on a settled sheet as on one just opened, and never without. Text of a
    /// fixed size fails both runs.
    private func auditScreen(for types: XCUIAccessibilityAuditType) throws -> [String] {
        let titles = floatingTabTitles
        let misreads = routinesRowMisreads
        var issues: [Finding]
        do {
            issues = try runAuditor(for: types)
        } catch let error as NSError
            where error.domain == Self.auditErrorDomain && error.code == Self.auditTimedOut {
            floatingTabTitles = titles
            routinesRowMisreads = misreads
            issues = try runAuditor(for: types)
        }
        if issues.contains(where: { $0.type == .dynamicType }) {
            floatingTabTitles = titles
            issues.removeAll { $0.type == .dynamicType }
            issues += try runAuditor(for: .dynamicType)
        }
        return issues.map(\.text)
    }

    private struct Finding {
        let type: XCUIAccessibilityAuditType
        let text: String
    }

    /// What is audited on an iPad's sheet: everything but contrast and text the
    /// accessibility API does not know of.
    ///
    /// The sheet covers part of the page and part of its own list. The auditor
    /// reads both all the same: on iPadOS 26.0 it failed the contrast of rows
    /// below the sheet's edge, black titles on white among them, and it
    /// reported the text of the page behind, which VoiceOver does not see then.
    /// Neither says which it was. `SheetContrastTests` measures the contrast.
    private static let sheetTypes = XCUIAccessibilityAuditType.all
        .subtracting([.contrast, .elementDetection])

    private func runAuditor(for types: XCUIAccessibilityAuditType) throws -> [Finding] {
        var issues: [Finding] = []
        try app.performAccessibilityAudit(for: types) { issue in
            if !self.acceptsIssue(issue) {
                issues.append(Finding(type: issue.auditType, text: Self.describe(issue)))
            }
            return true
        }
        return issues
    }

    /// The error XCTest throws when the auditor runs out of time: "Audit
    /// failed to complete in time".
    private static let auditErrorDomain = "com.apple.xcode.xctest.accessibilityAudit"
    private static let auditTimedOut = -56

    /// Whether a clip the auditor reports with no element is accepted: set by
    /// the Browse audit alone (``acceptsIssue(_:)`` says why).
    private var acceptsUnplacedClip = false

    /// How many contrast findings ``acceptsIssue(_:)`` has still to accept
    /// on Browse's Routines row: one, set by the Browse audit on an iPad
    /// alone.
    private var routinesRowMisreads = 0

    /// How many of the iPad floating tab bar's titles ``acceptsIssue(_:)``
    /// has still to accept in the running audit: one per titled tab on
    /// screen, read before the audit runs, and zero on a phone.
    private var floatingTabTitles = 0

    /// The tabs drawn with a title. Search is the fifth, drawn as its symbol
    /// alone, so it has no title for the auditor to measure.
    private static let titledTabs = ["Today", "Calendar", "Browse", "Focus"]

    /// Where the screen's tab bar starts, read before the audit runs.
    private var tabBarTop: CGFloat?

    /// How far above the tab bar its shadow reaches, in points. Measured on
    /// the iOS 26 floating bar: about 25.
    private static let tabBarShadow: CGFloat = 32

    /// The issues the project accepts: each is expected behaviour, not a
    /// defect, and the comment on it says why. Each case is one issue type on
    /// one element, or on one kind of element the comment names, never a type
    /// across the board. Anything genuinely wrong is fixed in the view.
    private func acceptsIssue(_ issue: XCUIAccessibilityAuditIssue) -> Bool {
        if isRoutinesRowMisread(issue) || isTheSystems(issue) { return true }
        guard let element = issue.element else {
            // Not a defect: the same lazily built list as the Streams and
            // Contexts case below, one step further. With the Unplanned row
            // (#1386) Browse's fixed rows run lower, and as the auditor grows
            // the text the cell it was measuring leaves the list altogether,
            // so it reports a clip on an element it can no longer name. Only
            // Browse sets this, and only a clip.
            if acceptsUnplacedClip && issue.auditType == .textClipped { return true }
            // Not a defect the app can fix: on an iPad, the titles of the
            // floating tab bar across the top of the window (#1425). UIKit
            // sets them in text styles that do scale, then caps the bar
            // itself at the XXL text size (`maximumContentSizeCategory`),
            // so above that the auditor sees them stop growing. The app also
            // holds them at the size the bar appeared with, because the bar can
            // hang when it changes height (`TabContent`, #1585). Defaulting an
            // iPad to the sidebar instead swaps these four for findings on the
            // system's sidebar cells. The auditor names no
            // element for them. One per titled tab the bar draws, read before
            // the audit, and only this issue type.
            if issue.auditType == .dynamicType, floatingTabTitles > 0 {
                floatingTabTitles -= 1
                return true
            }
            return false
        }
        switch issue.auditType {
        case .contrast:
            // Not a defect: the capture bar's Add while it is disabled, with
            // the field empty. A disabled control is greyed out on purpose,
            // and WCAG 2.1 §1.4.3 exempts "text that is part of an inactive
            // user interface component". Enabled, it is the palette's accent
            // with its accent text, which passes, and the exception lapses.
            if element.identifier == "capture.add" { return !element.isEnabled }
            // Not a defect: the empty task inspector's sentence, beside the
            // list at an iPad's regular width, at the accessibility text
            // sizes (#1438). In the palette's muted it read 4.86:1 from the
            // rendered pixels on iOS 26.0, #6e6e73 on #fafafa, and the auditor
            // passed the same sentence at the default size. On iOS 27.0 the
            // inspector is #e7e9ed and muted read 4.17:1, which was a defect:
            // the sentence is #57575b now, 5.9:1 there (#1625).
            if element.label == "Select a task to see its details here." { return true }
            if isTrayHeadingMisread(element) { return true }
            // Not a defect: scrolling content that happens to sit under the
            // floating tab bar, or in its shadow, when the audit runs. The
            // auditor measures the text against the bar's glass rather than
            // the surface it is drawn on; the system draws scrolled content
            // under the bar by design, and the same text passes once it is
            // scrolled clear. Content pinned to the bottom of a screen, which
            // can never scroll clear, is kept off the bar instead
            // (`FocusStatsStrip`), so it is not accepted here.
            return scrollsUnderTheTabBar(element)
        case .dynamicType, .textClipped:
            // Not a defect: what the palette's empty field says it is for. A
            // field is one line, and UIKit shrinks the sentence to fit it: at
            // accessibility5 it is whole on an 11-inch iPad.
            if element.identifier == "palette.field" { return true }
            // Not a defect: Browse's Streams and Contexts headers and its
            // stream rows, which are set in text styles and do grow with
            // them. The auditor steps the text size up while it watches, and
            // in Browse's lazily built list the larger rows above push these
            // off the bottom of the screen, where the list lets their cells
            // go and the auditor can no longer measure them. It reads that as
            // text that stopped scaling. Nearer the top, the same rows pass.
            return ["Streams", "Contexts"].contains(element.label)
                || element.identifier.hasPrefix("sidebar.stream.")
        default:
            return false
        }
    }

    /// Not a defect: Browse's Routines row on an iPad, which the auditor
    /// fails for contrast although nothing drawn in it does (#1545).
    ///
    /// Measured from the rendered pixels on a 13-inch iPad with iOS 26.0, in
    /// light, main background against the solid core of the glyph: the title
    /// is #000000 on #ffffff, 21:1, and the symbol #2563eb on #ffffff,
    /// 5.17:1. The rows around it draw the same two colours and pass, and
    /// this one still fails with its symbol drawn in black. The finding
    /// follows the row to the top and the bottom of the section, and is gone
    /// when the row is.
    ///
    /// The auditor names the row in some runs and no element in others, on
    /// the same build, so the unnamed form is accepted too. The two share one
    /// count: once it is spent, another contrast finding on Browse fails the
    /// test unless one of the named contrast exceptions in
    /// ``acceptsIssue(_:)`` covers it.
    ///
    /// The limit of this: an unnamed finding cannot be tied to the row, and
    /// nothing checks that the misreading happened. If a later iOS or Xcode
    /// stops misreading the row, one real contrast defect the auditor reports
    /// with no element would pass here unseen. An unused allowance does not
    /// fail the test, because the auditor's reports vary between runs. Remove
    /// the allowance once an iOS or Xcode version no longer reports the row.
    private func isRoutinesRowMisread(_ issue: XCUIAccessibilityAuditIssue) -> Bool {
        guard issue.auditType == .contrast, routinesRowMisreads > 0 else { return false }
        if let element = issue.element, element.identifier != "sidebar.routines" { return false }
        routinesRowMisreads -= 1
        return true
    }

    /// Not a defect: the three texts over the rows of the calendar's task tray
    /// on an iPad, which the auditor fails for contrast whatever their colour
    /// (#1625).
    ///
    /// Measured from the rendered pixels on a 13-inch iPad, in light, iOS 27.0:
    /// the title is #000000 on #e7e9ed, 17.28:1, and the sentence under it and
    /// the section's heading are #57575b on #e6e9ed, 5.91:1. On iOS 26.0 the tray
    /// is lighter, #fafafa, and every ratio higher. The two in grey were the
    /// palette's muted, a real defect at 4.16:1, and are still reported now that
    /// they are darker.
    private func isTrayHeadingMisread(_ element: XCUIElement) -> Bool {
        ["Tasks to Place", "Drag one onto the calendar, or place it in the next free slot.", "Unplanned"]
            .contains(element.label)
            && app.descendants(matching: .any)["calendar-tray"].exists
    }

    /// Not the app's: a word the software keyboard offers over its keys, and
    /// the two buttons in a sheet's navigation bar, whose text UIKit stops
    /// growing as it does the tab bar's.
    private func isTheSystems(_ issue: XCUIAccessibilityAuditIssue) -> Bool {
        if issue.detailedDescription.contains("TUIPredictionViewCell") { return true }
        guard issue.auditType == .dynamicType, let element = issue.element else { return false }
        return ["keys.done", "keys.resetAll"].contains(element.identifier)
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

    private static func describe(_ issue: XCUIAccessibilityAuditIssue) -> String {
        let element = issue.element.map { element in
            let identifier = element.identifier.isEmpty ? "no identifier" : element.identifier
            return "\(identifier), label \"\(element.label)\", at \(element.frame)"
        } ?? "no element"
        return "- \(issue.compactDescription) (\(element)): \(issue.detailedDescription)"
    }
}
