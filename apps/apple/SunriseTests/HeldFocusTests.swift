#if os(iOS)
import SwiftUI
import Testing

@testable import Sunrise

/// A window of its own for a test of who has the keyboard.
@MainActor
enum TestWindow {
    static func make() throws -> UIWindow {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let scene = try #require(scenes.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIViewController()
        window.makeKeyAndVisible()
        return window
    }

    static func until(_ condition: () -> Bool) async -> Bool {
        for _ in 0..<200 where !condition() { try? await Task.sleep(for: .milliseconds(20)) }
        return condition()
    }

    static func firstResponder(in view: UIView) -> UIView? {
        if view.isFirstResponder { return view }
        for child in view.subviews {
            if let found = firstResponder(in: child) { return found }
        }
        return nil
    }
}

/// The places of a screen that take the keyboard through ``HeldFocus``.
///
/// One at a time: some attach a hardware keyboard, which the whole simulator
/// then has. A phone has no focus system and puts nothing off, so those show
/// nothing there, and the iPad's pass of `ios-app` runs this suite.
@MainActor
@Suite(.serialized)
struct HeldFocusTests {
    /// Two places of a screen, as the calendar has its blocks and tray rows,
    /// and a field beside them.
    private struct Places: View {
        let holders: KeyboardHolders
        var use: (HeldFocus) -> Void = { _ in }
        @FocusState private var focus: String?

        var body: some View {
            VStack {
                TextField(String(), text: .constant(String()))
                ForEach(["a", "b"], id: \.self) { place in
                    Text(verbatim: place)
                        .canHold(HeldFocus(focus: $focus, holders: holders), as: place)
                }
            }
            .onAppear { use(HeldFocus(focus: $focus, holders: holders, usesHolders: true)) }
        }
    }

    private func places() async throws -> (UIWindow, KeyboardHolders) {
        let (window, holders) = (try TestWindow.make(), KeyboardHolders())
        window.rootViewController = UIHostingController(rootView: Places(holders: holders))
        try await Task.sleep(for: .milliseconds(500))
        return (window, holders)
    }

