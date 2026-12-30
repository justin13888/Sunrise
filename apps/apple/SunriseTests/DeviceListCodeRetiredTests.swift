import Foundation
import Testing
@testable import Sunrise

/// A removal that ends the recovery code says so before and after (ADR-0089 §6).
struct DeviceListCodeRetiredTests {
    private func row(
        retires: Bool = false, leaves: Bool = false, revoked: Bool = false, unfinished: Bool = false
    ) -> DeviceListModel.DeviceRow {
        DeviceListModel.DeviceRow(
            id: "dev_1", deviceID: "01", nickname: "Old laptop", platform: "mac", revoked: revoked,
            readBounded: false, current: true, admittedAfterRevocation: false,
            revokedByAuthority: false, withdrawable: false, removalRetiresCode: retires,
            removalLeavesIdentity: leaves, removalUnfinished: unfinished, isThisDevice: false
        )
    }

    private func message(_ row: DeviceListModel.DeviceRow, caughtUp: Bool = true) -> String {
        DeviceListSection.removeConfirmMessage(.init(row: row, caughtUp: caughtUp), device: "Mac")
    }

    @Test
    func theConfirmationSaysFirstWhatThePersonHasToDo() {
        let plain = message(row())
        #expect(plain == L10n.Devices.removeConfirmMessage)
        #expect(message(row(retires: true)).hasPrefix(L10n.Devices.removeRetiresCode))
        #expect(message(row(retires: true)).hasSuffix(plain))
        let elsewhere = L10n.Devices.removeUnfinished(device: "Mac")
        #expect(message(row(leaves: true)).hasPrefix(elsewhere))
        #expect(message(row(), caughtUp: false) == "\(plain)\n\n\(L10n.Devices.removeOffline)")
    }

    @Test
    func aRemovalThatIsNotFinishedCanBeMadeAgain() {
        #expect(DeviceListSection.canRemove(row()))
        #expect(!DeviceListSection.canRemove(row(revoked: true)))
        #expect(DeviceListSection.canRemove(row(revoked: true, unfinished: true)))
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
            recoveryCodeRetired: ended,
            identityNotReplaced: !ended
        )
        let done = DeviceListModel.Revocation(
            nickname: "Old laptop",
            outcome: outcome,
            relayPending: false
        )
        #expect(done.codeRetired == ended)
        #expect(done.unfinished == !ended)
    }
}
