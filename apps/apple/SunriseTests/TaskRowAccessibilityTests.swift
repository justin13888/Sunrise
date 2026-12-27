import Foundation
import Testing

@testable import Sunrise

/// What VoiceOver reads and offers on a task row in a list (#1352): one
/// element, its title as the label, its state and chips as the value, and the
/// context menu's Complete, Defer, Schedule and Move as actions on it.
///
/// XCUITest has no query for an element's custom actions, so the list of them
/// is pinned here as the pure function the row draws them from. What each one
/// does is its `rowMenu` entry's handler, which the list shares with it.
///
/// Which actions, chips and marks, and their order, are
/// `sunrise_client_core::task_row`'s, tested there; these pin that the row
/// reads them through the seam and words them.
struct TaskRowAccessibilityTests {
    private let names = NameBook(
        streams: ["str_01ARZ3NDEKTSV4RRFFQ69G5FAV": "travel"],
        contexts: ["ctx_01ARZ3NDEKTSV4RRFFQ69G5FAV": "errands"]
    )

    private func facets(_ task: TaskItem, blocked: Bool = false) -> TaskFacets {
        TaskFacets(
            task: task, nowMs: Fixture.now, timeZone: Fixture.zone, names: names,
            marks: RowMarks(blocked: blocked ? [task.id] : [])
        )
    }

    // MARK: - Actions

    /// An open task offers the menu's four entries, in the menu's order.
    @Test
    func anOpenTaskOffersCompleteDeferScheduleAndMove() {
        #expect(
            TaskRowAction.offered(isDone: false, inInbox: false, editable: true)
                == [.complete, .deferTomorrow, .schedule, .move]
        )
    }

    /// A task in the Inbox can also be kept with no stream.
    @Test
    func anInboxTaskCanBeKeptWithoutAStream() {
        let offered = TaskRowAction.offered(isDone: false, inInbox: true, editable: true)
        #expect(offered.last == .keepWithoutStream)
    }

    /// A done task is reopened, not completed again, as the menu swaps them.
    @Test
    func aDoneTaskOffersReopenInPlaceOfComplete() {
        let offered = TaskRowAction.offered(isDone: true, inInbox: true, editable: true)
        #expect(offered == [.reopen, .deferTomorrow, .schedule, .move])
        #expect(!offered.contains(.complete))
    }

    /// A cancelled task reads as done on the row, so it is reopened too.
    @Test
    func aCancelledTaskIsOfferedReopen() {
        let cancelled = facets(Fixture.task(state: .cancelled))
        let offered = TaskRowAction.offered(isDone: cancelled.isDone, inInbox: true, editable: true)
        #expect(offered.first == .reopen)
    }

    /// Every action writes the task, so a gate that locks tasks leaves none:
    /// an action list cannot show one disabled.
    @Test
    func aLockedVaultOffersNoAction() {
        #expect(TaskRowAction.offered(isDone: false, inInbox: false, editable: false).isEmpty)
        #expect(TaskRowAction.offered(isDone: true, inInbox: true, editable: false).isEmpty)
    }

    /// Each action has a name of its own, so the rotor never lists two the
    /// same, and none of them carries the menu's ellipsis.
    @Test
    func everyActionHasItsOwnName() {
        let all: [TaskRowAction] = [
            .complete, .reopen, .deferTomorrow, .schedule, .move, .keepWithoutStream
        ]
        let names = all.map(\.spokenName)
        #expect(names.allSatisfy { !$0.isEmpty && !$0.hasSuffix("…") })
        #expect(Set(names).count == names.count)
        #expect(TaskRowAction.complete.spokenName == "Complete")
    }

    // MARK: - Value

    /// An open task with nothing on it has no value to read after its title.
    @Test
    func aBareOpenTaskHasNoValue() {
        let bare = facets(Fixture.task(streamId: "str_unnamed"))
        #expect(TaskRowView.spokenValue(bare, isTicked: false).isEmpty)
    }

    /// The marks the row draws come first, then the chips in the order they
    /// are drawn.
    @Test
    func theValueReadsStateThenChips() {
        let row = facets(
            Fixture.task(
                state: .done,
                contexts: ["ctx_01ARZ3NDEKTSV4RRFFQ69G5FAV"],
                priority: 1,
                estimateS: 1800,
                dueAt: .allDay(date: "2026-03-11")
            ),
            blocked: true
        )
        #expect(
            TaskRowView.spokenValue(row, isTicked: true)
                == [
                    L10n.TaskRow.selected,
                    L10n.TaskRow.completed,
                    L10n.TaskRow.priority(priority: 1),
                    L10n.TaskRow.waiting,
                    "#travel",
                    "@errands",
                    L10n.TaskRow.due(when: "tomorrow"),
                    "30m"
                ].joined(separator: ", ")
        )
    }

    /// The paperclip is said with how many files there are, after the waiting
    /// mark and before the chips; a task with none says nothing of it.
    @Test
    func aRowSaysHowManyFilesItHas() {
        let task = Fixture.task()
        let row = { (files: [EntityRef: UInt32]) in
            TaskFacets(
                task: task, nowMs: Fixture.now, timeZone: Fixture.zone, names: names,
                marks: RowMarks(attachments: files)
            )
        }
        #expect(TaskRowView.spokenValue(row([task.id: 2]), isTicked: false) == "2 attachments, #travel")
        #expect(TaskRowView.spokenValue(row([task.id: 1]), isTicked: false) == "1 attachment, #travel")
        #expect(TaskRowView.spokenValue(row(["other": 1]), isTicked: false) == "#travel")
    }

    /// The value is the chips the row draws, so the two cannot drift.
    @Test
    func theValueEndsWithTheDrawnChips() {
        let row = facets(Fixture.task(deferred: 3))
        let chips = TaskRowView.chips(row).map(\.text)
        #expect(chips == ["#travel", L10n.TaskRow.deferred(count: 3)])
        #expect(TaskRowView.spokenValue(row, isTicked: false) == chips.joined(separator: ", "))
    }
}
