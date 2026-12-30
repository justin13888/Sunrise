import Foundation
import Testing
@testable import Sunrise

/// The choice between two replacements of the account identity (ADR-0089).
struct IdentitySidesTests {
    private func side(
        removed: Bool = false,
        own: Bool = false,
        names: Bool = true,
        followed: Bool = false,
        answered: Bool = false
    ) -> IdentitySideRow {
        IdentitySideRow(
            identityRef: followed ? "idn_0" : "idn_1", replacedIdentityId: "00",
            maker: "abcdef0123456789ffff", makerName: "Old laptop",
            makerShortId: "abcdef0123456789", makerRemoved: removed, makerRemovedBy: nil,
            makerRemovedHere: removed, removerRemoved: false, makerFirstHeardMs: 1_600_000_000_000,
            makerNewAfterRemoval: false, needsCare: !own, madeAtMs: 1,
            devices: ["Phone", "Tablet"], unknownDevices: 2, removals: [], removalsNotShown: 0, mark: "0",
            namesThisDevice: names, followed: followed, answered: followed || answered
        )
    }

    private func question(_ side: IdentitySideRow, caughtUp: Bool = true) -> IdentitySidesModel.Question {
        .init(side: side, shown: [side], caughtUp: caughtUp)
    }

    private func confirmation(_ side: IdentitySideRow, caughtUp: Bool = true) -> String {
        IdentitySidesModel.confirmation(
            of: question(side, caughtUp: caughtUp), device: "Mac"
        )
    }

