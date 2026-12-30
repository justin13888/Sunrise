import XCTest

/// The commands an iPad's keyboard runs beyond the lists: the palette, the
/// ways out of a field, the calendar and its tray, and keys the user changed.
/// `docs/08-features/keyboard.md`.
@MainActor
final class PadCommandUITests: PadKeyboardTestCase {
    /// Return on the hardware keyboard runs the command the palette has
    /// highlighted.
    func testReturnRunsThePalettesCommand() throws {
        openVault()
        let field = openPalette()
        field.typeText("gti")

        pressReturn()

        XCTAssertTrue(waitUntil(timeout: 10) { !field.exists }, "Return closed the palette")
        XCTAssertTrue(app.navigationBars["Inbox"].appears(within: 10), "and went to the Inbox")
    }

    /// A stream and a task are in the palette by name.
    func testThePaletteFindsATask() throws {
        openVault()
        capture("Renew passport")
        showInbox()
        let field = openPalette()
        field.typeText("passp")
        XCTAssertTrue(app.buttons["Renew passport, Task"].appears(within: 10), "the task is listed")

        pressReturn()

        let title = app.descendants(matching: .any)["taskEditor.title"].firstMatch
        XCTAssertTrue(title.appears(within: 10), "Return opened the task")
    }

    /// Vim's `:` on the rows. It is Shift with another key, which iOS does not
    /// report as `:`, so it is a key command there.
    func testColonOpensThePaletteInVimMode() throws {
        openVault()
        capture("Renew passport")
        turnOnVimMode()

        let field = app.textFields["palette.field"]
        let opened = pressing(until: { field.exists }, {
            app.typeKey("1", modifierFlags: .command)
            app.typeKey(";", modifierFlags: .shift)
        })
        XCTAssertTrue(opened, ": opened the palette")
    }

    /// `?` with vim mode on. Vim's `/` is on the same key of a U.S. keyboard,
    /// and took the press: it opened Search.
    func testAQuestionMarkOpensTheSheetInVimMode() throws {
        openVault()
        capture("Renew passport")
        turnOnVimMode()

        let opened = pressing(until: cheatSheetIsOpen, {
            app.typeKey("1", modifierFlags: .command)
            app.typeKey("/", modifierFlags: .shift)
        })
        XCTAssertTrue(opened, "? opened the sheet")
    }

    /// A planning key on a block of the calendar: ⌘↓ gives the block the
    /// keyboard, ⌥↓ plans it, and Return asks which events, for it repeats.
    func testAPlanningKeyMovesABlock() throws {
        relaunch(adding: ["-sunrise-ui-test-weekly-block"])
        app.typeKey(.escape, modifierFlags: [])
        openVault()
        showCalendar()
        let block = label("Studio hours, ")
        XCTAssertTrue(block.appears(within: 10), "the block is on the grid")
        let before = block.label

        let plan = app.descendants(matching: .any)["calendar-plan-summary"].firstMatch
        XCTAssertTrue(
            pressing(until: { plan.exists }, {
                app.typeKey(.downArrow, modifierFlags: .command)
                app.typeKey(.downArrow, modifierFlags: .option)
            }),
            "⌥↓ planned the block"
        )
        pressReturn()
        activate(app.buttons["block-reach.thisEvent"].firstMatch, named: "This Event")
        XCTAssertTrue(waitUntil(timeout: 10) { !plan.exists }, "the plan was written")
        XCTAssertTrue(
            waitUntil(timeout: 10) { self.label("Studio hours, ").label != before },
            "it moved from \(before)"
        )
    }

    /// The same with `+` for the key, which is Shift with another one. iOS
    /// reports that press as its `=`, so it is a key command there.
    func testASymbolGivenToAPlanningKeyMovesABlock() throws {
        relaunch(adding: ["-sunrise-ui-test-weekly-block"])
        app.typeKey(.escape, modifierFlags: [])
        openVault()
        change("block.planLater")
        app.typeKey("=", modifierFlags: .shift)
        let label = app.staticTexts["keys.block.planLater.label"]
        XCTAssertTrue(waitUntil(timeout: 5) { label.exists && label.label == "+" }, "+ is its key now")
        closeSettings()

        showCalendar()
        let plan = app.descendants(matching: .any)["calendar-plan-summary"].firstMatch
        XCTAssertTrue(
            pressing(until: { plan.exists }, {
                app.typeKey(.downArrow, modifierFlags: .command)
                app.typeKey("=", modifierFlags: .shift)
            }),
            "+ planned the block"
        )
    }

