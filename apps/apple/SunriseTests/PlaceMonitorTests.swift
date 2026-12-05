import Foundation
import Testing

@testable import Sunrise

/// The OS's region monitoring, played back: what was asked for, what was
/// registered, and events handed in by the test.
@MainActor
final class FakeRegionMonitor: RegionMonitoring {
    var access: LocationAccess
    var isAvailable = true
    var monitored: [MonitoredRegion] = []
    var approximatePosition: ApproxPosition?
    var onEvent: (@MainActor (RegionEvent) -> Void)?
    private(set) var accessRequests = 0
    private(set) var stateRequests: [String] = []
    /// What ``currentPosition()`` answers.
    var fix: ApproxPosition?

    init(access: LocationAccess = .notDetermined) {
        self.access = access
    }

    func requestAccess() { accessRequests += 1 }

    func startMonitoring(_ region: MonitoredRegion) {
        monitored.removeAll { $0.identifier == region.identifier }
        monitored.append(region)
    }

    func stopMonitoring(_ identifier: String) {
        monitored.removeAll { $0.identifier == identifier }
    }

    func requestState(_ identifier: String) { stateRequests.append(identifier) }

    func currentPosition() async -> ApproxPosition? { fix }

    /// The places registered, the trigger left out.
    var places: [String] {
        monitored.map(\.identifier).filter { $0.hasPrefix("plc_") }.sorted()
    }
}