    /// The name is the device's own word, so its id is always beside it.
    @Test
    func theConfirmationNamesTheDeviceWithItsIDAndSaysWhatIsKnownOfIt() {
        let named = "Old laptop (abcdef0123456789)"
        let own = confirmation(side(own: true))
        #expect(own.hasPrefix("It renewed the list") && own.contains(named))
        let other = confirmation(side(removed: true))
        #expect(other.hasPrefix(L10n.IdentitySides.confirmCare(name: named)))
        #expect(other.contains(L10n.IdentitySides.removedHere(device: "Mac")))
        let keep = confirmation(side(followed: true))
        #expect(keep.contains("do not keep it") && !keep.contains("do not go with it"))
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
    func whatIsKnownOfADeviceIsSaid() {
        typealias Words = L10n.IdentitySides
        let known = { IdentitySidesModel.known(of: $0, device: "Mac") }
        let since = IdentitySidesModel.date(1_600_000_000_000)
        let heard = Words.firstHeard(device: "Mac", date: since)
        #expect(known(side(own: true)).isEmpty)
        #expect(known(side()) == [heard] && known(side(followed: true)) == [heard])
        #expect(known(side(removed: true)) == [Words.removedHere(device: "Mac"), heard])
        var other = side(removed: true)
        other.makerRemovedHere = false
        #expect(known(other) == [Words.removed, heard])
        other.makerRemovedBy = "Phone"
        #expect(known(other) == [Words.removedBy(remover: "Phone"), heard])
        other.removerRemoved = true
        #expect(known(other)[1] == Words.removerRemoved(remover: "Phone", device: "Mac"))
        other.makerRemoved = false
        other.makerNewAfterRemoval = true
        #expect(known(other) == [Words.firstHeardAfterRemoval(device: "Mac", date: since)])
        other.makerFirstHeardMs = nil
        #expect(known(other) == [Words.knownBeforeUpdate(device: "Mac")])
        other.makerName = nil
        #expect(known(other) == [Words.neverHeard(device: "Mac")])
    }

    @Test
    func aSideSaysWhomItKeepsAndWhoFollowsIt() {
        let lines = IdentitySidesModel.lines(of: side(names: false, followed: true), device: "Mac")
        #expect(lines.first == L10n.IdentitySides.followed(device: "Mac"))
        #expect(lines.contains(L10n.IdentitySides.leavesOut(device: "Mac")))
        #expect(lines.contains { $0.contains("Phone") && $0.contains("Tablet") })
        #expect(lines.last == L10n.IdentitySides.keepsUnknown(count: 2))
    }

    /// Where a removal does not count here, the row and the confirmation say so.
    @Test
    func aRemovalThatDoesNotCountHereIsSaid() {
        var other = side()
        let phone = "Phone (0102030405060708)"
        let tablet = "Tablet (1112131415161718)"
        other.removals = [
            RemovedByRow(by: "Mac (2122232425262728)", byMaker: true, devices: [phone]),
            RemovedByRow(by: tablet, byMaker: false, devices: [phone])
        ]
        other.removalsNotShown = 2
        let said = [
            L10n.IdentitySides.removalsByMaker(devices: phone),
            L10n.IdentitySides.removalsBy(remover: tablet, devices: phone),
            L10n.IdentitySides.removalsMore(count: 2),
            L10n.IdentitySides.removalsNotCounted(device: "Mac")
        ]
        #expect(IdentitySidesModel.removals(of: other, device: "Mac") == said)
        #expect(said[1].contains(tablet) && !said[0].contains(tablet))
        let lines = IdentitySidesModel.lines(of: other, device: "Mac")
        for line in said {
            #expect(lines.contains(line) && confirmation(other).contains(line))
        }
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
        #expect(await model.choose(question(side())))
        #expect(model.errorMessage != nil && model.lastChoice == nil)
    }

    /// Keeping what is followed reports nothing. Following another one says who made it.
    /// The core is told what was on screen, and is asked to send first only where this
    /// device would have to be paired again.
    @Test
    @MainActor
    func aChoiceIsReportedOnlyWhereItChangedSomething() async throws {
        let sides = [side(followed: true), side(names: false)]
        var told: [[EntityRef]] = []
        let model = IdentitySidesModel(source: .init(
            read: { .init(sides: sides, more: 3, current: false) },
            follow: { told.append([$0] + $1); return true },
            caughtUp: { false }
        ))
        await model.refresh()
        #expect(model.rows == sides && model.more == 3 && model.isOpen)
        let keep = try #require(await model.question(of: sides[0]))
        #expect(keep.caughtUp)
        #expect(await model.choose(keep))
        #expect(model.lastChoice == nil)
        let follow = try #require(await model.question(of: sides[1]))
        #expect(!follow.caughtUp)
        #expect(await model.choose(follow))
        #expect(told == [["idn_0", "idn_0", "idn_1"], ["idn_1", "idn_0", "idn_1"]])
        let named = "Old laptop (abcdef0123456789)"
        #expect(model.lastChoice == .init(maker: named, pairAgain: true, codeRetired: true))
    }

    /// The removal of a device can arrive with what this one hears before the question. The
    /// question then says so. A side that is gone is not asked about.
    @Test
    @MainActor
    func theQuestionIsAskedOfWhatIsKnownAfterTheSync() async throws {
        var sides = [side(followed: true), side(names: false)]
        let model = IdentitySidesModel(source: .init(
            read: { .init(sides: sides, current: true) }, follow: { _, _ in false },
            caughtUp: {
                sides[1].makerRemoved = true
                return true
            }
        ))
        await model.refresh()
        let asked = model.rows[1]
        #expect(!asked.makerRemoved)
        let question = try #require(await model.question(of: asked))
        #expect(question.side.makerRemoved)
        sides.removeLast()
        let gone = IdentitySidesModel(source: .init(
            read: { .init(sides: sides, current: true) }, follow: { _, _ in false }, caughtUp: { true }
        ))
        #expect(await gone.question(of: asked) == nil)
        let said = L10n.IdentitySides.gone(name: IdentitySidesModel.name(of: asked))
        #expect(gone.gone == said && model.gone == nil)
        #expect(await gone.question(of: sides[0]) != nil && gone.gone == nil)
    }

    /// What arrives while the dialog is open does not count as shown. Where the side itself
    /// changed the question is put again, and once. Then the choice is made, and the core is
    /// not told that a side which changed was shown. A new name is no change.
    @Test
    @MainActor
    func whatChangesWhileTheDialogIsOpenIsNotTakenAsShown() async throws {
        var other = side()
        other.identityRef = "idn_2"
        var sides = [side(followed: true), side(), other]
        var told: [[EntityRef]] = []
        let model = IdentitySidesModel(source: .init(
            read: { .init(sides: sides, current: true) },
            follow: { told.append([$0] + $1); return false },
            caughtUp: { true }
        ))
        await model.refresh()
        let first = try #require(await model.question(of: sides[1]))
        sides[1].makerRemoved = true
        sides[1].mark = "1"
        #expect(await !model.choose(first))
        #expect(told.isEmpty && model.changed == "idn_1" && model.rows[1].makerRemoved)
        #expect(await model.question(of: sides[2])?.again == false, "that is another one")

        let again = try #require(await model.question(of: sides[1]))
        #expect(again.side.makerRemoved)
        let changed = L10n.IdentitySides.confirmChanged(
            device: "Mac", name: IdentitySidesModel.name(of: again.side)
        )
        #expect(IdentitySidesModel.confirmation(of: again, device: "Mac").hasPrefix(changed))
        #expect(!IdentitySidesModel.confirmation(of: first, device: "Mac").contains(changed))
        sides[1].mark = "2"
        #expect(await model.choose(again))
        #expect(told == [["idn_1", "idn_0", "idn_2"]], "it changed once more")
        #expect(model.changed == nil && model.lastChoice != nil)

        let next = try #require(await model.question(of: sides[1]))
        #expect(!next.again)
        sides[1].makerName = "Phone"
        sides[2].mark = "1"
        #expect(await model.choose(next))
        #expect(told.last == ["idn_1", "idn_0", "idn_1"], "the other one changed")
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
