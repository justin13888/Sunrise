import Foundation

/// The `place_arrival` notification (`docs/08-features/notifications.md`
/// row 18): decided by the core (`sunrise_client_core::places::here`), worded
/// and posted here by ``ReminderScheduler/postPlaceArrival(_:)``.
extension PlaceArrival {
    /// The one identifier every arrival is posted under, in the alerts'
    /// namespace, which no re-plan cancels.
    static var identifier: String { placeArrivalIdentifier() }

    /// The notification, due at `nowMs` and posted at once.
    ///
    /// The core says what it carries: the place's name and the tasks, never
    /// the place's id (ADR-0051 §3), the one task's title as the body and
    /// the task Mark Done acts on when there is exactly one, and a count
    /// with no task to act on when there are more. This words it.
    func notification(nowMs: UInt64) -> PlannedNotification {
        let notice = placeArrivalNotice(arrival: self)
        return PlannedNotification(
            identifier: notice.identifier,
            title: L10n.Places.arrivalTitle(place: notice.placeName),
            body: notice.singleTitle ?? L10n.Places.arrivalBody(count: Int(notice.taskCount)),
            category: ReminderCategory(.placeArrival),
            fireAtMs: Int64(clamping: nowMs),
            entity: notice.entity ?? "",
            link: .hereNow,
            level: notice.level,
            postsWhenDue: true
        )
    }
}

extension ReminderScheduler {
    /// Post `place_arrival` for a region enter, when this device may: the
    /// core's ``placeArrivalMayPost(allowsScheduling:notificationsOn:policy:taskCount:)``
    /// over the OS's authorization, the notifications switch, and the
    /// policy the last reconcile read. Never on a device removed from the
    /// account, which shows no task's title again. An arrival the OS refuses is
    /// not retried: the next enter is the next arrival, and there is nothing
    /// to show for the one missed.
    func postPlaceArrival(_ arrival: PlaceArrival) async {
        guard placeArrivalMayPost(
            allowsScheduling: authorization.allowsScheduling && !gaps.isDeviceRemoved,
            notificationsOn: preferences.isOn,
            policy: policy,
            taskCount: UInt32(clamping: arrival.tasks.count)
        ) else { return }
        let now = await bridge.nowMs()
        try? await center.schedule(arrival.notification(nowMs: now))
    }
}
