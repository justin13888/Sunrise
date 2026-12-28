import Foundation

/// How an intent gets at the vault — and gives it back.
///
/// # Where intents run, and why that decides everything else
///
/// These `AppIntent`s are declared in the **app target**, not an extension, so
/// the App Intents runtime executes them *inside this app's process*, launching
/// Sunrise first if it is not already running. That is not a detail:
/// `crates/sunrise-core/src/vault_lock.rs` admits exactly one open vault per
/// process — a process-local registry checked *before* the OS advisory lock —
/// so "the intent opens its own `Core`" and "the app has a `Core` open" cannot
/// both be true. There is one vault or there is an error naming this very
/// process as the holder.
///
/// So there are exactly two ways an intent can have a vault, and this type is
/// both of them.
///
/// ## 1. The app hands one over (``adopt(_:)``)
///
/// When the window is open the app already holds the lock, and the only
/// workable answer is to use *its* `CoreBridge`. `AppSurfaces` publishes it
/// here when a vault attaches and withdraws it when one closes.
///
/// ## 2. The intent opens one itself, briefly (``withVault(_:)``)
///
/// The cold case, and the common one for automation: nobody has Sunrise open,
/// the system launches it in the background to run the intent, and no window
/// is ever built — so the app's own `SessionModel` never opens anything. Here
/// the intent opens the vault through the *same launch decision* the window
/// makes (`SessionModel.start()`), uses it, and **closes it again**.
///
/// Closing is not tidiness. The process survives the intent — a `MenuBarExtra`
/// app does not exit — and a vault left open by an intent would refuse the
/// window the user opens five minutes later, on this same lock, for as long as
/// the app ran.
///
/// Either way the visit ends on a re-plan of this device's reminders, which
/// ``VaultVisits`` does for every one of them.
///
/// It never *creates* a vault. `SessionModel.createVault` is the one operation
/// that can make existing data unreadable, and an automation must not be the
/// thing that decides to run it.
@MainActor
enum IntentVault {
    /// The visits of every intent in this process.
    static let visits = VaultVisits { try await openOurOwn() }

    /// Publish — or withdraw — the app's open vault.
    ///
    /// Idempotent and order-independent: the app may attach a new vault
    /// without detaching the old one (see `AppSurfaces.attach`), and passing
    /// the new one simply replaces the old.
    static func adopt(_ vault: OpenVault?) {
        visits.adopted = vault
    }

    /// The vault, only if one is already open. Never opens anything, never
    /// launches anything.
    ///
    /// Used by ``TaskEntityQuery/suggestedEntities()``: the system asks for
    /// suggestions speculatively — while indexing, while drawing a tile — and
    /// decrypting a vault to fill a picker nobody opened is not work an
    /// automation surface should cause.
    static func existing() -> CoreBridge? {
        #if DEBUG
        if let override { return override }
        #endif
        return visits.existing
    }

    #if DEBUG
    /// Test seam: a scratch vault to run intents against, in place of the
    /// app's. Mirrors `UITestHarness.scratchVault()` — a test must not touch
    /// the developer's vault or their login Keychain. Neither closed nor
    /// re-planned from here: the test owns its lifetime, and the schedule would
    /// go to the machine's own notification service.
    static var override: CoreBridge?
    #endif

    /// Run `body` against an open vault, re-planning this device's reminders
    /// afterwards; see ``VaultVisits/visit(_:)``.
    ///
    /// Throws rather than handing back `nil`: every caller is an intent, and
    /// an intent that reported success having done nothing is the defect this
    /// whole surface exists to rule out.
    static func withVault<T: Sendable>(
        _ body: @Sendable (CoreBridge) async throws -> T
    ) async throws -> T {
        #if DEBUG
        if let override { return try await body(override) }
        #endif
        return try await visits.visit(body)
    }

    /// Open the vault the way the window would.
    ///
    /// A `SessionModel` of our own, deliberately: `SessionModel.standard()`
    /// builds a fresh one every call and opens nothing until `start()` is
    /// asked to, so this makes the same Keychain-and-directory decision the
    /// window makes and lands in the same five states. Anything other than
    /// `.unlocked` is a sentence for the user, never a retry.
    private static func openOurOwn() async throws -> CoreBridge {
        let session = SessionModel.standard()
        await session.start()
        switch session.phase {
        case .unlocked:
            guard let bridge = session.bridge else { throw IntentError.vaultUnavailable }
            return bridge
        case .firstRun:
            throw IntentError.noVault
        case let .locked(reason):
            throw IntentError.vaultLocked(reason.summary)
        case let .failed(message):
            throw failure(message)
        case .starting:
            throw IntentError.vaultBusy
        }
    }

