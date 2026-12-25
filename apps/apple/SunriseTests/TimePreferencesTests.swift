import Foundation
import Testing

@testable import Sunrise

/// The time preferences against a real vault: one model, which Settings
/// writes and the calendar and Upcoming draw by.
@MainActor
struct TimePreferencesTests {
    @Test
    func aFreshVaultHasTheCoresDefaults() async throws {
        let vault = try await TestVault()
        let model = TimePreferences(bridge: vault.bridge)
        await model.refresh()
        #expect(model.settings == defaultTimeSettings())
        #expect(model.settings.weekStart == .su)
        #expect(model.settings.homeZone == nil)
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    @Test
    func everySettingIsWrittenAndReadBack() async throws {
        let vault = try await TestVault()
        let model = TimePreferences(bridge: vault.bridge)
        await model.setWeekStart(.mo)
        await model.setHomeZone("Asia/Tokyo")
        await model.setStaleAfterDays(30)
        await model.setContentLanguage("ko")

        let another = TimePreferences(bridge: vault.bridge)
        await another.refresh()
        #expect(another.settings == model.settings)
        #expect(another.settings.weekStart == .mo)
        #expect(another.settings.homeZone == "Asia/Tokyo")
        #expect(another.settings.staleAfterDays == 30)
        #expect(another.settings.contentLanguage == "ko")

        await model.setHomeZone(nil)
        await model.setContentLanguage(nil)
        #expect(model.settings.homeZone == nil)
        #expect(model.settings.contentLanguage == nil)
        await vault.bridge.shutdown()
    }

    /// The core decides what a setting may hold; its refusal is said, and the
    /// setting stays as it was.
    @Test
    func aRefusedValueIsSaidAndChangesNothing() async throws {
        let vault = try await TestVault()
        let model = TimePreferences(bridge: vault.bridge)
        await model.setStaleAfterDays(9_999)
        #expect(model.errorMessage != nil)
        #expect(model.settings.staleAfterDays == defaultTimeSettings().staleAfterDays)
        await model.setStaleAfterDays(7)
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// A setting another device made reaches an open screen by the feed.
    @Test
    func aSettingWrittenElsewhereArrives() async throws {
        let vault = try await TestVault()
        let model = TimePreferences(bridge: vault.bridge)
        let following = Task { await model.follow() }
        defer { following.cancel() }
        _ = try await vault.bridge.submit(
            .setPreference(key: "week_start", value: .weekday(day: .sa), target: .vault)
        )
        for _ in 0..<300 where model.settings.weekStart != .sa {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(model.settings.weekStart == .sa)
        await vault.bridge.shutdown()
    }

    @Test
    func aCountTheListLeavesOutIsStillOffered() {
        #expect(TimePreferences.staleChoices(including: 14) == TimePreferences.staleChoices)
        #expect(TimePreferences.staleChoices(including: 10) == [0, 7, 10, 14, 21, 30, 60, 90])
    }

    /// The row makes its list each time it is drawn; the choices are not
    /// built until the list appears.
    @Test
    func aListOfZonesIsNotBuiltByTheRowThatOpensIt() {
        var built = 0
        let list = ChoiceList(title: "Zone", selection: nil, sections: {
            built += 1
            return []
        }, save: { _ in })
        _ = list.body
        #expect(built == 0)
    }

    @Test
    func aZoneIsNamedByItsCity() {
        #expect(ZoneName.city("America/New_York") == "New York")
        #expect(ZoneName.city("America/Argentina/Buenos_Aires") == "Buenos Aires")
        #expect(ZoneName.city("UTC") == "UTC")
        #expect(ZoneName.full("Asia/Tokyo").hasSuffix("Asia/Tokyo"))
    }

    /// While the home clock reads otherwise, every hour line has its reading
    /// and the grid makes room for it; at home there is neither.
    @Test
    func theGutterReadsTheHomeClockOnlyAwayFromHome() {
        let start: Int64 = 1_772_582_400_000 // 2026-03-04T00:00:00Z
        let day = [CalendarDayBounds(date: "2026-03-04", startMs: start, endMs: start + 86_400_000)]
        let away = HomeClock(zone: "Asia/Kolkata", days: day, timeZone: "UTC")
        #expect(away.lines == 1)
        #expect(away.readings(9) == ["2:30pm"])
        #expect(HomeClock(zone: "UTC", days: day, timeZone: "UTC").lines == 0)
        #expect(HomeClock(zone: nil, days: day, timeZone: "UTC").readings(9).isEmpty)
        let room = CalendarMetrics(labelHeight: 16, homeLines: 1).hourHeight
        #expect(room >= 32, "an hour is tall enough for both readings")
        #expect(CalendarMetrics(labelHeight: 40, homeLines: 1).hourHeight
            > CalendarMetrics(labelHeight: 40).hourHeight)
    }
}

/// Following the day while the app is open.
@MainActor
struct DayTurnTests {
    /// The day an app left open overnight still shows.
    private let yesterday = DayMarkItem(civil: "2020-01-01", planner: "2020-01-01", changesAtMs: 0)

    /// A day that turned under the app reaches every open screen as an
    /// incomplete batch, which is the one that says "read it all again".
    @Test
    func aTurnedDayTellsEveryScreenToReadAgain() async throws {
        let vault = try await TestVault()
        let watch = TimeZoneWatch(bridge: vault.bridge, mark: yesterday)
        var changes = await vault.bridge.changes().makeAsyncIterator()
        _ = await changes.next() // the prime

        await watch.look()
        defer { watch.stop() }

        let batch = await changes.next()
        #expect(batch?.isComplete == false)
        #expect(batch?.touched.isEmpty == true)
        #expect(watch.mark != yesterday)
        await vault.bridge.shutdown()
    }

    /// The same day looked at twice says nothing, so coming to the front
    /// does not re-read every screen each time.
    @Test
    func anUnchangedDayIsNotAnnounced() async throws {
        let vault = try await TestVault()
        let watch = TimeZoneWatch(bridge: vault.bridge)
        await watch.look()
        defer { watch.stop() }
        var changes = await vault.bridge.changes().makeAsyncIterator()
        _ = await changes.next() // the prime

        await watch.look()
        _ = try await vault.bridge.submit(
            .setPreference(key: "week_start", value: .weekday(day: .mo), target: .vault)
        )
        let batch = await changes.next()
        #expect(batch?.isComplete == true, "only the write was announced")
        #expect(batch?.touched.isEmpty == false)
        await vault.bridge.shutdown()
    }

    @Test
    func aTurnedDayMakesTheBatchIncomplete() {
        var accumulator = ChangeAccumulator()
        accumulator.record(.dayTurned)
        #expect(accumulator.drain()?.isComplete == false)
    }
}