/// The region manager against a real vault and ``FakeRegionMonitor``: it
/// does nothing before the opt-in, registers what the core selects, forwards
/// crossings to presence, and treats a refusal as "every place unknown"
/// (ADR-0051 §3, §5).
@MainActor
struct PlaceMonitorTests {
    private func scratchDefaults() -> (UserDefaults, String) {
        let name = "sunrise-tests-\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: name) else {
            fatalError("could not open a scratch defaults suite")
        }
        return (defaults, name)
    }

    private func place(_ name: String, in vault: borrowing TestVault) async throws -> String {
        let outcome = try await vault.bridge.submit(.createPlace(draft: PlaceDraftIn(
            name: name, latE7: 436_532_000, lonE7: -793_832_000, radiusM: nil, addressLabel: nil
        )))
        return outcome.entity
    }

    private func task(
        _ title: String,
        at places: [String],
        hard: Bool = false,
        in vault: borrowing TestVault
    ) async throws -> EntityRef {
        let constraint = Constraint(
            timeOfDay: nil, daysOfWeek: [], dateRange: nil,
            severity: hard ? .hard : .soft, atPlace: places, extra: nil
        )
        let draft = TaskDraftIn(
            title: title, body: nil, streamId: nil, contexts: [], priority: nil,
            energy: nil, estimatedDurationS: nil, scheduledAt: nil, dueAt: nil,
            schedulingConstraints: [constraint], assignee: nil, reminderLeadS: nil
        )
        return try await vault.bridge.submit(.createTask(draft: draft)).entity
    }

    @Test
    func nothingIsAskedOrRegisteredBeforeTheOptIn() async throws {
        let vault = try await TestVault()
        let (defaults, name) = scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let gym = try await place("Gym", in: vault)
        _ = try await task("Stretch", at: [gym], in: vault)
        let fake = FakeRegionMonitor(access: .always)
        let monitor = PlaceMonitor(bridge: vault.bridge, monitor: fake, defaults: defaults)

        await monitor.start()
        await monitor.reconcile()

        #expect(monitor.state == .off)
        #expect(fake.monitored.isEmpty)
        #expect(fake.accessRequests == 0)
        #expect(fake.stateRequests.isEmpty)
        await vault.bridge.shutdown()
    }

    @Test
    func theOptInAsksOnceAndPermissionRegistersTheSelectedPlaces() async throws {
        let vault = try await TestVault()
        let (defaults, name) = scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let gym = try await place("Gym", in: vault)
        _ = try await place("Nowhere needed", in: vault)
        _ = try await task("Stretch", at: [gym], in: vault)
        let fake = FakeRegionMonitor()
        let monitor = PlaceMonitor(bridge: vault.bridge, monitor: fake, defaults: defaults)
        await monitor.start()

        await monitor.optIn()
        #expect(fake.accessRequests == 1)
        #expect(fake.monitored.isEmpty, "nothing until the user answers")
        #expect(monitor.state == .awaitingPermission)

        fake.access = .always
        await monitor.handle(.access(.always))

        #expect(fake.places == [gym], "only a place an open task requires")
        #expect(fake.stateRequests.contains(gym), "presence is rebuilt from the OS's answer")
        #expect(monitor.state == .monitoring(1))
        #expect(defaults.bool(forKey: PlaceMonitor.optInKey))
        await vault.bridge.shutdown()
    }

    @Test
    func crossingsReachHereNowAndARefusalMakesEveryPlaceUnknown() async throws {
        let vault = try await TestVault()
        let (defaults, name) = scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let gym = try await place("Gym", in: vault)
        let stretch = try await task("Stretch", at: [gym], in: vault)
        let fake = FakeRegionMonitor(access: .always)
        let monitor = PlaceMonitor(bridge: vault.bridge, monitor: fake, defaults: defaults)
        await monitor.optIn()

        await monitor.handle(.entered(gym))
        #expect(try await vault.bridge.hereNow().map(\.id) == [stretch])

        await monitor.handle(.exited(gym))
        #expect(try await vault.bridge.hereNow().isEmpty)
        #expect(try await vault.bridge.evaluatePlace([gym]) == .violated)

        await monitor.handle(.state(identifier: gym, inside: true))
        fake.access = .denied
        await monitor.handle(.access(.denied))

        #expect(monitor.state == .refused)
        #expect(try await vault.bridge.hereNow().isEmpty)
        #expect(try await vault.bridge.evaluatePlace([gym]) == .unknown, "unknown, never violated")
        await vault.bridge.shutdown()
    }

    @Test
    func anEnterHandsTheRequiringTasksToTheArrivalAndNoPlaceID() async throws {
        let vault = try await TestVault()
        let (defaults, name) = scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let gym = try await place("Gym", in: vault)
        let stretch = try await task("Stretch", at: [gym], in: vault)
        var arrivals: [PlaceArrival] = []
        let monitor = PlaceMonitor(
            bridge: vault.bridge,
            monitor: FakeRegionMonitor(access: .always),
            defaults: defaults
        ) { arrivals.append($0) }
        await monitor.optIn()

        await monitor.handle(.entered(gym))

        #expect(arrivals.map(\.placeName) == ["Gym"])
        #expect(arrivals.first?.tasks.map(\.id) == [stretch])
        let posted = try #require(arrivals.first).notification(nowMs: 1000)
        #expect(posted.identifier == PlaceArrival.identifier)
        #expect(!posted.identifier.contains(gym) && !posted.title.contains(gym) && !posted.body.contains(gym))
        #expect(posted.entity == stretch, "one task: Mark Done acts on it")
        #expect(posted.link == .hereNow)
        #expect(posted.category == .catalog(.placeArrival))
        await vault.bridge.shutdown()
    }

    @Test
    func optingOutDropsEveryRegionAndForgetsPresence() async throws {
        let vault = try await TestVault()
        let (defaults, name) = scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let gym = try await place("Gym", in: vault)
        _ = try await task("Stretch", at: [gym], in: vault)
        let fake = FakeRegionMonitor(access: .always)
        fake.approximatePosition = ApproxPosition(latE7: 436_532_000, lonE7: -793_832_000)
        fake.monitored = [MonitoredRegion(identifier: "someone.else", latE7: 0, lonE7: 0, radiusM: 100)]
        let monitor = PlaceMonitor(bridge: vault.bridge, monitor: fake, defaults: defaults)
        await monitor.optIn()
        #expect(fake.monitored.map(\.identifier).contains(PlaceMonitor.reselectIdentifier))
        await monitor.handle(.entered(gym))

        await monitor.optOut()

        #expect(fake.monitored.map(\.identifier) == ["someone.else"], "a region not ours is left alone")
        #expect(try await vault.bridge.evaluatePlace([gym]) == .unknown)
        #expect(monitor.state == .off)
        await vault.bridge.shutdown()
    }

    /// Two vault windows on macOS each hold a monitor over the same OS
    /// regions and the same defaults. An opt-out in the newer one must hold
    /// in the older, whose change loop keeps running.
    @Test
    func anOptOutInAnotherMonitorHoldsInThisOne() async throws {
        let vault = try await TestVault()
        let (defaults, name) = scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let gym = try await place("Gym", in: vault)
        _ = try await task("Stretch", at: [gym], in: vault)
        let fake = FakeRegionMonitor(access: .always)
        let older = PlaceMonitor(bridge: vault.bridge, monitor: fake, defaults: defaults)
        await older.optIn()
        let newer = PlaceMonitor(bridge: vault.bridge, monitor: fake, defaults: defaults)
        #expect(newer.isOptedIn)

        await newer.optOut()
        await older.reconcile()
        await older.handle(.entered(gym))

        #expect(fake.monitored.isEmpty, "the older monitor registers nothing again")
        #expect(try await vault.bridge.evaluatePlace([gym]) == .unknown, "nor reports presence")
        #expect(older.state == .off)
        await vault.bridge.shutdown()
    }

    /// When-in-use, granted earlier by "use my current location", is asked
    /// to become Always on the opt-in, and the regions go in at once.
    @Test
    func theOptInFromWhenInUseAsksForAlwaysAndRegisters() async throws {
        let vault = try await TestVault()
        let (defaults, name) = scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let gym = try await place("Gym", in: vault)
        _ = try await task("Stretch", at: [gym], in: vault)
        let fake = FakeRegionMonitor(access: .whenInUse)
        let monitor = PlaceMonitor(bridge: vault.bridge, monitor: fake, defaults: defaults)

        await monitor.optIn()

        #expect(fake.accessRequests == 1)
        #expect(fake.places == [gym])
        #expect(monitor.state == .monitoring(1))
        await vault.bridge.shutdown()
    }

    @Test
    func deletingAPlaceStopsItsRegion() async throws {
        let vault = try await TestVault()
        let (defaults, name) = scratchDefaults()
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let gym = try await place("Gym", in: vault)
        _ = try await task("Stretch", at: [gym], in: vault)
        let fake = FakeRegionMonitor(access: .always)
        let monitor = PlaceMonitor(bridge: vault.bridge, monitor: fake, defaults: defaults)
        await monitor.optIn()
        #expect(fake.places == [gym])

        _ = try await vault.bridge.submit(.deletePlace(id: gym))
        await monitor.reconcile()

        #expect(fake.places.isEmpty)
        await vault.bridge.shutdown()
    }

    /// The pure rule: unchanged regions stay, a moved one is registered
    /// again, the trigger follows the position, and nothing foreign moves.
    @Test
    func thePlanTouchesOnlyWhatChanged() {
        let kept = MonitoredRegion(identifier: "plc_A", latE7: 1, lonE7: 1, radiusM: 150)
        let moved = MonitoredRegion(identifier: "plc_B", latE7: 2, lonE7: 2, radiusM: 150)
        let movedNow = MonitoredRegion(identifier: "plc_B", latE7: 3, lonE7: 3, radiusM: 150)
        let gone = MonitoredRegion(identifier: "plc_C", latE7: 4, lonE7: 4, radiusM: 150)
        let foreign = MonitoredRegion(identifier: "other", latE7: 5, lonE7: 5, radiusM: 150)
        let near = ApproxPosition(latE7: 9, lonE7: 9)

        let plan = PlaceMonitor.plan(
            wanted: [kept, movedNow],
            near: near,
            monitored: [kept, moved, gone, foreign]
        )

        #expect(plan.stop == ["plc_B", "plc_C"])
        #expect(plan.start.map(\.identifier) == ["plc_B", PlaceMonitor.reselectIdentifier])
        #expect(plan.start.last?.latE7 == 9)
    }
}
