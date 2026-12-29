import SwiftUI
import Testing

@testable import Sunrise

/// The app's own rows, over a real vault, in every container that takes row
/// keys. The cursor walks from the first row to the last and back, and
/// wherever it stops its row can be read: no heading, bar or edge is over it.
@MainActor
@Suite(.serialized)
struct RowWalkTests {
    enum Container: String, CaseIterable, CustomTestStringConvertible {
        case inbox, today, search, agenda, week, fortnight, month
        var testDescription: String { rawValue }

        /// Drawn here: the Mac has no phone's agenda.
        static var here: [Self] {
            #if os(macOS)
            allCases.filter { $0 != .agenda }
            #else
            allCases
            #endif
        }

        @MainActor var kind: TaskListKind {
            switch self {
            case .inbox: .noStream
            case .today: .todayAll
            case .search: .search(text: "report")
            case .agenda, .week: .upcoming(span: 7)
            case .fortnight: .upcoming(span: 14)
            case .month: .upcoming(span: 30)
            }
        }
    }

    /// The rows with what a shell lends them.
    private struct Rows: View {
        let model: TaskListModel
        let selection: ListSelection
        let sight: RowSight
        @FocusState private var pane: PaneFocus?

        var body: some View {
            TaskRows(
                model: model, selection: selection, sheets: RowSheets(),
                preferences: KeyboardPreferences(), focus: $pane, sight: sight
            )
        }
    }

    private func draft(_ title: String, at time: TimeValue?) -> TaskDraftIn {
        TaskDraftIn(
            title: title, body: nil, streamId: nil, contexts: [], priority: nil, energy: nil,
            estimatedDurationS: 3600, scheduledAt: time, dueAt: nil,
            schedulingConstraints: [], assignee: nil, reminderLeadS: nil
        )
    }

    /// Tasks of today, of the days after it, at hours of tomorrow, and undated
    /// ones for the Unplanned section. One runs over midnight, whatever the time
    /// is now: the week draws it at the foot of today and at the head of tomorrow.
    private func fill(_ vault: borrowing TestVault, undated: Int = 6) async throws -> TaskListModel {
        let defaults = try #require(UserDefaults(suiteName: "sunrise-tests-\(UUID().uuidString)"))
        let model = TaskListModel(bridge: vault.bridge, kind: .upcomingDefault, defaults: defaults)
        await model.refresh()
        let today = model.upcomingToday
        var drafts = (0..<undated).map { draft("Undated report \($0)", at: nil) }
        drafts += (1...9).map { draft("Report \($0) for today", at: .allDay(date: today)) }
        for day in [1, 3, 6] {
            let date = UpcomingLayout.adding(day, to: today)
            drafts += (1...3).map { draft("Report \($0) in \(day) days", at: .allDay(date: date)) }
        }
        let tomorrow = UpcomingLayout.adding(1, to: today)
        for time in ["\(today)T23:56:00", "\(tomorrow)T00:30:00", "\(tomorrow)T10:00:00"] {
            drafts.append(draft("Report at an hour", at: .floating(civil: time)))
        }
        for draft in drafts { _ = try await vault.bridge.submit(.createTask(draft: draft)) }
        return model
    }

    @Test(arguments: Container.here, [DynamicTypeSize.large, .accessibility5])
    func theCursorsRowCanAlwaysBeRead(_ container: Container, _ size: DynamicTypeSize) async throws {
        let vault = try await TestVault()
        let model = try await fill(vault)
        await model.show(container.kind)
        let (selection, sight) = (ListSelection(), RowSight())
        let wide = container != .agenda
        let stage = Stage(width: wide ? 700 : 390, height: 420) {
            Rows(model: model, selection: selection, sight: sight)
                .environment(\.dynamicTypeSize, size)
                .environment(\.horizontalSizeClass, wide ? .regular : .compact)
        }

        #expect(await Stage.eventually { selection.ids.count > 9 })
        var unread: [String] = []
        func check(_ step: String) async {
            guard unread.count < 3 else { return } // each takes seconds, and three tell enough
            guard let cursor = selection.cursor else { return unread.append("\(step): no cursor") }
            if await !Stage.eventually({ sight.canSee(cursor) }) {
                let places = stage.all(RowMarker.self).filter { $0.row == cursor }.map(\.place)
                unread.append("\(step) at \(selection.ids.firstIndex(of: cursor) ?? -1): \(places)")
            }
        }
        for _ in selection.ids {
            selection.move(.down)
            await check("down")
        }
        #expect(selection.cursor == selection.ids.last)
        for _ in selection.ids.dropLast() {
            selection.move(.up)
            await check("up")
        }
        #expect(selection.cursor == selection.ids.first)
        for edge in [SelectionEdge.last, .first] {
            selection.moveToEdge(edge)
            await check("\(edge)")
        }
        #expect(unread.isEmpty, "\(unread)")

        // Scrolled away by hand, the row is out of sight, and one refused key
        // brings it back.
        let first = try #require(selection.cursor)
        stage.scroll(to: 2_000)
        #expect(await Stage.eventually { !sight.canSee(first) })
        #expect(!sight.admits(cursor: first))
        #expect(await Stage.eventually { sight.canSee(first) })
        #expect(sight.admits(cursor: first))

        stage.close()
        await vault.bridge.shutdown()
    }