    /// Tell "somebody already holds this vault" apart from every other way
    /// opening can fail.
    ///
    /// Matched on the message because that is all `SessionModel` keeps —
    /// `.failed` carries a `localizedDescription`, and the typed
    /// `VaultLockError::AlreadyHeld` behind it is flattened into
    /// `BindingError::Core` at the seam. The match only chooses the wording:
    /// an unrecognised message still reports, verbatim, so a changed error
    /// string costs a good sentence and never a silent success.
    private static func failure(_ message: String) -> IntentError {
        message.contains("vault locked by pid")
            ? .vaultHeldByThisApp
            : .vaultFailed(message)
    }
}

/// An open vault, with the schedule its reminders are kept in.
///
/// Together, so that whoever is handed the one cannot be without the other.
struct OpenVault {
    let bridge: CoreBridge
    let reminders: ReminderScheduler
}

/// Visits to the vault by code with no window of its own: an App Intent, a
/// Focus filter.
///
/// **Every visit ends on a re-plan**, before the vault is let go of and
/// whatever became of the work. Nothing else will do it: the process is
/// suspended or gone a moment later, and a task captured or completed by a
/// shortcut would keep, or never get, its reminder until the app is next
/// opened. It is here rather than in the intents so that a new one cannot
/// leave it out; ``VaultPathTests`` holds that no other code opens a vault.
///
/// A visit uses the vault the app has open when there is one, and otherwise
/// opens it and closes it again. Visits that overlap share one open, and its
/// one scheduler: two would each post an alert.
@MainActor
final class VaultVisits {
    /// The vault the app has open, when it has one.
    var adopted: OpenVault?
    /// The app's own session, to tell a vault nobody has opened yet from one
    /// the user locked.
    weak var session: SessionModel?

    /// The vault opened for the visits in progress, if any.
    private var owned: OpenVault?
    /// How many visits are using ``owned``.
    private var leases = 0
    /// An open already in progress, so two visits starting together share it
    /// rather than racing each other for the lock.
    private var opening: Task<OpenVault, any Error>?
    private let open: @MainActor () async throws -> CoreBridge
    private let schedule: @MainActor (CoreBridge) async -> ReminderScheduler

    init(
        open: @escaping @MainActor () async throws -> CoreBridge,
        schedule: @escaping @MainActor (CoreBridge) async -> ReminderScheduler = VaultVisits.schedule(for:)
    ) {
        self.open = open
        self.schedule = schedule
    }

    /// The vault, only if one is already open.
    var existing: CoreBridge? { (adopted ?? owned)?.bridge }

    /// Run `body` against the vault, re-plan, and close the vault again if
    /// this opened it.
    func visit<T: Sendable>(_ body: @Sendable (CoreBridge) async throws -> T) async throws -> T {
        if let adopted {
            let result = await Self.result(of: body, in: adopted.bridge)
            await adopted.reminders.reconcile()
            return try result.get()
        }
        let vault = try await lease()
        let result = await Self.result(of: body, in: vault.bridge)
        // A vault the user locked took its titles off the Lock Screen, and a
        // shortcut that reaches it anyway does not put them back.
        if session?.phase != .locked(.lockedByUser) { await vault.reminders.reconcile() }
        await release()
        return try result.get()
    }

    private static func result<T: Sendable>(
        of body: @Sendable (CoreBridge) async throws -> T,
        in bridge: CoreBridge
    ) async -> Result<T, any Error> {
        do { return .success(try await body(bridge)) } catch { return .failure(error) }
    }

    private func lease() async throws -> OpenVault {
        if let owned {
            leases += 1
            return owned
        }
        if let opening {
            let vault = try await opening.value
            leases += 1
            return vault
        }
        let task = Task { [open, schedule] in
            let bridge = try await open()
            return OpenVault(bridge: bridge, reminders: await schedule(bridge))
        }
        opening = task
        defer { opening = nil }
        let vault = try await task.value
        owned = vault
        leases += 1
        return vault
    }

    private func release() async {
        leases = max(0, leases - 1)
        guard leases == 0, let vault = owned else { return }
        owned = nil
        await vault.bridge.shutdown()
    }

    /// The schedule of a vault opened here, with this device's preferences
    /// read from it: unbound, they are the defaults.
    private static func schedule(for bridge: CoreBridge) async -> ReminderScheduler {
        let preferences = NotificationPreferences()
        await preferences.bind(to: bridge)
        return ReminderScheduler(bridge: bridge, preferences: preferences)
    }
}
