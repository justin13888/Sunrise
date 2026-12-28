#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Foundation

/// Forwards the OS time zone to the core, and notices when the day turns, on
/// both platforms (`docs/10-cross-cutting/time.md` §7).
///
/// The core resolves every floating and all-day time, Today, lateness and the
/// calendar windows in the reader's zone, and the OS is the authority on what
/// that is. So the zone is reported when the vault opens, on
/// `NSSystemTimeZoneDidChange`, and on every return to the foreground — the
/// notification is not delivered to a suspended iOS app, and a laptop that
/// slept through a flight wakes into a new zone with nothing posted.
///
/// Reporting the same zone again is free: the core answers `changed: false`
/// and does nothing. When it did change, the core tells every change-feed
/// follower to re-read (`CoreChange.zoneChanged`), which is what moves Today,
/// the calendar and the reminder schedule. The time-zone notice is not
/// posted here: it is one of the catalog's alerts, which ``ReminderScheduler``
/// posts on the re-plan that change causes, with its switch on and through quiet hours like the rest
/// (`docs/08-features/notifications.md` #10).
///
/// The day is the other thing nothing in the vault announces. An app left
/// open overnight, or a Mac woken in the morning, would go on showing
/// yesterday as today, so on the same occasions, on every clock change and
/// wake, and when the day the core named runs out, this asks the core what
/// day it is and tells the screens to read again if it has turned
/// (`CoreChange.dayTurned`). Which day it is, and when it ends under the day
/// schedule, are the core's (`dayMark()`).
@MainActor
final class TimeZoneWatch {
    private let bridge: CoreBridge
    private var observers: [(center: NotificationCenter, token: NSObjectProtocol)] = []
    /// The day the screens were last told to draw.
    private(set) var mark: DayMarkItem?
    private var timer: Task<Void, Never>?

    /// The longest this waits between looks. The day's end is a point on the
    /// wall clock and a sleep is a length of time, so a clock that is moved
    /// with nothing posted would otherwise leave the wait wrong until it ran
    /// out.
    static let longestWait: Duration = .seconds(15 * 60)

    /// `mark` is the day already on screen: a test's way to have it be
    /// yesterday's.
    init(bridge: CoreBridge, mark: DayMarkItem? = nil) {
        self.bridge = bridge
        self.mark = mark
    }

    /// Look now, and on every zone, clock and day change, wake and foreground
    /// from here on.
    func start() async {
        stop()
        let posts = NotificationCenter.default
        var occasions: [(NotificationCenter, Notification.Name)] = [
            (posts, .NSSystemTimeZoneDidChange),
            (posts, .NSSystemClockDidChange),
            (posts, .NSCalendarDayChanged)
        ]
        #if os(macOS)
        occasions.append((posts, NSApplication.didBecomeActiveNotification))
        // A window left in front is active before and after a sleep, so
        // waking posts nothing else.
        occasions.append((NSWorkspace.shared.notificationCenter, NSWorkspace.didWakeNotification))
        #else
        occasions.append((posts, UIApplication.willEnterForegroundNotification))
        occasions.append((posts, UIApplication.significantTimeChangeNotification))
        #endif
        for (center, name) in occasions {
            let token = center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                Task { @MainActor in await self?.look() }
            }
            observers.append((center, token))
        }
        await look()
    }

    /// Stop observing. The vault this reports to is closing.
    func stop() {
        timer?.cancel()
        timer = nil
        for observer in observers {
            observer.center.removeObserver(observer.token)
        }
        observers.removeAll()
    }

    /// Report the zone, then see whether the day turned, then wait for the
    /// moment it next will.
    func look() async {
        await report()
        guard let now = try? await bridge.dayMark() else { return }
        if let mark, dayTurned(last: mark, now: now) { await bridge.announce(.dayTurned) }
        mark = now
        await wait(for: now)
    }

    private func wait(for day: DayMarkItem) async {
        let left = day.changesAtMs - Int64(await bridge.nowMs())
        // A moment past the end, so the look finds the new day.
        let wait = min(.milliseconds(max(0, left) + 50), Self.longestWait)
        timer?.cancel()
        timer = Task { [weak self] in
            // Counts time asleep, so a wait that ran out during a sleep ends
            // on waking.
            try? await Task.sleep(for: wait, clock: .continuous)
            guard !Task.isCancelled else { return }
            await self?.look()
        }
    }

    /// Report the zone the OS gives this process now.
    func report() async {
        _ = try? await bridge.reportTimeZone(Self.currentZone())
    }

    /// The zone the OS gives this process now. `TimeZone.current` is cached
    /// per process; the reset is what makes it read the zone the OS has just
    /// changed to.
    static func currentZone() -> String {
        NSTimeZone.resetSystemTimeZone()
        return TimeZone.current.identifier
    }
}

extension CoreBridge {
    /// The day it is in this vault, and when it next changes.
    func dayMark() async throws -> DayMarkItem { try await core.dayMark() }

    /// Keep search in the vault's content language for as long as it is open.
    func startSearchUpkeep() throws { try core.startSearchUpkeep() }
}
