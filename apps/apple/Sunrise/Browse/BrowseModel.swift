import Foundation

/// The Streams and Contexts sidebar, and CRUD over both.
///
/// Reads `StreamList` and `Contexts`, which already carry the counts a sidebar
/// wants — so listing never costs a follow-up query per row.
///
/// Every mutation goes through `submitUndoable`: a mis-renamed stream is
/// exactly the kind of thing someone wants back, and a deleted one is exactly
/// the kind of thing they cannot have back. The seam is what knows the
/// difference; this model only reports it.
@MainActor
@Observable
final class BrowseModel {
    private(set) var streams: [StreamListRow] = []
    private(set) var contexts: [ContextListRow] = []
    /// How many open tasks have no plan and no deadline: the count beside
    /// the sidebar's Unplanned row (`Query::Unplanned`, #1386).
    private(set) var unplannedCount = 0
    private(set) var errorMessage: String?
    /// Set when the last write could not be recorded for undo. Not an error —
    /// the write happened — so it is worded as a note, not a failure.
    private(set) var undoNote: String?
    /// Whether archived streams and contexts are shown. Archiving is not
    /// deletion: an archived context stays on every task that carries it, so
    /// there has to be a way to see one again.
    var showsArchived = false {
        didSet { Task { await refresh() } }
    }

    private let bridge: CoreBridge

    init(bridge: CoreBridge) {
        self.bridge = bridge
    }

    /// The Inbox row, which cannot be renamed, recoloured or deleted.
    ///
    /// The id comes from the seam rather than from a literal here: the
    /// alternative is comparing against a display name, which is translatable.
    static let inboxID: EntityRef = inboxStreamId()

    var visibleStreams: [StreamListRow] {
        showsArchived ? streams : streams.filter { !$0.archived }
    }

    /// The Inbox row, which the core pins to the top of every listing.
    var inboxStream: StreamListRow? {
        visibleStreams.first { $0.id == Self.inboxID }
    }

    /// The streams below it, in the order the vault holds them.
    ///
    /// Split out from ``visibleStreams`` because these are the rows a drag may
    /// rearrange and the Inbox is not one of them: it is synthetic, there is
    /// no Stream entity to write a `sort_order` to, and it carries the "no
    /// position" sentinel rather than a key. Letting it into a reorder would
    /// produce a command the core rejects.
    var orderableStreams: [StreamListRow] {
        visibleStreams.filter { $0.id != Self.inboxID }
    }

    var visibleContexts: [ContextListRow] {
        showsArchived ? contexts : contexts.filter { !$0.archived }
    }