    /// Sends the cursor to the other end of the list each time it moves,
    /// within the frame it moved in. SwiftUI drops a view's `onChange` after a
    /// few runs in one frame, this one's too, so the last move is one that no
    /// `onChange` is told of.
    private struct Restless: View {
        let selection: ListSelection
        let rows: Rows

        var body: some View {
            rows.onChange(of: selection.cursor) { _, cursor in
                if let cursor { selection.moveToEdge(cursor == selection.ids.first ? .last : .first) }
            }
        }
    }

    /// The list ends on the row the last move reached, and not on one before
    /// it, however many moves come between two frames (#1592).
    @Test(arguments: [SelectionEdge.last, .first])
    func movesWithinOneFrameEndOnTheLastRow(_ start: SelectionEdge) async throws {
        let vault = try await TestVault()
        let model = try await fill(vault)
        await model.show(.noStream)
        let (selection, sight) = (ListSelection(), RowSight())
        let stage = Stage(width: 700, height: 420) {
            Restless(selection: selection, rows: Rows(model: model, selection: selection, sight: sight))
        }
        #expect(await Stage.eventually { selection.ids.count > 9 })

        selection.moveToEdge(start)
        try await Task.sleep(for: .seconds(1)) // the row may be in sight before the list has moved
        let cursor = try #require(selection.cursor)
        #expect(await Stage.eventually { sight.canSee(cursor) }, "\(cursor == selection.ids.first)")

        stage.close()
        await vault.bridge.shutdown()
    }

    /// ⌥→ puts what the move would do over the top of the grid. The chip it is
    /// about comes out from under it, so the next ⌥→ is not refused, whether
    /// the grid was scrolled to the chip or is at its very top, where a chip of
    /// the 7-day grid has only its day's heading above it (#1568).
    @Test(arguments: [7, 14], [DynamicTypeSize.large, .xLarge, .accessibility3])
    func thePlansSummaryDoesNotStayOverTheCursorsChip(_ span: Int, _ size: DynamicTypeSize) async throws {
        let vault = try await TestVault()
        // With nothing undated, no Unplanned section is above the week.
        let model = try await fill(vault, undated: span == 7 ? 0 : 6)
        for day in 7...13 { // so one is in the middle column, whatever today is
            let date = UpcomingLayout.adding(day, to: model.upcomingToday)
            _ = try await vault.bridge.submit(.createTask(draft: draft("Report", at: .allDay(date: date))))
        }
        await model.show(.upcoming(span: UInt32(span)))
        let (selection, sight) = (ListSelection(), RowSight())
        let stage = Stage(width: 700, height: 420) {
            Rows(model: model, selection: selection, sight: sight)
                .environment(\.dynamicTypeSize, size)
                .environment(\.horizontalSizeClass, .regular)
        }
        // The middle of the grid, whose summary is at the middle of its top.
        #expect(await Stage.eventually { selection.ids.count > 9 })
        let markers = { stage.all(RowMarker.self) }
        if span > 7 {
            selection.moveToEdge(.last)
            #expect(await Stage.eventually { sight.canSee(selection.cursor ?? "") })
        }
        let highestInTheMiddle = {
            markers().filter { marker in
                marker.place.map { abs($0.row.midX - 350) < 60 && $0.row.width < 200 } ?? false
            }.min { ($0.place?.row.minY ?? 0) < ($1.place?.row.minY ?? 0) }
        }
        // The rows are read before they are laid out.
        #expect(await Stage.eventually { highestInTheMiddle() != nil })
        let chip = try #require(highestInTheMiddle()).row
        selection.focus(chip)
        #expect(await Stage.eventually { sight.canSee(chip) })
        try await Task.sleep(for: .milliseconds(200))
        let placed = { markers().first { $0.row == chip }?.place }
        #expect(await Stage.eventually { placed() != nil })
        let place = try #require(placed())
        let state = { "\(markers().filter { $0.row == chip }.map(\.place)), \(place)" }

        for start in span == 7 ? ["the chip", "the top"] : ["the chip"] {
            if start == "the chip", let now = markers().first(where: { $0.row == chip })?.place {
                stage.scroll(by: now.row.minY - now.clear.minY)
            } else {
                stage.scroll(to: 0)
            }
            await Stage.settle()
            #expect(sight.canSee(chip), "scrolled to \(start): \(state())")

            await model.moveUpcoming([chip], days: 1)
            #expect(model.upcomingPlanner.summary != nil)
            #expect(await Stage.eventually {
                stage.all(CoverMarker.self).contains { cover in
                    cover.place.map { $0.minY < 60 && $0.width < 400 } ?? false
                }
            }, "the summary is up")
            await Stage.settle()
            #expect(sight.canSee(chip), "planned from \(start): \(state())")
            #expect(sight.admits(cursor: chip), "the next key acts, from \(start)")
            model.upcomingPlanner.cancel()
            await Stage.settle()
        }

        stage.close()
        await vault.bridge.shutdown()
    }

    /// A drop whose plan changed waits for Move or Cancel. The keyboard's
    /// cursor may be far from where the person dropped, even in the middle of
    /// a keyboard move, and the grid does not go to it.
    @Test(arguments: [false, true])
    func aDropThatWaitsLeavesTheGridWhereItIs(_ afterAKeyboardMove: Bool) async throws {
        let vault = try await TestVault()
        let model = try await fill(vault)
        await model.show(.upcoming(span: 30))
        let (selection, sight) = (ListSelection(), RowSight())
        let stage = Stage(width: 700, height: 420) {
            Rows(model: model, selection: selection, sight: sight)
                .environment(\.horizontalSizeClass, .regular)
        }
        #expect(await Stage.eventually { selection.ids.count > 9 })
        let (dropped, other) = (selection.ids[0], selection.ids[1])
        selection.moveToEdge(.last)
        let cursor = try #require(selection.cursor)
        #expect(await Stage.eventually { sight.canSee(cursor) })
        if afterAKeyboardMove {
            await model.moveUpcoming([cursor], days: 1)
        }
        // The scroll to the cursor goes on for a while, and is not the drop's.
        try await Task.sleep(for: .milliseconds(1500))
        #expect(await Stage.eventually {
            stage.scroll(to: 0) // again while a lazy grid still settles its height
            return sight.canSee(dropped) && !sight.canSee(cursor)
        })

        // One of the two gets to the day before they are dropped on it, so
        // the plan, and what the summary says of it, is no longer the same.
        let day = UpcomingLayout.adding(3, to: model.upcomingToday)
        model.upcomingPlanner.beginDrag([dropped, other])
        await model.upcomingPlanner.hover(.day(day))
        await Stage.settle()
        let said = model.upcomingPlanner.summary
        var edit = TaskEdit()
        edit.setScheduledAt = .allDay(date: day)
        _ = try await vault.bridge.submit(.updateTask(id: other, edit: edit))
        await model.reschedule([dropped, other], to: .day(day))
        #expect(model.upcomingPlanner.awaitingDecision)
        #expect(model.upcomingPlanner.summary != said)
        await Stage.settle()
        await Stage.settle()
        #expect(!sight.canSee(cursor), "the grid did not go to the cursor")
        #expect(selection.cursor == cursor)

        stage.close()
        await vault.bridge.shutdown()
    }
}

