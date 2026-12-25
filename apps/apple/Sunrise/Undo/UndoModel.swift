import Foundation

/// The Undo and Redo menu items.
///
/// The stack lives in the core, not here: an inverse command is built from the
/// vault's rows *before* a write lands, and only the seam is in a position to
/// read them at that moment. This model holds two labels and calls two
/// methods.
///
/// What it will not do is offer an undo that does nothing: a command with no
/// inverse never reaches the stack. A delete has one — the core restores the
/// tombstone (ADR-0065 §3) — so it is undone like any other write.
@MainActor
@Observable
final class UndoModel {
    private(set) var state = UndoState(undoLabel: nil, redoLabel: nil)
    /// The last thing undone or redone, for a status line.
    private(set) var lastAction: String?
    private(set) var errorMessage: String?
    /// What to tell somebody the last undo or redo did not do: why it failed,
    /// or ``lastAction`` when it left something as it is. `nil` when it did
    /// all it said, which the phone does not announce.
    private(set) var shortfall: String?

    private let bridge: CoreBridge

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    var canUndo: Bool { state.undoLabel != nil }
    var canRedo: Bool { state.redoLabel != nil }

    /// `Undo complete “Renew passport”`, or plain `Undo` when there is
    /// nothing. Naming the step is the difference between an undo the user
    /// trusts and one they try in order to find out what it does.
    var undoTitle: String {
        state.undoLabel.map { L10n.Undo.undoNamed(action: $0) } ?? L10n.Undo.undo
    }

    var redoTitle: String {
        state.redoLabel.map { L10n.Undo.redoNamed(action: $0) } ?? L10n.Undo.redo
    }

    func refresh() async {
        state = await bridge.undoState()
    }

    /// Undo the newest step: a planner commit through `plan_undo`, anything
    /// else through the core's command stack. One that no longer applied in
    /// whole says so: how many fields a planner undo restored ("Restored 4 of
    /// 5"), or how many items a command left as they are.
    func undo() async {
        await replay { try await self.bridge.undo() } saying: { step in
            step.wrote ? L10n.Undo.undid(action: step.label) : L10n.Undo.notUndone(action: step.label)
        }
    }

    func redo() async {
        await replay { try await self.bridge.redo() } saying: { step in
            step.wrote ? L10n.Undo.redid(action: step.label) : L10n.Undo.notRedone(action: step.label)
        }
    }

    private func replay(
        _ replay: () async throws -> UndoneStep?,
        saying: (UndoneStep) -> String
    ) async {
        do {
            let step = try await replay()
            lastAction = step.map { [saying($0), $0.left.summary].compactMap(\.self).joined(separator: ". ") }
            shortfall = step?.left.summary == nil ? nil : lastAction
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
            shortfall = errorMessage
        }
        await refresh()
    }

    /// Follow the change stream so the menu titles track writes made
    /// anywhere in the app — including the ones this model did not start.
    func follow() async {
        await refresh()
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    func dismissLastAction() {
        lastAction = nil
        errorMessage = nil
        shortfall = nil
    }
}

/// What an undo or a redo did: the step's label, whether it wrote anything,
/// and what it left as it is because the vault has changed since.
struct UndoneStep: Equatable, Sendable {
    enum Left: Equatable, Sendable {
        /// Of a planner commit, how many fields it put back and how many it
        /// left (`docs/08-features/planner.md` §Undo).
        case fields(restored: Int, skipped: Int)
        /// Of a command step, how many items it left, in whole or in part.
        case items(Int)

        /// The line that says so, or `nil` when nothing was left.
        var summary: String? {
            switch self {
            case .fields(_, 0), .items(0): nil
            case let .fields(restored, skipped):
                L10n.Undo.restoredSome(restored: restored, total: restored + skipped)
            case let .items(count): L10n.Undo.leftOut(count: count)
            }
        }
    }