    func refresh() async {
        do {
            if case let .streams(rows) = try await bridge.query(.streamList) {
                streams = rows
            }
            if case let .contexts(rows) = try await bridge.query(.contexts) {
                contexts = rows
            }
            // The count alone: a limit of zero lists no task.
            if case let .unplanned(report) = try await bridge.query(.unplanned(limit: 0, contexts: [])) {
                unplannedCount = Int(report.total)
            }
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Follow the change stream for as long as the sidebar is on screen.
    ///
    /// Re-queries on every batch, complete or not. After a lag the ids are not
    /// the whole story, and a sidebar that patched only the rows it was told
    /// about would show the wrong open-task counts until something else
    /// happened to change.
    func follow() async {
        for await batch in await bridge.changes() {
            guard !batch.isClosed else { return }
            await refresh()
        }
    }

    // MARK: - Streams

    func createStream(
        name: String,
        color: StreamColor?,
        cadence: StreamReviewCadence? = nil
    ) async {
        let draft = StreamDraftIn(
            name: name.trimmed,
            description: nil,
            color: color,
            parentId: nil,
            reviewCadence: cadence,
            reminderLeadS: nil
        )
        await run(.createStream(draft: draft), label: L10n.Undo.newStream(name: name.trimmed))
    }

    /// The whole stream behind a sidebar row.
    ///
    /// `StreamListRow` carries only what a sidebar shows, which is the right
    /// shape for a list of N and the wrong one for an editor: a form that
    /// submitted a field it never read would silently overwrite it. The editor
    /// pays one query rather than guessing.
    func stream(_ id: EntityRef) async -> StreamItem? {
        guard case let .stream(item)? = try? await bridge.query(.entityById(id: id)) else {
            return nil
        }
        return item
    }

    func updateStream(_ row: StreamListRow, _ edit: StreamEdit) async {
        await run(.updateStream(id: row.id, edit: edit), label: L10n.Undo.editStream(name: row.name))
    }

    func setStreamArchived(_ row: StreamListRow, _ archived: Bool) async {
        var edit = StreamEdit()
        edit.archived = archived
        await run(
            .updateStream(id: row.id, edit: edit),
            label: archived
                ? L10n.Undo.archiveStream(name: row.name)
                : L10n.Undo.unarchiveStream(name: row.name)
        )
    }

    func setStreamPaused(_ row: StreamListRow, _ paused: Bool) async {
        var edit = StreamEdit()
        edit.paused = paused
        await run(
            .updateStream(id: row.id, edit: edit),
            label: paused
                ? L10n.Undo.pauseStream(name: row.name)
                : L10n.Undo.resumeStream(name: row.name)
        )
    }

    /// Delete a stream, and move everything in it to `into`, or to no stream.
    func deleteStream(_ row: StreamListRow, into: EntityRef? = nil) async {
        let command: CoreCommand = if let into {
            .deleteStreamInto(id: row.id, into: into)
        } else {
            .deleteStream(id: row.id)
        }
        await run(command, label: L10n.Undo.deleteStream(name: row.name))
    }

    /// The streams what `row` holds can go to: the live ones, in the sidebar's
    /// order. The Inbox is not one; "no stream" is its own answer.
    func destinations(besides row: StreamListRow) -> [StreamListRow] {
        streams.filter { $0.id != row.id && $0.id != Self.inboxID && !$0.archived }
    }

    /// **Reorder the sidebar.** Drag a stream, and it moves everywhere.
    ///
    /// The order lives on the Stream as `sort_order`, so this is an ordinary
    /// stream edit: it goes out as an op, it syncs, and it is undoable like a
    /// rename. It is not a device preference, and neither is a task list's
    /// order: ``ListOrder`` is the same path for tasks, through `MoveTasks`.
    ///
    /// Two devices that reorder the same list while apart do not merge:
    /// `sort_order` is one field on an entity-level LWW row (ADR-0014), so one
    /// device's arrangement wins whole. `docs/02-domain/streams.md` §Merge
    /// mapping says so, and nothing here softens it.
    ///
    /// Returns whether anything was written, so a drop that changed nothing —
    /// or that was calculated against a list the sync stream has since moved —
    /// costs no command and no undo entry.
    @discardableResult
    func moveStreams(from source: IndexSet, to destination: Int) async -> Bool {
        let moves = StreamOrder.moves(moving: source, to: destination, in: orderableStreams)
        guard !moves.isEmpty else { return false }
        for move in moves {
            var edit = StreamEdit()
            edit.sortOrder = move.key
            await run(.updateStream(id: move.id, edit: edit), label: L10n.Undo.reorderStreams)
        }
        return true
    }

    // MARK: - Contexts

    func createContext(name: String, description: String?) async {
        let draft = ContextDraftIn(name: name.trimmed, description: description?.nilIfBlank)
        await run(.createContext(draft: draft), label: L10n.Undo.newContext(name: name.trimmed))
    }

    func updateContext(_ row: ContextListRow, _ edit: ContextEdit) async {
        await run(.updateContext(id: row.id, edit: edit), label: L10n.Undo.editContext(name: row.name))
    }

    func setContextArchived(_ row: ContextListRow, _ archived: Bool) async {
        var edit = ContextEdit()
        edit.archived = archived
        await run(
            .updateContext(id: row.id, edit: edit),
            label: archived
                ? L10n.Undo.archiveContext(name: row.name)
                : L10n.Undo.unarchiveContext(name: row.name)
        )
    }

    /// Delete a context. The core removes it from every task carrying it in
    /// the same transaction, which is why this is a heavier action than
    /// archiving and is offered behind a confirmation.
    func deleteContext(_ row: ContextListRow) async {
        await run(.deleteContext(id: row.id), label: L10n.Undo.deleteContext(name: row.name))
    }

    // MARK: - Writing

    func dismissUndoNote() { undoNote = nil }

    // MARK: - Dropping tasks onto the sidebar

    /// **Task → Stream**: re-file dragged tasks into a stream.
    ///
    /// `docs/07-clients/interaction-patterns.md` §Promote gives this gesture
    /// by name — "drag onto a Stream" — beside the `m` key that already did
    /// it. Same command as the `M` sheet, so a drag and a keystroke cannot
    /// mean two different things.
    ///
    /// The Inbox is a stream like any other here: dragging a task back into it
    /// is how somebody un-files something they filed by mistake.
    ///
    /// Returns whether anything was written, so the drop target can decline a
    /// payload that carried no tasks rather than swallowing it.
    @discardableResult
    func fileTasks(_ items: [String], intoStream stream: EntityRef) async -> Bool {
        let ids = DropPayload.taskIDs(items)
        guard !ids.isEmpty else { return false }
        for id in ids {
            await run(.promoteToStream(id: id, stream: stream), label: L10n.Undo.moveToStream)
        }
        return true
    }

    /// **Task → Context**: add a context to dragged tasks.
    ///
    /// A context is a set membership rather than a home — a task has one
    /// stream and any number of contexts — so this *adds* rather than
    /// replaces. `TaskEdit.contexts` overwrites the whole set, which is why
    /// each task's current set is read first: writing only the dropped context
    /// would silently strip every other one the task carried.
    ///
    /// A task that already carries the context is left alone rather than
    /// rewritten, so a stray drop costs nothing and puts nothing on the undo
    /// stack.
    @discardableResult
    func fileTasks(_ items: [String], intoContext context: EntityRef) async -> Bool {
        let ids = DropPayload.taskIDs(items)
        guard !ids.isEmpty else { return false }
        var wrote = false
        for id in ids {
            guard let existing = await contexts(of: id), !existing.contains(context) else { continue }
            var edit = TaskEdit()
            edit.contexts = existing + [context]
            await run(.updateTask(id: id, edit: edit), label: L10n.Undo.addContext)
            wrote = true
        }
        return wrote
    }

    /// The contexts a task carries right now, or `nil` when it could not be
    /// read — a task deleted between the drag starting and the drop landing.
    private func contexts(of task: EntityRef) async -> [EntityRef]? {
        guard case let .task(item)? = try? await bridge.query(.entityById(id: task)) else {
            return nil
        }
        return item.contexts
    }

    private func run(_ command: CoreCommand, label: String) async {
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
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

extension String {
    /// `nil` for a string that is only whitespace, so an empty field clears a
    /// value rather than storing a blank one.
    var nilIfBlank: String? { trimmed.isEmpty ? nil : trimmed }
}
