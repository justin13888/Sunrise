import Foundation

/// The triage queue (ADR-0047 §3–§4): the late and stale tasks waiting on a
/// decision, and the actions that take one.
///
/// The core decides everything that matters here — which tasks are in the
/// queue, in what order, and why each one is — and this model renders its
/// answer: `Query::Triage` read whole, the user's selection over it, and one
/// `Command::Triage` per action however many tasks it names, so a bulk Drop
/// is one write and one Undo step, as ADR-0047 §4 asks.
///
/// Nothing is automatic. A task leaves the queue because an action was taken
/// on it, or because the core's next read no longer finds it late — never
/// because this model decided so.
@MainActor
@Observable
final class TriageModel {
    /// The queue, in the core's order: hard deadlines missed first, then soft
    /// ones, then stale tasks, oldest first within each.
    private(set) var rows: [TriageRowItem] = []
    /// The ticked rows. Narrowed to the queue on every read, so an action
    /// never names a task that has already left it — the core would refuse
    /// the whole command for one deleted id.
    var selection: Set<EntityRef> = []
    /// The core's clock at the last read: the latest moment Already done may
    /// name, since the core refuses a completion in the future.
    private(set) var nowMs: UInt64 = 0
    private(set) var errorMessage: String?
    /// When Next Free Slot moved the tasks to.
    private(set) var note: String?

    /// Whether the queue is on screen, over everything else: the `?` sheet
    /// for it then opens over it.
    var isPresented = false
    /// Whether that `?` sheet is up.
    var showsKeys = false

    /// The question on screen, and what its sheet has been told so far.
    var prompt: TriageView.Prompt?
    /// A question that is still reading the clock.
    @ObservationIgnored var asking: Task<Void, Never>?
    var doneAt = Date()
    var deferDate = Date()
    var deferHasTime = false
    var reason = ""

    private let bridge: CoreBridge

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    /// The queue left the screen. A question about it goes too, also one still
    /// on its way, or it would open over the next queue.
    func close() {
        asking?.cancel()
        prompt = nil
        isPresented = false
        showsKeys = false
    }

    /// The selected tasks, in queue order, which is the order the command
    /// names them in.
    var selected: [EntityRef] {
        rows.map(\.task.id).filter(selection.contains)
    }

    /// ``nowMs`` as a date, for the Already done picker's upper bound.
    var now: Date {
        Date(timeIntervalSince1970: Double(nowMs) / 1000)
    }

    func refresh() async {
        nowMs = await bridge.nowMs()
        do {
            guard case let .triage(rows) = try await bridge.query(.triage) else { return }
            self.rows = rows
            selection.formIntersection(rows.map(\.task.id))
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Re-read on every change, so a task completed on another device or
    /// from a notification leaves the queue while it is on screen.
    func follow() async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    /// The core's clock as a date picker opens: the latest moment Already done
    /// offers, and the earliest a deferral does.
    /// Read when the picker opens: a queue left open since yesterday would
    /// otherwise offer nothing later than its last read.
    func openDatePicker() async -> Date {
        nowMs = await bridge.nowMs()
        return now
    }

    /// Select the row `step` after the last one selected, stopping at either
    /// end; the first, or the last going back, when none is.
    func moveSelection(by step: Int) {
        let ids = rows.map(\.task.id)
        guard !ids.isEmpty else { return }
        let from = step > 0
            ? ids.lastIndex(where: selection.contains)
            : ids.firstIndex(where: selection.contains)
        let to = from.map { min(max($0 + step, 0), ids.count - 1) } ?? (step > 0 ? 0 : ids.count - 1)
        selection = [ids[to]]
    }

    func selectAll() {
        selection = Set(rows.map(\.task.id))
    }

    /// Defer: the core moves each plan to the next free slot and counts the
    /// deferral. ``note`` then says when that is, which the user did not
    /// choose (ADR-0047 §4).
    func deferToNextFreeSlot(_ ids: [EntityRef]) async {
        guard await run(.deferToNextFreeSlot, on: ids, label: L10n.Triage.deferConfirm) else { return }
        var starts: [Int64] = []
        for id in ids {
            guard case let .task(task)? = try? await bridge.query(.entityById(id: id)),
                  let plan = task.scheduledAt
            else { continue }
            starts.append(timeValueMs(value: plan, tz: TimeZone.current.identifier))
        }
        guard let first = starts.min() else { return }
        let time = Date(timeIntervalSince1970: Double(first) / 1000)
            .formatted(date: .abbreviated, time: .shortened)
        note = L10n.Triage.movedTo(count: starts.count, time: time)
    }

    /// Defer to a day of the user's own, or to a time on it. Its kind is the
    /// one the Schedule sheet writes: a day is a day, a time is that time
    /// wherever the user is.
    func deferTo(_ ids: [EntityRef], date: Date, hasTime: Bool) async {
        let ms = Int64((date.timeIntervalSince1970 * 1000).rounded())
        do {
            let to = try scheduledTimeValue(
                ms: ms, kind: hasTime ? .floating : .allDay, tz: TimeZone.current.identifier
            )
            await run(.deferTo(to: to), on: ids, label: L10n.Triage.deferConfirm)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Never ask about them for lying untouched again.
    func exempt(_ ids: [EntityRef]) async {
        await run(.neverStale, on: ids, label: L10n.Triage.never)
    }

    /// Whether every one of `ids` can be exempted: the core refuses a task
    /// with a target or a deadline, which would win over it.
    func canExempt(_ ids: [EntityRef]) -> Bool {
        let named = Set(ids)
        return rows.allSatisfy { !named.contains($0.task.id) || $0.canExempt }
    }

    /// Already done, at `date`. An instant rather than a day, because the
    /// picker names a time; the core refuses one in the future or before the
    /// task was created, and that refusal is shown rather than guessed at.
    func markDone(_ ids: [EntityRef], at date: Date) async {
        let ms = Int64((date.timeIntervalSince1970 * 1000).rounded())
        await run(.alreadyDone(completedAt: .instant(at: ms)), on: ids, label: L10n.Triage.doneConfirm)
    }

    /// Already done, as of the core's clock now.
    func markDoneNow(_ ids: [EntityRef]) async {
        await markDone(ids, at: openDatePicker())
    }

    /// Drop: cancelled, with the reason when one was typed. The core trims it
    /// and treats a blank one as none.
    func drop(_ ids: [EntityRef], reason: String) async {
        await run(.drop(reason: reason.nilIfBlank), on: ids, label: L10n.Triage.dropConfirm)
    }

    /// Keep: left as it is until its lateness next changes, when it returns.
    func keep(_ ids: [EntityRef]) async {
        await run(.keep, on: ids, label: L10n.Triage.keep)
    }

    func dismissError() { errorMessage = nil }

    func dismissNote() { note = nil }

    @discardableResult
    private func run(_ action: TriageActionIn, on ids: [EntityRef], label: String) async -> Bool {
        guard !ids.isEmpty else { return false }
        note = nil
        do {
            _ = try await bridge.submitUndoable(.triage(ids: ids, action: action), label: label)
            selection.subtract(ids)
            await refresh()
            return true
        } catch {
            errorMessage = error.localizedDescription
            return false
        }
    }
}
