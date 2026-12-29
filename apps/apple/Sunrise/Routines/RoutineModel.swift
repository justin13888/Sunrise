import Foundation

/// The routines list, and everything that can be done to one.
///
/// `Query::Routines` returns whole routines with their next occurrence and the
/// skipped ones ahead. The cadence prose is asked for per row; nothing is
/// worded or computed here.
@MainActor
@Observable
final class RoutineModel {
    private(set) var routines: [RoutineItem] = []
    /// The occurrences the catch-up policy has let go of: open tasks that
    /// every other list leaves out (`Query::LapsedOccurrences`).
    private(set) var lapsed: [TaskItem] = []
    private(set) var nowMs: UInt64 = 0
    private(set) var names = NameBook()
    private(set) var errorMessage: String?
    private(set) var undoNote: String?
    /// Archived routines are hidden by default; archiving is not deletion.
    var showsArchived = false

    /// The bridge, for the list of places a routine editor offers.
    let bridge: CoreBridge

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    var visible: [RoutineItem] {
        showsArchived ? routines : routines.filter { !$0.archived }
    }

    func refresh() async {
        nowMs = await bridge.nowMs()
        names = await NameBook.load(from: bridge)
        do {
            if case let .routines(rows) = try await bridge.query(.routines) {
                routines = rows
            }
            if case let .tasks(tasks) = try await bridge.query(.lapsedOccurrences(nowMs: nowMs)) {
                lapsed = tasks
            }
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func follow() async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    /// The cadence, in the domain's words — the inverse of the phrase the user
    /// typed to create it.
    func cadence(of routine: RoutineItem) -> String {
        recurrenceSummary(rule: routine.rrule)
    }

    /// When this routine next fires, as a relative day.
    ///
    /// Both halves come from the seam: the occurrence with the routine, and the
    /// wording from `relative_day`.
    func nextLabel(for routine: RoutineItem) -> DayLabel? {
        routine.next.map { day(of: .instant(at: $0.at)) }
    }

    /// The day a lapsed occurrence was for.
    func lapsedLabel(for task: TaskItem) -> DayLabel? {
        task.scheduledAt.map { day(of: $0) }
    }

    private func day(of time: TimeValue) -> DayLabel {
        DayLabel(relativeDay(at: time, nowMs: nowMs, tz: TimeZone.current.identifier))
    }

    // MARK: - Writing

    @discardableResult
    func create(_ draft: RoutineDraftIn) async -> Bool {
        await run(.createRoutine(draft: draft), label: L10n.Routines.undoNew(title: draft.template.title))
    }

    @discardableResult
    func update(_ routine: RoutineItem, _ edit: RoutineEdit) async -> Bool {
        await run(
            .updateRoutine(id: routine.id, edit: edit),
            label: L10n.Routines.undoEdit(title: routine.template.title)
        )
    }

    func setPaused(_ routine: RoutineItem, _ paused: Bool) async {
        var edit = RoutineEdit()
        edit.paused = paused
        await run(
            .updateRoutine(id: routine.id, edit: edit),
            label: paused
                ? L10n.Routines.undoPause(title: routine.template.title)
                : L10n.Routines.undoResume(title: routine.template.title)
        )
    }

    func setArchived(_ routine: RoutineItem, _ archived: Bool) async {
        var edit = RoutineEdit()
        edit.archived = archived
        await run(
            .updateRoutine(id: routine.id, edit: edit),
            label: archived
                ? L10n.Routines.undoArchive(title: routine.template.title)
                : L10n.Routines.undoUnarchive(title: routine.template.title)
        )
    }

    func delete(_ routine: RoutineItem) async {
        await run(
            .deleteRoutine(id: routine.id),
            label: L10n.Routines.undoDelete(title: routine.template.title)
        )
    }

    /// Skip the next occurrence, by the key the core gave it.
    func skipNext(_ routine: RoutineItem) async {
        guard let next = routine.next else { return }
        await run(
            .skipRoutineOccurrence(id: routine.id, occurrenceKey: next.key),
            label: L10n.Routines.undoSkip(
                occurrence: Self.moment(next.at, of: routine),
                title: routine.template.title
            )
        )
    }

    /// The occurrences ahead that an un-skip gives back. One a context shift
    /// skips is not among them: it comes back when the shift ends.
    func givesBack(_ routine: RoutineItem) -> [SkippedRoutineOccurrence] {
        routine.skipped.filter { !$0.byShift }
    }

    /// Give back an occurrence that was skipped.
    func unskip(_ occurrence: SkippedRoutineOccurrence, of routine: RoutineItem) async {
        await run(
            .unskipRoutineOccurrence(id: routine.id, occurrenceKey: occurrence.key),
            label: L10n.Routines.undoUnskip(
                occurrence: Self.moment(occurrence.at, of: routine),
                title: routine.template.title
            )
        )
    }

    /// An occurrence's date and time, for the reader; the date alone of a
    /// routine with no time of day.
    static func moment(_ at: Timestamp, of routine: RoutineItem) -> String {
        var allDay = false
        if case .allDay = routine.startsAtTime { allDay = true }
        return Date(timeIntervalSince1970: Double(at) / 1000)
            .formatted(date: .abbreviated, time: allDay ? .omitted : .shortened)
    }

    // MARK: - One occurrence

    /// The next occurrence's task, which an edit of that occurrence alone is an
    /// edit of; `nil` when it is too far ahead to have been made.
    func nextTask(of routine: RoutineItem) async -> TaskItem? {
        guard let next = routine.next,
              case let .task(task)? = try? await bridge.query(.entityById(id: next.task)),
              !task.deleted
        else { return nil }
        return task
    }

    /// What opening a routine to edit leads to.
    enum EditTarget: Equatable {
        /// Its next occurrence can be edited alone: ask which of the two.
        case ask(next: TaskItem)
        /// There is only the routine.
        case routine
    }

    func whatToEdit(of routine: RoutineItem) async -> EditTarget {
        await nextTask(of: routine).map { .ask(next: $0) } ?? .routine
    }

    /// Write an editor's changes to one occurrence; `false`, with
    /// ``errorMessage``, if refused.
    func apply(_ edit: TaskEdit, to task: TaskItem) async -> Bool {
        await run(.updateTask(id: task.id, edit: edit), label: L10n.Routines.undoEdit(title: task.title))
    }

    func delete(_ task: TaskItem) async {
        await run(.deleteTask(id: task.id), label: L10n.Routines.undoDelete(title: task.title))
    }

    // MARK: - Lapsed occurrences

    /// It was done after all.
    func complete(_ task: TaskItem) async {
        await run(.completeTask(id: task.id), label: L10n.Routines.undoDone(title: task.title))
    }

    /// Cancel lapsed occurrences, all of them in one undo step.
    func drop(_ tasks: [TaskItem]) async {
        guard let first = tasks.first else { return }
        await run(
            .triage(ids: tasks.map(\.id), action: .drop(reason: nil)),
            label: tasks.count == 1
                ? L10n.Routines.undoDrop(title: first.title)
                : L10n.Routines.undoDropLapsed(count: tasks.count)
        )
    }

    /// Materialize every live routine against the core's clock — the same
    /// thing the periodic timer does, on demand.
    func materializeNow() async {
        let now = await bridge.nowMs()
        await run(.materializeRoutines(nowMs: now), label: L10n.Routines.undoMaterialize)
    }

    func dismissUndoNote() { undoNote = nil }

    /// Why the last write was refused, for the sheet that asked for it to show
    /// in place of the list behind it.
    func takeError() -> String? {
        defer { errorMessage = nil }
        return errorMessage
    }

    @discardableResult
    private func run(_ command: CoreCommand, label: String) async -> Bool {
        do {
            let outcome = try await bridge.submitUndoable(command, label: label)
            // Only a *delete* is worth saying out loud. A create has no
            // inverse either — undoing one would mean deleting it, which the
            // core cannot reverse — but there is nothing to warn about, and a
            // banner on every "New stream" would train people to ignore the
            // one that matters. For those, a greyed-out Undo menu is the
            // honest signal: it offers nothing, and claims nothing.
            undoNote = outcome.notUndoable == .deleted
                ? undoRefusalExplanation(refusal: .deleted)
                : nil
            await refresh()
            return true
        } catch {
            errorMessage = Self.refusal(error, devices: await Self.devices(of: bridge))
            return false
        }
    }

    /// The account's devices, as their ids and names.
    static func devices(of bridge: CoreBridge) async -> [String: String] {
        guard case let .devices(rows)? = try? await bridge.query(.deviceList) else { return [:] }
        return Dictionary(rows.map { ($0.deviceId, $0.nickname) }) { first, _ in first }
    }

    /// What to say of a refused write. One that needs other devices to update
    /// Sunrise first names them; a device with no name is only counted.
    static func refusal(_ error: Error, devices: [String: String]) -> String {
        guard case let .FeatureUnsupportedByDevices(message)? = error as? BindingError,
              let refusal = featureRefusal(message: message)
        else { return error.localizedDescription }
        var names = refusal.devices.compactMap { devices[$0]?.trimmed }.filter { !$0.isEmpty }.sorted()
        let unnamed = refusal.devices.count - names.count
        if unnamed > 0 { names.append(L10n.RoutineEditor.unnamedDevices(count: unnamed)) }
        return L10n.RoutineEditor.updateDevices(
            count: refusal.devices.count, names: names.formatted(.list(type: .and))
        )
    }
}

/// A recurrence phrase being typed, and what the shared parser made of it.
///
/// The parser is `sunrise_domain::parse_recurrence`, reached through the seam.
/// Nothing here reads the words: this type only holds what was typed, the rule
/// it produced, and the message when it produced none.
@MainActor
@Observable
final class RecurrenceField {
    var text: String {
        didSet { reparse() }
    }

    private(set) var rule: Recurrence?
    /// Why the phrase could not be read, in the domain's words. Present only
    /// for a non-empty phrase: an empty field is not yet an error.
    private(set) var problem: String?

    /// The rule an existing routine already holds, and the text it was
    /// described back as. While the field still reads that text, the rule is
    /// the held one rather than a reparse: a rule a newer client wrote with a
    /// value this build does not know describes back as "unrecognised
    /// schedule (…)", which `parse_recurrence` refuses, and an edit to any
    /// other field must neither be blocked by that nor replace the rule.
    private let held: (text: String, rule: Recurrence)?

    init(text: String = "every day") { // i18n-exempt: grammar the core parses
        self.held = nil
        self.text = text
        reparse()
    }

    /// A field for editing a routine: starts from its rule described back,
    /// and keeps that rule until the text is changed.
    init(held rule: Recurrence) {
        let text = recurrenceSummary(rule: rule)
        self.held = (text, rule)
        self.text = text
        reparse()
    }

    /// The rule described back, which is how the field says what it
    /// understood. `every mon, wed` reads back as `every week on Mo, We`.
    var summary: String? {
        rule.map { recurrenceSummary(rule: $0) }
    }

    var isValid: Bool { rule != nil }

    private func reparse() {
        guard !text.trimmed.isEmpty else {
            rule = nil
            problem = nil
            return
        }
        if let held, text == held.text {
            rule = held.rule
            problem = nil
            return
        }
        do {
            rule = try parseRecurrence(text: text)
            problem = nil
        } catch let error as BindingError {
            rule = nil
            // The seam carries the phrase and the domain's own reason. Neither
            // is reworded here — "every blue moon" is refused by the same
            // sentence in the app and in `sunrise-cli`.
            problem = error.localizedDescription
        } catch {
            rule = nil
            problem = error.localizedDescription
        }
    }
}
