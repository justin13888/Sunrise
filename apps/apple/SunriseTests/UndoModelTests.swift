import Foundation
import Testing

@testable import Sunrise

/// The order of undo steps across the command stack and planner commits,
/// without a vault.
struct UndoJournalTests {
    /// Undo takes the newest step first, whichever kind it is.
    @Test
    func undoWalksBackAcrossBothKindsInOrder() {
        var journal = UndoJournal()
        journal.recordCommand()
        journal.recordPlan(commitId: "c1", label: "move ‘Standup’ (moved 2)")
        journal.recordCommand()

        #expect(journal.planLabel == nil, "the newest step is a command")
        #expect(journal.takeUndo() == .command)
        #expect(journal.planLabel == "move ‘Standup’ (moved 2)")
        #expect(journal.takeUndo() == .plan(commitId: "c1", label: "move ‘Standup’ (moved 2)"))
        #expect(journal.takeUndo() == .command)
        #expect(journal.takeUndo() == nil)
    }

    /// Only command steps are redone; a planner commit, like any new step,
    /// clears what could have been redone.
    @Test
    func aPlannerCommitHasNoRedoAndClearsTheRedoSide() {
        var journal = UndoJournal()
        journal.recordCommand()
        _ = journal.takeUndo()
        #expect(journal.canRedo)

        journal.recordPlan(commitId: "c1", label: "move")
        #expect(!journal.canRedo, "a step undone before the commit is not replayed on top of it")

        _ = journal.takeUndo()
        #expect(!journal.canRedo, "undoing a planner commit leaves nothing to redo")
    }

    @Test
    func aRedoneCommandIsUndoableAgain() {
        var journal = UndoJournal()
        journal.recordCommand()
        _ = journal.takeUndo()
        journal.redid()
        #expect(!journal.canRedo)
        #expect(journal.takeUndo() == .command)
    }

    /// The core keeps the step of an undo it refused, so the journal does too,
    /// still in front of the older planner commit.
    @Test
    func aRefusedUndoKeepsItsPlace() {
        var journal = UndoJournal()
        journal.recordPlan(commitId: "c1", label: "move")
        journal.recordCommand()
        let step = journal.takeUndo()

        journal.undoFailed(.command)

        #expect(step == .command)
        #expect(!journal.canRedo)
        #expect(journal.undoSteps == [.plan(commitId: "c1", label: "move"), .command])
    }

    /// The journal holds as many steps as the core's stack does.
    @Test
    func theJournalIsBoundedLikeTheStack() {
        var journal = UndoJournal()
        for index in 0..<(UndoJournal.depth + 5) {
            journal.recordPlan(commitId: "c\(index)", label: "step \(index)")
        }
        #expect(journal.undoSteps.count == UndoJournal.depth)
        #expect(journal.undoSteps.first == .plan(commitId: "c5", label: "step 5"))
    }
}

/// Undo and redo, through the app's own writing paths.
@MainActor
struct UndoModelTests {
    @Test
    func undoNamesTheStepItWouldReverse() async throws {
        let vault = try await TestVault()
        let browse = BrowseModel(bridge: vault.bridge)
        let undo = UndoModel(bridge: vault.bridge)
        await undo.refresh()
        #expect(!undo.canUndo)
        #expect(undo.undoTitle == "Undo")

        await browse.createStream(name: "Travel", color: .emerald)
        let row = try #require(browse.visibleStreams.first { $0.name == "Travel" })
        var edit = StreamEdit()
        edit.name = "Trips"
        await browse.updateStream(row, edit)
        await undo.refresh()

        #expect(undo.canUndo)
        #expect(undo.undoTitle == "Undo edit “Travel”")
        await vault.bridge.shutdown()
    }

