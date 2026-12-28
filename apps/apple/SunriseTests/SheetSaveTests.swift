import SwiftUI
import Testing

@testable import Sunrise

/// Saving from a block's sheet: once for however often it is asked while the
/// write is on its way, and the sheet closes only when it was made.
@MainActor
struct SheetSaveTests {
    @MainActor
    private final class Count {
        var writes = 0
        var closes = 0
    }

    @Test
    func aSecondSaveWhileOneIsWrittenWritesNothing() async {
        let (saving, count) = (SheetSave(), Count())
        let (written, finish) = AsyncStream.makeStream(of: Void.self)
        let first = Task {
            await saving.run({
                count.writes += 1
                for await _ in written {}
                return nil
            }, close: { count.closes += 1 })
        }
        while count.writes == 0 { await Task.yield() }
        await saving.run({ count.writes += 1; return nil }, close: { count.closes += 1 })
        #expect(count.writes == 1)
        #expect(count.closes == 0, "nor does it close the sheet over the write")
        finish.finish()
        await first.value
        #expect(count.closes == 1)
        await saving.run({ count.writes += 1; return nil }, close: { count.closes += 1 })
        #expect(count.writes == 1, "nor while the sheet it closed is going away")
    }

    @Test
    func aRefusedSaveCanBeTriedAgain() async {
        let (saving, count) = (SheetSave(), Count())
        await saving.run({ "no" }, close: { count.closes += 1 })
        #expect(saving.refusal == "no" && count.closes == 0)
        await saving.run({ nil }, close: { count.closes += 1 })
        #expect(saving.refusal == nil && count.closes == 1)
    }

    #if os(macOS)
    /// Adjust times stays open, so what it saved can be changed again.
    @Test
    func aSheetThatStaysOpenCanSaveAgain() async {
        let (saving, count) = (SheetSave(), Count())
        for _ in 0..<2 {
            await saving.run({ count.writes += 1; return nil }, close: nil)
        }
        #expect(count.writes == 2)
    }

    // MARK: - The buttons
    //
    // Save and Add block answer Return, so a sheet's own window can be sent
    // it. Apply in *Adjust times* has no key and is clicked.
    // On iOS a test in this target cannot press a SwiftUI button; the sheets
    // are the same code there.

    private func model(_ vault: borrowing TestVault) async -> CalendarModel {
        let model = CalendarModel(bridge: vault.bridge)
        await model.refresh()
        await model.step(1)
        return model
    }

    private struct Host<Content: View>: View {
        @State private var isShown = true
        @ViewBuilder let content: () -> Content

        var body: some View {
            Color.clear.sheet(isPresented: $isShown) { content() }
        }
    }

    private func sheet(on stage: Stage) async throws -> NSWindow {
        _ = await Stage.eventually { stage.window.attachedSheet != nil }
        let sheet = try #require(stage.window.attachedSheet)
        await Stage.settle()
        return sheet
    }

