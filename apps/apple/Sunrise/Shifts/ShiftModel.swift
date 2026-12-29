import Foundation

/// The context shift in force, which the screens call "time away"
/// (ADR-0073): what starts one, changes it, ends it and says what happened
/// meanwhile.
///
/// Which shift is in force, what it sets aside and what the summary holds are
/// the core's. This re-reads them at every change, so a shift another device
/// started or ended shows here once it has synced, and at the next moment one
/// starts or ends by the clock, which no change announces.
@MainActor
@Observable
final class ShiftModel {
    /// The one in force, if any.
    private(set) var active: ShiftItem?
    /// One that was in force here and ended without being ended here: by
    /// itself, or on another device. Offered as a line with a button, never
    /// opened over what the user is doing.
    private(set) var ended: ShiftItem?
    /// The next moment another can be in force with nothing written.
    private(set) var nextChange: Timestamp?
    /// What a command had to say, for a line above the screen.
    private(set) var notice: String?
    /// The sheet that is up.
    var sheet: ShiftSheet?

    let bridge: CoreBridge
    private let defaults: UserDefaults
    /// The ends whose summary was seen here or waved away.
    private var settled: Set<String> = []

    /// Which shift this device last saw in force, so that one that ended while
    /// the app was closed is still offered.
    static let lastSeenKey = "shifts.last-seen"

    init(bridge: CoreBridge, defaults: UserDefaults = .standard) {
        self.bridge = bridge
        self.defaults = defaults
    }

    func refresh() async {
        guard case let .shifts(shifts)? = try? await bridge.query(.shifts),
              case let .activeShift(now)? = try? await bridge.query(.activeShift)
        else { return }
        let nowMs = await bridge.nowMs()
        active = now
        nextChange = try? nextShiftChange(shifts: shifts, nowMs: nowMs)
        let seen = [ended?.id, defaults.string(forKey: Self.lastSeenKey)].compactMap(\.self)
        ended = shifts.first { shift in
            guard let end = shift.endsAt, seen.contains(shift.id), shift.id != now?.id else { return false }
            return UInt64(max(0, end)) <= nowMs && !settled.contains(Self.end(end, of: shift))
        }
        if let last = now?.id ?? ended?.id {
            defaults.set(last, forKey: Self.lastSeenKey)
        } else {
            defaults.removeObject(forKey: Self.lastSeenKey)
        }
    }

    func follow() async {
        await refresh()
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    /// Re-read each time a shift starts or ends by the clock.
    func followClock() async {
        while let next = nextChange, !Task.isCancelled {
            let wait = max(0, Int64(next) - Int64(clamping: await bridge.nowMs()))
            guard (try? await Task.sleep(for: .milliseconds(wait + 50))) != nil else { return }
            await refresh()
        }
    }

    // MARK: - Writing

    /// Start one now. Returns why it was refused, or `nil` once it is made.
    func start(_ form: ShiftForm) async -> String? {
        await write(.createShift(draft: form.draft), label: L10n.TimeAway.undoStart(name: form.name.trimmed))
    }

    /// Write what `form` changed of `shift`, and nothing when that is nothing.
    func update(_ shift: ShiftItem, _ form: ShiftForm) async -> String? {
        guard let edit = form.edit(of: shift) else { return nil }
        return await write(
            .updateShift(id: shift.id, edit: edit), label: L10n.TimeAway.undoEdit(name: shift.name)
        )
    }

    /// End `shift` now, and open the summary of it.
    ///
    /// One that is over already, by itself or on another device while its
    /// sheet was up, keeps the end it has: a later one would stretch it over
    /// what came due since. Its summary opens all the same.
    func end(_ shift: ShiftItem) async -> String? {
        let end = Timestamp(clamping: await bridge.nowMs())
        if case let .shifts(shifts)? = try? await bridge.query(.shifts),
           let now = shifts.first(where: { $0.id == shift.id }), let over = now.endsAt, over <= end {
            settled.insert(Self.end(over, of: now))
            await refresh()
            sheet = .summary(now)
            return nil
        }
        settled.insert(Self.end(end, of: shift))
        let refusal = await write(
            .endShift(id: shift.id, at: end), label: L10n.TimeAway.undoEnd(name: shift.name)
        )
        guard refusal == nil else { return refusal }
        var over = shift
        over.endsAt = end
        sheet = .summary(over)
        return nil
    }

    private func write(_ command: CoreCommand, label: String) async -> String? {
        do {
            _ = try await bridge.submitUndoable(command, label: label)
        } catch {
            return RoutineModel.refusal(error, devices: await RoutineModel.devices(of: bridge))
        }
        await refresh()
        return nil
    }

    /// One end of one shift: ended again after an undo, it is another.
    private static func end(_ end: Timestamp, of shift: ShiftItem) -> String { "\(shift.id)/\(end)" }

    // MARK: - Commands

    /// Run `action`, or return `false` for one that is not about time away.
    func run(_ action: AppAction) -> Bool {
        switch action {
        case .startTimeAway: sheet = .start
        case .editTimeAway:
            guard let active else { return refuse() }
            sheet = .edit(active)
        case .endTimeAway:
            guard let active else { return refuse() }
            Task { if let refusal = await end(active) { notice = refusal } }
        default: return false
        }
        return true
    }

    private func refuse() -> Bool {
        notice = L10n.TimeAway.noneRunning
        return true
    }

    func dismissNotice() { notice = nil }

    // MARK: - The one that ended elsewhere

    func openEnded() {
        guard let ended else { return }
        dismissEnded()
        sheet = .summary(ended)
    }

    func dismissEnded() {
        if let ended, let end = ended.endsAt { settled.insert(Self.end(end, of: ended)) }
        ended = nil
        if active == nil { defaults.removeObject(forKey: Self.lastSeenKey) }
    }

    /// What happened during `shift`, or `nil` when it cannot be read.
    func summary(of shift: ShiftItem) async -> AwayReport? {
        guard case let .awaySummary(summary)? = try? await bridge.query(.awaySummary(id: shift.id)),
              case let .routines(routines)? = try? await bridge.query(.routines)
        else { return nil }
        let titles = Dictionary(routines.map { ($0.id, $0.template.title) }) { first, _ in first }
        return AwayReport(
            missed: summary.missed.compactMap { missed in
                titles[missed.routine].map { AwayReport.Missed(title: $0, at: missed.at, key: missed.key) }
            },
            deadlines: await tasks(summary.deadlinesPassed),
            captured: await tasks(summary.captured)
        )
    }

    private func tasks(_ ids: [EntityRef]) async -> [TaskItem] {
        var tasks: [TaskItem] = []
        for id in ids {
            if case let .task(task)? = try? await bridge.query(.entityById(id: id)) { tasks.append(task) }
        }
        return tasks
    }
}

/// The sheets about time away. One at a time and in one place: ending from the
/// editor turns it into the summary.
enum ShiftSheet: Identifiable, Equatable {
    case start
    case edit(ShiftItem)
    case summary(ShiftItem)

