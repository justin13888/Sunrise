import Foundation
import Testing

@testable import Sunrise

/// Time away against a real vault: what starting one groups, what ending it
/// gives back and says, and that it follows a shift this model did not write
/// (#1603, ADR-0073).
@MainActor
struct ShiftModelTests {
    private typealias Fixture = SystemSurfaceFixture

    private static let minute: Int64 = 60_000

    private func shifts(_ vault: borrowing TestVault) -> ShiftModel {
        ShiftModel(bridge: vault.bridge, defaults: Fixture.scratchDefaults().0)
    }

    private func list(_ kind: TaskListKind, _ vault: borrowing TestVault) async -> TaskListModel {
        let list = TaskListModel(bridge: vault.bridge, kind: kind, defaults: Fixture.scratchDefaults().0)
        await list.refresh()
        return list
    }

    private func form(_ name: String, keeping streams: EntityRef...) -> ShiftForm {
        var form = ShiftForm(now: Date())
        form.name = name
        form.streams = Set(streams)
        return form
    }

    private func now() -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) }

    private func due(
        _ title: String,
        in stream: EntityRef,
        atMs: Int64,
        _ vault: borrowing TestVault
    ) async throws {
        let id = try await Fixture.task(title, stream: stream, in: vault.bridge)
        var edit = TaskEdit()
        edit.setDueAt = .instant(at: Timestamp(atMs))
        _ = try await vault.bridge.submit(.updateTask(id: id, edit: edit))
    }

    // MARK: - What it groups

    /// Today keeps what the shift names and what is due, and groups the rest,
    /// the unplanned with it. Undo gives it all back in one step.
    @Test
    func todayGroupsWhatIsNotKeptAndNeverADueDeadline() async throws {
        let vault = try await TestVault()
        let (trip, work) = (
            try await Fixture.stream("Trip", in: vault.bridge),
            try await Fixture.stream("Work", in: vault.bridge)
        )
        _ = try await Fixture.task("Pack", stream: trip, scheduledAtMs: now(), in: vault.bridge)
        _ = try await Fixture.task("Slides", stream: work, scheduledAtMs: now(), in: vault.bridge)
        _ = try await Fixture.task("Someday", stream: work, in: vault.bridge)
        try await due("Tax", in: work, atMs: now() - 3 * 24 * 60 * Self.minute, vault)
        let (model, today) = (shifts(vault), await list(.todayAll, vault))
        let before = today.ordered.map(\.title)
        #expect(today.paused.isEmpty && Set(before) == ["Pack", "Slides", "Someday", "Tax"])

        #expect(await model.start(form("Tokyo", keeping: trip)) == nil)
        #expect(model.active?.name == "Tokyo")
        await today.refresh()
        #expect(today.paused.heading == L10n.TimeAway.pausedFor(name: "Tokyo"))
        #expect(today.paused.tasks.map(\.title) == ["Slides", "Someday"])
        #expect(Set(today.groups.flatMap(\.tasks).map(\.title)) == ["Pack", "Tax"])
        #expect(today.groups.contains { $0.group == .late && $0.tasks.map(\.title) == ["Tax"] })
        #expect(!today.showsUnplanned)
        #expect(Set(today.ordered.map(\.title)) == Set(before), "each is still a row of the list")

        _ = try await vault.bridge.undo()
        await model.refresh()
        await today.refresh()
        #expect(model.active == nil)
        #expect(today.ordered.map(\.title) == before)
        await vault.bridge.shutdown()
    }

    /// A stream it does not keep is one folded group; the Inbox and a search
    /// are left alone. What is captured there says where it went.
    @Test
    func aStreamIsGroupedAndTheInboxAndSearchAreNot() async throws {
        let vault = try await TestVault()
        let trip = try await Fixture.stream("Trip", in: vault.bridge)
        let work = try await Fixture.stream("Work", in: vault.bridge)
        _ = try await Fixture.task("Slides", stream: work, in: vault.bridge)
        _ = try await Fixture.task("Loose", in: vault.bridge)
        #expect(await shifts(vault).start(form("Tokyo", keeping: trip)) == nil)

        let stream = await list(.stream(id: work, name: "Work"), vault)
        #expect(stream.shown.isEmpty && !stream.showsNothing)
        #expect(stream.paused.tasks.map(\.title) == ["Slides"])
        let printed = PrintDocument.taskList(stream).sections
        #expect(printed.map(\.heading) == [L10n.Print.sectionCount(heading: stream.paused.heading, count: 1)])
        #expect(printed.first?.rows.map(\.title) == ["Slides"], "paper leaves nothing out either")
        await stream.create(TaskDraftIn(
            title: "Agenda", body: nil, streamId: nil, contexts: [], priority: nil, energy: nil,
            estimatedDurationS: nil, scheduledAt: nil, dueAt: nil, schedulingConstraints: [],
            assignee: nil, reminderLeadS: nil
        ))
        #expect(stream.captureNote == L10n.TimeAway.captureNote(
            title: "Agenda", heading: L10n.TimeAway.pausedFor(name: "Tokyo")
        ))

        for kind in [TaskListKind.inbox, .search(text: "loose")] {
            let list = await list(kind, vault)
            #expect(list.paused.isEmpty && list.shown.map(\.title) == ["Loose"], "\(kind.title)")
        }
        await vault.bridge.shutdown()
    }

    /// One that names nothing to keep sets nothing aside.
    @Test
    func keepingNothingInParticularGroupsNothing() async throws {
        let vault = try await TestVault()
        _ = try await Fixture.task("Slides", scheduledAtMs: now(), in: vault.bridge)
        let model = shifts(vault)
        #expect(await model.start(form("Holiday")) == nil)
        #expect(model.active != nil)
        #expect(await list(.todayAll, vault).paused.isEmpty)
        await vault.bridge.shutdown()
    }

    // MARK: - Ending

    /// Ending opens the summary, and undoing the end is one step.
    @Test
    func endingOpensTheSummaryAndIsUndoneInOneStep() async throws {
        let vault = try await TestVault()
        let model = shifts(vault)
        #expect(await model.start(form("Tokyo")) == nil)
        let shift = try #require(model.active)
        _ = try await Fixture.task("Idea", in: vault.bridge)
        #expect(await model.end(shift) == nil)
        #expect(model.active == nil && model.ended == nil, "ended here, so nothing offers it again")
        guard case let .summary(over)? = model.sheet else {
            Issue.record("the summary opens")
            return
        }
        #expect(over.endsAt != nil)
        let report = try #require(await model.summary(of: over))
        #expect(report.captured.map(\.title) == ["Idea"])
        #expect(report.missed.isEmpty && report.deadlines.isEmpty)

        _ = try await vault.bridge.undo()
        await model.refresh()
        #expect(model.active?.id == shift.id)
        await vault.bridge.shutdown()
    }

    /// Ended by another device, it leaves the screen and is offered as a
    /// line, with no sheet over what the user is doing, and once.
    @Test
    func oneEndedElsewhereIsOfferedOnceAndOpensNothing() async throws {
        let vault = try await TestVault()
        let model = shifts(vault)
        let made = try await vault.bridge.submit(.createShift(draft: form("Tokyo").draft))
        await model.refresh()
        #expect(model.active?.id == made.entity, "one started elsewhere shows")
        _ = try await vault.bridge.submit(.endShift(id: made.entity, at: nil))
        await model.refresh()
        #expect(model.active == nil && model.sheet == nil)
        #expect(model.ended?.name == "Tokyo")
        model.openEnded()
        #expect(model.sheet.map { if case .summary = $0 { true } else { false } } == true)
        await model.refresh()
        #expect(model.ended == nil)
        await vault.bridge.shutdown()
    }

    /// End pressed in a sheet that was open while it ended elsewhere writes
    /// nothing: a later end would stretch it over what came due since. The
    /// summary opens, of the end it really had.
    @Test
    func endingOneThatIsOverWritesNothingAndOpensItsSummary() async throws {
        let vault = try await TestVault()
        let model = shifts(vault)
        #expect(await model.start(form("Tokyo")) == nil)
        let opened = try #require(model.active)
        model.sheet = .edit(opened)
        let real = opened.startsAt + 1
        _ = try await vault.bridge.submit(.endShift(id: opened.id, at: real))
        try await Task.sleep(for: .milliseconds(20))

        #expect(await model.end(opened) == nil)
        guard case let .shifts(all) = try await vault.bridge.query(.shifts) else { return }
        #expect(all.map(\.endsAt) == [real], "the end it had is the end it has")
        guard case let .summary(over)? = model.sheet else {
            Issue.record("no summary: \(String(describing: model.sheet))")
            return
        }
        #expect(over.endsAt == real)
        #expect(model.ended == nil, "and it is not offered again")
        await vault.bridge.shutdown()
    }

    /// One that ended while the app was closed is still offered.
    @Test
    func oneThatEndedWhileClosedIsOffered() async throws {
        let vault = try await TestVault()
        let defaults = Fixture.scratchDefaults().0
        let before = ShiftModel(bridge: vault.bridge, defaults: defaults)
        #expect(await before.start(form("Tokyo")) == nil)
        _ = try await vault.bridge.submit(.endShift(id: try #require(before.active).id, at: nil))
        let after = ShiftModel(bridge: vault.bridge, defaults: defaults)
        await after.refresh()
        #expect(after.ended?.name == "Tokyo")
        after.dismissEnded()
        let later = ShiftModel(bridge: vault.bridge, defaults: defaults)
        await later.refresh()
        #expect(later.ended == nil)
        await vault.bridge.shutdown()
    }

    /// Its own end comes with nothing written, and is still seen.
    @Test
    func oneThatEndsByTheClockIsSeen() async throws {
        let vault = try await TestVault()
        let model = shifts(vault)
        var form = form("Talk")
        form.hasEnd = true
        form.ends = Date().addingTimeInterval(1.5)
        #expect(await model.start(form) == nil)
        #expect(model.active != nil && model.nextChange != nil)
        await model.followClock()
        #expect(model.active == nil && model.nextChange == nil)
        #expect(model.ended?.name == "Talk")
        await vault.bridge.shutdown()
    }

    /// Of two at once the one started last is in force, as the core decides,
    /// and the other again after it.
    @Test
    func theOneStartedLastIsInForce() async throws {
        let vault = try await TestVault()
        let model = shifts(vault)
        #expect(await model.start(form("Trip")) == nil)
        try await Task.sleep(for: .milliseconds(5))
        #expect(await model.start(form("Conference")) == nil)
        let conference = try #require(model.active)
        #expect(conference.name == "Conference")
        #expect(await model.end(conference) == nil)
        #expect(model.active?.name == "Trip")
        await vault.bridge.shutdown()
    }

    // MARK: - The form and the commands

    /// An edit writes only what changed, so it keeps what another device
    /// changed since.
    @Test
    func anEditWritesOnlyWhatChanged() async throws {
        let vault = try await TestVault()
        let model = shifts(vault)
        var form = form("Tokyo")
        form.zone = "Asia/Tokyo"
        #expect(await model.start(form) == nil)
        let opened = try #require(model.active)
        var sheet = ShiftForm(opened, now: Date())
        #expect(sheet.edit(of: opened) == nil, "nothing changed, nothing to write")
        #expect(await model.update(opened, sheet) == nil)

        var rename = ShiftEdit()
        rename.name = "Osaka"
        _ = try await vault.bridge.submit(.updateShift(id: opened.id, edit: rename))
        sheet.zone = nil
        #expect(await model.update(opened, sheet) == nil)
        #expect(model.active?.name == "Osaka" && model.active?.zone == nil)
        await vault.bridge.shutdown()
    }

    @Test
    func theFormAsksForANameAndAnEndAfterItsStart() {
        let start = Date()
        var form = ShiftForm(now: start)
        #expect(!form.canSave(startedAt: start))
        form.name = "Tokyo"
        #expect(form.canSave(startedAt: start))
        form.hasEnd = true
        #expect(form.canSave(startedAt: start), "a week from now, until it is changed")
        form.ends = start
        #expect(!form.canSave(startedAt: start))
    }

    /// Changing or ending waits for one that runs: greyed in the palette, and
    /// a key of the user's own says why.
    @Test
    func changingAndEndingWaitForOneThatRuns() async throws {
        let vault = try await TestVault()
        let model = shifts(vault)
        #expect(model.run(.endTimeAway) && model.notice == L10n.TimeAway.noneRunning)
        #expect(model.run(.startTimeAway) && model.sheet == .start)
        #expect(!model.run(.places))

        let palette = CommandPaletteModel()
        for isAway in [false, true] {
            palette.present(hasSelection: false, isAway: isAway)
            for action in [AppAction.editTimeAway, .endTimeAway] {
                #expect(palette.results.first { $0.action == action }?.isEnabled == isAway)
            }
            #expect(palette.results.first { $0.action == .startTimeAway }?.isEnabled == true)
        }
        await vault.bridge.shutdown()
    }
}
