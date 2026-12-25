import Foundation
import Testing

@testable import Sunrise

/// What activating a search hit opens (`docs/08-features/search.md` §What is
/// indexed): its list, its screen, or the place it lives.
@MainActor
struct SearchOpeningTests {
    /// A stream, a context, a place or a saved view opens its list; anything
    /// else is revealed where it lives, an attachment through the entity it is
    /// on.
    @Test
    func aHitOpensItsListOrWhereItLives() {
        func hit(_ entity: EntityRef, opens: EntityRef, _ title: String) -> SearchHitItem {
            SearchHitItem(
                entity: entity,
                opens: opens,
                title: HighlightedText(text: title, ranges: []),
                snippet: nil
            )
        }
        #expect(SearchModel.opening(hit("ctx_1", opens: "ctx_1", "errands"), in: .context)
            == .destination(.list(.context(id: "ctx_1", name: "errands"))))
        #expect(SearchModel.opening(hit("att_1", opens: "tsk_1", "scan.pdf"), in: .attachment)
            == .reveal("tsk_1"))
        #expect(SearchModel.opening(hit("blk_1", opens: "blk_1", "Deep work"), in: .block)
            == .reveal("blk_1"))
        #expect(SearchModel.opening(hit("svw_1", opens: "svw_1", "Renewals"), in: .view)
            == .destination(.list(.savedView(id: "svw_1", name: "Renewals"))))
        #expect(SearchModel.opening(hit("plc_1", opens: "plc_1", "Office"), in: .place)
            == .destination(.list(.place(id: "plc_1", name: "Office"))))
    }

    /// A saved view found by searching opens as its own rows, and one of a
    /// screen that holds no list opens that screen.
    @Test
    func aSavedViewHitOpensTheView() async throws {
        let vault = try await TestVault()
        try await seed(vault, ["Renew the passport", "Buy milk"])
        let filter = ViewFilterItem(text: "passport")
        for draft in [
            SavedViewDraftIn(name: "Papers to renew", view: "search", filter: filter),
            SavedViewDraftIn(name: "Papers by day", view: "calendar")
        ] {
            _ = try await vault.bridge.submit(.createSavedView(draft: draft))
        }
        let model = SearchModel(bridge: vault.bridge, debounce: .milliseconds(1))
        model.text = "papers"
        try await settled(model)
        let hits = try #require(model.otherGroups.first { $0.kind == .view }).hits
        let papers = try #require(hits.first { $0.title.text == "Papers to renew" })
        let byDay = try #require(hits.first { $0.title.text == "Papers by day" })

        #expect(await model.open(byDay, in: .view) == .destination(.calendar))
        let opening = await model.open(papers, in: .view)
        guard case let .destination(.list(kind)) = opening else {
            Issue.record("a saved search opens a list, not \(opening)")
            return
        }
        #expect(kind == .savedView(id: papers.opens, name: "Papers to renew"))
        let list = TaskListModel(bridge: vault.bridge, kind: kind)
        await list.refresh()
        #expect(list.tasks.map(\.title) == ["Renew the passport"])
        #expect(list.errorMessage == nil)
        await vault.bridge.shutdown()
    }

    /// A place found by searching, with a letter missing, opens the open
    /// tasks that need it.
    @Test
    func aPlaceHitOpensTheTasksThatNeedIt() async throws {
        let vault = try await TestVault()
        let place = try await vault.bridge.submit(.createPlace(draft: PlaceDraftIn(
            name: "Climbing gym", latE7: 437_000_000, lonE7: -794_000_000, radiusM: 150, addressLabel: nil
        ))).entity
        try await seed(vault, ["Return the harness"], at: place)
        try await seed(vault, ["Buy milk"])
        let model = SearchModel(bridge: vault.bridge, debounce: .milliseconds(1))
        model.text = "climbng"
        try await settled(model)
        let hit = try #require(model.otherGroups.first { $0.kind == .place }?.hits.first)
        guard case let .destination(.list(kind)) = await model.open(hit, in: .place) else {
            Issue.record("a place opens a list")
            return
        }
        let list = TaskListModel(bridge: vault.bridge, kind: kind)
        await list.refresh()
        #expect(list.tasks.map(\.title) == ["Return the harness"])
        await vault.bridge.shutdown()
    }

    // MARK: - Helpers

    private func seed(
        _ vault: borrowing TestVault,
        _ titles: [String],
        at place: EntityRef? = nil
    ) async throws {
        let needs = place.map { place in
            Constraint(
                timeOfDay: nil, daysOfWeek: [], dateRange: nil,
                severity: .soft, atPlace: [place], extra: nil
            )
        }
        for title in titles {
            _ = try await vault.bridge.submit(.createTask(draft: TaskDraftIn(
                title: title,
                body: nil,
                streamId: nil,
                contexts: [],
                priority: nil,
                energy: nil,
                estimatedDurationS: nil,
                scheduledAt: nil,
                dueAt: nil,
                schedulingConstraints: needs.map { [$0] } ?? [],
                assignee: nil,
                reminderLeadS: nil
            )))
        }
    }

    private func settled(_ model: SearchModel) async throws {
        try await until { model.searchedText == model.text && !model.isSearching }
    }

    private func until(
        _ condition: @MainActor () -> Bool,
        timeout: Duration = .seconds(3)
    ) async throws {
        let deadline = ContinuousClock.now.advanced(by: timeout)
        while ContinuousClock.now < deadline {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        Issue.record("condition never became true within \(timeout)")
    }
}
