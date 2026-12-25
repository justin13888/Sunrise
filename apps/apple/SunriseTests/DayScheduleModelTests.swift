import Foundation
import Testing

@testable import Sunrise

/// The day schedule against a real vault: what the settings screen and the
/// calendar's override menu write comes back from the core as the entry they
/// named, and nothing else moves.
@MainActor
struct DayScheduleModelTests {
    private func model(_ vault: borrowing TestVault) async -> DayScheduleModel {
        let model = DayScheduleModel(bridge: vault.bridge)
        await model.refresh()
        return model
    }

    private let late = DayWindowItem(wake: "07:00:00", sleep: "01:00:00")

    @Test
    func aFreshVaultHasNoSchedule() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        #expect(model.schedule.weekday.isEmpty)
        #expect(model.schedule.monthDay.isEmpty)
        #expect(model.schedule.date.isEmpty)
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    @Test
    func aWeekdaySetAndClearedTouchesOnlyThatWeekday() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        await model.set(.weekday(day: .mo), window: late)
        await model.set(.weekday(day: .fr), window: DayScheduleModel.defaultWindow)
        #expect(model.window(for: .mo) == late, "a sleep past midnight is stored as written")
        #expect(model.window(for: .fr) == DayScheduleModel.defaultWindow)
        #expect(model.window(for: .tu) == nil)

        await model.clear(.weekday(day: .mo))
        #expect(model.window(for: .mo) == nil)
        #expect(model.window(for: .fr) == DayScheduleModel.defaultWindow)
        await vault.bridge.shutdown()
    }

    @Test
    func theLastDayOfTheMonthIsItsOwnEntry() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        await model.set(.monthDay(day: -1), window: late)
        await model.set(.monthDay(day: 1), window: DayScheduleModel.defaultWindow)
        #expect(model.window(forMonthDay: -1) == late)
        #expect(model.window(forMonthDay: 1) == DayScheduleModel.defaultWindow)
        #expect(model.window(forMonthDay: 31) == nil)
        await vault.bridge.shutdown()
    }

    /// Settings lists the dates still to come; one that is past has nothing
    /// left to change.
    @Test
    func settingsListsTheDatesFromTodayOn() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let today = model.newDate().date
        await model.set(.date(date: "2020-01-01"), window: late)
        await model.set(.date(date: "2199-12-31"), window: nil)
        await model.set(.date(date: today), window: late)
        #expect(model.comingDates.map(\.date) == [today, "2199-12-31"])
        #expect(model.schedule.date.count == 3)
        await vault.bridge.shutdown()
    }

    /// After midnight the day before is still running until its sleep, or the
    /// next wake: its hours can still be changed, so they are still listed.
    @Test
    func settingsStillListsYesterdayWhileItsDayRuns() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let today = model.newDate().date
        let yesterday = UpcomingLayout.adding(-1, to: today)
        // Today not starting until 23:59 leaves now in yesterday's day.
        await model.set(.date(date: yesterday), window: DayWindowItem(wake: "00:01:00", sleep: "23:58:00"))
        await model.set(.date(date: today), window: DayWindowItem(wake: "23:59:00", sleep: "23:00:00"))
        #expect(model.comingDates.map(\.date) == [yesterday, today])
        await vault.bridge.shutdown()
    }

    /// Save writes over what the sheet showed and nothing else: an entry set
    /// elsewhere since then is kept, for the sheet to show.
    @Test
    func savingKeepsAnEntryTheSheetDidNotShow() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let elsewhere = await self.model(vault)
        let christmas: CivilDate = "2026-12-25"
        let usual = DayScheduleModel.defaultWindow

        await elsewhere.set(.date(date: christmas), window: nil)
        #expect(await !model.save(usual, on: christmas, seen: nil), "it has No schedule now")
        #expect(model.dateOverride(on: christmas)?.window == nil)
        let none = try #require(model.dateOverride(on: christmas))
        #expect(await model.save(usual, on: christmas, seen: none))
        #expect(model.dateOverride(on: christmas)?.window == usual)

        await elsewhere.set(.date(date: christmas), window: late)
        let shown = DateOverrideItem(date: christmas, window: usual)
        #expect(await !model.save(nil, on: christmas, seen: shown))
        #expect(model.dateOverride(on: christmas)?.window == late)
        await vault.bridge.shutdown()
    }

    /// The calendar's three actions on one date: its own hours, none at all,
    /// and back to the usual schedule.
    @Test
    func aDateOverrideHoldsHoursOrNoneAndClears() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let christmas: CivilDate = "2026-12-25"

        await model.set(.date(date: christmas), window: late)
        #expect(model.dateOverride(on: christmas)?.window == late)

        await model.set(.date(date: christmas), window: nil)
        let none = try #require(model.dateOverride(on: christmas))
        #expect(none.window == nil, "no schedule is an override, not an absence")

        await model.clear(.date(date: christmas))
        #expect(model.dateOverride(on: christmas) == nil)
        await vault.bridge.shutdown()
    }

    /// `wake == sleep` is the core's to refuse; the model only reports it.
    @Test
    func aWindowWithNoLengthIsRefusedAndNothingIsWritten() async throws {
        let vault = try await TestVault()
        let model = await model(vault)

        await model.set(.weekday(day: .we), window: DayWindowItem(wake: "07:00:00", sleep: "07:00:00"))
        #expect(model.errorMessage != nil)
        #expect(model.window(for: .we) == nil)

        model.dismissError()
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    @Test
    func civilValuesCrossInTheFormJiffParses() {
        #expect(DayScheduleModel.minutes("07:30:00") == 450)
        #expect(DayScheduleModel.minutes("23:59:59") == 1439)
        // 2026-12-25T23:30:00Z is still the 25th in New York and already the
        // 26th in Tokyo: a column's date is read in the grid's zone.
        let ms: Int64 = 1_798_241_400_000
        #expect(DayScheduleModel.civilDate(ms: ms, timeZone: "America/New_York") == "2026-12-25")
        #expect(DayScheduleModel.civilDate(ms: ms, timeZone: "Asia/Tokyo") == "2026-12-26")
    }

    @Test
    func aClockTimeOffTheGridStaysPickable() {
        #expect(DayScheduleModel.clockChoices(including: 450).count == 96)
        let choices = DayScheduleModel.clockChoices(including: 410)
        #expect(choices.count == 97)
        #expect(choices.contains(410))
        #expect(choices == choices.sorted())
    }
}
