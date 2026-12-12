import Foundation
import Testing

@testable import Sunrise

/// The Unplanned section pinned to Today and Upcoming, its full list and the
/// sidebar's count, against a real vault (#1386).
@MainActor
struct UnplannedModelTests {
    /// A defaults suite of its own, so a fold one test makes is not the
    /// next test's starting state.
    private func defaults() throws -> UserDefaults {
        try #require(UserDefaults(suiteName: "sunrise-tests-\(UUID().uuidString)"))
    }

    private func draft(_ title: String, on date: CivilDate? = nil) -> TaskDraftIn {
        TaskDraftIn(
            title: title,
            body: nil,
            streamId: nil,
            contexts: [],
            priority: nil,
            energy: nil,
            estimatedDurationS: nil,
            scheduledAt: date.map { .allDay(date: $0) },
            dueAt: nil,
            schedulingConstraints: [],
            assignee: nil,
            reminderLeadS: nil
        )
    }

    private func add(_ titles: [String], to vault: borrowing TestVault) async throws {
        for title in titles {
            _ = try await vault.bridge.submit(.createTask(draft: draft(title)))
        }
    }

    @Test
    func todayPinsTheUnplannedTasksAboveItsRowsAndIsNotEmptyForThem() async throws {
        let vault = try await TestVault()
        try await add(["Someday"], to: vault)
        let model = TaskListModel(bridge: vault.bridge, kind: .todayAll, defaults: try defaults())
        await model.refresh()

        let grouped = model.groups.flatMap(\.tasks)
        #expect(grouped.isEmpty, "an undated task is in no section of Today")
        #expect(model.showsUnplanned)
        #expect(model.unplannedTotal == 1)
        #expect(!model.showsNothing, "Today shows its Unplanned section")
        #expect(model.ordered.map(\.title) == ["Someday"], "the keyboard walks the section first")
        await vault.bridge.shutdown()
    }

    /// About five rows, then "Show all" lists the rest in place, and "Show
    /// fewer" takes them away again.
    @Test
    func theSectionListsTheNewestFewThenShowAllListsEveryOne() async throws {
        let vault = try await TestVault()
        try await add((1...7).map { "Task \($0)" }, to: vault)
        let model = TaskListModel(bridge: vault.bridge, kind: .todayAll, defaults: try defaults())
        await model.refresh()

        #expect(model.unplannedTasks.count == Int(TaskListModel.unplannedPreview))
        #expect(model.unplannedTotal == 7)
        #expect(model.unplannedHidden == 2)

        await model.showAllUnplanned(true)
        #expect(model.unplannedTasks.count == 7)
        #expect(model.unplannedHidden == 0)

        await model.showAllUnplanned(false)
        #expect(model.unplannedTasks.count == Int(TaskListModel.unplannedPreview))
        await vault.bridge.shutdown()
    }

    /// Folding hides the rows from the screen and the keyboard, keeps the
    /// count, and is remembered by the next list on this device.
    @Test
    func theFoldHidesTheRowsKeepsTheCountAndPersists() async throws {
        let vault = try await TestVault()
        try await add(["Someday"], to: vault)
        let defaults = try defaults()
        let model = TaskListModel(bridge: vault.bridge, kind: .upcomingDefault, defaults: defaults)
        await model.refresh()
        #expect(model.tasks.map(\.title) == ["Someday"])

        model.unplannedFolded = true
        #expect(model.unplannedVisible.isEmpty)
        #expect(model.tasks.isEmpty, "a folded row is not one the keyboard reaches")
        #expect(model.showsUnplanned, "the heading and its count stay")

        let again = TaskListModel(bridge: vault.bridge, kind: .todayAll, defaults: defaults)
        await again.refresh()
        #expect(again.unplannedFolded, "one fold for Today and Upcoming, kept on the device")
        #expect(again.ordered.isEmpty)
        await vault.bridge.shutdown()
    }

    /// Dating a task takes it out of the section with no other step.
    @Test
    func aDatedTaskLeavesTheSection() async throws {
        let vault = try await TestVault()
        try await add(["Someday"], to: vault)
        let model = TaskListModel(bridge: vault.bridge, kind: .upcomingDefault, defaults: try defaults())
        await model.refresh()
        let someday = try #require(model.unplannedTasks.first).id

        var edit = TaskEdit()
        edit.setScheduledAt = .allDay(date: UpcomingLayout.adding(1, to: model.upcomingToday))
        _ = try await vault.bridge.submit(.updateTask(id: someday, edit: edit))
        await model.refresh()

        #expect(!model.showsUnplanned)
        #expect(model.unplannedTasks.isEmpty)
        #expect(model.tasks.map(\.id) == [someday], "listed on its day instead")
        await vault.bridge.shutdown()
    }

    /// The sidebar's row opens the whole lane; a list that does not pin the
    /// section reads none.
    @Test
    func theUnplannedListHoldsEveryUndatedTaskAndOtherListsPinNothing() async throws {
        let vault = try await TestVault()
        try await add((1...7).map { "Task \($0)" }, to: vault)
        _ = try await vault.bridge.submit(.createTask(draft: draft("Dated", on: "2099-01-01")))

        let list = TaskListModel(bridge: vault.bridge, kind: .unplanned, defaults: try defaults())
        await list.refresh()
        #expect(list.tasks.count == 7)
        #expect(!list.tasks.contains { $0.title == "Dated" })
        #expect(!list.showsUnplanned, "the full list is not also pinned above itself")

        let inbox = TaskListModel(bridge: vault.bridge, kind: .inbox, defaults: try defaults())
        await inbox.refresh()
        #expect(inbox.unplannedTotal == 0)
        await vault.bridge.shutdown()
    }

    @Test
    func theSidebarCountsTheUnplannedTasksOnARowThatOpensThem() async throws {
        let vault = try await TestVault()
        try await add(["One", "Two", "Three"], to: vault)
        let browse = BrowseModel(bridge: vault.bridge)
        await browse.refresh()

        #expect(browse.unplannedCount == 3)
        #expect(Destination.fixed.contains(.list(.unplanned)))
        #expect(!TaskListKind.unplanned.acceptsReordering, "newest first is the core's order")
        #expect(TaskListKind.todayAll.pinsUnplanned && TaskListKind.upcomingDefault.pinsUnplanned)
        #expect(!TaskListKind.unplanned.pinsUnplanned && !TaskListKind.inbox.pinsUnplanned)
        await vault.bridge.shutdown()
    }
}