    /// A create *is* undoable, and undoing one deletes what it minted — see
    /// commit `056c34d`, which added the inverse the seam previously refused
    /// to build. No banner either way: a warning on every "New stream" would
    /// train people to ignore the one that matters.
    @Test
    func undoingACreateDeletesWhatItMinted() async throws {
        let vault = try await TestVault()
        let browse = BrowseModel(bridge: vault.bridge)
        let undo = UndoModel(bridge: vault.bridge)

        await browse.createStream(name: "Travel", color: .emerald)
        await undo.refresh()

        #expect(undo.canUndo)
        #expect(undo.undoTitle == "Undo new stream “Travel”")
        #expect(browse.undoNote == nil)

        await undo.undo()
        await browse.refresh()
        #expect(!browse.visibleStreams.contains { $0.name == "Travel" })
        await vault.bridge.shutdown()
    }

    /// Undo is a new write. This checks it reaches storage, not just the
    /// stack.
    @Test
    func undoingARenameRestoresTheOldName() async throws {
        let vault = try await TestVault()
        let browse = BrowseModel(bridge: vault.bridge)
        let undo = UndoModel(bridge: vault.bridge)
        await browse.createStream(name: "Travel", color: .emerald)
        let row = try #require(browse.visibleStreams.first { $0.name == "Travel" })
        var edit = StreamEdit()
        edit.name = "Trips"
        await browse.updateStream(row, edit)

        await undo.undo()
        await browse.refresh()

        #expect(browse.visibleStreams.contains { $0.name == "Travel" })
        #expect(undo.lastAction == "Undid edit “Travel”")
        await vault.bridge.shutdown()
    }

    @Test
    func redoPutsTheChangeBack() async throws {
        let vault = try await TestVault()
        let browse = BrowseModel(bridge: vault.bridge)
        let undo = UndoModel(bridge: vault.bridge)
        await browse.createStream(name: "Travel", color: .emerald)
        let row = try #require(browse.visibleStreams.first { $0.name == "Travel" })
        var edit = StreamEdit()
        edit.name = "Trips"
        await browse.updateStream(row, edit)
        await undo.undo()

        await undo.refresh()
        #expect(undo.canRedo)
        await undo.redo()
        await browse.refresh()

        #expect(browse.visibleStreams.contains { $0.name == "Trips" })
        await vault.bridge.shutdown()
    }

    /// A replay with nothing left to write is spent: the journal counts no
    /// step for it on the other side, and the line under it does not say it
    /// was undone or redone.
    @Test
    func aReplayWithNothingLeftToChangeSaysSoAndLeavesNoStepBehind() async throws {
        let vault = try await TestVault()
        let bridge = vault.bridge
        let undo = UndoModel(bridge: bridge)
        let task = try await SystemSurfaceFixture.task("Renew passport", in: bridge)
        var reopen = TaskEdit()
        reopen.state = .todo
        let left = L10n.Undo.leftOut(count: 1)

        _ = try await bridge.submitUndoable(.completeTask(id: task), label: "complete")
        // Past the journal, as a synced write is.
        _ = try await bridge.submit(.updateTask(id: task, edit: reopen))
        await undo.undo()
        #expect(undo.lastAction == "\(L10n.Undo.notUndone(action: "complete")). \(left)")
        #expect(undo.shortfall == undo.lastAction)
        #expect(await !bridge.journal.canRedo)

        _ = try await bridge.submitUndoable(.completeTask(id: task), label: "complete")
        await undo.undo()
        #expect(undo.lastAction == L10n.Undo.undid(action: "complete"))
        #expect(undo.shortfall == nil)
        #expect(await bridge.journal.canRedo)
        _ = try await bridge.submit(.completeTask(id: task))
        await undo.redo()
        #expect(undo.lastAction == "\(L10n.Undo.notRedone(action: "complete")). \(left)")
        #expect(await bridge.journal.undoSteps.isEmpty)
        #expect(await !bridge.journal.canRedo)
        await vault.bridge.shutdown()
    }

