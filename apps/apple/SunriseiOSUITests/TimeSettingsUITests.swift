import XCTest

/// The time preferences and the day schedule on an iPhone and an iPad
/// (#1488): what the Mac could already set, reached the way iOS reaches it.
@MainActor
final class TimeSettingsUITests: SunriseUITestCase {
    /// In a time zone where it is noon or a little later, so that no test here
    /// runs over midnight: the hours of today are not listed tomorrow (#1629).
    override func setUp() async throws {
        let offset = 12 - Int(Date().timeIntervalSince1970) / 3600 % 24
        // These names count westward: Etc/GMT-5 is five hours ahead of UTC.
        app.launchEnvironment["TZ"] = "Etc/GMT\(offset > 0 ? "-" : "+")\(abs(offset))"
        try await super.setUp()
    }

    /// A home zone is found by its city, chosen with a tap, and shown on the
    /// calendar beside the local hours while this device is somewhere else.
    func testAHomeZoneIsSearchedForAndShownOnTheCalendar() throws {
        createVault()
        openSettingsOnAnyDevice()
        let zone = app.buttons["time.home-zone"].firstMatch
        reveal(zone, named: "the home time zone row")
        activate(zone, named: "the home time zone row")

        // Kiritimati is UTC+14 all year, so no runner's own zone agrees.
        let search = app.searchFields.firstMatch
        activate(search, named: "the time zone search field")
        search.typeText("Kiritimati")
        activate(app.buttons["choice.Pacific/Kiritimati"].firstMatch, named: "Kiritimati in the list")

        XCTAssertTrue(
            waitUntil(timeout: 10) { zone.exists && zone.label.contains("Kiritimati") },
            "choosing a zone returns to Settings, whose row names it"
        )
        activate(app.buttons["Done"].firstMatch, named: "Settings' Done button")
        open("Calendar")
        let hour = app.descendants(matching: .any)["calendar.hour.12"].firstMatch
        XCTAssertTrue(hour.appears(within: 10), "the calendar draws its hours")
        XCTAssertTrue(
            waitUntil(timeout: 10) { hour.label.contains("at home") },
            "noon also says what time it is at home, not only \(hour.label)"
        )
    }

    /// The week starts on the day chosen here, on Upcoming's grids and the
    /// calendar alike; the row says which.
    func testTheWeekStartIsChosen() throws {
        createVault()
        openSettingsOnAnyDevice()
        let start = app.buttons["time.week-start"].firstMatch
        reveal(start, named: "the week start picker")
        activate(start, named: "the week start picker")
        activate(app.buttons["Monday"].firstMatch, named: "Monday in the picker")
        XCTAssertTrue(
            waitUntil(timeout: 10) {
                start.exists && (start.label + (start.value as? String ?? "")).contains("Monday")
            },
            "the row shows the day chosen"
        )
    }

    /// A weekday switched on gets a wake and a sleep time.
    func testAWeekdaysHoursAreSwitchedOnInSettings() throws {
        createVault()
        openSettingsOnAnyDevice()
        let monday = app.switches["day-schedule.2"].firstMatch
        reveal(monday, named: "Monday's switch")
        monday.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
        XCTAssertTrue(waitUntil(timeout: 10) { monday.value as? String == "1" }, "switched on")
        XCTAssertTrue(
            app.buttons["day-schedule.wake"].firstMatch.appears(within: 10),
            "Monday now has a wake time to choose"
        )
        XCTAssertTrue(app.buttons["day-schedule.sleep"].firstMatch.exists, "and a sleep time")
    }

