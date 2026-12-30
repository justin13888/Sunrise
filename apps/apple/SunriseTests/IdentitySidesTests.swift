import Foundation
import Testing
@testable import Sunrise

/// The choice between two replacements of the account identity (ADR-0089).
struct IdentitySidesTests {
    private func side(
        removed: Bool = false, names: Bool = true, followed: Bool = false
    ) -> IdentitySideRow {
        IdentitySideRow(
            identityRef: "idn_1", replacedIdentityId: "00", maker: "abcdef", makerName: "Old laptop",
            makerRemoved: removed, madeAtMs: 1, devices: ["Phone", "Tablet"], unknownDevices: 2,
            namesThisDevice: names, followed: followed
        )
    }

    private func confirmation(_ side: IdentitySideRow) -> String {
        IdentitySidesModel.confirmation(of: side, made: "today", device: "Mac")
    }

    @Test
    func theConfirmationNamesTheMakerAndWarnsOfARemovedOne() {
        let plain = confirmation(side())
        #expect(plain.contains("Old laptop") && plain.contains("today"))
        let warning = L10n.IdentitySides.confirmRemoved(name: "Old laptop")
        #expect(confirmation(side(removed: true)).hasPrefix(warning))
        let leftOut = L10n.IdentitySides.leavesOut(device: "Mac")
        #expect(confirmation(side(names: false)).hasSuffix(leftOut))
    }

    @Test
    func aSideSaysWhomItKeepsAndWhoFollowsIt() {
        let lines = IdentitySidesModel.lines(of: side(followed: true), device: "Mac")
        #expect(lines.first == L10n.IdentitySides.followed(device: "Mac"))
        #expect(lines.contains { $0.contains("Phone") && $0.contains("Tablet") })
        #expect(lines.last == L10n.IdentitySides.keepsUnknown(count: 2))
        let removed = IdentitySidesModel.lines(of: side(removed: true), device: "Mac")
        #expect(removed.first == L10n.IdentitySides.makerRemoved)
    }

    @Test
    func aChoiceSaysWhatIsLeftToDo() {
        let done = IdentitySidesModel.Choice(maker: "Phone", pairAgain: true, codeRetired: true)
        #expect(done.lines == [
            L10n.IdentitySides.chosen(name: "Phone"),
            L10n.IdentitySides.chosenPairAgain,
            L10n.IdentitySides.chosenCode
        ])
    }
}