    /// A step the vault refuses as it stands, an edit of a place deleted
    /// since, is spent, so the one before it is the next to undo.
    @Test
    func aSupersededStepLeavesTheOlderOneNext() async throws {
        let vault = try await TestVault()
        let bridge = vault.bridge
        let undo = UndoModel(bridge: bridge)
        let first = try await SystemSurfaceFixture.task("First", in: bridge)
        let gym = try await bridge.submit(.createPlace(draft: PlaceDraftIn(
            name: "Gym", latE7: 437_000_000, lonE7: -794_000_000, radiusM: 150, addressLabel: nil
        ))).entity
        _ = try await bridge.submitUndoable(.completeTask(id: first), label: "older")
        let rename = PlaceEdit(name: "Pool")
        _ = try await bridge.submitUndoable(.updatePlace(id: gym, edit: rename), label: "newer")
        _ = try await bridge.submit(.deletePlace(id: gym))

        await undo.undo()
        #expect(undo.lastAction?.hasPrefix(L10n.Undo.notUndone(action: "newer")) == true)
        #expect(undo.undoTitle == L10n.Undo.undoNamed(action: "older"))
        await undo.undo()
        #expect(undo.lastAction == L10n.Undo.undid(action: "older"))
        await vault.bridge.shutdown()
    }

    /// A delete is undone by a restore (ADR-0065 §3), so it reaches the stack
    /// under its own name, and undoing it brings the entity back.
    @Test
    func aDeleteIsUndoneByARestore() async throws {
        let vault = try await TestVault()
        let browse = BrowseModel(bridge: vault.bridge)
        let undo = UndoModel(bridge: vault.bridge)
        await browse.createContext(name: "errands", description: nil)
        let row = try #require(browse.visibleContexts.first)

        await browse.deleteContext(row)
        await undo.refresh()

        #expect(browse.visibleContexts.isEmpty)
        #expect(undo.undoTitle == L10n.Undo.undoNamed(action: L10n.Undo.deleteContext(name: row.name)))
        #expect(browse.undoNote == nil)

        await undo.undo()
        await browse.refresh()

        #expect(undo.errorMessage == nil)
        #expect(browse.visibleContexts.map(\.id) == [row.id])
        await vault.bridge.shutdown()
    }
}

