import Foundation

/// A `sunrise://share/<token>` link waiting for its accept sheet.
///
/// Identified per arrival, so the same link opened twice is two requests and
/// the second reopens a sheet the first closed. The token holds the relay
/// grant's claim token, a credential: this type has no description that
/// prints it.
struct ShareInvite: Identifiable, Equatable {
    let id = UUID()
    let token: String
}

/// The share link waiting for a window to take it.
///
/// Taken, not read: every open window observes ``pending`` in the same
/// update, and ``take()`` hands the invite to the first that asks and clears
/// it, so exactly one window presents the accept sheet and "Not now" in it
/// dismisses no other window's sheet mid-accept.
struct ShareInviteInbox: Equatable {
    private(set) var pending: ShareInvite?

    /// A link arrived; it replaces any invite no window has taken yet.
    mutating func post(_ invite: ShareInvite) {
        pending = invite
    }

    /// The pending invite, for the caller alone; `nil` to every later one.
    mutating func take() -> ShareInvite? {
        defer { pending = nil }
        return pending
    }
}

/// Where a share's relay calls go, and as whom.
struct ShareRelayTarget: Equatable {
    let relayURL: String
    let bearer: String
    let relayDeviceID: String
}

/// The accept sheet's two calls into the open vault, handed in so the
/// sheet's states are tested without a relay. ``SessionModel/shareCalls()``
/// makes the real ones.
struct ShareCalls {
    /// Open the link for this account: what the sheet shows before the
    /// person decides. Writes and sends nothing.
    let open: @MainActor (String) async throws -> ShareOpening
    /// Accept it through its relay viewer grant
    /// (`SunriseCore.acceptShareLink`). `nil` when this device has no relay
    /// to claim the grant at, which the sheet says before anything is sent.
    let accept: @MainActor (String) async throws -> ShareAcceptance?
}

/// The accept sheet: "Stream X shared with you by Y. Accept?"
///
/// `docs/03-crypto/sharing-with-others.md` §Granting access step 5: the
/// person compares the granter's identity id with its owner out of band, so
/// the sheet shows it before the Accept button does anything. Opening
/// verifies the grant and sends nothing; only Accept reaches the relay, and
/// the core claims, checks and holds in the order the CLI's `sunrise accept`
/// takes.
@MainActor
@Observable
final class ShareAcceptModel {
    enum Phase: Equatable {
        /// Opening the grant.
        case opening
        /// It opens for this account; waiting on the person.
        case offered(ShareOffer)
        /// Accept was pressed; the relay is being asked.
        case accepting(ShareOffer)
        /// The relay grant names this account and the key is held.
        case accepted(ShareOffer)
        /// Accepting did not finish, and trying again may: the offer stays
        /// on screen beside why.
        case failed(ShareOffer, String)
        /// The link does not open, or what the relay answered means it
        /// never will. Nothing is left to do but close the sheet.
        case refused(String)
    }

    private(set) var phase: Phase = .opening
    private let token: String
    private let calls: ShareCalls

    init(invite: ShareInvite, calls: ShareCalls) {
        token = invite.token
        self.calls = calls
    }

    /// Open the link. Called once, when the sheet appears.
    func open() async {
        do {
            switch try await calls.open(token) {
            case let .offered(offer): phase = .offered(offer)
            case let .refused(refusal): phase = .refused(Self.sentence(for: refusal))
            }
        } catch {
            phase = .refused(error.localizedDescription)
        }
    }

    /// Accept the offer on screen.
    func accept() async {
        guard let offer = phase.offer, phase.canAccept else { return }
        phase = .accepting(offer)
        do {
            guard let outcome = try await calls.accept(token) else {
                phase = .failed(offer, L10n.Sharing.noRelay)
                return
            }
            switch outcome {
            case let .accepted(held, _):
                phase = .accepted(held)
            case let .refused(refusal):
                phase = Self.retries(refusal)
                    ? .failed(offer, Self.sentence(for: refusal))
                    : .refused(Self.sentence(for: refusal))
            }
        } catch {
            phase = .failed(offer, L10n.Sharing.relayFailed(detail: error.localizedDescription))
        }
    }

    /// Whether accepting the same link again may get further. A grant the
    /// relay does not hold or a link for another Stream will not.
    nonisolated static func retries(_ refusal: ShareRefusal) -> Bool {
        switch refusal {
        case .holdFailed: true
        default: false
        }
    }

    /// What the sheet says for a refusal, one sentence per reason.
    nonisolated static func sentence(for refusal: ShareRefusal) -> String {
        switch refusal {
        case .notALink: L10n.Sharing.notALink
        case .noIdentityKey: L10n.Sharing.noIdentityKey
        case .otherRecipient: L10n.Sharing.otherRecipient
        case .badSignature: L10n.Sharing.badSignature
        case .expired: L10n.Sharing.expired
        case let .unopenable(detail): L10n.Sharing.unopenable(detail: detail)
        case .notHeld: L10n.Sharing.notHeld
        case .mismatch: L10n.Sharing.mismatch
        case let .mismatchHeld(grant, detail): L10n.Sharing.mismatchHeld(detail: detail, grant: grant)
        case let .holdFailed(_, detail): L10n.Sharing.holdFailed(detail: detail)
        }
    }

    /// "The share ends …", or `nil` for a share with no end.
    nonisolated static func ending(_ offer: ShareOffer) -> String? {
        offer.expiresAtMs.map { ms in
            let date = Date(timeIntervalSince1970: Double(ms) / 1000)
            return L10n.Sharing.ends(date: date.formatted(date: .abbreviated, time: .shortened))
        }
    }
}

extension ShareAcceptModel.Phase {
    /// The offer on screen, in every phase that shows one.
    var offer: ShareOffer? {
        switch self {
        case let .offered(offer), let .accepting(offer), let .accepted(offer), let .failed(offer, _): offer
        case .opening, .refused: nil
        }
    }

    /// Whether the relay is being asked now.
    var isAccepting: Bool {
        if case .accepting = self { true } else { false }
    }

    /// Whether Accept does anything now.
    var canAccept: Bool {
        switch self {
        case .offered, .failed: true
        default: false
        }
    }
}
