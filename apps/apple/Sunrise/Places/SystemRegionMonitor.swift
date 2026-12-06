import CoreLocation
import Foundation

/// ``RegionMonitoring`` over `CLLocationManager`: one `CLCircularRegion` per
/// selected Place, and the OS does the geometry (ADR-0051 §3).
///
/// Thin on purpose. Every decision — which regions, when to ask, what a
/// refusal means — is the core's, through ``PlaceMonitor``; this file only
/// translates between CoreLocation's types and the seam's. Nothing here
/// stores a fix, a region state or a crossing.
@MainActor
final class SystemRegionMonitor: NSObject, RegionMonitoring {
    private let manager = CLLocationManager()
    var onEvent: (@MainActor (RegionEvent) -> Void)?
    /// Callers of ``currentPosition()`` waiting on a fix or on the answer to
    /// a permission prompt.
    private var waitingForFix: [CheckedContinuation<ApproxPosition?, Never>] = []
    /// Whether a permission prompt is up for ``currentPosition()``.
    private var askingForFix = false

    override init() {
        super.init()
        manager.delegate = self
    }

    var access: LocationAccess {
        Self.access(manager.authorizationStatus)
    }

    var isAvailable: Bool {
        CLLocationManager.isMonitoringAvailable(for: CLCircularRegion.self)
    }

    var monitored: [MonitoredRegion] {
        manager.monitoredRegions.compactMap { region in
            guard let circle = region as? CLCircularRegion else { return nil }
            return MonitoredRegion(
                identifier: circle.identifier,
                latE7: placeE7(degrees: circle.center.latitude),
                lonE7: placeE7(degrees: circle.center.longitude),
                radiusM: UInt32(clamping: Int(circle.radius.rounded()))
            )
        }
    }

    var approximatePosition: ApproxPosition? {
        manager.location.map {
            ApproxPosition(latitude: $0.coordinate.latitude, longitude: $0.coordinate.longitude)
        }
    }

    func requestAccess() {
        manager.requestAlwaysAuthorization()
    }

    func startMonitoring(_ region: MonitoredRegion) {
        let center = CLLocationCoordinate2D(
            latitude: placeDegrees(e7: region.latE7),
            longitude: placeDegrees(e7: region.lonE7)
        )
        let radius = min(Double(region.radiusM), manager.maximumRegionMonitoringDistance)
        let circle = CLCircularRegion(center: center, radius: radius, identifier: region.identifier)
        circle.notifyOnEntry = true
        circle.notifyOnExit = true
        manager.startMonitoring(for: circle)
    }

    func stopMonitoring(_ identifier: String) {
        for region in manager.monitoredRegions where region.identifier == identifier {
            manager.stopMonitoring(for: region)
        }
    }

    func requestState(_ identifier: String) {
        for region in manager.monitoredRegions where region.identifier == identifier {
            manager.requestState(for: region)
        }
    }

    func currentPosition() async -> ApproxPosition? {
        switch access {
        case .denied, .restricted:
            return nil
        case .notDetermined:
            askingForFix = true
            return await withCheckedContinuation { continuation in
                waitingForFix.append(continuation)
                manager.requestWhenInUseAuthorization()
            }
        case .whenInUse, .always:
            return await withCheckedContinuation { continuation in
                waitingForFix.append(continuation)
                manager.requestLocation()
            }
        }
    }

    private func answerFix(_ position: ApproxPosition?) {
        let waiting = waitingForFix
        waitingForFix = []
        for continuation in waiting { continuation.resume(returning: position) }
    }

    fileprivate func authorizationChanged() {
        let now = access
        if askingForFix, now != .notDetermined {
            askingForFix = false
            if now.allowsMonitoring {
                manager.requestLocation()
            } else {
                answerFix(nil)
            }
        }
        onEvent?(.access(access: now))
    }

    fileprivate func located(_ position: ApproxPosition?) {
        answerFix(position)
    }

    fileprivate func report(_ event: RegionEvent) {
        onEvent?(event)
    }

    static func access(_ status: CLAuthorizationStatus) -> LocationAccess {
        switch status {
        case .notDetermined: .notDetermined
        case .restricted: .restricted
        case .denied: .denied
        case .authorizedAlways: .always
        #if os(iOS)
        case .authorizedWhenInUse: .whenInUse
        #endif
        @unknown default: .denied
        }
    }
}

// The manager calls back on the thread it was created on, which is the main
// one: `SystemRegionMonitor` is main-actor isolated and builds it in `init`.
extension SystemRegionMonitor: CLLocationManagerDelegate {
    nonisolated func locationManagerDidChangeAuthorization(_: CLLocationManager) {
        MainActor.assumeIsolated { authorizationChanged() }
    }

    nonisolated func locationManager(_: CLLocationManager, didEnterRegion region: CLRegion) {
        let identifier = region.identifier
        MainActor.assumeIsolated { report(.entered(identifier: identifier)) }
    }

    nonisolated func locationManager(_: CLLocationManager, didExitRegion region: CLRegion) {
        let identifier = region.identifier
        MainActor.assumeIsolated { report(.exited(identifier: identifier)) }
    }

    nonisolated func locationManager(
        _: CLLocationManager,
        didDetermineState state: CLRegionState,
        for region: CLRegion
    ) {
        let identifier = region.identifier
        let inside: Bool? = switch state {
        case .inside: true
        case .outside: false
        default: nil
        }
        MainActor.assumeIsolated { report(.state(identifier: identifier, inside: inside)) }
    }

    nonisolated func locationManager(
        _: CLLocationManager,
        monitoringDidFailFor region: CLRegion?,
        withError _: any Error
    ) {
        guard let identifier = region?.identifier else { return }
        MainActor.assumeIsolated { report(.failed(identifier: identifier)) }
    }

    nonisolated func locationManager(_: CLLocationManager, didUpdateLocations locations: [CLLocation]) {
        let position = locations.last.map {
            ApproxPosition(latitude: $0.coordinate.latitude, longitude: $0.coordinate.longitude)
        }
        MainActor.assumeIsolated { located(position) }
    }

    nonisolated func locationManager(_: CLLocationManager, didFailWithError _: any Error) {
        MainActor.assumeIsolated { located(nil) }
    }
}
