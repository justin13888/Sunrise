import XCTest

/// The Account screen's four `account.*` controls, read rather than only
/// written (#287).
///
/// `AccountView` has carried these identifiers for as long as it has had the
/// controls, and until this suite nothing read one of them: a rename, a moved
/// modifier or a row that stopped rendering cost nothing at build time and
/// nothing at test time. Two of the four are load-bearing — switching vault
/// closes the open one, and **Add a device…** starts a pairing that seals a
/// root to new hardware — so each is asserted on screen, enabled, and doing
/// what pressing it promises.
///
/// Two classes because the harness has two configurations. The default is the
/// single-vault session every other suite runs, in which `AccountView` hides
/// the Vaults section outright; ``MultiVaultAccountUITests`` opts into the
/// registry-backed session that puts it on screen.
@MainActor
final class AccountUITests: SunriseUITestCase {
    /// The vim-motions toggle is on the screen and flips the setting.
    ///
    /// The setting persists in the app's `UserDefaults`, which outlives this
    /// test in the simulator's container, so the test reads where it started,
    /// asserts the flip, and puts it back rather than assuming either value.
    func testTheVimModeToggleFlipsAndFlipsBack() throws {
        createVault()
        openSettings()

        let toggle = app.switches["account.vimMode"]
        reveal(toggle, named: "the vim-motions toggle")
        let before = try XCTUnwrap(toggle.value as? String, "the toggle reports a value")

        flip(toggle)
        XCTAssertTrue(
            waitUntil(timeout: 10) { (toggle.value as? String) != before },
            "pressing the vim-motions toggle changes its value from \(before)"
        )

        flip(toggle)
        XCTAssertTrue(
            waitUntil(timeout: 10) { (toggle.value as? String) == before },
            "pressing it again restores \(before), so the next run starts where this one did"
        )
    }

    /// The single-vault harness hides the Vaults section, as `AccountView`
    /// documents.
    ///
    /// The negative half of ``MultiVaultAccountUITests``: without it, a harness
    /// that quietly started building a registry would move every other suite
    /// onto a configuration none of them was written against.
    func testTheSingleVaultHarnessHasNoVaultControls() throws {
        createVault()
        openSettings()

        reveal(app.switches["account.vimMode"], named: "the vim-motions toggle")
        for identifier in ["account.vaultPicker", "account.addVault", "account.addDevice"] {
            XCTAssertFalse(
                app.descendants(matching: .any)[identifier].exists,
                "\(identifier) is absent when the session has no registry"
            )
        }
    }
}

/// The three Account controls that exist only with a vault registry.
@MainActor
final class MultiVaultAccountUITests: SunriseUITestCase {
    override func setUp() async throws {
        try await super.setUp()
        relaunch(adding: ["-sunrise-ui-test-multi-vault"])
    }