/// The shell itself: a command that needs the screen does nothing while a
/// sheet is over it, however the command reaches the shell.
@MainActor
@Suite(.serialized)
struct CoveredShellTests {
    private func title(of stage: Stage) -> String? {
        #if os(macOS)
        stage.window.title
        #else
        stage.all(UINavigationBar.self).last?.topItem?.title
        #endif
    }

    @Test
    func aViewKeyDoesNotChangeTheListBehindASheet() async throws {
        let vault = try await TestVault()
        let surfaces = AppSurfaces.isolated()
        surfaces.attach(bridge: vault.bridge)
        let session = SessionModel(
            location: VaultLocation(directory: URL.temporaryDirectory),
            rootStore: StubRootStore(),
            appVersion: "test",
            account: AccountModel(store: StubCredentialStore())
        )
        let stage = Stage(width: 900, height: 600) {
            VaultShell(bridge: vault.bridge, session: session, surfaces: surfaces)
        }
        let (today, inbox) = (TaskListKind.todayAll.title, TaskListKind.inbox.title)
        #expect(await Stage.eventually { title(of: stage) == today })
        surfaces.request(.inbox)
        #expect(await Stage.eventually { title(of: stage) == inbox }, "with nothing over it, it does")

        #if os(macOS)
        let sheet = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 200, height: 100),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        sheet.isReleasedWhenClosed = false
        stage.window.beginSheet(sheet) { _ in }
        #expect(await Stage.eventually { stage.window.attachedSheet != nil })
        #else
        let sheet = UIViewController()
        stage.window.rootViewController?.present(sheet, animated: false)
        #expect(await Stage.eventually { sheet.viewIfLoaded?.window != nil })
        #endif
        for key in [AppAction.today, .upcoming, .today] {
            surfaces.request(key)
            try await Task.sleep(for: .milliseconds(300))
        }
        #expect(title(of: stage) == inbox, "the list behind stayed where it was")

        #if os(macOS)
        stage.window.endSheet(sheet)
        #else
        sheet.dismiss(animated: false)
        #endif
        #expect(await Stage.eventually {
            surfaces.request(.today)
            return title(of: stage) == today
        }, "and the keys work once the sheet is gone")

        stage.close()
        surfaces.detach()
        await vault.bridge.shutdown()
    }
}
