#if os(macOS)
import SwiftUI
import Testing

@testable import Sunrise

/// The quiet text of the task tray and of the inspector with no task in it, on
/// what iPadOS 27 draws their panel on, as measured in #1625. The iPad's audit
/// accepts a contrast finding on that text, so this is what holds its colour.
@MainActor
@Suite(.serialized)
struct PanelContrastTests {
    private struct Tray: View {
        let model: CalendarModel
        @FocusState private var focus: String?

        var body: some View {
            CalendarTaskTray(model: model, held: HeldFocus(focus: $focus, holders: KeyboardHolders()))
        }
    }

    @Test(arguments: [(ColorScheme.light, UInt32(0xE6E9ED)), (.dark, 0x1C1E21)])
    func theTrayCanBeRead(_ scheme: ColorScheme, _ panel: UInt32) async throws {
        let vault = try await TestVault()
        let model = CalendarModel(bridge: vault.bridge)
        await model.refresh()
        model.tray.isOpen = true
        await model.refresh()
        #expect(model.tray.tasks.isEmpty)
        try await expectContrast(on: panel, in: scheme) { Tray(model: model) }

        _ = try await SystemSurfaceFixture.task("Renew passport", in: vault.bridge)
        await model.refresh()
        #expect(model.tray.undated.count == 1)
        try await expectContrast(on: panel, in: scheme) { Tray(model: model) }
        model.tray.isOpen = false
        await vault.bridge.shutdown()
    }

    @Test(arguments: [(ColorScheme.light, UInt32(0xE6E9ED)), (.dark, 0x1C1E21)])
    func theInspectorWithNoTaskCanBeRead(_ scheme: ColorScheme, _ panel: UInt32) async throws {
        try await expectContrast(on: panel, in: scheme) { TaskInspector.nothingSelected }
    }

    private func expectContrast(
        on panel: UInt32, in scheme: ColorScheme, @ViewBuilder of content: () -> some View
    ) async throws {
        let parts = [16, 8, 0].map { Double(panel >> $0 & 0xFF) / 255 }
        let stage = Stage(width: 340, height: 300, scale: 3) {
            content()
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color(.sRGB, red: parts[0], green: parts[1], blue: parts[2]))
        }
        defer { stage.close() }
        stage.window.appearance = NSAppearance(named: scheme == .dark ? .darkAqua : .aqua)
        await Stage.settle()

        let view = try #require(stage.root)
        let picture = try #require(Picture(of: view))
        // Short of the buttons at the tray's trailing edge: symbols in the
        // accent, which need 3:1 and not the 4.5:1 of text.
        let texts = view.bounds.insetBy(dx: 2, dy: 2).divided(atDistance: 52, from: .maxXEdge).remainder
        let ground = try #require(picture.ground(in: texts))
        #expect(abs(ground - Picture.luminance(parts)) < 0.02, "drawn on \(ground)")
        let ratios = picture.contrasts(in: texts)
        #expect(ratios.count > 20, "the letters: \(ratios.count)")
        #expect(ratios.allSatisfy { $0 >= 4.5 }, "\(ratios.filter { $0 < 4.5 })")
    }
}
#endif