    /// The picker and both buttons are on screen and enabled on a vault this
    /// device created, and **Add a device…** opens the pairing sheet.
    ///
    /// A vault created here founded its account, so it holds the signing key
    /// and can sponsor a pairing; a disabled **Add a device…** on it would be
    /// the `canSponsorPairing` snapshot gone wrong.
    func testTheVaultControlsAreOnScreenAndAddADeviceOpensPairing() throws {
        createVault()
        openSettings()

        let picker = app.buttons["account.vaultPicker"]
        let addVault = app.buttons["account.addVault"]
        let addDevice = app.buttons["account.addDevice"]
        reveal(picker, named: "the vault picker")
        for (element, name) in [
            (picker, "the vault picker"),
            (addVault, "Add a vault…"),
            (addDevice, "Add a device…")
        ] {
            XCTAssertTrue(element.waitForExistence(timeout: 10), "\(name) is on screen")
            XCTAssertTrue(element.isEnabled, "\(name) is enabled on a vault this device created")
        }

        activate(addDevice, named: "Add a device…")
        let cancel = app.buttons["pairing.cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 10), "the pairing sheet is presented")
        activate(cancel, named: "the pairing sheet's Cancel button")
        XCTAssertTrue(
            waitUntil(timeout: 10) { !cancel.exists },
            "cancelling the pairing sheet dismisses it"
        )
        XCTAssertTrue(addDevice.waitForExistence(timeout: 10), "and leaves the Account screen behind it")
    }

    /// **Add a vault…** opens a new, empty vault, and the picker switches back.
    ///
    /// The end-to-end claim the two controls make together: the new vault lands
    /// on first run because it has no key and no directory, and choosing the
    /// first vault again closes the new one and reopens the old one under the
    /// key this process created it with — not first run, which would mean the
    /// switch lost the key, and not the locked screen, which would mean it
    /// opened the wrong directory.
    func testAddingAVaultOpensItAndThePickerSwitchesBack() throws {
        createVault()
        openSettings()

        let addVault = app.buttons["account.addVault"]
        reveal(addVault, named: "Add a vault…")
        activate(addVault, named: "Add a vault…")

        let alert = app.alerts["Add a vault"]
        XCTAssertTrue(alert.waitForExistence(timeout: 10), "Add a vault… asks for a name")
        let name = alert.textFields.firstMatch
        enter("Second", into: name, named: "the new vault's name field")
        activate(alert.buttons["Add"], named: "the alert's Add button")

        // A new vault has no key and no directory, so it lands on first run.
        createVault()
        openSettings()

        let picker = app.buttons["account.vaultPicker"]
        reveal(picker, named: "the vault picker")
        activate(picker, named: "the vault picker")
        let first = app.buttons["My vault"]
        XCTAssertTrue(first.waitForExistence(timeout: 10), "the picker lists the first vault")
        XCTAssertTrue(app.buttons["Second"].exists, "and the one just added")
        activate(first, named: "the first vault in the picker")

        let today = app.tabBars.buttons["Today"]
        XCTAssertTrue(
            waitUntil(timeout: 30) { today.exists && !self.app.navigationBars["Settings"].exists },
            "switching closes the Settings sheet and reopens a vault behind it"
        )
        XCTAssertFalse(
            app.buttons["onboarding.create"].exists,
            "the first vault reopened under its key rather than landing on first run"
        )
    }
}

// MARK: - Reaching the screen

extension SunriseUITestCase {
    /// Open Settings from Browse's More menu, where the phone keeps it.
    func openSettings(file: StaticString = #filePath, line: UInt = #line) {
        activate(app.tabBars.buttons["Browse"], named: "the Browse tab", file: file, line: line)
        activate(app.buttons["more"], named: "Browse's More menu", file: file, line: line)
        chooseSettingsInTheMenu(file: file, line: line)
    }

    /// Choose Settings in Browse's open More menu, and wait for its sheet.
    ///
    /// Settings is the second item, above the fold of a phone's menu. In CI run
    /// 51881238701, where it was the last, a tap on it sent as the menu finished
    /// opening was lost: the recording shows the menu open and untouched for the
    /// ten seconds the test then waited. So a menu that is still open is asked
    /// again.
    func chooseSettingsInTheMenu(file: StaticString = #filePath, line: UInt = #line) {
        let item = app.buttons["Settings"].firstMatch
        let sheet = app.navigationBars["Settings"]
        activate(item, named: "Settings in the More menu", file: file, line: line)
        for _ in 0..<2 where !sheet.appears(within: 5) && item.exists {
            activate(item, named: "Settings in the More menu, again", file: file, line: line)
        }
        XCTAssertTrue(sheet.appears(within: 10), "the Settings sheet is presented", file: file, line: line)
    }

