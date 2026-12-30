import XCTest

/// The choice between two account identities, through the phone's Settings (ADR-0089).
@MainActor
final class IdentitySidesUITests: SunriseUITestCase {
    func testAnAccountIdentityIsChosenAndNoOtherDeviceIsTheSafeAnswer() {
        relaunch(adding: ["-sunrise-ui-test-identity-sides"])
        createVault()
        openSettings()
        chooseBetweenIdentities { self.reveal($0, named: $1) }
    }

    func testASideThatChangesBeforeTheAnswerIsAskedAboutOnceMore() {
        relaunch(adding: ["-sunrise-ui-test-identity-sides", "-sunrise-ui-test-identity-side-changes"])
        createVault()
        openSettings()
        chooseASideThatChanges { self.reveal($0, named: $1) }
    }
}
