#if os(macOS)
import SwiftUI
import Testing

@testable import Sunrise

/// Time away through its real controls on the Mac: the sheet's own buttons,
/// the mark, and the folded group's heading, each clicked or answered from the
/// keyboard (#1603). A UI test on macOS asks for a permission, so this is
/// where the path is proved on every machine.
@MainActor
struct ShiftSheetTests {
    /// Where the mark is in its window, from the top.
    @MainActor
    private final class Place {
        var mark = CGRect.zero
    }

    /// What both shells hang on their window, over a list.
    private struct Host: View {
        let models: VaultModels
        let surfaces: AppSurfaces
        let place: Place
        @FocusState private var focus: PaneFocus?

        var body: some View {
            VStack {
                ShiftMark(model: models.shifts)
                    .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { place.mark = $0 }
                ShiftNotes(model: models.shifts)
                TaskRows(
                    model: models.list, selection: ListSelection(), sheets: RowSheets(),
                    preferences: surfaces.keyboard, focus: $focus
                )
            }
            .modifier(ShiftSurfaces(models: models, surfaces: surfaces) { _ in })
        }
    }

    @Test
    func startedMarkedOpenedEndedAndSummed() async throws {
        let vault = try await TestVault()
        let trip = try await SystemSurfaceFixture.stream("Trip", in: vault.bridge)
        let work = try await SystemSurfaceFixture.stream("Work", in: vault.bridge)
        let now = Int64(Date().timeIntervalSince1970 * 1000)
        for (title, stream) in [("Pack", trip), ("Slides", work)] {
            _ = try await SystemSurfaceFixture.task(
                title, stream: stream, scheduledAtMs: now, in: vault.bridge
            )
        }
        let models = VaultModels(bridge: vault.bridge, account: AccountModel(store: StubCredentialStore()))
        let surfaces = AppSurfaces.isolated()
        await models.list.refresh()
        let place = Place()
        let stage = Stage(width: 600, height: 600) { Host(models: models, surfaces: surfaces, place: place) }
        await Stage.settle()
        #expect(place.mark.isEmpty, "no mark while none runs")

        // Started with Return, once it has a name.
        #expect(models.shifts.run(.startTimeAway))
        let sheet = try await sheet(on: stage)
        try pressReturn(in: sheet)
        await Stage.settle()
        #expect(stage.window.attachedSheet != nil, "it asks for a name first")
        let name = try #require(fields(in: sheet).first)
        sheet.makeFirstResponder(name)
        let editor = try #require(name.currentEditor() as? NSTextView)
        editor.insertText("Tokyo", replacementRange: editor.selectedRange())
        await Stage.settle()
        try pressReturn(in: sheet)
        #expect(await Stage.eventually { stage.window.attachedSheet == nil }, "made, it closes")
        #expect(await Stage.eventually { models.shifts.active?.name == "Tokyo" })
        #expect(await Stage.eventually { surfaces.isAway })

        // What it does not keep is folded, and its heading opens it.
        var keep = ShiftEdit()
        keep.primaryStreams = [trip]
        let id = try #require(models.shifts.active).id
        _ = try await vault.bridge.submit(.updateShift(id: id, edit: keep))
        await models.shifts.refresh()
        #expect(await Stage.eventually { models.list.paused.tasks.map(\.title) == ["Slides"] })
        await Stage.settle()
        let table = try #require(stage.all(NSTableView.self).first)
        let folded = table.numberOfRows
        let heading = table.convert(table.rect(ofRow: folded - 1), to: nil)
        try click(CGPoint(x: heading.midX, y: heading.midY), in: stage.window)
        #expect(await Stage.eventually { table.numberOfRows == folded + 1 }, "its whole width opens it")

        // The mark leads to the end, and the end to the summary.
        try click(middle(of: place.mark, in: stage), in: stage.window)
        let current = try await self.sheet(on: stage)
        #expect(models.shifts.sheet == .edit(try #require(models.shifts.active)))
        // End is over the name, with only words around it.
        let field = try #require(fields(in: current).first)
        let above = field.convert(field.bounds, to: nil).maxY + 12
        for step in 0..<20 where models.shifts.active != nil {
            try click(CGPoint(x: 56, y: above + CGFloat(step) * 8), in: current)
            await Stage.settle()
        }
        #expect(await Stage.eventually { models.shifts.active == nil })
        #expect(await Stage.eventually {
            if case .summary = models.shifts.sheet { stage.window.attachedSheet != nil } else { false }
        })
        await Stage.settle()
        try pressReturn(in: try #require(stage.window.attachedSheet))
        #expect(await Stage.eventually { stage.window.attachedSheet == nil })
        #expect(await Stage.eventually { models.list.paused.isEmpty && !surfaces.isAway })
        stage.close()
        await vault.bridge.shutdown()
    }

    /// The Mac's menu serves every window of the vault, so closing one of two
    /// leaves Change and End there for the other.
    @Test
    func closingOneWindowOfTwoLeavesTheMenuToTheOther() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        let windows = (0..<2).map { _ in
            let account = AccountModel(store: StubCredentialStore())
            let models = VaultModels(bridge: vault.bridge, account: account)
            return Stage(width: 400, height: 300) { Host(models: models, surfaces: surfaces, place: Place()) }
        }
        let shift = ShiftDraftIn(
            name: "Tokyo", endsAt: nil, zone: nil, place: nil, primaryStreams: [], primaryContexts: []
        )
        _ = try await vault.bridge.submit(.createShift(draft: shift))
        #expect(await Stage.eventually { surfaces.isAway })
        await Stage.settle()
        windows[0].close()
        await Stage.settle()
        #expect(surfaces.isAway, "the other window still shows it")
        windows[1].close()
        #expect(await Stage.eventually { !surfaces.isAway }, "and none is left")
        await vault.bridge.shutdown()
    }

    /// Neither the mark nor a line about time away takes the keyboard.
    @Test
    func neitherTheMarkNorALineTakesTheKeyboard() async throws {
        let vault = try await TestVault()
        let models = VaultModels(bridge: vault.bridge, account: AccountModel(store: StubCredentialStore()))
        let place = Place()
        let stage = Stage(width: 600, height: 400) {
            VStack {
                TextField("Field", text: .constant("typing"))
                ShiftMark(model: models.shifts)
                    .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { place.mark = $0 }
                ShiftNotes(model: models.shifts)
            }
        }
        await Stage.settle()
        let field = try #require(stage.all(NSTextField.self).first { $0.isEditable })
        stage.window.makeFirstResponder(field)
        let holder = stage.window.firstResponder
        _ = models.shifts.run(.endTimeAway)
        #expect(await models.shifts.start({
            var form = ShiftForm(now: Date())
            form.name = "Tokyo"
            return form
        }()) == nil)
        #expect(await Stage.eventually { !place.mark.isEmpty }, "it is there")
        #expect(stage.window.firstResponder === holder)
        stage.close()
        await vault.bridge.shutdown()
    }

    // MARK: - Pressing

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
        _ = window.performKeyEquivalent(with: event)
    }

    private func fields(in window: NSWindow) -> [NSTextField] {
        var (found, next): ([NSTextField], [NSView]) = ([], window.contentView.map { [$0] } ?? [])
        while !next.isEmpty {
            let view = next.removeFirst()
            if let field = view as? NSTextField, field.isEditable { found.append(field) }
            next += view.subviews
        }
        return found
    }

    private func middle(of frame: CGRect, in stage: Stage) -> CGPoint {
        // SwiftUI's global space counts the title bar.
        CGPoint(x: frame.midX, y: stage.window.frame.height - frame.midY)
    }

    private func click(_ point: CGPoint, in window: NSWindow) throws {
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            window.sendEvent(try #require(NSEvent.mouseEvent(
                with: type, location: point, modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1
            )))
        }
    }
}
#endif
