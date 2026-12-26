import Foundation

/// One notification from the core's change stream.
///
/// `lagged` is not telemetry. The channel behind it is a bounded
/// `tokio::sync::broadcast`, and it drops rather than blocks: a spike pushing
/// 5000 events past a slow consumer measured 257 seen and 4743 lost. That is
/// what an offline device catching up looks like, so a consumer that ignores
/// this case shows stale data precisely when it matters most.
enum CoreChange: Equatable, Sendable {
    /// This entity was created, updated, deleted or forgotten.
    case entity(EntityRef)
    /// `skipped` notifications were dropped. Re-read everything; do not try to
    /// reconstruct what was missed.
    case lagged(skipped: UInt64)
    /// The reader's zone changed (`docs/10-cross-cutting/time.md` §7). No
    /// entity did, and every view derived from the zone — Today, lateness,
    /// the calendar — has to be read again.
    case zoneChanged
    /// The reader's day ended while the app was open (``TimeZoneWatch``). Nothing
    /// in the vault changed, and Today, lateness and every relative date did.
    case dayTurned
    /// The vault closed. Nothing further will arrive.
    case closed
}

extension CoreChange {
    /// Every entity `ChangeEvent` carries an entity and nothing else — the
    /// core sends a prompt to re-read, never a payload — so the four collapse
    /// to one here.
    init(_ event: ChangeEvent) {
        switch event {
        case let .created(entity), let .updated(entity),
             let .deleted(entity), let .forgotten(entity):
            self = .entity(entity)
        case .timeZoneChanged:
            self = .zoneChanged
        }
    }
}

/// What one repaint has to cover.
struct ChangeBatch: Equatable, Sendable {
    /// Entities known to have changed since the last repaint.
    let touched: Set<EntityRef>
    /// Whether `touched` is the whole story. `false` after a lag: the feed
    /// dropped notifications, so anything on screen may be stale and every
    /// query has to run again.
    let isComplete: Bool
    /// The vault closed during this window.
    let isClosed: Bool
}

/// Folds a burst of notifications into the one repaint they are worth.
///
/// Pure and synchronous on purpose: the interesting decision — that a lag
/// invalidates the id list rather than adding to it — is then testable without
/// a clock, a vault, or a task.
struct ChangeAccumulator {
    private var touched: Set<EntityRef> = []
    private var lostNotifications = false
    private var closed = false

    /// Whether a drain would produce anything.
    var hasPending: Bool { !touched.isEmpty || lostNotifications || closed }

    mutating func record(_ change: CoreChange) {
        switch change {
        case let .entity(id):
            touched.insert(id)
        case .lagged:
            // The ids collected so far are still true, but they are no longer
            // *all* of the truth. Keeping them and clearing the flag would be
            // the bug: a partial list that looks complete.
            lostNotifications = true
        case .zoneChanged, .dayTurned:
            // No id names what moved: everything read against the clock did.
            // The batch is incomplete in exactly the sense a lag is, so every
            // consumer re-runs every query on screen.
            lostNotifications = true
        case .closed:
            closed = true
        }
    }

    /// Take the pending batch, if there is one, and reset.
    mutating func drain() -> ChangeBatch? {
        guard hasPending else { return nil }
        let batch = ChangeBatch(
            touched: touched,
            isComplete: !lostNotifications,
            isClosed: closed
        )
        touched.removeAll(keepingCapacity: true)
        lostNotifications = false
        // `closed` is deliberately sticky: a stream that has ended has not
        // un-ended, and the consumer may drain again before it notices.
        return batch
    }
}

/// The foreign half of `SunriseCore::subscribe_changes`, as an `AsyncStream`.
///
/// Implements every method of the trait. Omitting `onLagged` compiles and then
/// loses data silently, which is why it is a stored requirement rather than a
/// defaulted one.
final class ChangeFeed: ChangeListener {
    private let continuation: AsyncStream<CoreChange>.Continuation

    /// The stream, and the listener that feeds it.
    static func make() -> (stream: AsyncStream<CoreChange>, listener: ChangeFeed) {
        let (stream, continuation) = AsyncStream<CoreChange>.makeStream(
            // Unbounded: dropping here would re-create, in Swift, exactly the
            // loss `onLagged` exists to report. The consumer coalesces
            // instead, so a burst costs memory for one window and no more.
            bufferingPolicy: .unbounded
        )
        return (stream, ChangeFeed(continuation: continuation))
    }