/// Saved views, against a scratch file rather than the user's real one.
@MainActor
struct SavedViewsModelTests {
    @Test
    func savingAndRecallingRoundTripsThroughTheFile() async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }

        await model.save(
            name: "errands",
            destination: .search,
            query: "passport",
            contexts: []
        )
        await model.load()

        let view = try #require(model.views.first)
        #expect(view.name == "errands")
        #expect(view.view == .search)
        #expect(view.query == "passport")
        // The summary is the store's rendering, not this client's.
        #expect(view.summary == "search · /passport")
    }

    /// Contexts are stored by name, and resolved against the vault on recall.
    @Test
    func recallingAppliesTheContextFilterByName() async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }
        var book = NameBook()
        book.contexts = ["ctx_a": "deep-work"]

        await model.save(
            name: "deep",
            destination: .list(.todayAll),
            query: "",
            contexts: ["deep-work"]
        )
        await model.load()

        let destination = model.recall(try #require(model.views.first), contexts: book)
        #expect(destination == .list(.today(contexts: ["ctx_a"])))
        #expect(model.recallNote == nil)
    }

    /// A context that no longer exists is reported, not silently applied as an
    /// invisible filter that empties the list.
    @Test
    func aVanishedContextIsReportedRatherThanSilentlyFiltering() async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }

        await model.save(
            name: "deep",
            destination: .list(.todayAll),
            query: "",
            contexts: ["deep-work"]
        )
        await model.load()

        let destination = model.recall(try #require(model.views.first), contexts: NameBook())
        #expect(destination == .list(.todayAll), "the view still opens")
        let note = try #require(model.recallNote)
        #expect(note.contains("no longer exist"), "\(note)")
    }

    @Test
    func aMalformedLineCostsThatViewAndNothingElse() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "sunrise-views-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let path = directory.appending(path: "views.toml")
        try "good = \"view=today\"\nbad = \"view=nonesuch\"\n".write(
            to: path, atomically: true, encoding: .utf8
        )

        let model = SavedViewsModel(store: SavedViews.atPath(path: path.path(percentEncoded: false)))
        await model.load()

        #expect(model.views.map(\.name) == ["good"])
        #expect(model.warnings.count == 1)
    }

    @Test
    func savingTheSameNameTwiceReplacesIt() async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }

        await model.save(name: "one", destination: .review, query: "", contexts: [])
        await model.save(name: "one", destination: .focus, query: "", contexts: [])

        #expect(model.views.count == 1)
        #expect(model.views.first?.view == .focus)

        await model.delete(try #require(model.views.first))
        #expect(model.views.isEmpty)
    }

    /// Only a search view carries its query. Saving one from Review and
    /// recalling it must not resurrect a search string nothing will use.
    @Test
    func onlyASearchViewKeepsItsQuery() async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }

        await model.save(name: "week", destination: .review, query: "passport", contexts: [])
        await model.load()

        #expect(model.views.first?.query.isEmpty == true)
    }

    /// The two daily briefs. `View::Morning` and `View::Evening` exist upstream
    /// now, so "Save this view…" on either of them has to write a view that
    /// recalls as itself — the menu item used to be greyed out here because
    /// `Destination.primary` answered `nil`.
    @Test
    func theMorningBriefSavesAndRecallsAsItself() async throws {
        try await briefRoundTrips(.morning, as: .morning)
    }

    @Test
    func theEveningBriefSavesAndRecallsAsItself() async throws {
        try await briefRoundTrips(.evening, as: .evening)
    }

    private func briefRoundTrips(
        _ destination: Destination,
        as primary: PrimaryView
    ) async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }

        await model.save(name: "brief", destination: destination, query: "", contexts: [])
        await model.load()

        let view = try #require(model.views.first)
        #expect(view.view == primary)
        #expect(model.recall(view, contexts: NameBook()) == destination)
        #expect(model.errorMessage == nil, "a brief is not a refusal any more")
    }

    /// Upcoming (#1229): any span saves as the one `.upcoming` view, because
    /// the span is device-local, and recalls as the sidebar's entry, over this
    /// device's own span.
    @Test
    func upcomingSavesAndRecallsOverTheDevicesOwnSpan() async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }

        await model.save(
            name: "soon",
            destination: .list(.upcoming(span: 30)),
            query: "ignored",
            contexts: []
        )
        await model.load()

        let view = try #require(model.views.first)
        #expect(view.view == .upcoming)
        #expect(view.query.isEmpty, "Upcoming carries no search text")
        #expect(model.recall(view, contexts: NameBook()) == .list(.upcomingDefault))
        #expect(model.errorMessage == nil)
    }

    /// `Destination.primary` is total, and the sidebar is the list that proves
    /// it: anything the user can be looking at, they can save. A view added to
    /// `Destination.fixed` without a `PrimaryView` behind it fails here rather
    /// than as a menu item that silently does nothing.
    @Test
    func everySidebarDestinationCanBeSaved() async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }

        #expect(Destination.fixed.allSatisfy { $0.primary != nil })
        for destination in Destination.fixed {
            await model.save(
                name: "v-\(destination.title)",
                destination: destination,
                query: "",
                contexts: []
            )
        }
        await model.load()

        #expect(model.views.count == Destination.fixed.count)
        #expect(model.warnings.isEmpty)
        #expect(model.errorMessage == nil)
    }

    /// Unplanned (#1416) saves as the `.unplanned` view and recalls as the
    /// sidebar's whole list.
    @Test
    func unplannedSavesAndRecallsAsTheSidebarsList() async throws {
        let (model, cleanup) = scratchStore()
        defer { cleanup() }

        await model.save(
            name: "someday",
            destination: .list(.unplanned),
            query: "ignored",
            contexts: []
        )
        await model.load()

        let view = try #require(model.views.first)
        #expect(view.view == .unplanned)
        #expect(view.query.isEmpty, "Unplanned carries no search text")
        #expect(model.recall(view, contexts: NameBook()) == .list(.unplanned))
        #expect(model.errorMessage == nil)
    }

    private func scratchStore() -> (SavedViewsModel, () -> Void) {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "sunrise-views-\(UUID().uuidString)")
        let path = directory.appending(path: "views.toml")
        let model = SavedViewsModel(
            store: SavedViews.atPath(path: path.path(percentEncoded: false))
        )
        return (model, { try? FileManager.default.removeItem(at: directory) })
    }
}