    /// ⌘. gives the keyboard from the capture field to the rows, where `?`
    /// then answers.
    func testCommandPeriodLeavesTheCaptureField() throws {
        openVault()
        capture("Renew passport")
        let field = app.textFields["capture.field"]
        activate(field, named: "the capture field")

        let left = pressing(until: { !self.hasKeyboard(field) }, {
            app.typeKey(".", modifierFlags: .command)
        })
        XCTAssertTrue(left, "⌘. took the keyboard out of the field")
        XCTAssertTrue(
            pressing(until: cheatSheetIsOpen, { app.typeKey("/", modifierFlags: .shift) }),
            "and gave it to the rows"
        )
    }

    /// The same from the inspector's title.
    func testCommandPeriodLeavesTheInspector() throws {
        openVault()
        capture("Renew passport")
        let title = app.descendants(matching: .any)["taskEditor.title"].firstMatch
        let ready = pressing(until: { title.exists }, {
            app.typeKey("1", modifierFlags: .command)
            app.typeKey("j", modifierFlags: [])
        })
        XCTAssertTrue(ready, "J put the cursor on the row")
        activate(title, named: "the inspector's title field")

        let opened = pressing(until: cheatSheetIsOpen, {
            app.typeKey(".", modifierFlags: .command)
            app.typeKey("/", modifierFlags: .shift)
        })
        XCTAssertTrue(opened, "⌘. gave the keyboard back to the rows, where ? answers")
    }

    /// A key changed in Settings is the key at once, and one that is taken is
    /// refused by name.
    func testAKeyIsChangedInSettings() throws {
        openVault()
        change("application.inbox")

        // iOS gives this key a name for its character: UIKeyInputF5.
        app.typeKey(.F5, modifierFlags: [])
        let refusal = app.descendants(matching: .any)["keys.refusal"].firstMatch
        XCTAssertTrue(refusal.appears(within: 5), "a function key will not do")
        XCTAssertTrue(refusal.label.contains("not the same on every keyboard"), refusal.label)
        app.typeKey("1", modifierFlags: .command)
        XCTAssertTrue(waitUntil(timeout: 5) { refusal.label.contains("Go to") }, "⌘1 is taken")
        XCTAssertTrue(refusal.label.contains("Go to Today"), "and it says by what: \(refusal.label)")
        app.typeKey("j", modifierFlags: .command)
        let label = app.staticTexts["keys.application.inbox.label"]
        XCTAssertTrue(waitUntil(timeout: 5) { label.exists && label.label == "⌘J" }, "⌘J is its key now")

        closeSettings()
        let inbox = app.navigationBars["Inbox"]
        XCTAssertTrue(
            pressing(until: { inbox.exists }, { app.typeKey("j", modifierFlags: .command) }),
            "⌘J shows the Inbox"
        )
    }

    /// The palette over the calendar takes a `?` as text, though the grid
    /// answers it as a key.
    func testTheCalendarAnswersAQuestionMarkAndThePaletteTypesIt() throws {
        openVault()
        showCalendar()
        XCTAssertTrue(
            pressing(until: cheatSheetIsOpen, { app.typeKey("/", modifierFlags: .shift) }),
            "? on the calendar"
        )
        XCTAssertTrue(app.staticTexts["Next Block"].exists || label("Next Block").exists, "with its own keys")
        closeCheatSheet()

        let field = openPalette()
        field.typeText("x?")
        XCTAssertEqual(field.value as? String, "x?")
    }

    /// ⇧⌘T opens the tray beside the grid. Return places the first task in a
    /// free slot, a planning key moves it, Return writes it.
    func testATaskIsPlacedFromTheTrayByKeyboard() throws {
        openVault()
        // From the Inbox, so it has no day and is in the tray whatever is shown.
        showInbox()
        capture("Renew passport")
        openTray()
        // Tomorrow, whose every slot is still free.
        app.typeKey(.rightArrow, modifierFlags: .command)
        let row = trayRow("Renew passport")
        XCTAssertTrue(row.appears(within: 10), "the task is in the tray")

        let apply = app.buttons["calendar-tray.apply"]
        XCTAssertTrue(
            pressing(until: { apply.exists }, { pressReturn() }),
            "Return planned it"
        )
        let when = app.staticTexts["calendar-tray.when"]
        let first = when.label
        app.typeKey(.downArrow, modifierFlags: .option)
        XCTAssertTrue(waitUntil(timeout: 5) { when.label != first }, "⌥↓ moved the plan from \(first)")
        pressReturn()

        XCTAssertTrue(waitUntil(timeout: 10) { !row.exists }, "it has a time, so it left the tray")
        XCTAssertTrue(label("Renew passport").appears(within: 10), "and is on the grid")
        XCTAssertTrue(
            pressing(until: { !self.tray.exists }, { app.typeKey("t", modifierFlags: [.command, .shift]) }),
            "⇧⌘T closed the tray"
        )
    }

