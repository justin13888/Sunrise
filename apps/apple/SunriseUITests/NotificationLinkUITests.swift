import AppKit
import XCTest

/// Where a notification's tap lands, driven through the real window.
///
/// A notification body carries a `sunrise://` link, and a tap hands it to the
/// app the way any URL is opened — so opening the URL is the tap, without a
/// notification service the test cannot post to. One per kind with a screen
/// of its own (`docs/08-features/notifications.md` §Testing): the brief, the
/// triage nudge, and a security alert, which opens Settings with the
/// per-kind switches in it.
@MainActor
final class NotificationLinkUITests: SunriseUITestCase {
    /// Hand `link` to the running app, as Launch Services hands it a tapped
    /// notification's link.
    ///
    /// Not `XCUIApplication.open(_:)`: on macOS that *launches* the app with
    /// the URL, terminating the instance the test drove (#1353). Its vault key
    /// lived in that process's in-memory key store, so the relaunched app came
    /// up on the locked screen and the link never reached an open vault. This
    /// asks the system to open the URL with the very bundle that is running,
    /// which delivers it to that instance, as a tap does.
    private func open(_ link: String) throws {
        let url = try XCTUnwrap(URL(string: link))
        let identifier = try XCTUnwrap(Self.bundleIdentifier, "the test bundle names the app under test")
        let running = try XCTUnwrap(
            NSRunningApplication.runningApplications(withBundleIdentifier: identifier)
                .max { ($0.launchDate ?? .distantPast) < ($1.launchDate ?? .distantPast) },
            "the app is running to take the link"
        )
        let bundle = try XCTUnwrap(running.bundleURL, "the running app has a bundle")
        let opened = expectation(description: "the system handed \(link) to the app")
        NSWorkspace.shared.open([url], withApplicationAt: bundle, configuration: .init()) { _, error in
            XCTAssertNil(error, "the system opened \(link)")
            opened.fulfill()
        }
        wait(for: [opened], timeout: 10)
    }

    /// The app under test, as `project.yml` names it for this configuration:
    /// `net.justinchung.sunrise.dev` on Debug, which is what the UI tests run.
    private static var bundleIdentifier: String? {
        Bundle(for: NotificationLinkUITests.self)
            .object(forInfoDictionaryKey: "SunriseAppUnderTest") as? String
    }

    func testTheMorningBriefLinkOpensTheMorningBrief() throws {
        createVault()

        try open("sunrise://morning")

        XCTAssertTrue(
            app.descendants(matching: .any)["brief.morning"].appears(within: 10),
            "the brief's tap lands on the morning summary"
        )
    }

    func testTheTriageNudgeLinkOpensTheTriageQueue() throws {
        createVault()

        try open("sunrise://triage")

        XCTAssertTrue(
            app.descendants(matching: .any)["triage.queue"].appears(within: 10),
            "the nudge's tap and Open Triage land on the triage queue"
        )
    }

    func testASecurityAlertLinkOpensSettingsWithEveryKind() throws {
        createVault()

        try open("sunrise://settings/security")

        XCTAssertTrue(
            app.descendants(matching: .any)["notifications.kind.recovery_code"].appears(within: 10),
            "the alert's tap opens Settings, which lists the recovery-code alert as always on"
        )
        XCTAssertTrue(
            app.descendants(matching: .any)["notifications.kind.morning_brief"].exists,
            "and a switch for every other kind beside it"
        )
    }
}
