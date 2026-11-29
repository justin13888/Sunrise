import Foundation
import Testing

@testable import Sunrise

/// The accept sheet's states, with the core's two calls handed in, and the
/// real seam's answer for a link this vault cannot open.
///
/// What the core decides (the order of open, claim, check and hold, and each
/// relay answer) is pinned in Rust, in `sunrise-core-bindings`'
/// `shares/tests.rs`. These pin what the sheet makes of each answer.
@MainActor
struct ShareAcceptModelTests {
    private let offer = ShareOffer(
        stream: "str_01ARZ3NDEKTSV4RRFFQ69G5FAV",
        granterIdentityId: String(repeating: "ab", count: 16),
        name: "Garden",
        color: "green",
        expiresAtMs: nil
    )

    private func makeModel(
        open: ShareOpening? = nil,
        accept: @escaping @MainActor () async throws -> ShareAcceptance? = { nil }
    ) -> ShareAcceptModel {
        let opened = open ?? .offered(offer: offer)
        return ShareAcceptModel(
            invite: ShareInvite(token: DeepLinkTests.shareToken),
            calls: ShareCalls(open: { _ in opened }, accept: { _ in try await accept() })
        )
    }

    @Test
    func anOfferIsShownThenAccepted() async {
        let model = makeModel(accept: { .accepted(offer: self.offer, relayGrant: "9e") })
        #expect(model.phase == .opening)
        await model.open()
        #expect(model.phase == .offered(offer))
        #expect(model.phase.canAccept)

        await model.accept()
        #expect(model.phase == .accepted(offer))
        #expect(!model.phase.canAccept)
    }

    /// A link this account cannot open says why and offers nothing to accept.
    @Test
    func aLinkThatDoesNotOpenIsRefusedByName() async {
        let model = makeModel(open: .refused(refusal: .otherRecipient))
        await model.open()
        #expect(model.phase == .refused(L10n.Sharing.otherRecipient))
        await model.accept()
        #expect(model.phase == .refused(L10n.Sharing.otherRecipient), "nothing to accept")
    }

    /// With no relay to claim at, nothing is sent and the offer stays, so
    /// the person can set one up and try again.
    @Test
    func noRelayLeavesTheOfferOnScreen() async {
        let model = makeModel()
        await model.open()
        await model.accept()
        #expect(model.phase == .failed(offer, L10n.Sharing.noRelay))
        #expect(model.phase.canAccept)
    }

    /// A relay that does not answer may answer next time; a grant it does
    /// not hold will not be held next time either.
    @Test
    func whatTheRelayAnswersDecidesWhetherToOfferARetry() async {
        struct Unreachable: LocalizedError {
            var errorDescription: String? { "offline" }
        }
        let unreachable = makeModel(accept: { throw Unreachable() })
        await unreachable.open()
        await unreachable.accept()
        #expect(unreachable.phase == .failed(offer, L10n.Sharing.relayFailed(detail: "offline")))

        let notHeld = makeModel(accept: { .refused(refusal: .notHeld) })
        await notHeld.open()
        await notHeld.accept()
        #expect(notHeld.phase == .refused(L10n.Sharing.notHeld))

        let holdFailed = makeModel(accept: {
            .refused(refusal: .holdFailed(grant: "9e", detail: "disk full"))
        })
        await holdFailed.open()
        await holdFailed.accept()
        #expect(holdFailed.phase == .failed(offer, L10n.Sharing.holdFailed(detail: "disk full")))
    }

    @Test
    func everyRefusalHasItsOwnSentence() {
        let refusals: [ShareRefusal] = [
            .notALink, .noIdentityKey, .otherRecipient, .badSignature, .expired,
            .unopenable(detail: "x"), .notHeld, .mismatch,
            .mismatchHeld(grant: "9e", detail: "x"), .holdFailed(grant: "9e", detail: "x")
        ]
        let sentences = Set(refusals.map(ShareAcceptModel.sentence(for:)))
        #expect(sentences.count == refusals.count)
        #expect(ShareAcceptModel.sentence(for: .mismatchHeld(grant: "9e", detail: "x")).contains("9e"))
    }

    @Test
    func anEndingIsSaidOnlyForAShareThatEnds() {
        #expect(ShareAcceptModel.ending(offer) == nil)
        var ends = offer
        ends.expiresAtMs = 1_900_000_000_000
        #expect(ShareAcceptModel.ending(ends) != nil)
    }

    /// The real seam: the fixture's grant names another identity than any
    /// vault a test opens, so it is refused before anything is sent.
    @Test
    func theCoreRefusesALinkMadeForAnotherAccount() async throws {
        let vault = try await TestVault()
        let opened = try await vault.bridge.openShareLink(DeepLinkTests.shareToken)
        #expect(opened == .refused(refusal: .otherRecipient))
        #expect(try await vault.bridge.openShareLink("not-a-token") == .refused(refusal: .notALink))
        await vault.bridge.shutdown()
    }
}

/// Settings → Shared with you.
@MainActor
struct SharedStreamsModelTests {
    private func row(
        readable: Bool = true,
        revokedAt: UInt64? = nil,
        endsAt: UInt64? = nil
    ) -> SharedStream {
        SharedStream(
            stream: "str_01ARZ3NDEKTSV4RRFFQ69G5FAV",
            granterIdentityId: String(repeating: "ab", count: 16),
            name: "Garden",
            color: "green",
            expiresAtMs: endsAt,
            readable: readable,
            grantRevokedAtMs: revokedAt,
            opsApplied: 3,
            waiting: 0
        )
    }

    @Test
    func aFreshVaultHoldsNoShareAndDecliningWithNoRelaySendsNothing() async throws {
        let vault = try await TestVault()
        let model = SharedStreamsModel()
        #expect(model.rows == nil, "nothing is claimed before the first answer")
        await model.refresh(from: vault.bridge)
        #expect(model.rows == [])
        #expect(model.errorMessage == nil)

        await model.decline(row(), from: vault.bridge, at: nil)
        #expect(model.errorMessage == L10n.Sharing.declineNoRelay)
        await vault.bridge.shutdown()
    }

    /// Why a share stopped being read comes first, then until when it reads.
    @Test
    func eachRowSaysHowItReads() {
        let now = Date(timeIntervalSince1970: 1_000)
        let state = { (shared: SharedStream) in SharedStreamsModel.state(of: shared, now: now) }
        #expect(state(row()) == L10n.Sharing.stateOpen)
        #expect(state(row(readable: false, revokedAt: 5)) == L10n.Sharing.stateUnreadable)
        #expect(state(row(revokedAt: 5, endsAt: 2_000_000)).hasPrefix("The owner ended"))
        #expect(state(row(endsAt: 2_000_000)).hasPrefix("Read-only until"))
        #expect(state(row(endsAt: 500_000)).hasPrefix("Ended"))
    }
}
