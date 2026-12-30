import Foundation
import Testing
@testable import Sunrise

/// The choice between two replacements of the account identity (ADR-0089).
struct IdentitySidesTests {
    private func side(
        doubted: Bool = false, names: Bool = true, followed: Bool = false, answered: Bool = false
    ) -> IdentitySideRow {
        IdentitySideRow(
            identityRef: followed ? "idn_0" : "idn_1", replacedIdentityId: "00",
            maker: "abcdef0123456789ffff", makerName: "Old laptop",
            makerShortId: "abcdef0123456789", makerRemoved: doubted, makerRemovedBy: nil,
            makerRemovedHere: doubted, removerRemoved: false, makerInAccount: !doubted,
            makerNewAfterRemoval: false, needsCare: doubted, madeAtMs: 1,
            devices: ["Phone", "Tablet"], unknownDevices: 2, namesThisDevice: names,
            followed: followed, answered: followed || answered
        )
    }

    private func question(_ side: IdentitySideRow, caughtUp: Bool = true) -> IdentitySidesModel.Question {
        .init(side: side, shown: [side.identityRef], caughtUp: caughtUp)
    }

    private func confirmation(_ side: IdentitySideRow, caughtUp: Bool = true) -> String {
        IdentitySidesModel.confirmation(
            of: question(side, caughtUp: caughtUp), made: "today", device: "Mac"
        )
    }

    /// The name is the device's own word, so its id is always beside it.
    @Test
    func theConfirmationNamesTheDeviceWithItsIDAndSaysWhyToDoubtIt() {
        let named = "Old laptop (abcdef0123456789)"
        let plain = confirmation(side())
        #expect(plain.contains(named) && plain.contains("today"))
        let doubted = confirmation(side(doubted: true))
        #expect(doubted.hasPrefix(L10n.IdentitySides.confirmDoubted(name: named)))
        #expect(doubted.contains(L10n.IdentitySides.removedHere(device: "Mac")))
        var unnamed = side()
        unnamed.makerName = ""
        #expect(IdentitySidesModel.name(of: unnamed) == "abcdef0123456789")
    }

    /// A choice after which this device is paired again says what happens to what it has
    /// not sent. Keeping what it goes with changes nothing.
    @Test
    func theConfirmationSaysWhatIsLostWhereTheDeviceIsPairedAgain() {
        let unsent = L10n.IdentitySides.confirmUnsent(device: "Mac")
        #expect(confirmation(side(names: false)).hasSuffix(unsent))
        #expect(!confirmation(side()).contains(unsent))
        #expect(!confirmation(side(names: false, followed: true)).contains(unsent))
        let offline = L10n.IdentitySides.confirmUnsentOffline(device: "Mac")
        #expect(confirmation(side(names: false), caughtUp: false).hasSuffix(offline))
    }

    @Test
    func everyReasonToDoubtADeviceIsSaid() {
        typealias Words = L10n.IdentitySides
        let doubts = { IdentitySidesModel.doubts(of: $0, device: "Mac") }
        #expect(doubts(side()).isEmpty)
        #expect(doubts(side(doubted: true)) == [Words.removedHere(device: "Mac")])
        var other = side(doubted: true)
        other.makerRemovedHere = false
        #expect(doubts(other) == [Words.removed])
        other.makerRemovedBy = "Phone"
        #expect(doubts(other) == [Words.removedBy(remover: "Phone")])
        other.removerRemoved = true
        #expect(doubts(other).last == Words.removerRemoved(remover: "Phone", device: "Mac"))
        other.makerRemoved = false
        other.makerNewAfterRemoval = true
        #expect(doubts(other) == [Words.notMember(device: "Mac"), Words.newAfterRemoval(device: "Mac")])
    }

    @Test
    func aSideSaysWhomItKeepsAndWhoFollowsIt() {
        let lines = IdentitySidesModel.lines(of: side(names: false, followed: true), device: "Mac")
        #expect(lines.first == L10n.IdentitySides.followed(device: "Mac"))
        #expect(lines.contains(L10n.IdentitySides.leavesOut(device: "Mac")))
        #expect(lines.contains { $0.contains("Phone") && $0.contains("Tablet") })
        #expect(lines.last == L10n.IdentitySides.keepsUnknown(count: 2))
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

    @Test
    @MainActor
    func theFixtureOfTheUITestsNeedsAScratchVault() {
        let flag = UITestHarness.identitySidesFlag
        #expect(UITestHarness.identitySides(arguments: ["Sunrise", flag]) == nil)
        let scratch = ["Sunrise", UITestHarness.flag, "/tmp/sunrise-ui-test-scratch"]
        #expect(UITestHarness.identitySides(arguments: scratch) == nil)
        #expect(UITestHarness.identitySides(arguments: scratch + [flag]) != nil)
    }

    /// An account with one identity asks nothing, and an identity nobody made is refused
    /// by the core in its own words.
    @Test
    @MainActor
    func theCoreIsAskedAndToldThroughTheBridge() async throws {
        let vault = try await TestVault()
        let model = IdentitySidesModel(bridge: vault.bridge)
        await model.refresh()
        #expect(model.rows.isEmpty && model.errorMessage == nil)
        await model.choose(question(side()))
        #expect(model.errorMessage != nil && model.lastChoice == nil)
    }

    /// Keeping what is followed reports nothing. Following another one says who made it.
    /// The core is told what was on screen, and is asked to send first only where this
    /// device would have to be paired again.
    @Test
    @MainActor
    func aChoiceIsReportedOnlyWhereItChangedSomething() async {
        let sides = [side(followed: true), side(names: false)]
        var told: [[EntityRef]] = []
        let model = IdentitySidesModel(source: .init(
            read: { .init(sides: sides, more: 3, current: false) },
            follow: { told.append([$0] + $1); return true },
            caughtUp: { false }
        ))
        await model.refresh()
        #expect(model.rows == sides && model.more == 3 && model.isOpen)
        let keep = await model.question(of: sides[0])
        #expect(keep.caughtUp)
        await model.choose(keep)
        #expect(model.lastChoice == nil)
        let follow = await model.question(of: sides[1])
        #expect(!follow.caughtUp)
        await model.choose(follow)
        #expect(told == [["idn_0", "idn_0", "idn_1"], ["idn_1", "idn_0", "idn_1"]])
        let named = "Old laptop (abcdef0123456789)"
        #expect(model.lastChoice == .init(maker: named, pairAgain: true, codeRetired: true))
    }

    /// What was answered stays, as the way back.
    @Test
    @MainActor
    func anAnsweredSideIsListedAndAsksNothing() async {
        let sides = [side(followed: true), side(answered: true)]
        let model = IdentitySidesModel(source: .init(
            read: { .init(sides: sides, current: true) }, follow: { _, _ in false }, caughtUp: { true }
        ))
        await model.refresh()
        #expect(model.rows.count == 2 && !model.isOpen)
    }
}
