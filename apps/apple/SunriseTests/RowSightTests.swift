import SwiftUI
import Testing

@testable import Sunrise

/// What a row's place says, with no view.
struct RowPlaceTests {
    private func place(_ y: CGFloat, _ height: CGFloat = 40, covers: [CGRect] = []) -> RowPlace {
        RowPlace(
            row: CGRect(x: 0, y: y, width: 300, height: height),
            clear: CGRect(x: 0, y: 100, width: 300, height: 400),
            covers: covers
        )
    }

    private let heading = CGRect(x: 0, y: 100, width: 300, height: 30)

    @Test
    func aRowIsReadableOnlyWhole() {
        #expect(place(100).isReadable)
        #expect(place(460).isReadable)
        #expect(place(98).isReadable, "its padding may be cut")
        #expect(!place(90).isReadable, "its text may not")
        #expect(!place(470).isReadable)
        #expect(!place(-200).isReadable)
        #expect(!place(700).isReadable)
    }

    @Test
    func aRowUnderAHeadingIsNotReadable() {
        #expect(!place(104, 22, covers: [heading]).isReadable, "wholly under it")
        #expect(!place(115, covers: [heading]).isReadable, "partly under it")
        #expect(place(130, covers: [heading]).isReadable)
        #expect(place(115, covers: [heading]).isOnlyCovered)
        #expect(!place(90, covers: [heading]).isOnlyCovered)
    }

    @Test
    func aCoverBesideARowIsNotOverIt() {
        #expect(place(104, covers: [CGRect(x: 300, y: 100, width: 200, height: 400)]).isReadable)
        let popover = CGRect(x: 200, y: 300, width: 200, height: 100)
        #expect(!place(320, covers: [popover]).isReadable, "one in the middle of the list is")
        #expect(place(250, covers: [popover]).isReadable)
    }

    @Test
    func aRowClippedInsideTheListIsNotReadable() {
        var cut = place(200)
        cut.isCut = true
        #expect(!cut.isReadable)
    }

    /// A row taller than the room is read from its top.
    @Test
    func aRowTallerThanTheRoomNeedsItsTopAndHalfAScreenful() {
        #expect(place(100, 900).isReadable)
        #expect(place(130, 900, covers: [heading]).isReadable)
        #expect(!place(100, 900, covers: [heading]).isReadable)
        #expect(!place(-300, 900).isReadable, "it fills the screen, its title above it")
        #expect(!place(450, 900).isReadable)
    }

    @Test
    func theDistancePutsTheRowClear() {
        #expect(place(200).distance() == 0)
        #expect(place(470).distance() == 10)
        #expect(place(60).distance() == -40)
        #expect(place(60).distance(heading: 30) == -70, "clear of the heading that will be pinned")
        #expect(place(110, covers: [heading]).distance() == -20)
        let bar = CGRect(x: 0, y: 460, width: 300, height: 40)
        #expect(place(430, covers: [bar]).distance() == 10, "and of a bar over the end")
        #expect(place(450, 900).distance() == 350, "a tall row goes to the top")
        #expect(place(450, 900, covers: [heading]).distance() == 320)
    }

    /// Wherever the row starts and however tall it is, one scroll by the
    /// distance makes it readable: no key is ever refused for good.
    @Test
    func oneScrollIsAlwaysEnough() {
        for height in stride(from: 10, through: 1_000, by: 45) {
            for y in stride(from: -1_200, through: 1_200, by: 35) {
                let bar = CGRect(x: 0, y: 460, width: 300, height: 90)
                for covers in [[], [heading], [bar], [bar, heading]] {
                    var row = place(CGFloat(y), CGFloat(height), covers: covers)
                    row.row.origin.y -= row.distance()
                    #expect(row.isReadable, "\(height) tall at \(y)")
                }
            }
        }
    }
}

/// The measurement against real views: what each container the lists use does
/// with a row that is scrolled away, or under something.
@MainActor
@Suite(.serialized)
struct RowSightTests {
    private static let row: CGFloat = 30

    private func rows(_ ids: Range<Int>, _ sight: RowSight) -> some View {
        ForEach(ids, id: \.self) { id in
            Text(verbatim: "Row \(id)")
                .frame(maxWidth: .infinity, minHeight: Self.row, maxHeight: Self.row)
                .modifier(RowSighting(row: "\(id)", sight: sight))
        }
    }

