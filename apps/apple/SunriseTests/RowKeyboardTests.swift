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

    private static func firstResponder(in view: UIView) -> UIView? {
        if view.isFirstResponder { return view }
        for child in view.subviews {
            if let found = firstResponder(in: child) { return found }
        }
        return nil
    }

    @Observable @MainActor
    final class ShownTab { var tab = 1 }

    /// Two tabs with a list each, which share the shell's focus as the app's do.
    private struct TwoTabs: View {
        let state: ShownTab
        let keyboard: RowKeyboard
        @FocusState private var pane: PaneFocus?

        var body: some View {
            @Bindable var state = state
            TabView(selection: $state.tab) {
                ForEach([1, 2], id: \.self) { tab in
                    Tab(value: tab) {
                        List { Text(verbatim: "Renew passport") }
                            .holdsRowFocus($pane, vim: false) { _ in }
                    } label: {
                        Text(verbatim: "Tab")
                    }
                }
            }
            .onChange(of: state.tab) { $pane.handToRows(by: keyboard) }
            .modifier(RowKeyboardHost(keyboard: keyboard, keymap: .standard))
        }
    }

    /// The list on screen holds the keyboard itself, and not one of another tab,
    /// there and back again: iOS 27 often ignores a focus that is only set
    /// (#1599). `FocusState` is not asked, for iOS 26 keeps none in this window.
    /// That a key then reaches the rows is `PadKeyboardUITests` to show, in the
    /// app: `testRowKeysWorkAfterSwitchingToAnotherList`, on the iPad's list.
    @Test
    func theRowsOnScreenTakeTheKeyboardFromThoseOfAnotherTab() async throws {
        let window = try window()
        let (keyboard, state) = (RowKeyboard(window: window), ShownTab())
        window.rootViewController = UIHostingController(rootView: TwoTabs(state: state, keyboard: keyboard))
        try await Task.sleep(for: .milliseconds(500))
        for tab in [2, 1, 2] {
            state.tab = tab
            #expect(await until { Self.firstResponder(in: window) is RowHolder }, "tab \(tab)")
            try await Task.sleep(for: .milliseconds(500)) // the other list has gone by then
            #expect(Self.firstResponder(in: window) is RowHolder, "tab \(tab)")
        }
        window.isHidden = true
    }

    /// Rows of the tray, as the calendar has them.
    private struct TrayRows: View {
        let holders: TrayRowHolders
        @FocusState private var focus: String?

        var body: some View {
            VStack {
                ForEach(["tray.a", "tray.b"], id: \.self) { row in
                    Text(verbatim: row)
                        .heldInTray(as: row, by: holders)
                        .modifier(PlanningKeys(focus: $focus, id: row) { _ in false })
                }
            }
        }
    }

    /// A row of the tray takes the keyboard from UIKit, whatever SwiftUI makes
    /// of the focus it is asked to set, which iOS 27 can put off for good
    /// (#1636). That a key then reaches the row is `PadCommandUITests` to show.
    @Test
    func aTrayRowTakesTheKeyboardByItself() async throws {
        let (window, holders) = (try window(), TrayRowHolders())
        window.rootViewController = UIHostingController(rootView: TrayRows(holders: holders))
        try await Task.sleep(for: .milliseconds(500))
        var held: [UIView] = []
        for row in ["tray.a", "tray.b", "tray.a"] {
            #expect(holders.hold(row))
            held.append(try #require(Self.firstResponder(in: window), "\(row)"))
        }
        #expect(held[0] !== held[1] && held[0] === held[2], "each row has its own")
        #expect(!holders.hold("tray.gone"))
        #expect(Self.firstResponder(in: window) === held[2], "a row that is not there takes nothing")
        window.isHidden = true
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

    /// What the tray asks with keeps the same rule: it waits under a sheet, and
    /// a field that takes the keyboard ends it, so a row that comes late does
    /// not take the keyboard from someone who types.
    @Test
    func askingForARowWaitsUnderASheetAndEndsAtAField() async throws {
        let window = try window()
        let keyboard = RowKeyboard(window: window)
        let root = try #require(window.rootViewController)
        var (asked, isOver) = (0, false)

        root.present(UIViewController(), animated: false)
        #expect(await until { keyboard.isCovered })
        let waiting = Task { await keyboard.keepAsking { asked += 1; return asked == 3 }; isOver = true }
        try await Task.sleep(for: .milliseconds(300))
        #expect(asked == 0 && !isOver)
        root.dismiss(animated: false)
        await waiting.value
        #expect(asked == 3, "and no more once it worked")
        #expect(await until { root.presentedViewController == nil })

        let refused = Task { await keyboard.keepAsking { asked += 1; return false } }
        #expect(await until { asked > 4 })
        let field = UITextField()
        root.view.addSubview(field)
        NotificationCenter.default.post(name: RowKeyboard.fieldBegan[0], object: field)
        let then = asked
        await refused.value
        #expect(asked == then)
        window.isHidden = true
    }
    #endif
}
