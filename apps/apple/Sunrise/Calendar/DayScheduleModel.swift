import Foundation
import SwiftUI

/// The time preferences every screen shares: the first weekday, the home
/// zone, how long a task with no estimate is drawn, when a task goes stale,
/// the language search reads, and the day schedule.
///
/// One per open vault, on ``VaultModels``. The calendar, Upcoming and Settings
/// all read this one, so a week that starts on Monday starts there on every
/// screen, and in Settings the moment it is chosen. What each setting means,
/// its default and what it may hold are the core's (`timeSettings()`): a
/// refused write comes back as ``errorMessage``.
@MainActor
@Observable
final class TimePreferences {
    /// What the core last answered; the defaults until it has.
    private(set) var settings = defaultTimeSettings()
    private(set) var errorMessage: String?
    let schedule: DayScheduleModel

    private let bridge: CoreBridge

    init(bridge: CoreBridge) {
        self.bridge = bridge
        schedule = DayScheduleModel(bridge: bridge)
    }

    /// The choices "Mark as stale after" offers, in days; `0` is never.
    static let staleChoices: [UInt16] = [0, 7, 14, 21, 30, 60, 90]

    /// ``staleChoices``, with `current` among them when another client set a
    /// count that is not one of them, so the picker never shows a blank.
    static func staleChoices(including current: UInt16) -> [UInt16] {
        staleChoices.contains(current) ? staleChoices : (staleChoices + [current]).sorted()
    }

