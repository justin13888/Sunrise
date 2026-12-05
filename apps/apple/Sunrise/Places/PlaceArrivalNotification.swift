import Foundation

/// The `place_arrival` notification (`docs/08-features/notifications.md`
/// row 18): built here, posted by ``ReminderScheduler/postPlaceArrival(_:)``.
extension PlaceArrival {
    /// The one identifier every arrival is posted under, in the alerts'
    /// namespace, which no re-plan cancels. One rather than one per place, so
    /// a later arrival replaces an earlier one, and so the identifier never
    /// names the place.
    static var identifier: String {
        "\(NotificationCatalog.prefixes.alert)place_arrival"
    }

    /// The notification, due at `nowMs` and posted at once.
    ///
    /// It names the place and the tasks, and carries no place id: the id
    /// paired with "arrived" would be a presence value leaving the core
    /// (ADR-0051 §3). Mark Done acts on the task when there is exactly one;
    /// with more, the button has no task to act on and Open "Here now" is
    /// the way in.
    func notification(nowMs: UInt64) -> PlannedNotification {
        let only = tasks.count == 1 ? tasks.first : nil
        return PlannedNotification(
            identifier: Self.identifier,
            title: L10n.Places.arrivalTitle(place: placeName),
            body: only?.title ?? L10n.Places.arrivalBody(count: tasks.count),
            category: .catalog(.placeArrival),
            fireAtMs: Int64(clamping: nowMs),
            entity: only?.id ?? "",
            link: .hereNow,
            level: NotificationCatalog.info(.placeArrival)?.level ?? .active,
            postsWhenDue: true
        )
    }
}

extension ReminderScheduler {
    /// Post `place_arrival` for a region enter, when this device may.
    ///
    /// Evaluated and delivered on this device only (row 18): the switch is a
    /// device-scoped key, read from the catalog policy the last reconcile
    /// read, and the kind is off unless that policy lists it on. A device
    /// that is not the primary one still posts it, as the kind's audience
    /// says. Nothing is posted while notifications are off or not allowed.
    /// An arrival the OS refuses is not retried: the next enter is the next
    /// arrival, and there is nothing to show for the one missed.
    func postPlaceArrival(_ arrival: PlaceArrival) async {
        guard authorization.allowsScheduling, preferences.isEnabled,
              catalogPolicy?.toggles.first(where: { $0.kind == .placeArrival })?.enabled == true,
              !arrival.tasks.isEmpty else { return }
        let now = await bridge.nowMs()
        try? await center.schedule(arrival.notification(nowMs: now))
    }
}
