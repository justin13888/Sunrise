#if os(iOS)
import SwiftUI
import Testing

@testable import Sunrise

/// The ring round the block or tray row with the keyboard. The system draws
/// none there, so without it nobody can see where the next key goes. Part of
/// ``HeldFocusTests``, which runs one at a time: these attach a keyboard too.
extension HeldFocusTests {
    /// The calendar's own chips, one of them being moved, and its tray.
    private struct Marked: View {
        let model: CalendarModel
        let blocks: [PlacedBlock]
        let keyboard: RowKeyboard
        let use: (HeldFocus, HeldFocus) -> Void
        @State private var holders = KeyboardHolders()
        @FocusState private var focus: String?

        var body: some View {
            let held = HeldFocus(focus: $focus, holders: holders)
            let (grid, tray) = (held.standing(as: "blocks"), held.standing(as: "tray"))
            HStack(spacing: 40) {
                ScrollView {
                    ZStack(alignment: .topLeading) {
                        ForEach(blocks) { block in
                            BlockChip(
                                placed: block, columnWidth: 200, conflicted: false, streamName: nil,
                                timeZone: "UTC", open: {}, delete: {}, resolve: [],
                                isMoving: block.id == blocks.last?.id, drag: { _, _, _ in }
                            )
                            .modifier(PlanningKeys(held: grid, id: block.id) { _ in false })
                        }
                    }
                    .frame(width: 240, height: 300, alignment: .topLeading)
                }
                .standIn(for: grid)
                CalendarTaskTray(model: model, held: tray).frame(width: 280, height: 300).standIn(for: tray)
            }
            .padding(60)
            .environment(\.calendarMetrics, CalendarMetrics(hourHeight: 60))
            .environment(keyboard)
            .onAppear { use(grid, tray) }
        }
    }

    private static func block(_ id: String, hour: Int64) -> PlacedBlock {
        let civil = { (at: Int64) in TimeValue.floating(civil: "2026-03-11T0\(at):00:00") }
        let item = BlockItem(
            id: id, createdAt: 0, updatedAt: 0, streamId: inboxStreamId(), startsAt: civil(hour),
            endsAt: civil(hour + 1), title: "Review", titleTrackTask: false, tasks: [], deleted: false,
            kind: "flexible"
        )
        return PlacedBlock(
            row: BlockGridRow(block: item, title: "Review", taskTitles: []),
            startMs: hour * 3_600_000, endMs: (hour + 1) * 3_600_000,
            clock: ClockBounds(topMs: hour * 3_600_000, bottomMs: (hour + 1) * 3_600_000),
            lane: 0, laneCount: 1
        )
    }

    private static func holder(of place: String, in view: UIView) -> KeyboardHolder? {
        if let holder = view as? KeyboardHolder, holder.place == place { return holder }
        for child in view.subviews {
            if let found = holder(of: place, in: child) { return found }
        }
        return nil
    }

    /// How far the inner part of the ring, three points wide, stands out from
    /// the white beside it. The edge a block always has is outside that. A chip
    /// is drawn `down` from its view.
    private static func ring(of place: String, down: CGFloat, in window: UIWindow) -> Double {
        guard let view = holder(of: place, in: window) else { return 0 }
        let frame = view.convert(view.bounds, to: window).offsetBy(dx: 0, dy: down)
        // From ten points left of the edge to ten points inside it.
        let edge = CGRect(x: frame.minX - 10, y: frame.midY - 2, width: 20, height: 4)
        let picture = Picture(of: window, in: edge)
        return picture?.contrast(at: CGPoint(x: 12.5, y: 2), with: CGPoint(x: 1, y: 2)) ?? 0
    }

    /// Each has the ring while a hardware keyboard is attached, 3:1 also while
    /// the block is being moved, not once the keyboard is taken away, and again
    /// once it is back.
    @Test
    func thePlaceWithTheHardwareKeyboardIsMarked() async throws {
        guard UIDevice.current.userInterfaceIdiom == .pad else { return }
        let before = try Self.attachKeyboard(true)
        defer { _ = try? Self.attachKeyboard(before) }
        let vault = try await TestVault()
        _ = try await TriageModelTests().seed(vault)
        let model = CalendarModel(bridge: vault.bridge)
        await model.refresh()
        model.tray.isOpen = true
        await model.refresh()
        let task = try #require(model.tray.tasks.first)

        let blocks = [Self.block("blk_01000000000000000000000001", hour: 1),
                      Self.block("blk_01000000000000000000000002", hour: 3)]
        let window = try TestWindow.make()
        window.overrideUserInterfaceStyle = .light
        var held: (grid: HeldFocus, tray: HeldFocus)?
        let keyboard = RowKeyboard(window: window)
        window.rootViewController = UIHostingController(rootView: Marked(
            model: model, blocks: blocks, keyboard: keyboard
        ) { held = ($0, $1) })
        #expect(await TestWindow.until { held != nil && UIFocusSystem.focusSystem(for: window) != nil })
        let focus = try #require(held)
        try await Task.sleep(for: .milliseconds(500))

        let places = [(focus.grid, blocks[0].id, 60.0), (focus.grid, blocks[1].id, 180.0),
                      (focus.tray, CalendarTaskTray.focusID(task.id), 0.0)]
        for (focus, place, down) in places {
            let ring = { Self.ring(of: place, down: down, in: window) }
            #expect(ring() < 1.5, "\(place) before it has the keyboard")
            await focus.keepGiving(to: { place }, by: keyboard)
            #expect(await TestWindow.until { ring() >= 3 }, "\(place) with it: \(ring())")
            _ = try Self.attachKeyboard(false)
            #expect(await TestWindow.until { ring() < 1.5 }, "\(place) once it is taken away: \(ring())")
            _ = try Self.attachKeyboard(true)
            #expect(await TestWindow.until { ring() >= 3 }, "\(place) once it is back: \(ring())")
        }
        model.tray.isOpen = false
        window.isHidden = true
        await vault.bridge.shutdown()
    }
}
#endif