    func refresh() async {
        do {
            let read = try await bridge.timeSettings()
            // Assigned only when it differs: every write republishes to the
            // screens that read it, and most batches change none of this.
            if read != settings { settings = read }
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Read once, then again on every change batch: a setting another device
    /// made arrives by sync.
    func follow() async {
        await refresh()
        await schedule.refresh()
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
            await schedule.refresh()
        }
    }

    func setWeekStart(_ day: Weekday) async {
        await set("week_start", .weekday(day: day))
    }

    /// `nil` is "no home zone": no screen shows a second time.
    func setHomeZone(_ zone: String?) async {
        await set("home_timezone", zone.map { .text(value: $0) })
    }

    func setStaleAfterDays(_ days: UInt16) async {
        await set("stale_after_days", .uint(value: UInt64(days)))
    }

    /// The core re-indexes search when this changes, here and on every other
    /// device the change reaches (`startSearchUpkeep`).
    func setContentLanguage(_ tag: String?) async {
        await set("search.content_language", tag.map { .text(value: $0) })
    }

    func dismissError() { errorMessage = nil }

    /// Write `key`, or clear it for `nil`, for every device on the vault.
    private func set(_ key: String, _ value: PreferenceValue?) async {
        do {
            _ = try await bridge.submit(
                value.map { .setPreference(key: key, value: $0, target: .vault) }
                    ?? .clearPreference(key: key, target: .vault)
            )
            errorMessage = nil
            await refresh()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

extension CoreBridge {
    /// The time preferences, resolved together. See ``TimePreferences``.
    func timeSettings() async throws -> TimeSettingsItem { try await core.timeSettings() }
}

extension Weekday {
    /// The day as `Calendar` counts them, 1 for Sunday: what its lists of
    /// weekday names are indexed by, less one. A day token this build does
    /// not know reads as Sunday, as the core starts such a week.
    var calendarWeekday: Int {
        let sundayFirst: [Weekday] = [.su, .mo, .tu, .we, .th, .fr, .sa]
        return (sundayFirst.firstIndex(of: self) ?? 0) + 1
    }

    /// The weekday's name in the user's language, standalone ("Monday").
    var name: String { Calendar.current.standaloneWeekdaySymbols[calendarWeekday - 1] }
}

/// A time zone as a reader names one: its city, and the zone in words.
enum ZoneName {
    static func city(_ id: String) -> String {
        (id.split(separator: "/").last.map(String.init) ?? id).replacingOccurrences(of: "_", with: " ")
    }

    /// "Japan Time · Asia/Tokyo". The identifier too, because one city's name
    /// is in several regions, and it is what finds "asia" in the list.
    static func full(_ id: String) -> String {
        [TimeZone(identifier: id)?.localizedName(for: .generic, locale: .current), id]
            .compactMap(\.self).joined(separator: " · ")
    }
}

/// The home clock beside a grid's hours: what it reads on each hour line, or
/// nothing at home and with no home zone set. The core works it out
/// (`homeHours`); this writes it in the gutter's own style.
struct HomeClock {
    private let zone: String
    private let hours: [HomeHourItem]

    init(zone: String?, days: [CalendarDayBounds], timeZone: String) {
        self.zone = zone ?? timeZone
        hours = zone.flatMap { try? homeHours(days: days, home: $0, tz: timeZone) } ?? []
    }

    /// The most readings any line has, which an hour has to be tall enough
    /// for: none at home, one away, two in a week one zone's clocks change.
    var lines: Int { hours.map(\.atMs.count).max() ?? 0 }

    func readings(_ hour: Int) -> [String] {
        hours.indices.contains(hour) ? hours[hour].atMs.map { Self.hour(at: $0, in: zone) } : []
    }

    /// "9am", or "5:30am" where a zone's hours are not whole ones.
    static func hour(at ms: Int64, in zone: String) -> String {
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: zone)
        let at = Date(timeIntervalSince1970: Double(ms) / 1000)
        formatter.dateFormat = "mm"
        formatter.dateFormat = formatter.string(from: at) == "00" ? "ha" : "h:mma"
        return formatter.string(from: at).lowercased()
    }
}

extension EnvironmentValues {
    /// The vault's time preferences, for a view below the shell that draws a
    /// week or a time and holds no model of them.
    @Entry var timeSettings = defaultTimeSettings()
}

extension View {
    /// Keep `time` current for as long as this view is up, and hand what it
    /// holds to every view inside. Both shells do this once.
    func following(_ time: TimePreferences) -> some View {
        task { await time.follow() }
            .environment(\.timeSettings, time.settings)
    }
}

/// The day schedule (`docs/02-domain/day-schedule.md`): when the user usually
/// wakes and sleeps, per weekday, per day of the month and per date.
///
/// A seam and nothing more. The schedule is read with `CoreQuery.daySchedule`
/// and every entry is its own vault preference, written with
/// `SetPreference` / `ClearPreference` under the key `dayScheduleKey` names,
/// so two devices editing two entries both keep their edit. Which entry wins
/// for a date, what a sleep before wake means and whether `wake == sleep` is
/// allowed are the core's: a refused write comes back as ``errorMessage``.
@MainActor
@Observable
final class DayScheduleModel {
    /// Every entry, as the core last returned it.
    private(set) var schedule = DayScheduleItem(weekday: [], monthDay: [], date: [])
    /// The dates with an entry of their own from today on, and yesterday's
    /// while its day still runs: what Settings lists, a past one having
    /// nothing left to change.
    private(set) var comingDates: [DateOverrideItem] = []
    private(set) var errorMessage: String?

    private let bridge: CoreBridge

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    /// The weekdays in the order the settings list them, Monday first, as
    /// the core lists its weekday entries.
    static let weekdays: [Weekday] = [.mo, .tu, .we, .th, .fr, .sa, .su]

    /// The days a day-of-month default can name: `1`…`31`, then `-1`, the
    /// last day of the month.
    static let monthDays: [Int8] = Array(1...31) + [-1]

    /// The window a new entry starts with: 07:00 to 23:00.
    static let defaultWindow = DayWindowItem(wake: "07:00:00", sleep: "23:00:00")

    // MARK: - Reading

    func refresh() async {
        let now = await bridge.nowMs()
        do {
            guard case let .daySchedule(day) = try await bridge.query(.daySchedule(atMs: now)) else {
                return
            }
            schedule = day.schedule
            let today = Self.civilDate(ms: Int64(now), timeZone: TimeZone.current.identifier)
            // The planner day is yesterday's from midnight until its end, and
            // its hours still say when that is. ISO dates sort as text.
            comingDates = schedule.date.filter { $0.date >= min(today, day.date) }
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func window(for day: Weekday) -> DayWindowItem? {
        schedule.weekday.first { $0.day == day }?.window
    }

    func window(forMonthDay day: Int8) -> DayWindowItem? {
        schedule.monthDay.first { $0.day == day }?.window
    }

    /// The date's own override, if it has one. Absent means the date follows
    /// its day of the month and weekday.
    func dateOverride(on date: CivilDate) -> DateOverrideItem? {
        schedule.date.first { $0.date == date }
    }

    /// The sheet for a date still to be chosen, starting at today.
    func newDate() -> DateHoursEdit {
        let today = Self.civilDate(
            ms: Int64(Date().timeIntervalSince1970 * 1000), timeZone: TimeZone.current.identifier
        )
        return DateHoursEdit(date: today, title: "", window: Self.defaultWindow, picksDate: true)
    }

    // MARK: - Writing

    /// Set one entry. `nil` writes "no schedule", which only a date can hold.
    func set(_ entry: DayScheduleEntryItem, window: DayWindowItem?) async {
        let value: PreferenceValue = window.map { .dayWindow(wake: $0.wake, sleep: $0.sleep) }
            ?? .noSchedule
        await write(entry) { key in .setPreference(key: key, value: value, target: .vault) }
    }

    /// Give `date` the hours a sheet was left on, or none, unless what the
    /// date has is no longer `seen`, what the sheet showed. Another device can
    /// set the date while the sheet is open, and Save must not replace an
    /// entry the user has not seen: this writes nothing then, and answers
    /// `false`, for the sheet to show what is there.
    func save(_ window: DayWindowItem?, on date: CivilDate, seen: DateOverrideItem?) async -> Bool {
        await refresh()
        // A failed read says nothing about the date, so nothing is written;
        // the error is on the screen the sheet returns to.
        guard errorMessage == nil else { return true }
        guard dateOverride(on: date) == seen else { return false }
        await set(.date(date: date), window: window)
        return true
    }

    /// Remove one entry, and only that one: the level below it applies again.
    func clear(_ entry: DayScheduleEntryItem) async {
        await write(entry) { key in .clearPreference(key: key, target: .vault) }
    }

    func dismissError() { errorMessage = nil }

    private func write(_ entry: DayScheduleEntryItem, _ command: (String) -> CoreCommand) async {
        do {
            let key = try dayScheduleKey(entry: entry)
            _ = try await bridge.submit(command(key))
            await refresh()
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    // MARK: - Civil values

    /// A civil date written out: "Friday, 25 December".
    static func dateTitle(_ date: CivilDate) -> String {
        guard let day = day(of: date) else { return date }
        let formatter = DateFormatter()
        formatter.setLocalizedDateFormatFromTemplate("EEEEdMMMM")
        return formatter.string(from: day)
    }

    /// Noon on `date` in the device's zone, for a date picker to hold.
    static func day(of date: CivilDate) -> Date? {
        let parts = date.split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3 else { return nil }
        return Calendar(identifier: .gregorian).date(
            from: DateComponents(year: parts[0], month: parts[1], day: parts[2], hour: 12)
        )
    }

    /// `HH:MM:SS` minutes past midnight, the minute a picker shows.
    static func minutes(_ time: CivilTime) -> Int {
        let parts = time.split(separator: ":").prefix(2).compactMap { Int($0) }
        guard parts.count == 2 else { return 0 }
        return parts[0] * 60 + parts[1]
    }

    /// Minutes past midnight as `HH:MM:SS`; quiet hours' conversion, so the
    /// two pickers cannot disagree about it.
    static func civilTime(_ minutes: Int) -> CivilTime {
        NotificationPreferences.civilTime(minutesPastMidnight: minutes)
    }

    /// A civil time as the user reads one, in their own clock format.
    static func clockLabel(_ time: CivilTime) -> String {
        NotificationPreferences.clockLabel(minutesPastMidnight: minutes(time))
    }

    /// The civil date the instant `ms` falls on in `timeZone`, as `jiff`
    /// parses it back: `2026-12-25`. A calendar column is a civil date, so this
    /// is the date its override is keyed by.
    nonisolated static func civilDate(ms: Int64, timeZone: String) -> CivilDate {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: timeZone) ?? .current
        let parts = calendar.dateComponents(
            [.year, .month, .day],
            from: Date(timeIntervalSince1970: Double(ms) / 1000)
        )
        return String(format: "%04d-%02d-%02d", parts.year ?? 1970, parts.month ?? 1, parts.day ?? 1)
    }

    /// The clock times a picker offers: every quarter hour, plus `current`
    /// when another device set one off that grid, so the picker never shows
    /// a blank.
    static func clockChoices(including current: Int) -> [Int] {
        let grid = Array(stride(from: 0, to: 1440, by: 15))
        return grid.contains(current) ? grid : (grid + [current]).sorted()
    }
}

/// The date whose hours the calendar's sheet sets, and what it starts from.
struct DateHoursEdit: Identifiable {
    let date: CivilDate
    /// The date as the menu wrote it out, for the sheet's heading.
    let title: String
    let window: DayWindowItem
    /// Whether the sheet also asks which date: Settings adds one from a list
    /// with no date in it yet, where the calendar has named it already.
    var picksDate = false
    var id: CivilDate { date }
}