    /// With `/` for the tray's Place, Shift with it is still `?` on a row of
    /// the tray, and opens the sheet rather than place the task (#1618).
    ///
    /// The task is captured before the key is set. A simulator of a region with
    /// more than one keyboard can change the layout as a field is first typed
    /// in: in Canada from one that has `/` on this key to one that has É, so
    /// that a key set before that was another one in the tray (#1657).
    func testPlaceSetToSlashLeavesTheQuestionMark() throws {
        openVault()
        showInbox()
        capture("Renew passport")
        dismissKeyboard()
        change("tray.placeTask")
        app.typeKey("/", modifierFlags: [])
        let label = app.staticTexts["keys.tray.placeTask.label"]
        XCTAssertTrue(waitUntil(timeout: 5) { label.exists && label.label != "↩" }, "it has another key now")
        // A simulator takes the Mac's region. `mise run ios-app` gives its iPad
        // the US keyboard.
        try XCTSkipIf(label.label != "/", "this keyboard types \(label.label) where a US one has /")
        closeSettings()

        let apply = app.buttons["calendar-tray.apply"]
        openTray()
        app.typeKey(.rightArrow, modifierFlags: .command)
        XCTAssertTrue(trayRow("Renew passport").appears(within: 10), "the task is in the tray")
        XCTAssertTrue(
            pressing(until: { apply.exists }, { app.typeKey("/", modifierFlags: []) }), "/ planned the task"
        )
        XCTAssertTrue(
            pressing(until: cheatSheetIsOpen, { app.typeKey("/", modifierFlags: .shift) }),
            "? opened the sheet"
        )
        closeCheatSheet()
        XCTAssertTrue(apply.exists, "and did not write the plan, as Place does then")
    }

    /// The sheet of shortcuts takes the keyboard from the tray's row, and gives
    /// it back as it closes: the next Place is the row's again (#1631).
    ///
    /// ⌘5 comes straight from the capture field, which still has the keyboard.
    /// XCTest can then keep its hardware keyboard attached for a minute, and
    /// while one is attached a row takes the keyboard only by itself (#1636).
    func testTheTraysRowHasTheKeyboardAgainAfterTheShortcutSheet() throws {
        try openTrayStraightFromACapture(of: "Renew passport")
        app.typeKey(.rightArrow, modifierFlags: .command)
        XCTAssertTrue(trayRow("Renew passport").appears(within: 10), "the task is in the tray")
        XCTAssertTrue(
            pressing(until: cheatSheetIsOpen, { app.typeKey("/", modifierFlags: .shift) }),
            "? opened the sheet"
        )
        closeCheatSheet()

        let apply = app.buttons["calendar-tray.apply"]
        XCTAssertTrue(pressing(until: { apply.exists }, { pressReturn() }), "Return planned the task")
    }

    /// ↓ walks past the foot of the tray, and the row it reaches is on screen
    /// and is the one Return places.
    func testDownWalksTheTrayPastItsFoot() throws {
        openVault()
        showInbox()
        let titles = (1...26).map { "Task \($0)" }
        // Not `capture`, which waits to see each: they do not fit the Inbox.
        let field = app.textFields["capture.field"]
        field.tap()
        for title in titles {
            field.typeText(title + "\n")
            let taken = waitUntil(timeout: 5) { !((field.value as? String) ?? "").contains("Task") }
            XCTAssertTrue(taken, "\(title) was captured")
        }
        // Not ⌘5 from the field: XCTest on iPadOS 27.0 can then wait for two
        // minutes at each of the keys below (`openTrayStraightFromACapture`).
        dismissKeyboard()
        openTray()
        app.typeKey(.rightArrow, modifierFlags: .command)
        XCTAssertTrue(tray.appears(within: 10))
        let rows = app.descendants(matching: .any).matching(identifier: "calendar-tray.task")
        XCTAssertTrue(rows.firstMatch.appears(within: 10))
        // The newest is first, so the first captured is at the end.
        let last = trayRow(titles[0])
        XCTAssertTrue(trayRow(titles[25]).isHittable)
        XCTAssertFalse(last.exists && last.isHittable, "the last row is past the foot")
        // Four more than the steps there are: one pressed in the moment before a
        // row has the keyboard moves nothing, and at the end neither does ↓.
        for _ in 0..<(titles.count + 3) { app.typeKey(.downArrow, modifierFlags: []) }
        XCTAssertTrue(waitUntil(timeout: 5) { last.exists && last.isHittable }, "the tray is at its end")

        pressReturn()
        let apply = last.descendants(matching: .button).matching(identifier: "calendar-tray.apply").firstMatch
        XCTAssertTrue(apply.appears(within: 10), "Return planned the last row")
        XCTAssertTrue(apply.isHittable)
    }

