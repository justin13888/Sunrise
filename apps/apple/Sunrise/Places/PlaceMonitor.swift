import Foundation

/// The region manager ADR-0051 §3 and §5 describe: it registers one region
/// per place the core selects, forwards what the OS reports to the core's
/// presence, and does nothing at all until the user opts in.
///
/// **Opt-in.** ``optIn()`` is the one route to a permission prompt, and it is
/// called only from an explicit "Remind me when I'm here". The choice is kept
/// in `UserDefaults`: it is this device's, like the permission it stands for,
/// and it holds no location.
///
/// **Selection.** The core picks the places (``CoreBridge/selectRegions(near:cap:)``)
/// under the OS cap, leaving one slot. That slot is the re-selection
/// trigger: a region around the position the selection was made from, whose
/// exit re-runs the selection, so the nearest set follows the user.
///
/// **Presence.** Enter, exit and state answers go to
/// ``CoreBridge/onPlacePresence(_:present:)``; a region dropped, failed or
/// unknown goes to ``CoreBridge/forgetPlacePresence(_:)``; a refusal goes to
/// ``CoreBridge/clearPlacePresence()``. Nothing here keeps a state, a
/// crossing or a position.
///
/// **Decisions.** Every one is the core's
/// (`sunrise_client_core::places::regions` and `::here`): what the state
/// reads, what the opt-in asks, what an access change and each event do, the
/// regions to register and drop, and what an arrival is about. This type
/// holds the opt-in and the count, and makes the OS and core calls they name.
@MainActor
@Observable
final class PlaceMonitor {
    /// The OS's cap on monitored regions: the core leaves one of them for the
    /// re-selection trigger.
    static var regionCap: UInt32 { placeRegionCap() }
    /// The re-selection trigger's identifier. Not a `plc_` id, so it is never
    /// mistaken for a place.
    static var reselectIdentifier: String { placeReselectIdentifier() }
    /// The `UserDefaults` key the opt-in is kept under.
    static let optInKey = "places.monitoring.optedIn"

    /// Whether the user asked for place monitoring on this device, as last
    /// read from `defaults`. Every entry point that may register a region
    /// or report presence reads it again (``syncOptIn()``): on macOS each
    /// vault window builds its own monitor, and an opt-out in one must hold
    /// in the others too.
    private(set) var isOptedIn: Bool
    /// The authorization as last read.
    private(set) var access: LocationAccess
    /// How many places are registered now.
    private(set) var monitoredCount = 0
    /// Bumped whenever presence, or the vault it is read against, changes,
    /// so a view showing "here now" reads it again. Presence itself is the
    /// core's and never copied here.
    private(set) var presenceRevision = 0
    /// Why the last call into the core failed, or `nil`.
    private(set) var errorMessage: String?

    private let bridge: CoreBridge
    private let monitor: any RegionMonitoring
    private let defaults: UserDefaults
    /// Hands an arrival to the notification side, which decides whether it
    /// may be posted.
    private let arrive: @MainActor (PlaceArrival) async -> Void

    init(
        bridge: CoreBridge,
        monitor: any RegionMonitoring,
        defaults: UserDefaults = .standard,
        arrive: @escaping @MainActor (PlaceArrival) async -> Void = { _ in }
    ) {
        self.bridge = bridge
        self.monitor = monitor
        self.defaults = defaults
        self.arrive = arrive
        isOptedIn = defaults.bool(forKey: Self.optInKey)
        access = monitor.access
    }

    /// What the views say about monitoring now.
    var state: PlaceMonitoringState {
        placeMonitoringState(
            optedIn: isOptedIn,
            access: access,
            available: monitor.isAvailable,
            count: UInt32(clamping: monitoredCount)
        )
    }

    /// Take the OS's events, and pick up where an earlier launch left off.
    ///
    /// With the user opted in and permission granted, this re-selects and
    /// asks the OS for every region's state, which is how presence is rebuilt
    /// after a launch: the core starts with none. A refusal clears it.
    /// Without the opt-in it does nothing else.
    func start() async {
        monitor.onEvent = { [weak self] event in
            guard let self else { return }
            _Concurrency.Task { await self.handle(event) }
        }
        access = monitor.access
        syncOptIn()
        await apply(placeAccessChange(before: nil, now: access, optedIn: isOptedIn))
    }

    /// Stop taking the OS's events: the vault is closing, and its handle with
    /// the presence it held. The regions stay registered for the next vault's
    /// monitor to reconcile.
    func stop() {
        monitor.onEvent = nil
    }

