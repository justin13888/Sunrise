#if DEBUG
import Foundation

/// The replacements of the account identity a UI test chooses between (ADR-0089).
///
/// A vault has several only after two devices replaced the identity without hearing of
/// each other, and one process holds one device. So they are made here, in memory:
/// this device's own, one of a tablet, and one of a laptop that was removed. What a
/// choice does to a vault is the core's, and `cli_recover_rotated.rs` drives it there
/// with two devices and a relay.
extension UITestHarness {
    /// The launch argument that puts them above the device list. Opt **in**, as
    /// ``recoveryFlag``.
    static let identitySidesFlag = "-sunrise-ui-test-identity-sides"

    /// With ``identitySidesFlag``: the tablet's list changes between each question about it
    /// and the answer.
    static let changingSideFlag = "-sunrise-ui-test-identity-side-changes"

    /// `nil` without a scratch vault, whatever else was passed: a stray argument on a
    /// real launch cannot hide what the account's own replacements are.
    @MainActor
    static func identitySides(
        arguments: [String] = ProcessInfo.processInfo.arguments
    ) -> IdentitySidesModel.Source? {
        guard scratchVault(arguments: arguments) != nil, arguments.contains(identitySidesFlag) else {
            return nil
        }
        let made = MadeIdentitySides(changing: arguments.contains(changingSideFlag))
        return IdentitySidesModel.Source(
            read: { IdentitySidesModel.Standing(sides: made.read(), current: true) },
            follow: { identity, shown in
                made.follow(identity, shown: shown)
                return true
            },
            caughtUp: {
                made.isAskedAbout()
                return true
            }
        )
    }
}

/// The sides there are. Those that were on screen are answered by a choice, as the core
/// does it.
@MainActor
private final class MadeIdentitySides {
    private(set) var sides = [
        side("idn_own", maker: "This device", id: "0a0a0a0a0a0a0a0a", followed: true),
        side("idn_tablet", maker: "Tablet", id: "7ab17ab17ab17ab1"),
        side("idn_laptop", maker: "Old laptop", id: "01d101d101d101d1", removed: true)
    ]

    /// How many reads from now the tablet's list changes, and how often it did.
    private var changesIn = 0
    private var changes = 0

    /// The tablet's list leaves this device out where it is `changing`: so the question
    /// about it waits for the relay first, and shows when it is put.
    init(changing: Bool) {
        sides[1].namesThisDevice = !changing
    }

    /// The question reads the sides once more, and the choice does after it.
    func isAskedAbout() { changesIn = 2 }

    func read() -> [IdentitySideRow] {
        if changesIn > 0 {
            changesIn -= 1
            if changesIn == 0 {
                changes += 1
                sides[1].mark = "\(changes)"
                sides[1].removals = [
                    RemovedByRow(by: "Tablet", byMaker: true, devices: (1 ... changes).map { "Phone \($0)" })
                ]
            }
        }
        return sides
    }

    func follow(_ identity: EntityRef, shown: [EntityRef]) {
        for at in sides.indices {
            sides[at].followed = sides[at].identityRef == identity
            sides[at].answered = sides[at].followed || shown.contains(sides[at].identityRef)
        }
    }

    private static func side(
        _ ref: EntityRef, maker: String, id: String, removed: Bool = false, followed: Bool = false
    ) -> IdentitySideRow {
        IdentitySideRow(
            identityRef: ref, replacedIdentityId: "00", maker: id, makerName: maker,
            makerShortId: id, makerRemoved: removed, makerRemovedBy: nil,
            makerRemovedHere: removed, removerRemoved: false, makerFirstHeardMs: 1_690_000_000_000,
            makerNewAfterRemoval: false, needsCare: ref != "idn_own", madeAtMs: 1_700_000_000_000,
            devices: ["Phone"], unknownDevices: 0, removals: [], removalsNotShown: 0, mark: "0",
            namesThisDevice: true, followed: followed,
            answered: followed
        )
    }
}
#endif
