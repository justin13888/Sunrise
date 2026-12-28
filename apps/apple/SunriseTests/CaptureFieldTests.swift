import SwiftUI
import Testing

@testable import Sunrise

/// When the quick-capture field is shown and whose text is in it, on the panel
/// the Mac shows and the sheet the phone does.
@MainActor
struct CaptureFieldTests: ShellTesting {
    /// A new vault's recovery code goes up at the moment a held capture link
    /// asks for the field, and a keyboard over it would hide it.
    @Test
    func theCaptureFieldWaitsForTheRecoveryCodeSheet() async throws {
        try await theCaptureFieldWaits(until: { $0.endRecoveryCeremony() }, beforeTheVault: { _ in })
    }

    /// A restore's sheet stays over the vault it opened, for its aftercare.
    @Test
    func theCaptureFieldWaitsForTheRestoreSheet() async throws {
        try await theCaptureFieldWaits(until: { $0.endRestore() }, beforeTheVault: { $0.beginRestore() })
    }

    /// With a capture link held, open a vault under a sheet, and see the field
    /// only once `uncover` has taken that sheet away.
    private func theCaptureFieldWaits(
        until uncover: (SessionModel) -> Void,
        beforeTheVault: (SessionModel) -> Void
    ) async throws {
        let directory = URL.temporaryDirectory.appending(path: "sunrise-tests-\(UUID())")
        let session = SessionModel(
            location: VaultLocation(directory: directory),
            rootStore: StubRootStore(),
            appVersion: "test",
            account: AccountModel(store: StubCredentialStore())
        )
        let surfaces = AppSurfaces.isolated()
        surfaces.open(.capture(text: "Buy milk"))
        await session.start()
        beforeTheVault(session)
        await session.createVault()
        if session.restoration.model != nil { session.endRecoveryCeremony() }
        let bridge = try #require(session.bridge)
        #expect(session.coversTheShell)
        let window = HostedShell(bridge: bridge, surfaces: surfaces, session: session)
        surfaces.attach(bridge: bridge, session: session)

        try await settle()
        #expect(surfaces.isCapturing, "asked for")
        #expect(!window.showsTheCaptureField, "and not over the sheet")

        uncover(session)
        #expect(try await eventually { window.showsTheCaptureField })
        #expect(surfaces.capture?.text == "Buy milk")
        window.close()
        surfaces.detach()
        await session.lock()
        try? FileManager.default.removeItem(at: directory)
    }

    /// The field is one line, so a second text waits: for the first to be
    /// added, or for the field to be dismissed.
    @Test
    func everyHeldCaptureTextReachesTheField() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        for text in ["One", "Two", "Three", "Two"] { surfaces.open(.capture(text: text)) }
        surfaces.attach(bridge: vault.bridge)
        let window = HostedShell(bridge: vault.bridge, surfaces: surfaces)
        let field = try #require(surfaces.capture)
        #expect(field.text == "One")

        #expect(field.takeLine() == "One")
        try await surfaces.commitCapture(draft("One"))
        #expect(field.text == "Two")

        #expect(try await eventually { window.showsTheCaptureField })
        dismissCapture(surfaces)
        #expect(try await eventually { field.text == "Three" && window.showsTheCaptureField })

        dismissCapture(surfaces)
        #expect(try await eventually { !window.showsTheCaptureField })
        #expect(!surfaces.isCapturing)
        #expect(try await inbox(vault.bridge) == ["One"], "nothing is added that nobody added")
        window.close()
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    /// A link, or the hotkey again, leaves the line someone is typing alone.
    @Test
    func aCaptureLinkWaitsForTheLineBeingTyped() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        surfaces.attach(bridge: vault.bridge)
        surfaces.openQuickCapture()
        let field = try #require(surfaces.capture)
        field.text = "Half a thou"

        surfaces.open(.capture(text: "Buy milk"))
        surfaces.openQuickCapture()
        #expect(field.text == "Half a thou")

        field.clear()
        try await surfaces.commitCapture(draft("Half a thought"))
        #expect(field.text == "Buy milk")
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    /// A lock takes the field away with a link's text in it and another
    /// waiting. Both were sent to no vault in particular, so the next has them.
    @Test
    func captureTextsNobodyAddedOutliveTheVault() async throws {
        let vault = try await TestVault()
        let next = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        surfaces.attach(bridge: vault.bridge)
        surfaces.open(.capture(text: "Buy milk"))
        surfaces.open(.capture(text: "Buy eggs"))

        surfaces.releaseVault()
        #expect(surfaces.requests.heldLinks == [.capture(text: "Buy milk"), .capture(text: "Buy eggs")])

        surfaces.attach(bridge: next.bridge)
        #expect(surfaces.capture?.text == "Buy milk")
        #expect(surfaces.requests.captureTexts == ["Buy eggs"])
        surfaces.detach()
        await vault.bridge.shutdown()
        await next.bridge.shutdown()
    }

    /// Once someone edits a link's text it is their half-typed line, meant for
    /// the vault they typed it into (#1563).
    @Test
    func aLinksTextSomeoneEditedGoesWithTheVault() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        surfaces.attach(bridge: vault.bridge)
        surfaces.open(.capture(text: "Buy milk"))
        surfaces.capture?.text = "Buy milk for Alex"

        surfaces.releaseVault()
        #expect(surfaces.requests.heldLinks.isEmpty)
        surfaces.detach()
        await vault.bridge.shutdown()
    }

    /// A link that fills the field while the line before it is being written
    /// is still a link's text when the vault closes (#1563).
    @Test
    func aLinkThatFilledTheFieldDuringAWriteOutlivesTheVault() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        surfaces.attach(bridge: vault.bridge)
        surfaces.openQuickCapture()
        let field = try #require(surfaces.capture)
        field.text = "One"

        #expect(field.takeLine() == "One")
        surfaces.open(.capture(text: "Buy milk"))
        try await surfaces.commitCapture(draft("One"))
        #expect(field.text == "Buy milk")

        surfaces.releaseVault()
        #expect(surfaces.requests.heldLinks == [.capture(text: "Buy milk")])
        surfaces.detach()
        await vault.bridge.shutdown()
    }
}
