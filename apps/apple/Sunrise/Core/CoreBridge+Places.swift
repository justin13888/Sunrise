import Foundation

/// Places across the seam (`crates/sunrise-core-bindings/src/places.rs`,
/// ADR-0051): the live catalogue, and what the region monitor reports.
/// Pass-throughs, like the rest of the bridge.
///
/// Presence goes in and evaluations come out; nothing here keeps either. The
/// core holds presence in memory for the life of the handle, and a vault
/// switch opens a handle that knows none of it.
extension CoreBridge {
    /// Every live Place, by name. Holds no presence.
    func places() async throws -> [PlaceItem] {
        guard case let .places(places) = try await query(.places) else { return [] }
        return places
    }

    /// The OS said the user is (`present`) or is not inside `place`'s region.
    func onPlacePresence(_ place: String, present: Bool) throws {
        try core.onPlacePresence(place: place, present: present)
    }

    /// The OS stopped monitoring `place`, or cannot say where the user is
    /// relative to it: it reads as unknown again.
    func forgetPlacePresence(_ place: String) throws {
        try core.forgetPlacePresence(place: place)
    }

    /// Location permission was denied or revoked: every place is unknown.
    func clearPlacePresence() {
        core.clearPlacePresence()
    }

    /// How a requirement naming `places` evaluates now.
    func evaluatePlace(_ places: [String]) throws -> PlaceStatus {
        try core.evaluatePlace(places: places)
    }

    /// "Here now": every open task whose place requirement is satisfied.
    func hereNow() throws -> [TaskItem] {
        try core.hereNow()
    }

    /// Every open task that names a place, with how it evaluates now.
    func placeRequirements() throws -> [TaskPlaceStatusItem] {
        try core.placeRequirements()
    }

    /// The places to monitor, at most `cap - 1` of them: the core leaves one
    /// slot for the client's re-selection trigger. `near` is used for the
    /// call and kept nowhere.
    func selectRegions(near: ApproxPosition?, cap: UInt32) throws -> [String] {
        try core.selectRegions(approxPosition: near, cap: cap)
    }
}
