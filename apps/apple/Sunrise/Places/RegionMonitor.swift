import Foundation

// `LocationAccess`, `MonitoredRegion` and `RegionEvent` are the core's
// (`sunrise_client_core::places::regions`), as are what an access allows and
// what an event does. This file is the seam to the OS's region monitoring,
// and nothing above it imports CoreLocation.

extension LocationAccess {
    /// Whether regions can be registered at all.
    var allowsMonitoring: Bool { locationAccessAllowsMonitoring(access: self) }

    /// Whether the answer is a refusal the app cannot ask again for: the
    /// supported state ADR-0051 §3 describes, where every place reads as
    /// unknown.
    var isRefused: Bool { locationAccessIsRefused(access: self) }
}

/// The OS's region monitoring, behind a seam.
///
/// `SystemRegionMonitor` is `CLLocationManager`; a test supplies a fake that
/// records what was registered and plays events back, so ``PlaceMonitor``'s
/// wiring is asserted without a location service.
@MainActor
protocol RegionMonitoring: AnyObject {
    /// The authorization now.
    var access: LocationAccess { get }
    /// Whether this device can monitor circular regions at all.
    var isAvailable: Bool { get }
    /// What the OS is monitoring for this app now, its re-selection trigger
    /// included.
    var monitored: [MonitoredRegion] { get }
    /// The last position the OS has, rounded to the core's fixed point, for
    /// one ``CoreBridge/selectRegions(near:cap:)`` call. Read, never kept.
    var approximatePosition: ApproxPosition? { get }
    /// Where events go. Set once, by ``PlaceMonitor``.
    var onEvent: (@MainActor (RegionEvent) -> Void)? { get set }

    /// Ask the user for permission. Called only from an explicit act.
    func requestAccess()
    func startMonitoring(_ region: MonitoredRegion)
    func stopMonitoring(_ identifier: String)
    /// Ask where the user is relative to a monitored region; the answer
    /// arrives as ``RegionEvent/state(identifier:inside:)``.
    func requestState(_ identifier: String)
    /// One fix, for "use my current location". `nil` when there is no
    /// permission or no fix.
    func currentPosition() async -> ApproxPosition?
}

extension ApproxPosition {
    /// Degrees as the core's fixed point, rounded to the nearest 10⁻⁷.
    init(latitude: Double, longitude: Double) {
        self.init(latE7: placeE7(degrees: latitude), lonE7: placeE7(degrees: longitude))
    }
}