    /// The same for all: one sheet whose content changes.
    var id: Int { 0 }
}

/// "While you were away", with the names a reader needs.
struct AwayReport: Equatable {
    struct Missed: Equatable, Identifiable {
        let title: String
        let at: Timestamp
        let key: String
        var id: String { "\(title)/\(key)" }
    }

    var missed: [Missed] = []
    var deadlines: [TaskItem] = []
    var captured: [TaskItem] = []

    var isEmpty: Bool { missed.isEmpty && deadlines.isEmpty && captured.isEmpty }
}

/// What the sheet that starts or changes one holds.
struct ShiftForm: Equatable {
    var name = ""
    var hasEnd = false
    var ends = Date()
    /// The time zone of the destination; `nil` for no change.
    var zone: String?
    /// A note of where, which nothing follows.
    var place: EntityRef?
    var streams: Set<EntityRef> = []
    var contexts: Set<EntityRef> = []

    /// A new one, whose end, once asked for, is a week from `now`.
    init(now: Date) {
        ends = Calendar.current.date(byAdding: .day, value: 7, to: now) ?? now
    }

    init(_ shift: ShiftItem, now: Date) {
        self.init(now: now)
        name = shift.name
        if let end = shift.endsAt {
            hasEnd = true
            ends = Self.date(end)
        }
        zone = shift.zone
        place = shift.place
        streams = Set(shift.primaryStreams)
        contexts = Set(shift.primaryContexts)
    }

    /// Whether the core would take it, started at `start`.
    func canSave(startedAt start: Date) -> Bool {
        !name.trimmed.isEmpty && (!hasEnd || ends > start)
    }

    var keepsSome: Bool { !streams.isEmpty || !contexts.isEmpty }

    var draft: ShiftDraftIn {
        ShiftDraftIn(
            name: name.trimmed, endsAt: end, zone: zone, place: place,
            primaryStreams: streams.sorted(), primaryContexts: contexts.sorted()
        )
    }

    /// Only what differs from the shift the sheet opened on, so a rename made
    /// on another device meanwhile stays. `nil` when nothing does.
    func edit(of shift: ShiftItem) -> ShiftEdit? {
        let opened = ShiftForm(shift, now: ends)
        var edit = ShiftEdit()
        if name.trimmed != shift.name { edit.name = name.trimmed }
        if hasEnd != opened.hasEnd || (hasEnd && ends != opened.ends) {
            edit.endsAt = end
            edit.clearEndsAt = end == nil
        }
        if zone != shift.zone {
            edit.zone = zone
            edit.clearZone = zone == nil
        }
        if place != shift.place {
            edit.place = place
            edit.clearPlace = place == nil
        }
        if streams != opened.streams { edit.primaryStreams = streams.sorted() }
        if contexts != opened.contexts { edit.primaryContexts = contexts.sorted() }
        return edit == ShiftEdit() ? nil : edit
    }

    private var end: Timestamp? {
        hasEnd ? Timestamp(ends.timeIntervalSince1970 * 1000) : nil
    }

    static func date(_ at: Timestamp) -> Date { Date(timeIntervalSince1970: Double(at) / 1000) }
}
