import Testing

@testable import Sunrise

/// What a task waits on, through a real vault (#1477).
@MainActor
struct BlockersModelTests {
    private func add(_ title: String, _ list: TaskListModel) async throws -> TaskItem {
        await list.create(draft(title))
        return try #require(list.tasks.first { $0.title == title })
    }

    private func draft(_ title: String) -> TaskDraftIn {
        TaskDraftIn(
            title: title, body: nil, streamId: nil, contexts: [], priority: nil,
            energy: nil, estimatedDurationS: nil, scheduledAt: nil, dueAt: nil,
            schedulingConstraints: [], assignee: nil, reminderLeadS: nil
        )
    }

    @Test
    func aBlockerIsPickedMarkedAndClosed() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let paint = try await add("Buy paint", list)
        let fence = try await add("Paint the fence", list)

        let model = BlockersModel(bridge: vault.bridge, task: fence.id)
        await model.search("paint")
        #expect(model.choices.map(\.task) == [paint.id], "not itself")
        await model.add(paint.id, title: paint.title)
        #expect(model.rows.map(\.open) == [true])
        await list.refresh()
        #expect(list.facets(for: fence).isBlocked)

        // The other way round would be a cycle, and the picker says so.
        let other = BlockersModel(bridge: vault.bridge, task: paint.id)
        await other.search("")
        #expect(other.choices.map(\.cycles) == [true])
        await other.add(fence.id, title: fence.title)
        #expect(other.errorMessage != nil)
        #expect(other.rows.isEmpty)

        await list.complete(paint)
        await model.refresh()
        #expect(model.rows.map(\.open) == [false])
        #expect(!list.facets(for: fence).isBlocked, "a done blocker holds nothing back")

        await model.remove(paint.id)
        #expect(model.rows.isEmpty)
        await vault.bridge.shutdown()
    }
}