    private func heading(_ sight: RowSight) -> some View {
        Text(verbatim: "Heading")
            .frame(maxWidth: .infinity, minHeight: 40, maxHeight: 40)
            .background(.bar)
            .modifier(RowCover(sight: sight))
    }

    private func seen(_ sight: RowSight, of count: Int = 60) -> [Int] {
        (0..<count).filter { sight.canSee("\($0)") }
    }

    /// Upcoming's grids are one block in a lazy stack, so every chip is drawn
    /// however far away it is.
    @Test
    func aBlockScrolledByHandShowsOnlyTheRowsOnScreen() async {
        let sight = RowSight()
        let stage = Stage { UpcomingStack { VStack(spacing: 0) { rows(0..<60, sight) } } }
        defer { stage.close() }

        #expect(await Stage.eventually { seen(sight) == Array(0...12) }, "\(seen(sight))")
        stage.scroll(to: 605)
        await Stage.settle()
        #expect(seen(sight) == Array(21...32))
        #expect(!sight.admits(cursor: "20"), "cut through its text")
        #expect(!sight.admits(cursor: "5"))
        #expect(!sight.admits(cursor: "50"))
        #expect(sight.admits(cursor: "25"))
    }

    /// The agenda and the Unplanned section above the grids.
    @Test
    func aPinnedHeadingHidesTheRowsUnderIt() async {
        let sight = RowSight()
        let stage = Stage {
            UpcomingStack {
                ForEach(0..<3) { part in
                    Section { rows(part * 20..<part * 20 + 20, sight) } header: { heading(sight) }
                }
            }
        }
        defer { stage.close() }

        #expect(await Stage.eventually { seen(sight) == Array(0...11) }, "\(seen(sight))")
        // Row 5 starts at 40 + 150 and the heading ends at 160 + 40.
        stage.scroll(to: 160)
        await Stage.settle()
        #expect(seen(sight) == Array(6...16))
    }

    /// Today's sections, whose headings the platform's own `List` pins.
    @Test
    func aListsPinnedHeadingHidesTheRowsUnderIt() async {
        let sight = RowSight()
        let stage = Stage {
            List {
                ForEach(0..<3) { part in
                    Section { rows(part * 20..<part * 20 + 20, sight) } header: { heading(sight) }
                }
            }
            .listStyle(.inset)
        }
        defer { stage.close() }

        #expect(await Stage.eventually { sight.canSee("0") })
        var hidden = 0
        for y in stride(from: 100, through: 400, by: 7) {
            stage.scroll(to: CGFloat(y))
            await Stage.settle()
            let covers = stage.all(CoverMarker.self).compactMap(\.place)
            for marker in stage.all(RowMarker.self) {
                guard let place = marker.place else { continue }
                let text = place.row.insetBy(dx: 0, dy: RowPlace.slack)
                let covered = covers.contains { $0.minY < text.maxY && $0.maxY > text.minY }
                if covered { hidden += 1 }
                #expect(!(covered && marker.isInSight), "row \(marker.row) at \(place.row), \(covers)")
            }
            #expect(seen(sight).count > 3, "the rest are in sight at \(y)")
        }
        #expect(hidden > 0, "some rows went under the pinned heading")
    }

    /// A sidebar over the leading part of the rows.
    @Test
    func aPanelLaidOverTheListHidesItsRows() async {
        let sight = RowSight()
        let stage = Stage { List { rows(0..<5, sight) }.listStyle(.inset) }
        defer { stage.close() }

        #expect(await Stage.eventually { seen(sight, of: 5) == Array(0...4) })
        stage.cover(CGRect(x: 0, y: 0, width: 150, height: 400))
        #expect(seen(sight, of: 5).isEmpty)
    }