    private init(continuation: AsyncStream<CoreChange>.Continuation) {
        self.continuation = continuation
    }

    // Called from a tokio worker thread, never the main thread.
    func onChange(event: ChangeEvent) {
        continuation.yield(CoreChange(event))
    }

    func onLagged(skipped: UInt64) {
        continuation.yield(.lagged(skipped: skipped))
    }

    func onClosed() {
        continuation.yield(.closed)
        continuation.finish()
    }
}

/// Hands one upstream change feed to every screen that asked for it.
///
/// The core's `subscribe_changes` is perfectly happy to be called more than
/// once — each call takes its own `tokio::sync::broadcast` receiver — but the
/// bridge subscribes *once* and fans out here instead, for two reasons. A
/// second FFI subscription is a second worker thread and a second receiver
/// competing for the same 256 slots, so a slow screen would start costing the
/// others their lag budget. And more importantly, fan-out in Swift is where the
/// interesting behaviour can be tested without a vault: that a cancel is local
/// to one consumer, and that a lag reaches **all** of them.
///
/// Each consumer gets its own unbounded stream. Dropping under load here would
/// re-create, in Swift, exactly the loss `onLagged` exists to report; the
/// coalescing window downstream is what keeps a burst cheap.
actor ChangeBroadcast {
    private var consumers: [Int: AsyncStream<CoreChange>.Continuation] = [:]
    private var nextToken = 0
    /// Sticky. A vault that closed has not re-opened, and a screen that
    /// subscribes afterwards must be told rather than left waiting.
    private var hasClosed = false

    /// How many consumers are live. The bug this type exists for was invisible
    /// precisely because nothing counted them.
    var consumerCount: Int { consumers.count }

    /// Whether the feed has ended.
    ///
    /// Exposed for the tests that assert the flag itself. Nothing that has to
    /// act on it reads it separately — see ``subscribeIfOpen()``.
    var isClosed: Bool { hasClosed }

    /// Subscribe, and say in the same breath whether the feed was still open.
    ///
    /// ``CoreBridge/changes(window:)`` needs both, and taking them as two hops
    /// into this actor was a race rather than a style point: a `finish()`
    /// processed between the two left the second read returning `false`, so a
    /// feed opened onto a vault that had just shut down was primed anyway —
    /// every `follow()` loop then ran one `refresh()` against a closed core and
    /// painted `CoreError.Closed`. That is the symptom
    /// `aStreamOpenedAfterShutdownIsClosedRatherThanPrimed` exists to prevent,
    /// surviving in a narrower window.
    ///
    /// One hop closes it because both values are read under the actor's own
    /// isolation, so nothing can run between them. Note that the sticky-flag
    /// argument does **not** rescue two hops: stickiness is about the order of
    /// the batches, and the failure is about when the *consumer's query* runs,
    /// which is after the close either way.
    func subscribeIfOpen() -> (stream: AsyncStream<CoreChange>, wasOpen: Bool) {
        let open = !hasClosed
        return (subscribe(), open)
    }

    /// A stream of everything published from now on, with a lifetime of its
    /// own: ending it detaches this consumer and disturbs no other.
    func subscribe() -> AsyncStream<CoreChange> {
        guard !hasClosed else {
            return AsyncStream { continuation in
                continuation.yield(.closed)
                continuation.finish()
            }
        }
        nextToken += 1
        let token = nextToken
        let (stream, continuation) = AsyncStream<CoreChange>.makeStream(
            bufferingPolicy: .unbounded
        )
        // Fires when the consumer stops iterating, when its task is cancelled,
        // or when its iterator is released — every way a screen can go away.
        continuation.onTermination = { [weak self] _ in
            guard let self else { return }
            Task { await self.detach(token) }
        }
        consumers[token] = continuation
        return stream
    }

    /// Hand one notification to **every** live consumer.
    ///
    /// A lag is not routed differently from a change, and that is the point:
    /// `.lagged` means "re-run your queries", so a consumer that missed it
    /// would keep showing pre-burst rows while its neighbour repainted.
    func publish(_ change: CoreChange) {
        for continuation in consumers.values {
            continuation.yield(change)
        }
        if case .closed = change { closeAll() }
    }

    /// The upstream feed ended. End every consumer with it.
    func finish() { closeAll() }

    private func detach(_ token: Int) {
        consumers.removeValue(forKey: token)
    }

    private func closeAll() {
        hasClosed = true
        let live = consumers.values
        // Cleared first: `finish()` runs each continuation's termination
        // handler, and a detach arriving into a half-emptied table would be
        // removing tokens that were already gone.
        consumers.removeAll()
        for continuation in live { continuation.finish() }
    }
}

