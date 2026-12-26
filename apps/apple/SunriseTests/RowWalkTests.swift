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

    /// Tasks of today, of the days after it, at an hour of tomorrow, and
    /// undated ones for the Unplanned section.
    private func fill(_ vault: borrowing TestVault) async throws -> TaskListModel {
        let defaults = try #require(UserDefaults(suiteName: "sunrise-tests-\(UUID().uuidString)"))
        let model = TaskListModel(bridge: vault.bridge, kind: .upcomingDefault, defaults: defaults)
        await model.refresh()
        let today = model.upcomingToday
        var drafts = (1...6).map { draft("Undated report \($0)", at: nil) }
        drafts += (1...9).map { draft("Report \($0) for today", at: .allDay(date: today)) }
        for day in [1, 3, 6] {
            let date = UpcomingLayout.adding(day, to: today)
            drafts += (1...3).map { draft("Report \($0) in \(day) days", at: .allDay(date: date)) }
        }
        let now = Int64(await vault.bridge.nowMs())
        drafts += [20, 30].map { draft("Report at an hour", at: .instant(at: now + $0 * 3_600_000)) }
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
        let surfaces = AppSurfaces()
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