    /// Re-select whenever the vault changes: a place added, moved or deleted,
    /// here or by sync, or a task that starts or stops requiring one. Opted
    /// out, each batch costs nothing: ``reconcile()`` returns at once.
    func follow(debounce: Duration = ReminderScheduler.changeDebounce) async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            syncOptIn()
            guard isOptedIn else { continue }
            try? await _Concurrency.Task.sleep(for: debounce)
            await reconcile()
            presenceChanged()
        }
    }

    /// "Remind me when I'm here": the explicit act that may ask for
    /// permission. What it asks for, and whether it registers at once, is
    /// the core's ``placeOptInStep(access:)``.
    func optIn() async {
        isOptedIn = true
        defaults.set(true, forKey: Self.optInKey)
        access = monitor.access
        let step = placeOptInStep(access: access)
        if step.requestAccess { monitor.requestAccess() }
        if step.reconcile { await reconcile() }
    }

    /// Stop monitoring on this device: every region is dropped and every
    /// place reads as unknown again.
    func optOut() async {
        isOptedIn = false
        defaults.set(false, forKey: Self.optInKey)
        for identifier in placeRegionsOurs(monitored: monitor.monitored) {
            monitor.stopMonitoring(identifier)
        }
        monitoredCount = 0
        await bridge.clearPlacePresence()
        presenceChanged()
    }

    /// Make the OS's regions the core's selection.
    ///
    /// Safe to call whenever the places or the tasks requiring them change.
    /// A place whose geometry moved is registered again, which the OS treats
    /// as a new region: its presence is forgotten until the state answer
    /// arrives.
    func reconcile() async {
        syncOptIn()
        guard case .monitoring = state else { return }
        let near = monitor.approximatePosition
        let plan: RegionPlan
        do {
            let selected = try await bridge.selectRegions(near: near, cap: Self.regionCap)
            let places = try await bridge.places()
            plan = placeRegionPlan(
                selected: selected, places: places, near: near, monitored: monitor.monitored
            )
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
            return
        }
        for identifier in plan.stop {
            monitor.stopMonitoring(identifier)
            if plan.forget.contains(identifier) {
                try? await bridge.forgetPlacePresence(identifier)
            }
        }
        for region in plan.start {
            monitor.startMonitoring(region)
        }
        for region in plan.wanted {
            monitor.requestState(region.identifier)
        }
        monitoredCount = plan.wanted.count
        if !plan.stop.isEmpty { presenceChanged() }
    }

    /// One fix for the Place editor's "use my current location", read when
    /// the user taps it and kept nowhere. May ask for permission: the tap is
    /// the explicit act.
    func currentPosition() async -> ApproxPosition? {
        let position = await monitor.currentPosition()
        access = monitor.access
        return position
    }

    /// Act on one thing the OS reported, as ``placeRegionAction(event:optedIn:)``
    /// says: nothing reaches the core's presence before the opt-in or after
    /// the opt-out, and only a place's region reaches it at all.
    func handle(_ event: RegionEvent) async {
        if case let .access(now) = event {
            await accessChanged(to: now)
            return
        }
        syncOptIn()
        switch placeRegionAction(event: event, optedIn: isOptedIn) {
        case .ignore:
            break
        case let .report(place, present):
            await report(place, present: present)
        case let .forget(place):
            try? await bridge.forgetPlacePresence(place)
            presenceChanged()
        case let .arrive(place):
            await report(place, present: true)
            await arrived(at: place)
        case .reselect:
            await reconcile()
        }
    }

    private func accessChanged(to now: LocationAccess) async {
        let before = access
        access = now
        syncOptIn()
        await apply(placeAccessChange(before: before, now: now, optedIn: isOptedIn))
    }

    private func apply(_ change: PlaceAccessChange) async {
        switch change {
        case .nothing:
            break
        case .clearPresence:
            monitoredCount = 0
            await bridge.clearPlacePresence()
            presenceChanged()
        case .reconcile:
            await reconcile()
        }
    }

    private func report(_ place: String, present: Bool) async {
        try? await bridge.onPlacePresence(place, present: present)
        presenceChanged()
    }

    /// Read the opt-in again, so a choice another monitor recorded holds
    /// here too. An opt-out seen this way zeroes the count this instance
    /// shows; the monitor that took it already dropped the regions.
    private func syncOptIn() {
        let stored = defaults.bool(forKey: Self.optInKey)
        guard stored != isOptedIn else { return }
        isOptedIn = stored
        if !stored { monitoredCount = 0 }
    }

    private func presenceChanged() {
        presenceRevision &+= 1
    }

    /// The open tasks requiring `place`, handed on for `place_arrival`.
    private func arrived(at place: String) async {
        do {
            let requirements = try await bridge.placeRequirements()
            let places = try await bridge.places()
            let hereNow = try await bridge.hereNow()
            let arrival = placeArrival(
                place: place, requirements: requirements, places: places, hereNow: hereNow
            )
            if let arrival { await arrive(arrival) }
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}
