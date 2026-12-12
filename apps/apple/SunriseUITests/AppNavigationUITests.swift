import XCTest

/// The only tests in this project that prove a **click** reaches the core.
///
/// Everything in `SunriseTests` exercises a view model directly. That is a
/// useful claim and a narrower one: a model with perfect tests is still
/// unreachable if the button that calls it was never wired, and this epic has
/// found a correct-but-unreachable seam four separate times. These tests drive
/// the real window.
///
/// The launch, the scratch vault and the polling live in
/// ``SunriseUITestCase``, which the iOS suite shares.
@MainActor
final class AppNavigationUITests: SunriseUITestCase {
    /// First run, then capture, then the row exists. This is the shortest path
    /// that touches the whole stack from a click: SwiftUI → view model →
    /// UniFFI → the Rust core → SQLite → back.
    ///
    /// The window opens on Today, and until `TaskListModel.create` began
    /// giving a bare capture the date Today selects on, this assertion could
    /// not have held: the row was written to the Inbox and was not on screen.
    /// Nothing noticed, because this target is skipped in the scheme.
    func testCapturingATaskFromTheWindowPutsItInTheList() throws {
        createVault()

        capture("Renew passport !1", landingAs: "Renew passport")
    }

    /// Every primary view opens from the sidebar and renders something. Four
    /// of these did not exist before this stream, and a view that is built but
    /// unreachable from the sidebar is the failure this test is here for.
    func testEveryPrimaryViewOpensFromTheSidebar() throws {
        createVault()

        for name in ["inbox", "search", "focus", "routines", "review"] {
            activate(
                app.descendants(matching: .any)["sidebar.\(name)"],
                named: "the \(name) row in the sidebar"
            )
            XCTAssertTrue(
                waitUntil(timeout: 10) { self.app.windows.firstMatch.exists },
                "\(name) rendered without taking the window down"
            )
        }
    }

    /// Search narrows what is on screen, driven by real keystrokes.
    func testSearchNarrowsFromTypedKeystrokes() throws {
        createVault()
        capture("Renew passport")
        capture("Book the ferry")

        activate(
            app.descendants(matching: .any)["sidebar.search"],
            named: "the search row in the sidebar"
        )
        let field = app.textFields["search.field"]
        activate(field, named: "the search field")
        field.typeText("ferry")

        XCTAssertTrue(
            app.staticTexts["Book the ferry"].appears(within: 10),
            "the match shows"
        )
        XCTAssertTrue(
            waitUntil(timeout: 10) { !self.app.staticTexts["Renew passport"].exists },
            "the non-match is filtered out"
        )
    }

    /// A stream created from the sidebar's own `+` reaches the vault and comes
    /// back as a row.
    func testCreatingAStreamFromTheSidebar() throws {
        createVault()

        // By identifier, not by display string. The label is user-facing text
        // that i18n will translate; the identifier is the contract. This
        // assertion was red for a different reason though, and it is worth
        // recording: the button was merged out of the accessibility tree by
        // the section header it lives in, so it existed on screen and nowhere
        // else. See `BrowseSidebar.header(_:)`, and
        // `addButton(_:systemImage:identifier:action:)` for where the
        // control went.
        activate(app.buttons["sidebar.stream.new"], named: "the Streams header's + button")

        // The sheet's own field, not `textFields.firstMatch`. The list behind
        // this sheet is Today, which has a capture bar — so the first text
        // field was as likely to be `capture.field`, and typing there left the
        // Create button disabled, wrote nothing, and still satisfied a
        // `staticTexts["Travel"]` assertion off the capture preview. Green
        // test, empty vault.
        let name = app.textFields["stream.name"]
        activate(name, named: "the new stream sheet's name field")
        name.typeText("Travel")
        activate(app.buttons["Create"], named: "the new stream sheet's Create button")

        XCTAssertTrue(
            app.descendants(matching: .any)["sidebar.stream.travel"]
                .firstMatch.appears(within: 10),
            "the new stream is a row in the sidebar"
        )
    }

    /// The stream and context sheets say what they create or edit (#1384).
    ///
    /// Each sheet set a `.navigationTitle` with no container to draw it, so
    /// the owner opened a form with no heading. The text is looked for inside
    /// the sheet: the sidebar's own "New stream" button carries the same
    /// words, and finding that would be green against the bug.
    func testTheStreamAndContextSheetsShowTheirTitles() throws {
        createVault()

        activate(app.buttons["sidebar.stream.new"], named: "the sidebar's new stream button")
        let newStream = app.sheets.firstMatch
        XCTAssertTrue(
            newStream.staticTexts["New stream"].appears(within: 10),
            "the new stream sheet shows its title"
        )
        let name = app.textFields["stream.name"]
        activate(name, named: "the new stream sheet's name field")
        name.typeText("Travel")
        activate(app.buttons["Create"], named: "the new stream sheet's Create button")

        let row = app.descendants(matching: .any)["sidebar.stream.travel"].firstMatch
        XCTAssertTrue(row.appears(within: 10), "the new stream is a row in the sidebar")
        row.rightClick()
        activate(app.menuItems["Edit…"], named: "the stream row's Edit… item")
        XCTAssertTrue(
            app.sheets.firstMatch.staticTexts["Edit stream"].appears(within: 10),
            "the edit stream sheet shows its title"
        )
        activate(app.sheets.firstMatch.buttons["Cancel"], named: "the edit stream sheet's Cancel button")

        activate(app.buttons["sidebar.context.new"], named: "the sidebar's new context button")
        XCTAssertTrue(
            app.sheets.firstMatch.staticTexts["New context"].appears(within: 10),
            "the new context sheet shows its title"
        )
    }
}
