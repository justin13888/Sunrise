import XCTest

/// Restoring an account from its recovery code, driven through the phone's
/// screens against a seeded relay (#458).
///
/// `SunriseTests/RestoreFromCodeModelTests` covers the model against a stub
/// relay and `crates/sunrise-e2e/tests/apple_recovers_an_account.rs` covers the
/// seam against a real one; this is the screen between them. The harness
/// founds an account holding one task on the relay the runner names, and the
/// test types that account's code into onboarding's restore sheet.
///
/// Its task in the Inbox is what matters: a restore that opened an empty vault
/// would pass every step before it. The lost device is then removed, which ends
/// the recovery code, and is said before and after (ADR-0089).
@MainActor
final class RestoreFromCodeUITests: SunriseUITestCase {
    func testTheRecoveryCodeRestoresTheAccountAndRemovesTheLostDevice() throws {
        let code = try relaunchAgainstSeededRelay()
        restoreFromRecoveryCode(code)

        activate(app.tabBars.buttons["Browse"], named: "the Browse tab", timeout: 20)
        // The cell rather than the identifier, as `TabShellUITests` explains:
        // the row's label splits into an image and a text that share it.
        let inbox = app.cells.containing(.staticText, identifier: "sidebar.inbox").firstMatch
        activate(inbox, named: "the Inbox row in Browse")
        XCTAssertTrue(
            app.staticTexts["Renew passport"].appears(within: 20),
            "the task the lost device wrote is in the restored Inbox"
        )

        activate(app.navigationBars.buttons.firstMatch, named: "the way back to Browse")
        activate(app.buttons["more"], named: "Browse's More menu")
        chooseSettingsInTheMenu()
        let lost = app.staticTexts.matching(identifier: "sunrise-device").element(boundBy: 0)
        reveal(lost, named: "the lost device")
        lost.swipeLeft()
        activate(app.buttons["devices.revoke"].firstMatch, named: "the row's Remove button")
        confirmTheRemovalThatEndsTheCode { self.reveal($0, named: $1) }
    }
}
