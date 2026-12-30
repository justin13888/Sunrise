import Foundation
import Testing
@testable import Sunrise

/// A removal that ends the recovery code says so before and after (ADR-0089 §6).
struct DeviceListCodeRetiredTests {
    @Test
    func theConfirmationSaysFirstThatTheCodeEnds() {
        let plain = DeviceListSection.removeConfirmMessage(retiresCode: false)
        let warned = DeviceListSection.removeConfirmMessage(retiresCode: true)
        #expect(plain == L10n.Devices.removeConfirmMessage)
        #expect(warned.hasPrefix(L10n.Devices.removeRetiresCode))
        #expect(warned.hasSuffix(plain))
    }

    @Test(arguments: [true, false])
    @MainActor
    func theReportCarriesThatTheCodeEnded(ended: Bool) {
        let outcome = CommandOutcome(
            entity: "dev_00000000000000000000000000",
            state: nil,
            opId: String(repeating: "0", count: 32),
            seq: 1,
            softViolations: [],
            unrotatedStreams: [],
            revocationGated: false,
            revocationUnwound: [],
            recoveryCodeRetired: ended
        )
        let done = DeviceListModel.Revocation(
            nickname: "Old laptop",
            outcome: outcome,
            relayPending: false
        )
        #expect(done.codeRetired == ended)
    }
}
