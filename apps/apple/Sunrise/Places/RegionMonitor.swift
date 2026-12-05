import Foundation

/// What the user has let this app do with location, as region monitoring
/// reads it. The OS's own status, mapped once so nothing above this file
/// imports CoreLocation.
enum LocationAccess: Equatable, Sendable {
    /// Never asked.
    case notDetermined
    /// Refused, or turned off for the whole device.
    case denied
    /// Not the user's to grant: parental controls or a profile.
    case restricted
    /// While the app is in use.
    case whenInUse
    /// Always, which background region events need on iOS.
    case always

    /// Whether regions can be registered at all.
    var allowsMonitoring: Bool {
        self == .whenInUse || self == .always
    }

    /// Whether the answer is a refusal the app cannot ask again for: the
    /// supported state ADR-0051 §3 describes, where every place reads as
    /// unknown.
    var isRefused: Bool {
        self == .denied || self == .restricted
    }
}

/// One circular region, as it is handed to the OS.
struct MonitoredRegion: Equatable, Hashable, Sendable {
    /// A `plc_` id, or ``PlaceMonitor/reselectIdentifier``.
    let identifier: String
    /// Degrees × 10⁷, as the core stores them.
    let latE7: Int32
    let lonE7: Int32
    let radiusM: UInt32

    init(identifier: String, latE7: Int32, lonE7: Int32, radiusM: UInt32) {
        self.identifier = identifier
        self.latE7 = latE7
        self.lonE7 = lonE7
        self.radiusM = radiusM
    }

    init(place: PlaceItem) {
        self.init(identifier: place.id, latE7: place.latE7, lonE7: place.lonE7, radiusM: place.radiusM)
    }
}

/// What the OS reported.
enum RegionEvent: Equatable, Sendable {
    /// The authorization changed, or was read for the first time.
    case access(LocationAccess)
    /// The answer to a state request: inside, outside, or `nil` for "cannot
    /// say".
    case state(identifier: String, inside: Bool?)
    /// The user crossed into a region.
    case entered(String)
    /// The user crossed out of one.
    case exited(String)
    /// The OS could not monitor this region.
    case failed(String)
}

/// The OS's region monitoring, behind a seam.
///
/// `SystemRegionMonitor` is `CLLocationManager`; a test supplies a fake that
/// records what was registered and plays events back, so ``PlaceMonitor``'s
/// decisions are asserted without a location service.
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
        self.init(latE7: PlaceGeometry.e7(latitude), lonE7: PlaceGeometry.e7(longitude))
    }
}

/// Converting between the core's fixed point and the degrees the OS speaks.
enum PlaceGeometry {
    /// The core's bounds on a radius (`docs/02-domain/places.md` §Validation).
    static let radiusRange: ClosedRange<UInt32> = 50...5000
    /// What a new Place gets, as the core's draft does.
    static let defaultRadiusM: UInt32 = 150

    /// Degrees × 10⁷, rounded and clamped into `Int32`.
    static func e7(_ degrees: Double) -> Int32 {
        guard degrees.isFinite else { return 0 }
        let scaled = (degrees * 10_000_000).rounded()
        return Int32(clamping: Int64(max(min(scaled, Double(Int32.max)), Double(Int32.min))))
    }

    /// Degrees of a fixed-point value.
    static func degrees(_ e7: Int32) -> Double {
        Double(e7) / 10_000_000
    }

    /// Whether a coordinate is one the core accepts.
    static func isValid(latitude: Double, longitude: Double) -> Bool {
        latitude.isFinite && longitude.isFinite
            && (-90...90).contains(latitude) && (-180...180).contains(longitude)
    }
}
