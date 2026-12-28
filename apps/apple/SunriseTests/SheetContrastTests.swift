#if os(iOS)
import SwiftUI
import Testing
import UIKit

@testable import Sunrise

/// The contrast of what the keyboard's three sheets draw (#1618). The iPad
/// audit leaves it out, because the auditor also reads what lies behind a sheet
/// and past its edge. So it is measured here, in the pixels, with the sheet
/// alone on the background it is presented on.
@MainActor
@Suite(.serialized)
struct SheetContrastTests {
    /// WCAG AA for text (`docs/10-cross-cutting/accessibility.md`).
    private static let least = 4.5

    @Test(arguments: [ColorScheme.light, .dark])
    func thePalettesRowsCanBeRead(_ scheme: ColorScheme) async throws {
        let model = CommandPaletteModel()
        model.present(hasSelection: true, inInbox: true) // so no row is dimmed
        try await expectContrast(in: scheme, atLeast: 6) {
            CommandPaletteView(model: model, search: { _ in [] }, run: { _ in })
        }
    }

    @Test(arguments: [ColorScheme.light, .dark])
    func theCheatSheetCanBeRead(_ scheme: ColorScheme) async throws {
        let preferences = KeyboardPreferences(defaults: try Self.defaults())
        try await expectContrast(in: scheme, atLeast: 20, height: 1_800) {
            // Tall enough for all of it, so no row is cut by the edge it scrolls under.
            CheatSheetView(preferences: preferences, screen: .list(capture: true), dismiss: {})
        }
    }

    @Test(arguments: [ColorScheme.light, .dark])
    func theShortcutListCanBeRead(_ scheme: ColorScheme) async throws {
        let preferences = KeyboardPreferences(defaults: try Self.defaults())
        try await expectContrast(in: scheme, atLeast: 6) {
            KeyBindingsSheet(preferences: preferences, editor: KeyBindingEditor())
        }
    }

    private static func defaults() throws -> UserDefaults {
        try #require(UserDefaults(suiteName: "sunrise-tests-\(UUID().uuidString)"))
    }

    private func expectContrast(
        in scheme: ColorScheme,
        atLeast rows: Int,
        height: CGFloat = 560,
        @ViewBuilder of sheet: () -> some View
    ) async throws {
        let stage = Stage(width: 390, height: height) {
            sheet().background(Color(uiColor: .systemBackground))
        }
        stage.window.overrideUserInterfaceStyle = scheme == .dark ? .dark : .light
        defer { stage.close() }
        let window = stage.window
        #expect(await Stage.eventually { Self.texts(in: window).count >= rows })
        await Stage.settle()
        let picture = try #require(Picture(of: window))
        var faint: [String] = []
        for text in Self.texts(in: window) {
            let frame = window.convert(text.accessibilityFrame, from: window.screen.coordinateSpace)
            for ratio in picture.contrasts(in: frame) where ratio < Self.least {
                faint.append("\(text.accessibilityLabel ?? "?") \(ratio)")
            }
        }
        #expect(faint.isEmpty, "\(faint)")
    }

    /// The elements wholly in the window that the app draws as text. A switch is
    /// not one, a field's placeholder and a navigation bar's buttons are the
    /// system's to draw, and a control that is off is dimmed to say so.
    private static func texts(in window: UIWindow) -> [NSObject] {
        guard SpokenElements.areBuilt else { return [] }
        var (found, next): ([NSObject], [NSObject]) = ([], [window])
        while let element = next.popLast() {
            if element is UINavigationBar { continue }
            next += SpokenElements.children(of: element)
            let frame = window.convert(element.accessibilityFrame, from: window.screen.coordinateSpace)
            guard element.isAccessibilityElement, element.accessibilityLabel?.isEmpty == false,
                  element.accessibilityLabel != L10n.Palette.prompt,
                  element.accessibilityTraits.isDisjoint(with: [.toggleButton, .searchField, .notEnabled]),
                  frame.height > 8, window.bounds.contains(frame) else { continue }
            found.append(element)
        }
        return found
    }
}
#endif