    /// A jump past a stretch with no rows in it, which the headings of empty
    /// days are at a large text size (#1571). The list is asked for the row
    /// and draws somewhere else.
    @Test(arguments: [("19", CGFloat(0)), ("19", 9_000), ("0", 0)])
    func aJumpCrossesAScreenWithNoRows(_ row: String, _ landing: CGFloat) async {
        let sight = RowSight()
        let gap = { Color.clear.frame(maxWidth: .infinity, minHeight: 1_000, maxHeight: 1_000) }
        let stage = Stage {
            UpcomingStack {
                rows(0..<10, sight)
                gap()
                rows(10..<20, sight)
                gap()
            }
        }
        defer { stage.close() }
        #expect(await Stage.eventually { sight.canSee("0") })
        if row == "0" {
            sight.bring("19", among: (0..<20).map(String.init)) {}
            #expect(await Stage.eventually { sight.canSee("19") })
        }

        sight.bring(row, among: (0..<20).map(String.init)) {
            if landing > 0 { stage.scroll(to: landing) }
        }
        #expect(await Stage.eventually { sight.canSee(row) }, "\(seen(sight, of: 20))")
    }

    #if os(macOS)
    /// A popover is a window over this one.
    @Test
    func aPopoversWindowHidesTheRowsUnderIt() async {
        let sight = RowSight()
        let stage = Stage { UpcomingStack { rows(0..<10, sight) } }
        defer { stage.close() }
        #expect(await Stage.eventually { seen(sight, of: 10) == Array(0...9) })

        // The bottom 200 points of 400, which is from row 6 and most of it on.
        let popover = NSPanel(
            contentRect: CGRect(x: 100, y: 100, width: 400, height: 200),
            styleMask: [.borderless], backing: .buffered, defer: false
        )
        popover.isReleasedWhenClosed = false
        stage.window.addChildWindow(popover, ordered: .above)
        #expect(seen(sight, of: 10) == Array(0...5))
        stage.window.removeChildWindow(popover)
        popover.close()
        #expect(seen(sight, of: 10) == Array(0...9))
    }
    #else
    /// A tab bar, and then the software keyboard, over the end of the list.
    @Test
    func theBarsAndTheSoftwareKeyboardHideTheRowsUnderThem() async throws {
        let sight = RowSight()
        let stage = Stage { UpcomingStack { rows(0..<60, sight) } }
        defer { stage.close() }
        #expect(await Stage.eventually { seen(sight) == Array(0...12) })

        stage.window.rootViewController?.additionalSafeAreaInsets.bottom += 100
        #expect(await Stage.eventually { seen(sight) == Array(0...9) }, "\(seen(sight))")

        // The keyboard says where it is in the screen's coordinates.
        let screen = try #require(stage.window.windowScene?.screen)
        let top = stage.window.frame.minY + 200
        let keyboard = CGRect(x: 0, y: top, width: screen.bounds.width, height: screen.bounds.height - top)
        func moveKeyboard(to frame: CGRect) {
            NotificationCenter.default.post(
                name: UIResponder.keyboardWillChangeFrameNotification, object: screen,
                userInfo: [UIResponder.keyboardFrameEndUserInfoKey: frame]
            )
        }
        moveKeyboard(to: keyboard)
        #expect(seen(sight) == Array(0...5), "\(seen(sight))")
        moveKeyboard(to: keyboard.offsetBy(dx: 0, dy: keyboard.height))
        #expect(seen(sight) == Array(0...9))

        // With a hardware keyboard it is last said to be somewhere on screen,
        // and then to be gone.
        moveKeyboard(to: keyboard)
        #expect(seen(sight) == Array(0...5))
        NotificationCenter.default.post(name: UIResponder.keyboardDidHideNotification, object: screen)
        #expect(seen(sight) == Array(0...9), "\(seen(sight))")
    }

    /// The buttons of a sheet stay below what scrolls in it.
    @Test
    func aSheetsButtonsHideTheRowsUnderThem() async {
        let sight = RowSight()
        let stage = Stage {
            SheetScaffold(step: 0, spacing: 0) {
                VStack(spacing: 0) { rows(0..<60, sight) }
            } actions: {
                Text(verbatim: "Done").frame(height: 40)
            }
        }
        defer { stage.close() }

        // 28 points of padding, then rows down to the buttons' 64.
        #expect(await Stage.eventually { seen(sight) == Array(0...9) }, "\(seen(sight))")
        stage.scroll(to: 310)
        await Stage.settle()
        #expect(seen(sight) == Array(10...19), "\(seen(sight))")
    }
    #endif
}
