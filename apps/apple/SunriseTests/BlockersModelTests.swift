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

    /// Two editors that have read nothing yet, or whose copy is old, each add
    /// one blocker and take away only their own.
    @Test
    func aBlockerNotReadYetIsKept() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let paint = try await add("Buy paint", list)
        let brush = try await add("Find the brush", list)
        let fence = try await add("Paint the fence", list)

        let first = BlockersModel(bridge: vault.bridge, task: fence.id)
        let second = BlockersModel(bridge: vault.bridge, task: fence.id)
        await first.add(paint.id, title: paint.title)
        await second.add(brush.id, title: brush.title)
        #expect(Set(second.rows.map(\.task)) == [paint.id, brush.id])

        await first.remove(paint.id)
        #expect(first.rows.map(\.task) == [brush.id])
        await vault.bridge.shutdown()
    }

    /// A list that cannot be read says so, and a refusal is still said after
    /// the read that follows it.
    @Test
    func aFailedReadIsSaid() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        let fence = try await add("Paint the fence", list)
        let model = BlockersModel(bridge: vault.bridge, task: fence.id)
        await model.add(fence.id, title: fence.title)
        #expect(model.errorMessage != nil, "a task cannot wait on itself")

        let unread = BlockersModel(bridge: vault.bridge, task: fence.id)
        await vault.bridge.shutdown()
        await unread.refresh()
        #expect(unread.errorMessage != nil)
    }
}