    private func pressReturn(in window: NSWindow) throws {
        let event = try #require(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: "\r",
            charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36
        ))
        #expect(window.performKeyEquivalent(with: event), "Return is the sheet's button")
    }

    private func draft(_ model: CalendarModel) -> BlockDraftSheet {
        let from = model.windowStartMs + 9 * 3_600_000
        return BlockDraftSheet(fromMs: from, toMs: from + 3_600_000)
    }

    @Test
    func addPressedTwiceAddsOneBlockAndCloses() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let draft = draft(model)
        let stage = Stage { Host { BlockDraftSheetView(model: model, draft: draft) } }
        let sheet = try await sheet(on: stage)
        try pressReturn(in: sheet)
        try pressReturn(in: sheet)
        #expect(await Stage.eventually { stage.window.attachedSheet == nil }, "made, it closes")
        await Stage.settle()
        await model.refresh()
        #expect(model.rows.count == 1)
        stage.close()
        await vault.bridge.shutdown()
    }

    @Test
    func aRefusedAddKeepsItsSheet() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let draft = draft(model)
        let stage = Stage { Host { BlockDraftSheetView(model: model, draft: draft) } }
        let sheet = try await sheet(on: stage)
        await vault.bridge.shutdown()
        try pressReturn(in: sheet)
        #expect(await Stage.eventually { model.errorMessage != nil })
        await Stage.settle()
        #expect(stage.window.attachedSheet === sheet)
        stage.close()
    }

    /// `true`: the write is refused, and the editor stays with what was typed.
    @Test(arguments: [false, true])
    func saveClosesTheEditorOnlyOnceItIsMade(isRefused: Bool) async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let draft = draft(model)
        await model.createBlock(fromMs: draft.fromMs, toMs: draft.toMs, title: "Watch", kind: .zoned)
        let row = try #require(model.rows.first)
        let stage = Stage { Host { BlockEditorView(model: model, row: row) } }
        let sheet = try await sheet(on: stage)
        let title = try #require(field("Watch", in: sheet))
        sheet.makeFirstResponder(title)
        let editor = try #require(title.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText("Night watch", replacementRange: editor.selectedRange())
        await Stage.settle()

        if isRefused { await vault.bridge.shutdown() }
        try pressReturn(in: sheet)
        try pressReturn(in: sheet)
        if isRefused {
            #expect(await Stage.eventually { model.errorMessage != nil })
            await Stage.settle()
            #expect(stage.window.attachedSheet === sheet)
            #expect(field("Night watch", in: sheet) != nil)
        } else {
            #expect(await Stage.eventually { stage.window.attachedSheet == nil })
            await Stage.settle()
            await model.refresh()
            #expect(model.rows.map(\.title) == ["Night watch"])
            await vault.bridge.shutdown()
        }
        stage.close()
    }

    /// Adjust times stays open either way, and says why a write was refused.
    @Test
    func applySaysWhyItWasRefused() async throws {
        let vault = try await TestVault()
        let model = await model(vault)
        let draft = draft(model)
        for title in ["Watch", "Review"] {
            await model.createBlock(fromMs: draft.fromMs, toMs: draft.toMs, title: title, kind: .zoned)
        }
        let conflict = try #require(model.conflicts.first)
        let stage = Stage(width: 620, height: 400) { AdjustBlocksView(model: model, conflict: conflict) }
        await Stage.settle()
        // The first block's start and end, one over the other, and Apply
        // under them. The reason goes under Apply and pushes all three up.
        let pickers = stage.all(NSDatePicker.self).filter { $0.convert($0.bounds, to: nil).minX < 310 }
        let start = try #require(pickers.max { bottom($0) < bottom($1) })
        let end = try #require(pickers.min { bottom($0) < bottom($1) })
        start.dateValue = start.dateValue.addingTimeInterval(-3_600)
        start.sendAction(start.action, to: start.target)
        await Stage.settle()
        await vault.bridge.shutdown()
        let before = bottom(end)
        try click(CGPoint(x: 40, y: before - 18), in: stage.window)
        #expect(await Stage.eventually { model.errorMessage != nil }, "Apply was pressed")
        #expect(await Stage.eventually { bottom(end) > before + 5 })
        stage.close()
    }

    private func bottom(_ view: NSView) -> CGFloat { view.convert(view.bounds, to: nil).minY }

    private func click(_ point: CGPoint, in window: NSWindow) throws {
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            window.sendEvent(try #require(NSEvent.mouseEvent(
                with: type, location: point, modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1
            )))
        }
    }

    private func field(_ text: String, in window: NSWindow) -> NSTextField? {
        var next = window.contentView?.superview.map { [$0] } ?? []
        while !next.isEmpty {
            let view = next.removeFirst()
            if let field = view as? NSTextField, field.stringValue == text { return field }
            next += view.subviews
        }
        return nil
    }
    #endif
}
