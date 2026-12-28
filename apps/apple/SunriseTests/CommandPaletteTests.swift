import Foundation
import Testing

@testable import Sunrise

private func draft(_ title: String) -> TaskDraftIn {
    TaskDraftIn(
        title: title, body: nil, streamId: nil, contexts: [], priority: nil, energy: nil,
        estimatedDurationS: nil, scheduledAt: nil, dueAt: nil, schedulingConstraints: [],
        assignee: nil, reminderLeadS: nil
    )
}

/// The command palette: ranking, and what it will let you run.
@MainActor
struct CommandPaletteTests {
    @Test
    func anEmptyQueryOffersEverythingInCheatSheetOrder() {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)

        #expect(model.results.count == CommandPaletteModel.catalogue.count)
        #expect(model.results.map(\.action) == CommandPaletteModel.catalogue)
    }

    /// The palette is already open, so it does not offer to open itself.
    @Test
    func thePaletteIsNotOneOfItsOwnCommands() {
        #expect(!CommandPaletteModel.catalogue.contains(.commandPalette))
    }

    /// Initials, not prefixes: people type `gti` for "Go to Inbox".
    @Test
    func initialsFindACommand() {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)
        model.query = "gti"

        #expect(model.chosen == .command(.inbox))
    }

    @Test
    func aWordFindsItsCommand() {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)
        model.query = "defer"

        #expect(model.chosen == .command(.deferTask))
    }

    @Test
    func nothingMatchesGibberish() {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)
        model.query = "zzzqqq"

        #expect(model.results.isEmpty)
        #expect(model.chosen == nil)
    }

    /// A command needing a row is shown greyed rather than hidden. The palette
    /// is also the app's answer to "what can this do", and a list that changed
    /// length with the selection would answer differently every time.
    @Test
    func rowCommandsAreShownButNotRunnableWithNothingSelected() {
        let model = CommandPaletteModel()
        model.present(hasSelection: false)
        model.query = "mark done"

        let entry = model.results.first
        #expect(entry?.action == .markDone)
        #expect(entry?.isEnabled == false)
        #expect(model.chosen == nil)
    }

    /// Keeping a task out of the Inbox needs a row that is in it.
    @Test
    func keepWithoutAStreamRunsOnlyInTheInbox() {
        let model = CommandPaletteModel()
        for (inInbox, runs) in [(false, false), (true, true)] {
            model.present(hasSelection: true, inInbox: inInbox)
            model.query = "keep without"
            #expect(model.results.first?.action == .keepWithoutStream)
            #expect(model.results.first?.isEnabled == runs)
        }
    }

    /// Every row prints its binding, which is what the spec asks the palette to
    /// do — it is how the keymap becomes discoverable without a manual.
    @Test
    func everyBoundCommandPrintsItsKey() {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)
        let bound = model.results.compactMap(\.action).filter { !Keymap.standard.chords(for: $0).isEmpty }

        #expect(!bound.isEmpty)
        for action in bound {
            #expect(!Keymap.standard.shortcutLabel(for: action).isEmpty)
        }
    }

    /// Clamped, not wrapped: an arrow that jumped from the last row to the
    /// first would move the highlight off screen on a key that means "down".
    @Test
    func theHighlightClampsAtBothEnds() {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)

        model.moveHighlight(.up)
        #expect(model.highlighted == 0)

        for _ in 0..<(model.results.count + 5) { model.moveHighlight(.down) }
        #expect(model.highlighted == model.results.count - 1)
    }

    /// Every move is followed, one that comes before the last was drawn too:
    /// a held arrow key must not leave the highlight out of sight.
    @Test
    func theListFollowsEveryMoveOfTheHighlight() async throws {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)
        let ids = model.results.map(\.id)
        var shown: [PaletteEntry.ID] = []
        let following = Task { await model.followHighlight(from: 0) { shown.append($0) } }
        defer { following.cancel() }
        func settle() async { for _ in 0..<20 { await Task.yield() } }
        await settle()
        #expect(shown.isEmpty, "nothing has moved")

        model.moveHighlight(.down)
        await Task.yield()
        model.moveHighlight(.down)
        await settle()
        #expect(shown.last == ids[2])

        // Two in one go are one scroll, to where the second ended.
        model.moveHighlight(.down)
        model.moveHighlight(.down)
        await settle()
        #expect(shown.last == ids[4])

        model.query = "in"
        await settle()
        #expect(shown.last == model.results.first?.id, "typing goes back to the top")
    }

    /// Typing re-ranks, so the highlight has to go back to the top or Return
    /// runs whatever happened to be at the old index.
    @Test
    func typingResetsTheHighlight() {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)
        model.moveHighlight(.down)
        model.moveHighlight(.down)
        #expect(model.highlighted == 2)

        model.query = "in"
        #expect(model.highlighted == 0)
    }

    /// Reopening starts empty. A palette still holding last week's query would
    /// run the wrong command on the first Return.
    @Test
    func dismissingClearsTheQuery() {
        let model = CommandPaletteModel()
        model.present(hasSelection: true)
        model.query = "defer"
        model.dismiss()

        #expect(!model.isPresented)
        #expect(model.query.isEmpty)
    }

    /// A tie goes to the shorter name, which is the one the query described
    /// more completely.
    @Test
    func aCloserNameOutranksALongerOne() throws {
        let short = try #require(PaletteMatch.score("open", against: "Open"))
        let long = try #require(PaletteMatch.score("open", against: "Open Something Else"))
        #expect(short > long)
        #expect(PaletteMatch.score("open", against: "Inbox") == nil)
    }

    // MARK: - Places and tasks

    private func model(_ query: String, places: [PaletteEntry]) -> CommandPaletteModel {
        let model = CommandPaletteModel()
        model.present(hasSelection: false)
        model.places = places
        model.query = query
        return model
    }

    /// Every screen of the app is one command away, by name.
    @Test
    func everyDestinationIsReachable() {
        let reached = CommandPaletteModel.catalogue.compactMap(\.destination)
        let screens: [Destination] = [
            .list(.todayAll), .list(.inbox), .list(.upcomingDefault), .list(.unplanned),
            .calendar, .focus, .routines, .review, .morning, .evening, .search
        ]
        for screen in screens { #expect(reached.contains(screen), "\(screen.title)") }
        for sheet in [AppAction.triage, .places, .settings, .planMyDay, .startTimeAway] {
            #expect(CommandPaletteModel.catalogue.contains(sheet))
        }
    }

    /// A stream, a context and a saved view are found by name, and choosing
    /// one goes there. A row says what it is, so a stream called "Undo" does
    /// not read as the command.
    @Test
    func aStreamAndASavedViewAreFoundByName() async throws {
        let vault = try await TestVault()
        let browse = BrowseModel(bridge: vault.bridge)
        await browse.createStream(name: "Harbour", color: nil)
        await browse.refresh()
        let stream = try #require(browse.orderableStreams.first { $0.name == "Harbour" }).id
        let places = PaletteEntry.places(streams: browse.orderableStreams, contexts: [], views: [])
        #expect(places.contains { $0.target == .screen(.list(.stream(id: stream, name: "Harbour"))) })

        let model = model("harb", places: places)
        #expect(model.chosen == .screen(.list(.stream(id: stream, name: "Harbour"))))
        #expect(model.results.first?.kind == L10n.Palette.kindStream)
        await vault.bridge.shutdown()
    }

    /// Tasks come from the core's search, in its order, under what matched by
    /// name, and an answer to a query the user has typed over is dropped.
    @Test
    func tasksFollowWhatMatchedByName() async throws {
        let vault = try await TestVault()
        let id = try await vault.bridge.submit(.createTask(draft: draft("Inbox zero"))).entity
        guard case let .task(task) = try await vault.bridge.query(.entityById(id: id)) else {
            Issue.record("no task")
            return
        }
        let model = model("inbox", places: [])
        model.found([task], for: "inb")
        #expect(!model.results.contains { $0.target == .task(id) }, "an answer to an earlier query")
        model.found([task], for: "inbox")
        #expect(model.chosen == .command(.inbox))
        #expect(model.results.last?.target == .task(id))
        await vault.bridge.shutdown()
    }
}