/// Holds the accumulator and the one fact the async side needs: whether a
/// flush is already scheduled.
private actor Coalescer {
    private var accumulator = ChangeAccumulator()
    private var windowIsOpen = false

    /// Record a notification. Returns `true` when this one **opened** the
    /// window, which is the caller's cue to schedule the flush — so a burst of
    /// 5000 schedules exactly one.
    func record(_ change: CoreChange) -> Bool {
        accumulator.record(change)
        guard !windowIsOpen else { return false }
        windowIsOpen = true
        return true
    }

    /// Close the window and take everything that landed in it.
    func closeWindow() -> ChangeBatch? {
        windowIsOpen = false
        return accumulator.drain()
    }
}

extension AsyncStream where Element == CoreChange {
    /// Collapse notifications arriving inside `window` into one batch.
    ///
    /// 50 ms is the window the TUI settled on: long enough that an N-op sync
    /// catch-up repaints once, short enough that a keystroke-driven edit still
    /// feels immediate.
    ///
    /// The window opens on the *first* notification rather than running on a
    /// timer, so an idle vault costs nothing and a lone change waits 50 ms
    /// rather than up to a tick.
    func coalesced(window: Duration = .milliseconds(50)) -> AsyncStream<ChangeBatch> {
        AsyncStream<ChangeBatch> { continuation in
            let coalescer = Coalescer()
            let pump = Task {
                await withTaskGroup(of: Void.self) { group in
                    for await change in self {
                        guard await coalescer.record(change) else { continue }
                        group.addTask {
                            try? await Task.sleep(for: window)
                            if let batch = await coalescer.closeWindow() {
                                continuation.yield(batch)
                            }
                        }
                    }
                }
                // Upstream ended mid-window; do not swallow what it left.
                if let batch = await coalescer.closeWindow() {
                    continuation.yield(batch)
                }
                continuation.finish()
            }
            continuation.onTermination = { _ in pump.cancel() }
        }
    }
}

extension AsyncStream where Element == ChangeBatch {
    /// Begin with one batch that names nothing, so a consumer's first act is
    /// always to re-read.
    ///
    /// **What this closes.** `CoreBridge.changes()` subscribes lazily, on the
    /// first caller. Every screen therefore ran `refresh()` and *then*
    /// subscribed, and a write landing between the query and the subscription
    /// was in neither: absent from the rows the query returned, and announced
    /// to nobody, because `Core::changes()` is a `tokio` broadcast and a
    /// receiver created after a send does not get it. The list stayed wrong
    /// until some later, unrelated change repainted it. A longer timeout never
    /// helped, because a missed event does not arrive late — it does not
    /// arrive.
    ///
    /// Ordering the two the other way is what fixes it, and doing it here
    /// rather than in each of the fourteen `follow()` implementations is
    /// deliberate: the trap is a property of a lazily-subscribed feed, so the
    /// feed is where it should be answered. A consumer that only ever calls
    /// `refresh()` on a batch is now correct with no ordering discipline of
    /// its own, and a fifteenth model cannot get it wrong.
    ///
    /// `isComplete` is `false` on the prime, which is the truth: `touched` is
    /// empty and is *not* the whole story, so the consumer must re-run every
    /// query rather than patch the ids named. That is the same remedy a lag
    /// asks for, which is why it is the same flag rather than a new one.
    func primed() -> AsyncStream<ChangeBatch> {
        AsyncStream<ChangeBatch> { continuation in
            let pump = Task {
                continuation.yield(
                    ChangeBatch(touched: [], isComplete: false, isClosed: false)
                )
                for await batch in self { continuation.yield(batch) }
                continuation.finish()
            }
            continuation.onTermination = { _ in pump.cancel() }
        }
    }
}
