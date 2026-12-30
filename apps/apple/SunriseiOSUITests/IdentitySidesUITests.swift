import XCTest

/// The choice between two account identities, through the phone's Settings (ADR-0089).
@MainActor
final class IdentitySidesUITests: SunriseUITestCase {
    func testAnAccountIdentityIsChosenAndARemovedDevicesIsAStepFurtherAway() {
        relaunch(adding: ["-sunrise-ui-test-identity-sides"])
        createVault()
        openSettings()
        chooseBetweenIdentities { self.reveal($0, named: $1) }
    }
}