    /// The same by dragging the row onto the grid.
    func testATaskIsDraggedFromTheTray() throws {
        openVault()
        // From the Inbox, so it has no day and is in the tray whatever is shown.
        showInbox()
        capture("Renew passport")
        openTray()
        app.typeKey(.rightArrow, modifierFlags: .command)
        let row = trayRow("Renew passport")
        XCTAssertTrue(row.appears(within: 10), "the task is in the tray")

        let from = row.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.5))
        let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
        from.press(forDuration: 1.0, thenDragTo: to, withVelocity: .slow, thenHoldForDuration: 1.0)

        XCTAssertTrue(waitUntil(timeout: 10) { !row.exists }, "the drop gave it a time")
        XCTAssertTrue(app.descendants(matching: .any)["calendar-task"].firstMatch.appears(within: 10))
    }

    /// Settings, with the binding called `slot` waiting for its new key.
    private func change(_ slot: String) {
        XCTAssertTrue(
            pressing(until: { self.app.buttons["Done"].exists }, {
                app.typeKey(",", modifierFlags: .command)
            }),
            "⌘, opened Settings"
        )
        let customize = app.buttons["account.keys"]
        reveal(customize, named: "Customize Shortcuts")
        activate(customize, named: "Customize Shortcuts")
        let change = app.buttons["keys.\(slot).change"]
        // Slowly: a flick can carry the row past the top.
        for _ in 0..<40 where !(change.exists && change.isHittable) { app.swipeUp(velocity: .slow) }
        activate(change, named: "Change of \(slot)")
    }

    private func closeSettings() {
        activate(app.buttons["keys.done"], named: "the sheet's Done")
        activate(app.buttons["Done"].firstMatch, named: "Settings' Done")
    }

    private func turnOnVimMode(file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(
            pressing(until: cheatSheetIsOpen, { app.typeKey("/", modifierFlags: .command) }),
            "⌘/ opened the sheet", file: file, line: line
        )
        let toggle = app.switches["cheatsheet.vim"]
        reveal(toggle, named: "the vim switch")
        activate(toggle.switches.firstMatch, named: "the vim switch", file: file, line: line)
        XCTAssertTrue(
            waitUntil(timeout: 5) { toggle.value as? String == "1" }, "vim mode is on", file: file, line: line
        )
        closeCheatSheet()
    }

    /// By its button: Escape does not reach an app in the simulator (#1537).
    private func closeCheatSheet() {
        activate(app.buttons["Done"].firstMatch, named: "the sheet's Done")
        XCTAssertTrue(waitUntil(timeout: 10) { !self.cheatSheetIsOpen() }, "the sheet closed")
    }

    private var tray: XCUIElement { app.descendants(matching: .any)["calendar-tray"].firstMatch }

    private func trayRow(_ title: String) -> XCUIElement {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'calendar-tray.task' AND label == %@", title))
            .firstMatch
    }

    private func label(_ start: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH %@", start)).firstMatch
    }

    private func hasKeyboard(_ element: XCUIElement) -> Bool {
        element.value(forKey: "hasKeyboardFocus") as? Bool == true
    }

    private func showCalendar(file: StaticString = #filePath, line: UInt = #line) {
        let bar = app.navigationBars["Calendar"]
        let shown = pressing(until: { bar.exists }, { app.typeKey("5", modifierFlags: .command) })
        XCTAssertTrue(shown, "⌘5 showed the calendar", file: file, line: line)
    }

    private func openTray(file: StaticString = #filePath, line: UInt = #line) {
        showCalendar(file: file, line: line)
        let opened = pressing(until: { self.tray.exists }, {
            app.typeKey("t", modifierFlags: [.command, .shift])
        })
        XCTAssertTrue(opened, "⇧⌘T opened the tray", file: file, line: line)
    }

    private func openPalette(file: StaticString = #filePath, line: UInt = #line) -> XCUIElement {
        let field = app.textFields["palette.field"]
        let opened = pressing(until: { field.exists }, {
            app.typeKey("p", modifierFlags: [.command, .shift])
        })
        XCTAssertTrue(opened, "⇧⌘P opened the palette", file: file, line: line)
        return field
    }
}

extension PadCommandUITests {
    /// Capture a task in a new vault, then ⌘5 from the field itself, and the
    /// tray.
    ///
    /// On iPadOS 27.0 XCTest can then wait a minute at every step, 11 minutes in
    /// all. UIKit says twice that one animation of the software keyboard began
    /// and once that it ended, and XCTest counts one that never ends (#1638).
    /// The app is not affected. So a start that waited is made once more, from
    /// an empty vault. The second is kept as it is, and what the test asserts is
    /// asked of either.
    private func openTrayStraightFromACapture(of title: String) throws {
        for isFirst in [true, false] {
            openVault()
            showInbox()
            capture(title)
            let began = Date.now
            openTray()
            guard isFirst, Date.now.timeIntervalSince(began) > 50 else { return }
            app.terminate()
            try FileManager.default.removeItem(at: try XCTUnwrap(scratch))
            relaunch(adding: [])
        }
    }
}
