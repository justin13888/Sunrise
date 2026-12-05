import Foundation

/// One region enter, for an open task that requires the place: what the
/// `place_arrival` notification is built from. It carries the place's name
/// and never its id, so nothing posted pairs a place id with a presence
/// (ADR-0051 §3).
struct PlaceArrival: Sendable {
    /// The place's display name.
    let placeName: String
    /// The open tasks that require it, title and id.
    let tasks: [TaskItem]
}

/// Where this device stands with place monitoring, as the views say it.
enum PlaceMonitoringState: Equatable, Sendable {
    /// The user has not asked for it. Nothing is registered.
    case off
    /// The user asked; the system prompt is up or has not been answered.
    case awaitingPermission
    /// The user asked and location was refused, or is not theirs to grant.
    /// Every place requirement reads as unknown.
    case refused
    /// This device cannot monitor regions.
    case unavailable
    /// Monitoring this many places.
    case monitoring(Int)
}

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
/// under the OS cap, leaving one slot. That slot is this type's re-selection
/// trigger: a region around the position the selection was made from, whose
/// exit re-runs the selection, so the nearest set follows the user.
///
/// **Presence.** Enter, exit and state answers go to
/// ``CoreBridge/onPlacePresence(_:present:)``; a region dropped, failed or
/// unknown goes to ``CoreBridge/forgetPlacePresence(_:)``; a refusal goes to
/// ``CoreBridge/clearPlacePresence()``. Nothing here keeps a state, a
/// crossing or a position.
@MainActor
@Observable
final class PlaceMonitor {
    /// iOS monitors at most 20 regions per app, and macOS has a similar limit.
    static let regionCap: UInt32 = 20
    /// The re-selection trigger's identifier. Not a `plc_` id, so it is never
    /// mistaken for a place.
    static let reselectIdentifier = "sunrise.places.reselect"
    /// How far the user moves before the selection is run again.
    static let reselectRadiusM: UInt32 = 2000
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
        guard isOptedIn else { return .off }
        if access.isRefused { return .refused }
        guard monitor.isAvailable else { return .unavailable }
        guard access.allowsMonitoring else { return .awaitingPermission }
        return .monitoring(monitoredCount)
    }

    /// Take the OS's events, and pick up where an earlier launch left off.
    ///
    /// With the user opted in and permission granted, this re-selects and
    /// asks the OS for every region's state, which is how presence is rebuilt
    /// after a launch: the core starts with none. Without the opt-in it does
    /// nothing else.
    func start() async {
        monitor.onEvent = { [weak self] event in
            guard let self else { return }
            _Concurrency.Task { await self.handle(event) }
        }
        access = monitor.access
        syncOptIn()
        guard isOptedIn else { return }
        if access.isRefused {
            await bridge.clearPlacePresence()
            presenceChanged()
            return
        }
        await reconcile()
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
    /// permission. Asking again after a refusal is the system's to refuse,
    /// so a refused state only records the choice.
    ///
    /// When-in-use access, granted earlier through the Place editor's "use my
    /// current location", is asked to become Always too: on iOS a region
    /// enter reaches a suspended app only with Always. The regions are
    /// registered at once all the same, because when-in-use already lets
    /// them report while the app is open.
    func optIn() async {
        isOptedIn = true
        defaults.set(true, forKey: Self.optInKey)
        access = monitor.access
        switch access {
        case .notDetermined:
            monitor.requestAccess()
            return
        case .whenInUse:
            monitor.requestAccess()
        case .denied, .restricted, .always:
            break
        }
        await reconcile()
    }

    /// Stop monitoring on this device: every region is dropped and every
    /// place reads as unknown again.
    func optOut() async {
        isOptedIn = false
        defaults.set(false, forKey: Self.optInKey)
        for region in monitor.monitored where Self.isOurs(region.identifier) {
            monitor.stopMonitoring(region.identifier)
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
        guard isOptedIn, access.allowsMonitoring, monitor.isAvailable else { return }
        let near = monitor.approximatePosition
        let wanted: [MonitoredRegion]
        do {
            let selected = try await bridge.selectRegions(near: near, cap: Self.regionCap)
            let places = try await bridge.places()
            let byID = Dictionary(places.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
            wanted = selected.compactMap { byID[$0].map(MonitoredRegion.init(place:)) }
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
            return
        }
        let plan = Self.plan(wanted: wanted, near: near, monitored: monitor.monitored)
        for identifier in plan.stop {
            monitor.stopMonitoring(identifier)
            if identifier != Self.reselectIdentifier {
                try? await bridge.forgetPlacePresence(identifier)
            }
        }
        for region in plan.start {
            monitor.startMonitoring(region)
        }
        for region in wanted {
            monitor.requestState(region.identifier)
        }
        monitoredCount = wanted.count
        if !plan.stop.isEmpty { presenceChanged() }
    }

    /// What to register and what to drop, from what is wanted and what the
    /// OS holds. Pure, so the rule is asserted on its own: a region the OS
    /// holds with the same geometry is left alone, one that moved is dropped
    /// and registered again, and a region that is not ours is never touched.
    static func plan(
        wanted: [MonitoredRegion],
        near: ApproxPosition?,
        monitored: [MonitoredRegion]
    ) -> (start: [MonitoredRegion], stop: [String]) {
        var target = wanted
        if let near {
            target.append(MonitoredRegion(
                identifier: reselectIdentifier,
                latE7: near.latE7,
                lonE7: near.lonE7,
                radiusM: reselectRadiusM
            ))
        }
        let held = monitored.filter { isOurs($0.identifier) }
        let heldSet = Set(held)
        let targetSet = Set(target)
        let start = target.filter { !heldSet.contains($0) }
        let stop = Set(held.filter { !targetSet.contains($0) }.map(\.identifier))
        return (start, stop.sorted())
    }

    /// One fix for the Place editor's "use my current location", read when
    /// the user taps it and kept nowhere. May ask for permission: the tap is
    /// the explicit act.
    func currentPosition() async -> ApproxPosition? {
        let position = await monitor.currentPosition()
        access = monitor.access
        return position
    }

    /// Whether this app registered `identifier`: a place, or the trigger.
    static func isOurs(_ identifier: String) -> Bool {
        identifier.hasPrefix("plc_") || identifier == reselectIdentifier
    }

    /// Act on one thing the OS reported.
    ///
    /// A region event before the opt-in, or after the opt-out, is dropped:
    /// nothing reaches the core's presence unless the user asked for it.
    func handle(_ event: RegionEvent) async {
        if case let .access(now) = event {
            await accessChanged(to: now)
            return
        }
        syncOptIn()
        guard isOptedIn else { return }
        switch event {
        case .access:
            break
        case let .state(identifier, inside?):
            await report(identifier, present: inside)
        case let .state(identifier, nil), let .failed(identifier):
            await forget(identifier)
        case let .entered(identifier):
            await report(identifier, present: true)
            await arrived(at: identifier)
        case let .exited(identifier) where identifier == Self.reselectIdentifier:
            await reconcile()
        case let .exited(identifier):
            await report(identifier, present: false)
        }
    }

    private func accessChanged(to now: LocationAccess) async {
        let before = access
        access = now
        syncOptIn()
        guard isOptedIn, now != before else { return }
        if now.isRefused {
            monitoredCount = 0
            await bridge.clearPlacePresence()
            presenceChanged()
        } else if now.allowsMonitoring {
            await reconcile()
        }
    }

    /// Only a place's region: the trigger, or a region this app did not
    /// register, is not a place and never reaches presence.
    private func report(_ place: String, present: Bool) async {
        guard place.hasPrefix("plc_") else { return }
        try? await bridge.onPlacePresence(place, present: present)
        presenceChanged()
    }

    private func forget(_ place: String) async {
        guard place.hasPrefix("plc_") else { return }
        try? await bridge.forgetPlacePresence(place)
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
        guard place.hasPrefix("plc_") else { return }
        do {
            let requiring = Set(try await bridge.placeRequirements()
                .filter { $0.places.contains(place) }
                .map(\.task))
            guard !requiring.isEmpty,
                  let name = try await bridge.places().first(where: { $0.id == place })?.name else { return }
            let tasks = try await bridge.hereNow().filter { requiring.contains($0.id) }
            guard !tasks.isEmpty else { return }
            await arrive(PlaceArrival(placeName: name, tasks: tasks))
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}