    let label: String
    let wrote: Bool
    let left: Left
}

extension UndoneStep {
    init(_ step: ReplayedStep) {
        self.init(label: step.label, wrote: step.wrote, left: .items(Int(step.leftOut)))
    }
}

/// The order of this device's undo steps, across the two places they live.
///
/// A planner commit is undone by `plan_undo` against the inverse the core
/// stored with it, not by the command stack's inverse command, so it never
/// goes on that stack. Undo still has to take the newest step first,
/// whichever kind it is, so this keeps the interleaving: one entry per
/// recorded step, `command` for one the core's stack holds and `plan` for a
/// commit. Pure, so the interleaving is tested without a vault.
///
/// Redo replays only command steps. A planner commit has no redo: its diff
/// is spent, and committing it again would re-solve, which the planner never
/// does. So a planner commit, like any new step, clears the redo side, and
/// undoing one adds nothing to it.
struct UndoJournal: Equatable, Sendable {
    enum Step: Equatable, Sendable {
        /// A step on the core's command stack.
        case command
        /// A planner commit: its id for `plan_undo`, and its menu label.
        case plan(commitId: String, label: String)
    }

    /// Oldest first. Bounded like the core's stack, which holds 64.
    private(set) var undoSteps: [Step] = []
    /// How many command steps the core's redo stack holds that this device
    /// may still replay.
    private(set) var redoCount = 0

    static let depth = 64

    /// The core's stack took a command step.
    mutating func recordCommand() {
        push(.command)
    }

    /// A planner commit landed.
    mutating func recordPlan(commitId: String, label: String) {
        push(.plan(commitId: commitId, label: label))
    }

    /// The newest step, taken off for undoing. A command step moves to the
    /// redo side; a planner commit does not. `nil` when nothing is recorded,
    /// in which case the core's stack is asked anyway: it may hold steps
    /// older than this journal, which starts empty each launch.
    mutating func takeUndo() -> Step? {
        guard let step = undoSteps.popLast() else { return nil }
        if step == .command { redoCount += 1 }
        return step
    }

    /// The core's undo failed and kept its step, so this keeps it too, and the
    /// redo side never got it.
    mutating func undoFailed(_ step: Step) {
        if step == .command { redoSpent() }
        undoSteps.append(step)
        trim()
    }

    /// A step left the redo side and none took its place: other devices had
    /// already changed everything it would write, so the core kept nothing to
    /// replay the other way.
    mutating func redoSpent() {
        redoCount = max(0, redoCount - 1)
    }

    /// Whether a redo would replay a command step. False after a planner
    /// commit even when the core's own redo stack still holds steps: those
    /// were undone before the commit, and replaying one now would land it
    /// on top of a plan it never saw.
    var canRedo: Bool { redoCount > 0 }

    /// A redo replayed a command step, which is undoable again.
    mutating func redid() {
        guard redoCount > 0 else { return }
        redoCount -= 1
        undoSteps.append(.command)
        trim()
    }

    /// The newest step's label when it is a planner commit, else `nil`: the
    /// core's stack names its own.
    var planLabel: String? {
        if case let .plan(_, label)? = undoSteps.last { return label }
        return nil
    }

    private mutating func push(_ step: Step) {
        undoSteps.append(step)
        redoCount = 0
        trim()
    }

    private mutating func trim() {
        if undoSteps.count > Self.depth {
            undoSteps.removeFirst(undoSteps.count - Self.depth)
        }
    }
}

extension TaskChange {
    /// What the Undo menu item calls this step.
    func undoLabel(for tasks: [TaskItem]) -> String {
        let (one, several) = labels
        guard tasks.count == 1, let task = tasks.first else { return several(tasks.count) }
        return one(task.title)
    }

    private var labels: (one: (String) -> String, several: (Int) -> String) {
        typealias Strings = L10n.Undo
        return switch self {
        case .complete: (Strings.completeTask(title:), Strings.completeTasks(count:))
        case .reopen: (Strings.reopenTask(title:), Strings.reopenTasks(count:))
        case .deferBy, .snooze: (Strings.deferTask(title:), Strings.deferTasks(count:))
        case .schedule: (Strings.scheduleTask(title:), Strings.scheduleTasks(count:))
        case .move: (Strings.moveTask(title:), Strings.moveTasks(count:))
        case .edit: (Strings.editTask(title:), Strings.editTasks(count:))
        case .delete: (Strings.deleteTask(title:), Strings.deleteTasks(count:))
        }
    }
}