    /// Scroll the form in front, Settings or a task's page, until `element` is
    /// built and hittable.
    ///
    /// The form is a lazily built list: a row below the fold does not exist in
    /// the tree until it is scrolled to, so waiting for it would wait forever.
    /// A row over the home indicator counts as hittable and loses the tap to
    /// the system, so the form scrolls until the row is above it.
    ///
    /// Each step is shorter than what the form shows, so no row is built and
    /// gone again between two looks. `swipeUp` flings the form by 670 to 700
    /// points on an iPhone, whose sheet shows 692, and past more than the
    /// 570 of an iPad's: "Customize Shortcuts" was then never seen (#1655).
    ///
    /// Give it an element without `firstMatch`. XCTest answers a `firstMatch`
    /// query by asking the app for one node after another, and for a row that
    /// is not built yet it asks for all of them, Browse behind the sheet
    /// included: about 700 requests at each look. On a loaded runner that
    /// took 12 s and then ran into XCTest's limit of 30 s (#1655). Any other
    /// query takes the tree in one request. Where more than one element can
    /// match, `element(boundBy: 0)` is the first of them.
    func reveal(
        _ element: XCUIElement,
        named name: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        let homeIndicator: CGFloat = 34
        let bottom = app.frame.maxY - homeIndicator
        var form: CGRect?
        // The last rows are nine steps down on an iPhone 17 Pro.
        for _ in 0..<20 {
            var below: CGFloat = 0
            if element.exists {
                below = element.frame.maxY - bottom
                if below <= 0, element.isHittable { return }
            }
            if form == nil {
                // A sheet can still be on its way, and one without a form
                // can only show its element.
                var isShown = false
                _ = waitUntil(timeout: 10) {
                    form = shownPartOfTheForm()
                    isShown = form == nil && element.exists && element.isHittable
                    return form != nil || isShown
                }
                if isShown { return }
                form = form ?? shownPartOfTheForm(orOfTheOnlyList: true)
                // Look again before the first step: the form may have come
                // only now, with the row in its upper part.
                if form != nil { continue }
            }
            guard let form else {
                return XCTFail(
                    "\(name) is not on screen, and there is no form to scroll to it", file: file, line: line
                )
            }
            let step = form.height * 0.8
            // The first points of a drag only start the scrolling.
            pull(form, up: below > 0 ? min(below + 30, step) : step)
        }
        XCTAssertTrue(
            element.exists && element.isHittable,
            "\(name) is reachable by scrolling the form",
            file: file,
            line: line
        )
    }

    /// What no bar covers of the form in front, or nil if there is none. The
    /// bars behind a sheet count too, which only makes the steps a little
    /// shorter.
    ///
    /// The list behind a sheet is covered, so nothing in it can be pressed.
    /// The cells are asked as well as the list: on iOS 26.5 and 27.0 the list
    /// of a task's page said that it was not hittable with nothing over it.
    /// `orOfTheOnlyList` takes a list that is alone whatever it says.
    private func shownPartOfTheForm(orOfTheOnlyList takesAny: Bool = false) -> CGRect? {
        let lists = app.collectionViews.allElementsBoundByIndex
        // Every list first, as the cells of a long one behind take a while to ask.
        let inFront = lists.first(where: \.isHittable)
            ?? lists.first { $0.cells.allElementsBoundByIndex.contains(where: \.isHittable) }
        guard let frame = (inFront ?? (takesAny && lists.count == 1 ? lists.first : nil))?.frame
        else { return nil }
        let above = app.navigationBars.allElementsBoundByIndex.map(\.frame.maxY)
        let under = app.tabBars.allElementsBoundByIndex.map(\.frame.minY)
        let top = max(frame.minY, above.max() ?? 0)
        let bottom = min(frame.maxY, under.min() ?? .infinity)
        guard bottom > top else { return nil }
        return CGRect(x: frame.minX, y: top, width: frame.width, height: bottom - top)
    }

    /// Drag `form` up by `distance` and hold, so that it stops there. Along
    /// its margin: a drag that starts on a control can be the control's.
    private func pull(_ form: CGRect, up distance: CGFloat) {
        // Frames are the screen's, and this coordinate's offsets the window's.
        let window = app.frame.origin
        let start = app.coordinate(withNormalizedOffset: .zero).withOffset(
            CGVector(dx: form.minX + 8 - window.x, dy: form.maxY - form.height * 0.08 - window.y)
        )
        start.press(
            forDuration: 0.05,
            thenDragTo: start.withOffset(CGVector(dx: 0, dy: -distance)),
            withVelocity: .slow,
            thenHoldForDuration: 0.3
        )
    }

    /// Press a SwiftUI `Toggle` in a form.
    ///
    /// The row is exposed as a switch whose centre is its label, and pressing
    /// the label of a form toggle does nothing on iOS; the nested switch is
    /// the control itself. The row can be hittable while its switch is still
    /// under the sheet's bottom edge, so the form scrolls until the switch is.
    func flip(_ toggle: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        let control = toggle.switches.element(boundBy: 0)
        if control.exists { reveal(control, named: "the toggle's switch", file: file, line: line) }
        activate(
            control.exists ? control : toggle,
            named: "the toggle's switch",
            file: file,
            line: line
        )
    }
}
