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
///
/// Every test runs twice, once in each appearance: this class forces dark and
/// ``AccessibilityAuditLightUITests`` inherits every test and forces light.
/// The appearance is asked for by launch arguments in the app's argument
/// domain, so nothing in the app changes for it. Light holds on any Mac. Dark
/// holds only on a Mac set to dark: AppKit ignores the argument on one set to
/// light (measured on a hosted runner, #1547), where every test of this class
/// fails saying the window is not drawn dark. Set the Mac to dark to run it.
@MainActor
class AccessibilityAuditUITests: SunriseUITestCase {
    enum Appearance {
        case light, dark

        /// The defaults that force it. `-AppleInterfaceStyle Light` does not:
        /// AppKit ignores it on a Mac set to dark (measured on this suite's
        /// first light run), so light asks for the aqua appearance by name,
        /// as an app that has not adopted dark mode does.
        var launchArguments: [String] {
            switch self {
            case .light: ["-NSRequiresAquaSystemAppearance", "YES"]
            case .dark: ["-AppleInterfaceStyle", "Dark"]
            }
        }
    }

    /// The appearance every test in the class is audited in.
    class var appearance: Appearance { .dark }

    override class var extraLaunchArguments: [String] { appearance.launchArguments }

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
        enter("Travel", into: name, named: "the new stream sheet's name field")
        activate(app.buttons["Create"], named: "the new stream sheet's Create button")
        open("stream.travel")
        try audit("A stream")
    }

    func testTheTaskEditorPassesTheAudit() throws {
        createVault()
        capture("Renew passport")
        let row = taskRow("Renew passport")
        XCTAssertTrue(row.appears(within: 10), "the captured row is on screen")
        row.click()
        XCTAssertTrue(
            app.textFields["taskEditor.title"].appears(within: 10),
            "selecting the row showed it in the inspector"
        )
        try audit("Task inspector")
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
            let text = sidebarText(name)
            XCTAssertTrue(text.appears(within: 10), "the sidebar has a \(name) row")
            XCTAssertFalse(Self.spokenName(text).isEmpty, "the sidebar's \(name) row has a name")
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

    /// Upcoming's three grids (#1387): the week time-grid, the two-week day
    /// grid and the month grid, each reached by its span segment as a user
    /// reaches it. A weekly block and a task due tomorrow put an event and an
    /// all-day chip in the grids, so the audit reads drawn content and not
    /// only empty days (#1429).
    func testUpcomingsGridsPassTheAudit() throws {
        relaunch(adding: ["-sunrise-ui-test-weekly-block"])
        createVault()
        capture("Write report ^tomorrow", listedHere: false)
        open("upcoming")
        // One grid's findings do not hide the next grid's.
        continueAfterFailure = true
        let grids = ["upcoming-grid-week", "upcoming-grid-fortnight", "upcoming-grid-month"]
        let spans = ["7 days", "14 days", "30 days"]
        for (grid, span) in zip(grids, spans) {
            // A segmented picker's segments are radio buttons on macOS.
            activate(app.radioButtons[span].firstMatch, named: "the \(span) segment")
            XCTAssertTrue(
                app.descendants(matching: .any)[grid].firstMatch.appears(within: 10),
                "the \(span) segment draws \(grid)"
            )
            try audit("Upcoming, \(span)")
        }
    }

    // MARK: - Helpers

    /// A task row in the list, found as the one element it is: identified as
    /// a row and labelled with the task's title alone.
    private func taskRow(_ title: String) -> XCUIElement {
        app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier == 'task-row' AND label == %@", title)
        ).firstMatch
    }

    /// The text a sidebar row draws, which is where its `sidebar.<name>`
    /// identifier lands: macOS builds a sidebar row as an outline row holding
    /// a cell holding the label's text, and the identifier set on the
    /// `Label` is the text's.
    private func sidebarText(_ name: String) -> XCUIElement {
        app.descendants(matching: .any)["sidebar.\(name)"].firstMatch
    }

    /// What VoiceOver reads for an element. A static text on macOS carries
    /// its text as its value, which XCUITest reports as `value` and not as
    /// `label`; every other element is read by its label.
    private static func spokenName(_ element: XCUIElement) -> String {
        element.label.isEmpty ? (element.value as? String ?? "") : element.label
    }

    /// Select a sidebar row and wait until it is the selection, so the audit
    /// reads the screen the row opens rather than the one it replaced.
    ///
    /// The wait is on the outline row, not on the text that carries the
    /// identifier: on macOS the row and its cell report `isSelected`, and the
    /// text inside them never does. Measured on this suite's first run
    /// (#1353), where waiting on the text failed every time.
    private func open(_ sidebarRow: String, file: StaticString = #filePath, line: UInt = #line) {
        let text = sidebarText(sidebarRow)
        activate(text, named: "the \(sidebarRow) row in the sidebar", file: file, line: line)
        let row = app.outlineRows.containing(.any, identifier: "sidebar.\(sidebarRow)").firstMatch
        XCTAssertTrue(
            waitUntil(timeout: 10) { row.isSelected },
            "selecting \(sidebarRow) made it the sidebar's selection",
            file: file,
            line: line
        )
    }

    /// Run the full audit over the frontmost window and fail once, listing
    /// every issue it found that ``acceptsIssue(_:)`` does not accept.
    ///
    /// The handler keeps each issue and reports it handled, so the audit
    /// walks the whole screen; the single failure afterwards carries the list.
    private func audit(_ screen: String, file: StaticString = #filePath, line: UInt = #line) throws {
        assertDrawnInForcedAppearance(screen, file: file, line: line)
        scene = AuditScene(app)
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

    /// Fail unless the window is drawn in ``appearance``, read from its
    /// pixels: a light window averages well above mid-grey and a dark one
    /// well below. Without it, an argument AppKit stopped honouring would
    /// leave both classes auditing the Mac's own appearance, and pass.
    private func assertDrawnInForcedAppearance(_ screen: String, file: StaticString, line: UInt) {
        let image = app.windows.firstMatch.screenshot().image
        var pixel: [UInt8] = [0, 0, 0, 0]
        guard let cgImage = image.cgImage(forProposedRect: nil, context: nil, hints: nil),
              let context = CGContext(
                  data: &pixel,
                  width: 1,
                  height: 1,
                  bitsPerComponent: 8,
                  bytesPerRow: 4,
                  space: CGColorSpaceCreateDeviceRGB(),
                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              )
        else {
            XCTFail("\(screen)'s window could be read as an image", file: file, line: line)
            return
        }
        context.interpolationQuality = .medium
        context.draw(cgImage, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        let mean = (Double(pixel[0]) + Double(pixel[1]) + Double(pixel[2])) / (3 * 255)
        let light = Self.appearance == .light
        XCTAssertTrue(
            light ? mean > 0.5 : mean < 0.5,
            "\(screen) is drawn \(light ? "light" : "dark"): the window's mean level is \(mean)",
            file: file,
            line: line
        )
    }

    /// What the window looked like when the audit started, read before it
    /// runs so ``acceptsIssue(_:)`` does not query the app once per issue.
    private var scene = AuditScene()

    /// The parts of the window the accepted issues are scoped to, by frame:
    /// an issue names its element, and the element's frame is what places it.
    private struct AuditScene {
        /// Whether a sheet is open.
        var sheetOpen = false
        /// Everything drawn in an open sheet.
        var inSheets: [CGRect] = []
        /// The unnamed groups AppKit and SwiftUI put between a window, a
        /// sheet or the split view and the content drawn in it.
        var hostGroups: [CGRect] = []
        /// The unnamed groups a `List` section header sits in, inside an
        /// outline cell.
        var headerGroups: [CGRect] = []
        /// The unnamed elements SwiftUI puts between a scroll view and the
        /// content it scrolls.
        var scrollContent: [CGRect] = []
        /// The groups inside the title bar's own buttons.
        var titleBarGroups: [CGRect] = []
        /// Everything on the Touch Bar.
        var touchBar: [CGRect] = []
        /// Whether a text field or text view has the keyboard.
        var editingText = false
        /// The window's frame on screen.
        var window = CGRect.null

        init() {}

        @MainActor
        init(_ app: XCUIApplication) {
            let frames = { (query: XCUIElementQuery) in query.allElementsBoundByIndex.map(\.frame) }
            sheetOpen = app.sheets.firstMatch.exists
            window = app.windows.firstMatch.frame
            inSheets = sheetOpen ? frames(app.sheets.descendants(matching: .any)) : []
            hostGroups = frames(app.windows.children(matching: .group))
                + frames(app.sheets.children(matching: .group))
                + frames(app.splitGroups.children(matching: .group))
            headerGroups = frames(app.outlines.cells.children(matching: .group))
            scrollContent = frames(app.scrollViews.children(matching: .other))
            titleBarGroups = frames(
                app.windows.buttons.matching(NSPredicate(format: "identifier BEGINSWITH '_XCUI:'"))
                    .descendants(matching: .group)
            )
            touchBar = frames(app.touchBars) + frames(app.touchBars.descendants(matching: .any))
            let focused = NSPredicate(format: "hasKeyboardFocus == true")
            editingText = app.textFields.matching(focused).firstMatch.exists
                || app.textViews.matching(focused).firstMatch.exists
        }
    }

    /// The issues the project accepts: each is expected behaviour, not a
    /// defect, and the comment on it says why. Each case is one issue type on
    /// one element, or on one kind of element the comment names, never a type
    /// across the board. Anything genuinely wrong is fixed in the view.
    private func acceptsIssue(_ issue: XCUIAccessibilityAuditIssue) -> Bool {
        guard let element = issue.element else {
            // Not a defect: AppKit's field editor. While a text field has the
            // keyboard, AppKit puts a shared `NSTextView` in it to do the
            // typing, and that view names the field as its parent while the
            // field does not list it as a child. The auditor reports it with
            // no element; measured on #1353's first runs, it appears exactly
            // when a field is focused and never otherwise.
            return issue.auditType == .parentChild && scene.editingText
        }
        let frame = element.frame
        let unnamedGroup = element.elementType == .group
            && element.label.isEmpty && element.identifier.isEmpty
        // Not a defect: the Touch Bar, which the system draws and owns. Its
        // Emoji & Symbols pop-up and the typing candidates are the system's
        // controls, flagged as they are in any app.
        if element.elementType == .touchBar || scene.touchBar.contains(frame) { return true }
        switch issue.auditType {
        case .contrast:
            return acceptsContrast(on: element)
        case .sufficientElementDescription:
            // Not a defect: the unnamed groups AppKit and SwiftUI put between
            // a window, a sheet or the split view and what it shows, and the
            // one a `List` section header sits in. They are layout, not
            // content: VoiceOver passes through them, and a label set on the
            // SwiftUI view makes a new group inside rather than naming these
            // (tried on #1353).
            if unnamedGroup && (scene.hostGroups.contains(frame) || scene.headerGroups.contains(frame)) {
                return true
            }
            // Not a defect: the unnamed element SwiftUI puts between a scroll
            // view and what it scrolls, the same layout as the host groups
            // above. On Upcoming's grids (#1429) the scroll view is named
            // "Upcoming" and the grid inside this element is named too; a
            // label set on the grid names the grid, not this.
            return element.elementType == .other && element.label.isEmpty
                && element.identifier.isEmpty && scene.scrollContent.contains(frame)
        case .parentChild:
            // Not a defect: the groups inside the title bar's full-screen
            // button, which AppKit draws and owns.
            if element.elementType == .group, scene.titleBarGroups.contains(frame) { return true }
            // Not a defect: a `List` section header's host group, which
            // AppKit draws a few points above the cell that holds it, so the
            // auditor finds it outside its parent's frame. The header's text
            // is read in order with its section.
            return unnamedGroup && scene.headerGroups.contains(frame)
        case .action:
            // Not a defect: SwiftUI's `Menu` and `Picker(.menu)`, which macOS
            // builds as a pop-up or menu button. They open with VoiceOver's
            // press like any other pop-up, and the auditor flags them for the
            // missing press action exactly as it flags Apple's own pop-ups.
            return element.elementType == .popUpButton || element.elementType == .menuButton
        default:
            return false
        }
    }

    /// The inspector's captions the auditor misreads once they wrap.
    private static let inspectorCaptions: Set = [
        "taskEditor.neverStale.caption", "taskEditor.blockers.footer", "constraints.footer",
    ]

    /// The contrast issues ``acceptsIssue(_:)`` accepts, apart so each kind
    /// keeps its reason beside it.
    private func acceptsContrast(on element: XCUIElement) -> Bool {
        // Not a defect: content behind an open sheet. macOS dims the
        // window a sheet is attached to and makes it inert; WCAG 2.1
        // §1.4.3 exempts text that is part of an inactive user
        // interface component. The same text is audited with no sheet
        // over it on its own screen. Placed by the sheet's elements, not
        // by its outline: a sheet lies over the window it dims.
        if scene.sheetOpen, !scene.inSheets.contains(element.frame) { return true }
        // Not a defect: the sync badge's glyph, an icon alone in the
        // toolbar. Measured from the rendered pixels on #1353's run, its
        // strokes read 5.9:1 on the toolbar, over WCAG 2.1 §1.4.11's 3:1
        // for a graphic; the auditor samples a one-point stroke's
        // antialiased edge.
        if element.identifier == "sync-status" { return true }
        // Not a defect: text scrolled past the window's edge. The auditor
        // lists every element of a scroll view's content, drawn or not, and
        // measures one the window clips against whatever is behind the
        // window. On #1429's run, Upcoming's week grid was scrolled to 11am
        // at the window's bottom edge, and "12pm" to "4pm", below it, were
        // measured against the desktop; the same labels on screen pass.
        if !scene.window.contains(element.frame) { return true }
        // Not a defect: Focus's figures. Measured from the rendered
        // pixels on #1353's run, every figure's number reads 10:1 and its
        // label 5.85:1, and the auditor fails two of the three that are
        // drawn identically. In light (#1357), each label reads 5.07:1,
        // the palette's muted #6e6e73 on #ffffff.
        if element.identifier == "focus.stat" { return true }
        // Not a defect: a Settings caption, in the palette's muted colour.
        // Measured from the rendered pixels on #1353's run, it reads
        // 5.4:1 on the sheet's grouped background, and the auditor fails
        // two of the captions drawn identically and passes the rest. In
        // light (#1357), each reads 4.73:1, muted #6e6e73 on the grouped
        // background's #f7f7f7.
        if element.identifier == "settings.caption" { return true }
        // Not a defect: three captions of the task inspector, where they wrap.
        // Measured from the rendered pixels on #1547's runs, they read 6.2:1
        // or better in light and 6.8:1 in dark. Drawn in the text colour
        // itself they failed the same way, and the one-line captions drawn
        // identically beside them pass.
        if Self.inspectorCaptions.contains(element.identifier), element.frame.height > 20 { return true }
        // Not a defect: the calendar's first hour label, "12am", in light
        // mode. Measured from the rendered pixels on the first light run,
        // it reads 5.4:1 on the grid's white, as "1am" below it reads
        // 5.2:1; the auditor fails it alone of the 24 labels drawn the same
        // way, at the top edge of the scrolling grid.
        //
        // The auditor fails whichever hour label sits at an edge of the grid
        // (#1429): in a zoomed window, "8pm" measured darker than the "7pm"
        // it passed. So every hour label is accepted in light, not one.
        if element.identifier.hasPrefix("calendar.hour."), Self.appearance == .light { return true }
        // Not a defect: Upcoming's "All day" label in light, drawn as the hour
        // labels are and measured darker than "1am" and "5am" beside it,
        // which pass (#1429).
        if element.identifier == "upcoming.all-day", Self.appearance == .light { return true }
        // Not a defect: a block in Upcoming's grids. Its text measured 7.2:1
        // or better on its fill in dark and 11.4:1 in light (#1429), and the
        // auditor's verdict on it changes with the window's width, most
        // likely by taking the accent outline for the text.
        if element.identifier == "upcoming-block" { return true }
        // Not a defect: a sidebar row's text, drawn in the system's label
        // colour on the sidebar's glass. Measured from the rendered
        // pixels on #1353's run, the flagged rows read 14.7:1, the same
        // as the rows beside them that pass; the auditor samples the
        // wallpaper through the glass rather than the glass itself.
        return element.elementType == .staticText && element.identifier.hasPrefix("sidebar.")
    }

    private static func describe(_ issue: XCUIAccessibilityAuditIssue) -> String {
        let element = issue.element.map { element in
            let identifier = element.identifier.isEmpty ? "no identifier" : element.identifier
            return "\(element.elementType) \(identifier), label \"\(element.label)\", at \(element.frame)"
        } ?? "no element"
        return "- \(issue.compactDescription) (\(element)): \(issue.detailedDescription)"
    }
}

/// Every test in ``AccessibilityAuditUITests``, in light mode.
@MainActor
final class AccessibilityAuditLightUITests: AccessibilityAuditUITests {
    override static var appearance: Appearance { .light }
}
