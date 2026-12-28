import SwiftUI
import Testing

@testable import Sunrise

/// Who may have the keyboard, and which row a key may act on
/// (`docs/08-features/keyboard.md` §Who has the keyboard).
@MainActor
struct RowKeyboardTests {
    /// A command that would change the screen behind a sheet, or take the
    /// keyboard to it, needs the screen. One that a sheet can show does not:
    /// Undo in the triage sheet undoes a triage.
    @Test
    func theCommandsThatNeedTheScreen() {
        #expect(AppAction.allCases.filter(\.needsTheScreen) == AppAction.allCases.filter {
            $0.destination != nil || CalendarModel.commands.contains($0)
                || [.triage, .places, .settings, .planMyDay, .searchInView, .commandPalette,
                    .quickCapture, .newStream, .toggleInspector].contains($0)
        })
        #expect(AppAction.today.needsTheScreen)
        #expect(!AppAction.undo.needsTheScreen)
        #expect(!AppAction.quickCaptureGlobal.needsTheScreen)
    }

    /// Every command that can have a key on a list either moves, asks for a
    /// screen, or acts on the row: also one with no key until the user gives
    /// it one.
    @Test
    func theKeysThatActOnARow() {
        let others: Set<AppAction> = [
            .moveUp, .moveDown, .listTop, .listBottom, .extendSelectionUp, .extendSelectionDown,
            .closeDetail, .cheatSheet, .commandPalette, .searchInView, .undo, .redo
        ]
        let scopes: [KeyScope] = [.list, .vim, .window]
        for action in Set(KeySlot.all.filter { scopes.contains($0.scope) }.map(\.action)) {
            #expect(action.actsOnARow != others.contains(action), "\(action)")
        }
    }

    /// A row nothing draws is out of sight: the key is refused and the list
    /// is asked for the row, each time. With no cursor there is nothing to see.
    @Test
    func aKeyOnAnUnseenRowScrollsInstead() throws {
        let sight = RowSight()
        #expect(sight.admits(cursor: nil))
        #expect(sight.request == nil)

        #expect(!sight.admits(cursor: "a"))
        let first = try #require(sight.request)
        #expect(first.row == "a")
        #expect(!sight.admits(cursor: "a"))
        #expect(sight.request != first, "a second ask is a second scroll")
    }

    #if os(iOS)
    /// The focus a shell holds, without a view to hold it in. `accepts` is
    /// whether the rows are there to take the keyboard.
    @MainActor
    private final class Focus {
        var value: PaneFocus?
        var accepts = false

        func handOff(by keyboard: RowKeyboard) {
            keyboard.handOff(read: { self.value }, write: { new in
                if new != .rows || self.accepts { self.value = new }
            })
        }
    }

    private func window() throws -> UIWindow {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let scene = try #require(scenes.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIViewController()
        window.makeKeyAndVisible()
        return window
    }

    private func until(_ condition: () -> Bool) async -> Bool {
        for _ in 0..<200 where !condition() { try? await Task.sleep(for: .milliseconds(20)) }
        return condition()
    }

    /// The field lets go first, and the rows get the keyboard once they can
    /// take it. Then the hand-off is over.
    @Test
    func theRowsAreAskedForUntilTheyTakeTheKeyboard() async throws {
        let (keyboard, focus) = (RowKeyboard(window: try window()), Focus())
        focus.value = .capture
        focus.handOff(by: keyboard)

        #expect(await until { focus.value == nil })
        #expect(keyboard.isHandingOff)
        focus.accepts = true
        #expect(await until { focus.value == .rows })
        #expect(await until { !keyboard.isHandingOff })
    }

    /// A field `PaneFocus` does not name, as the inspector's title is, ends the
    /// hand-off. One in another window does not.
    @Test
    func anyFieldInTheWindowEndsTheHandOff() async throws {
        let (mine, other) = (try window(), try window())
        let (keyboard, focus) = (RowKeyboard(window: mine), Focus())
        focus.handOff(by: keyboard)

        for note in RowKeyboard.fieldBegan {
            focus.handOff(by: keyboard)
            let theirs = UITextField()
            other.rootViewController?.view.addSubview(theirs)
            NotificationCenter.default.post(name: note, object: theirs)
            #expect(keyboard.isHandingOff)

            let field = UITextField()
            mine.rootViewController?.view.addSubview(field)
            NotificationCenter.default.post(name: note, object: field)
            #expect(!keyboard.isHandingOff)
        }
        focus.accepts = true
        try await Task.sleep(for: .milliseconds(200))
        #expect(focus.value == nil, "and the rows are not asked for again")
    }

    /// Under something presented the hand-off waits, the rows keep still, and
    /// a command that needs the screen does not run.
    @Test
    func nothingIsHandedOverUnderASheet() async throws {
        let window = try window()
        let (keyboard, focus) = (RowKeyboard(window: window), Focus())
        focus.accepts = true
        // Presented by a child, as a screen inside a tab does.
        let child = UIViewController()
        window.rootViewController?.addChild(child)
        window.rootViewController?.view.addSubview(child.view)
        #expect(!keyboard.isCovered)
        #expect(keyboard.runs(.today))
        child.present(UIViewController(), animated: false)
        #expect(await until { keyboard.isCovered })
        #expect(!keyboard.runs(.today))
        #expect(keyboard.runs(.undo))

        focus.handOff(by: keyboard)
        try await Task.sleep(for: .milliseconds(300))
        #expect(focus.value == nil)
        #expect(keyboard.isHandingOff)
        child.dismiss(animated: false)
        #expect(await until { focus.value == .rows })
    }
    #endif
}