    /// A place takes the keyboard from UIKit, whatever SwiftUI makes of the
    /// focus it is asked to set: nothing, while a hardware keyboard is attached
    /// (#1638). That a key then reaches it is `PadCommandUITests` to show.
    @Test
    func aPlaceTakesTheKeyboardByItself() async throws {
        let (window, holders) = try await places()
        var held: [UIView] = []
        for place in ["a", "b", "a"] {
            #expect(holders.hold(place))
            held.append(try #require(TestWindow.firstResponder(in: window), "\(place)"))
        }
        #expect(held[0] !== held[1] && held[0] === held[2], "each place has its own")
        #expect(!held[0].isAccessibilityElement, "VoiceOver has nothing there to follow")
        #expect(!holders.hold("gone"))
        #expect(TestWindow.firstResponder(in: window) === held[2], "a place that is not there takes nothing")
        window.isHidden = true
    }

    /// SwiftUI finds the place focused, and so hands it the keys, with a
    /// hardware keyboard attached. It is then that a focus which is only set is
    /// put off (#1638). XCTest cannot show that by typing, for it takes its
    /// keyboard away after each key, and what was put off is done then.
    @Test
    func aPlaceIsFocusedWhileAHardwareKeyboardIsAttached() async throws {
        // A phone has no focus system, and puts nothing off.
        guard UIDevice.current.userInterfaceIdiom == .pad else { return }
        let before = try Self.attachKeyboard(true)
        defer { _ = try? Self.attachKeyboard(before) }
        let window = try TestWindow.make()
        var held: HeldFocus?
        window.rootViewController = UIHostingController(
            rootView: Places(holders: KeyboardHolders()) { held = $0 }
        )
        // UIKit has a focus system only while such a keyboard is attached.
        #expect(await TestWindow.until { held != nil && UIFocusSystem.focusSystem(for: window) != nil })
        let focus = try #require(held)
        try await Task.sleep(for: .milliseconds(500))
        for place in ["a", "b"] {
            await focus.keepGiving(to: { place }, by: RowKeyboard(window: window))
            #expect(focus.place == place)
        }
        window.isHidden = true
    }

    /// Tell the system a hardware keyboard was attached, or taken away, and say
    /// whether one was before. Only a simulator lets an app say so, and there is
    /// no public way.
    private static func attachKeyboard(_ isAttached: Bool) throws -> Bool {
        let path = "/System/Library/PrivateFrameworks/GraphicsServices.framework/GraphicsServices"
        let library = dlopen(path, RTLD_LAZY)
        let set = try #require(dlsym(library, "GSEventSetHardwareKeyboardAttached"))
        let get = try #require(dlsym(library, "GSEventIsHardwareKeyboardAttached"))
        let before = unsafeBitCast(get, to: (@convention(c) () -> Bool).self)()
        unsafeBitCast(set, to: (@convention(c) (Bool, UInt8) -> Void).self)(isAttached, 0)
        return before
    }

    /// Places of a scroll view, as blocks and tray rows are.
    private struct ScrolledPlaces: View {
        let use: (HeldFocus) -> Void
        @State private var holders = KeyboardHolders()
        @FocusState private var focus: String?

        var body: some View {
            let held = HeldFocus(focus: $focus, holders: holders).standing(as: "stand-in")
            ScrollView {
                ForEach(["a", "b"], id: \.self) { place in
                    Text(verbatim: place).canHold(held, as: place)
                }
            }
            .standIn(for: held)
            .onAppear { use(held) }
        }
    }

    /// In a scroll view too, by itself on iOS 27 and through the stand-in on
    /// iOS 26, which does not see a view in there take the keyboard.
    @Test
    func aPlaceInAScrollViewIsFocusedWhileAHardwareKeyboardIsAttached() async throws {
        guard UIDevice.current.userInterfaceIdiom == .pad else { return }
        let before = try Self.attachKeyboard(true)
        defer { _ = try? Self.attachKeyboard(before) }
        let window = try TestWindow.make()
        var held: HeldFocus?
        window.rootViewController = UIHostingController(rootView: ScrolledPlaces { held = $0 })
        #expect(await TestWindow.until { held != nil && UIFocusSystem.focusSystem(for: window) != nil })
        let focus = try #require(held)
        try await Task.sleep(for: .milliseconds(500))
        for place in ["a", "b", "a"] {
            await focus.keepGiving(to: { place }, by: RowKeyboard(window: window))
            #expect(focus.place == place)
        }
        window.isHidden = true
    }

    private final class Other: UIView {
        override var canBecomeFirstResponder: Bool { true }
    }

    /// Once a place had the keyboard and something else took it, a toolbar's
    /// button say, the place is not asked for again.
    @Test
    func aPlaceDoesNotTakeTheKeyboardBack() async throws {
        let window = try TestWindow.make()
        var held: HeldFocus?
        window.rootViewController = UIHostingController(
            rootView: Places(holders: KeyboardHolders()) { held = $0 }
        )
        #expect(await TestWindow.until { held != nil })
        let focus = try #require(held)
        try await Task.sleep(for: .milliseconds(500))
        let other = Other()
        window.rootViewController?.view.addSubview(other)
        var asks = 0
        // Not until the focus is there: the watch would be over.
        #expect(!focus.ask(for: "a", &asks))
        #expect(asks == 1 && focus.holders.isHeld("a"))
        #expect(other.becomeFirstResponder())
        #expect(focus.ask(for: "a", &asks), "that was the last time")
        #expect(other.isFirstResponder)
        window.isHidden = true
    }

    /// Search beside another tab, as the shell shows it.
    private struct SearchTab: View {
        let state: RowKeyboardTests.ShownTab
        let model: SearchModel
        let saved: SavedViewsModel
        let keyboard: RowKeyboard
        @FocusState private var pane: PaneFocus?

        var body: some View {
            @Bindable var state = state
            TabView(selection: $state.tab) {
                Tab(value: 1) { Text(verbatim: "Today") } label: { Text(verbatim: "Today") }
                Tab(value: 2) {
                    SearchView(
                        model: model, savedViews: saved, selection: ListSelection(), sheets: RowSheets(),
                        preferences: KeyboardPreferences(), focus: $pane
                    )
                } label: { Text(verbatim: "Search") }
            }
            .modifier(RowKeyboardHost(keyboard: keyboard, keymap: .standard))
        }
    }

    /// Search's field has the keyboard once Search is on screen. iPadOS 26
    /// ignored the one request made as it came.
    @Test
    func searchsFieldTakesTheKeyboardAsItComes() async throws {
        guard UIDevice.current.userInterfaceIdiom == .pad else { return }
        let before = try Self.attachKeyboard(true)
        defer { _ = try? Self.attachKeyboard(before) }
        let vault = try await TestVault()
        let scratch = SystemSurfaceFixture.scratchDirectory()
        let (window, state) = (try TestWindow.make(), RowKeyboardTests.ShownTab())
        window.rootViewController = UIHostingController(rootView: SearchTab(
            state: state, model: SearchModel(bridge: vault.bridge),
            saved: SavedViewsModel(store: .atDefaultPathFor(appDir: scratch.path)),
            keyboard: RowKeyboard(window: window)
        ))
        #expect(await TestWindow.until { UIFocusSystem.focusSystem(for: window) != nil })
        try await Task.sleep(for: .milliseconds(500))
        state.tab = 2
        #expect(await TestWindow.until { TestWindow.firstResponder(in: window) is UITextField })
        window.isHidden = true
        try? FileManager.default.removeItem(at: scratch)
        await vault.bridge.shutdown()
    }

    /// The triage queue takes the keyboard as it opens, and again once a
    /// question over it is answered.
    @Test
    func theTriageQueueTakesTheKeyboard() async throws {
        guard UIDevice.current.userInterfaceIdiom == .pad else { return }
        let before = try Self.attachKeyboard(true)
        defer { _ = try? Self.attachKeyboard(before) }
        let vault = try await TestVault()
        _ = try await TriageModelTests().seed(vault)
        let model = TriageModel(bridge: vault.bridge)
        await model.refresh()
        try #require(model.rows.count == 1)
        let window = try TestWindow.make()
        #expect(await TestWindow.until { UIFocusSystem.focusSystem(for: window) != nil })
        let sheet = UIHostingController(rootView: TriageView(model: model))
        window.rootViewController?.present(sheet, animated: false)
        let hasKeyboard = { TestWindow.firstResponder(in: sheet.view) is KeyboardHolder }
        #expect(await TestWindow.until(hasKeyboard))
        model.prompt = .drop([model.rows[0].task.id])
        #expect(await TestWindow.until { sheet.presentedViewController?.viewIfLoaded?.window != nil })
        // As a field in the question does.
        TestWindow.firstResponder(in: sheet.view)?.resignFirstResponder()
        #expect(!hasKeyboard())
        model.prompt = nil
        #expect(await TestWindow.until(hasKeyboard))
        window.isHidden = true
        await vault.bridge.shutdown()
    }

    /// Not from a field someone types in, and not from under a sheet.
    @Test
    func aPlaceLeavesTheKeyboardToAFieldAndToASheet() async throws {
        let (window, holders) = try await places()
        let root = try #require(window.rootViewController)
        let field = try #require(Self.field(in: window))
        #expect(field.becomeFirstResponder())
        #expect(!holders.hold("a"))
        #expect(field.isFirstResponder)
        field.resignFirstResponder()
        #expect(holders.hold("a"))

        root.present(UIViewController(), animated: false)
        #expect(await TestWindow.until { root.presentedViewController?.viewIfLoaded?.window != nil })
        #expect(!holders.hold("b"))
        root.dismiss(animated: false)
        #expect(await TestWindow.until { root.presentedViewController == nil })
        #expect(holders.hold("b"))
        window.isHidden = true
    }

    /// A place in a sheet, as the triage queue is, is not under it. A field
    /// that had the keyboard under the sheet does not keep it from the place.
    @Test
    func aPlaceInASheetTakesTheKeyboard() async throws {
        let (window, holders) = (try TestWindow.make(), KeyboardHolders())
        let field = UITextField()
        window.rootViewController?.view.addSubview(field)
        #expect(field.becomeFirstResponder())
        let sheet = UIHostingController(rootView: Places(holders: holders))
        window.rootViewController?.present(sheet, animated: false)
        #expect(await TestWindow.until { holders.hold("a") })
        sheet.present(UIViewController(), animated: false)
        #expect(await TestWindow.until { sheet.presentedViewController?.viewIfLoaded?.window != nil })
        #expect(!holders.hold("b"), "but it is under what is over the sheet")
        window.isHidden = true
    }

    private static func field(in view: UIView) -> UITextField? {
        if let field = view as? UITextField { return field }
        for child in view.subviews {
            if let found = field(in: child) { return found }
        }
        return nil
    }
}
#endif