    /// One date gets its own hours from the calendar, and Settings lists it.
    func testADatesHoursAreSetFromTheCalendar() throws {
        createVault()
        open("Calendar")
        activate(app.buttons["Day"].firstMatch, named: "the calendar's Day span")
        activate(app.buttons["day-schedule.dates"].firstMatch, named: "the Day schedule menu")
        activate(app.buttons["Set hours for this date…"].firstMatch, named: "Set hours for this date")
        activate(app.buttons["Save"].firstMatch, named: "the sheet's Save button")
        XCTAssertTrue(
            waitUntil(timeout: 10) { !self.app.buttons["Save"].exists },
            "saving closes the sheet"
        )
        activate(app.buttons["day-schedule.dates"].firstMatch, named: "the Day schedule menu again")
        XCTAssertTrue(
            app.buttons["Use the usual schedule"].firstMatch.appears(within: 10),
            "the date has hours of its own, which the menu now offers to remove"
        )
    }

    /// Settings adds a date too, asks which one, and lists it.
    func testADateIsAddedInSettings() throws {
        createVault()
        openSettingsOnAnyDevice()
        let add = app.buttons["day-schedule.add-date"].firstMatch
        reveal(add, named: "Add a date")
        activate(add, named: "Add a date")
        XCTAssertTrue(app.datePickers.firstMatch.appears(within: 10), "the sheet asks which date")
        activate(app.buttons["Save"].firstMatch, named: "the sheet's Save button")
        let added = app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier BEGINSWITH 'day-schedule.date.'")
        ).firstMatch
        XCTAssertTrue(added.appears(within: 10), "the date is listed, in Settings, with its hours")
    }

    /// The sheet shows what the chosen date has, so saving it again as it is
    /// changes nothing: hours stay hours, and No schedule stays No schedule.
    func testAddingADateThatHasAnEntryShowsIt() throws {
        createVault()
        openSettingsOnAnyDevice()
        let add = app.buttons["day-schedule.add-date"].firstMatch
        reveal(add, named: "Add a date")
        activate(add, named: "Add a date")
        let now = app.descendants(matching: .any)["day-schedule.date-now"].firstMatch
        XCTAssertTrue(now.appears(within: 10), "the sheet says what the date has now")
        XCTAssertTrue(now.label.contains("Usual schedule"), "today has nothing of its own: \(now.label)")
        let hours = app.switches["day-schedule.date-has-hours"].firstMatch
        XCTAssertEqual(hours.value as? String, "1", "a new entry starts with hours")
        hours.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
        XCTAssertTrue(waitUntil(timeout: 10) { hours.value as? String == "0" }, "switched off")
        activate(app.buttons["Save"].firstMatch, named: "the sheet's Save button")
        let added = app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier BEGINSWITH 'day-schedule.date.'")
        ).firstMatch
        XCTAssertTrue(added.appears(within: 10), "the date is listed")
        XCTAssertTrue(added.label.contains("No schedule"), "with none: \(added.label)")

        // The new row can push the button off the end of the screen.
        reveal(add, named: "Add a date again")
        activate(add, named: "Add a date again")
        XCTAssertTrue(now.appears(within: 10), "the sheet is back, on the same date")
        XCTAssertTrue(now.label.contains("No schedule"), "it shows what the date has: \(now.label)")
        XCTAssertEqual(hours.value as? String, "0", "and starts from it")
        activate(app.buttons["Save"].firstMatch, named: "the sheet's Save button again")
        XCTAssertTrue(
            waitUntil(timeout: 10) { !self.app.buttons["Save"].exists }, "saving closes the sheet"
        )
        XCTAssertTrue(added.label.contains("No schedule"), "which is still so: \(added.label)")
    }

    // MARK: - Getting there

    /// A phone's tab is in the tab bar; an iPad's floating bar is not exposed
    /// as one, and its tabs are the first buttons with their names.
    private func open(_ tab: String) {
        let button = UIDevice.current.userInterfaceIdiom == .pad
            ? app.buttons.matching(NSPredicate(format: "label == %@", tab)).firstMatch
            : app.tabBars.buttons[tab]
        activate(button, named: "the \(tab) tab")
    }

    private func openSettingsOnAnyDevice() {
        open("Browse")
        activate(app.buttons["more"], named: "Browse's More menu")
        chooseSettingsInTheMenu()
    }
}
