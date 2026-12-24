import XCTest

/// From the locked screen to a new vault and back (#1462), through the Mac
/// window.
///
/// The harness keeps the vault's key in memory, so launching again on the same
/// scratch directory is a vault whose key is gone.
@MainActor
final class StartFreshUITests: SunriseUITestCase {
    override func tearDown() async throws {
        let scratch = self.scratch
        try await super.tearDown()
        guard let scratch else { return }
        // The vaults set aside are the scratch directory's siblings.
        let parent = scratch.deletingLastPathComponent()
        let names = try FileManager.default.contentsOfDirectory(atPath: parent.path(percentEncoded: false))
        for name in names where name.hasPrefix("\(scratch.lastPathComponent).set-aside-") {
            try? FileManager.default.removeItem(at: parent.appending(path: name))
        }
    }

    func testAVaultWithNoKeyIsSetAsideForANewOneAndPutBack() throws {
        createVault()
        XCTAssertTrue(
            app.buttons["Settings"].firstMatch.appears(within: 20),
            "the first vault is made before the app is closed on it"
        )
        relaunch(adding: [])

        let id = app.staticTexts["vaultFacts.id"].firstMatch
        XCTAssertTrue(id.appears(within: 20), "the locked screen says which vault this is")
        let old = text(id)

        activate(app.buttons["startFresh"].firstMatch, named: "Start fresh")
        activate(app.buttons["startFresh.confirm"].firstMatch, named: "the question's Start Fresh")
        createVault()

        openSettings()
        let current = app.staticTexts["vaultFacts.id"].firstMatch
        XCTAssertTrue(current.appears(within: 20), "Settings says which vault this is")
        XCTAssertNotEqual(text(current), old, "the new vault is another one")

        let list = app.disclosureTriangles["Vaults set aside (1)"].firstMatch
        scrollSettings(to: list)
        // The triangle itself, which is drawn this far into the row's frame.
        list.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0.5))
            .withOffset(CGVector(dx: 24, dy: 0))
            .click()
        let putBack = app.buttons["setAside.restore"].firstMatch
        XCTAssertTrue(putBack.appears(within: 10), "the list unfolds")
        scrollSettings(to: putBack)
        activate(putBack, named: "Put back")
        activate(app.buttons["setAside.restore.confirm"].firstMatch, named: "the question's Put back")

        XCTAssertTrue(
            app.buttons["locked.retry"].appears(within: 20),
            "the first vault is back, and its key is still gone"
        )
        XCTAssertEqual(text(app.staticTexts["vaultFacts.id"].firstMatch), old)
    }

    private func text(_ element: XCUIElement) -> String {
        element.label.isEmpty ? (element.value as? String ?? "") : element.label
    }

    /// Settings is a sheet taller than its window: scroll until all of
    /// `element` is inside the form. By frame, because a row under the sheet's
    /// footer still reports itself hittable.
    private func scrollSettings(to element: XCUIElement) {
        let form = app.sheets.firstMatch.scrollViews.firstMatch
        for _ in 0 ..< 20 where element.frame.maxY > form.frame.maxY - 20 {
            form.scroll(byDeltaX: 0, deltaY: -120)
        }
    }

    private func openSettings() {
        activate(app.buttons["Settings"].firstMatch, named: "the toolbar's Settings button")
    }
}
