import SwiftUI

/// The sidebar: the primary views, then the vault's own streams and contexts.
///
/// Streams and contexts are data, not navigation, so they are read from the
/// core and kept current by the change stream rather than enumerated in code.
struct BrowseSidebar: View {
    let model: BrowseModel
    @Binding var selection: Destination?

    @State private var editingStream: StreamListRow?
    @State private var editingContext: ContextListRow?
    @State private var newStream = false
    @State private var newContext = false
    @State private var confirmingStreamDelete: StreamListRow?
    @State private var confirmingContextDelete: ContextListRow?
    /// Which row a drag is currently over. `interaction-patterns.md`
    /// §Drag-and-drop UX tokens asks for a visible drop target, and a sidebar
    /// row that highlighted nothing would be a target you have to guess at.
    @State private var isTargeted: EntityRef?

    var body: some View {
        List(selection: $selection) {
            Section {
                ForEach(Destination.fixed) { destination in
                    Label(destination.title, systemImage: destination.symbol)
                        // Unplanned carries its count, as a stream row
                        // carries its open tasks; zero draws nothing.
                        .badge(destination == .list(.unplanned) ? model.unplannedCount : 0)
                        .tag(destination)
                        .accessibilityIdentifier("sidebar.\(destination.title.lowercased())")
                        .selectableOnTouch(destination, selection: $selection)
                }
            }

            Section {
                // The Inbox sits outside the `ForEach` because it is outside
                // the *order*: it is synthetic, the core pins it to the top,
                // and `.onMove` below must not be able to pick it up or drop
                // anything above it.
                if let inbox = model.inboxStream { streamRow(inbox) }
                ForEach(model.orderableStreams, id: \.id) { streamRow($0) }
                    // **Reorder.** `interaction-patterns.md` §Reorder asks for
                    // drag-within-a-list, and for streams the answer is a
                    // vault fact: this writes `Stream.sort_order` through the
                    // core, so the arrangement syncs. Task lists do the same
                    // through `MoveTasks` — see `ListOrder`.
                    .onMove { source, destination in
                        Task { await model.moveStreams(from: source, to: destination) }
                    }
            } header: {
                header(L10n.Browse.streamsHeader)
            }

            Section {
                ForEach(model.visibleContexts, id: \.id) { contextRow($0) }
            } header: {
                header(L10n.Browse.contextsHeader)
            }
        }
        .navigationSplitViewColumnWidth(min: 190, ideal: 220, max: 300)
        // The add controls, placed where each platform puts them — and out of
        // the section headers they used to live in on both, because a header
        // cannot hold a control that accessibility can see. See `header(_:)`.
        //
        // On the Mac this is a bottom bar under the sidebar, which is where
        // Mail, Reminders and Finder's tags all keep their `+`. On iPhone that
        // space belongs to the tab bar — a bar of its own there overlaps both
        // the tab bar and the last rows of the list — so the same two actions
        // become a toolbar menu, which is where iOS puts them.
        //
        // Only the iOS half of this is proved in CI. `SidebarAddButtonTests`
        // runs on the simulator on every `mise run ios-app`; the macOS suite is
        // `skipped: true` in the `Sunrise` scheme, because a macOS XCUITest
        // needs two one-time grants to the machine — developer mode, and an
        // automation grant keyed to the app bundle's path — that a CI runner
        // cannot give. See `macos-uitest` in `mise.toml`.
        //
        // The gap is narrower than it sounds. The two branches differ in
        // placement only, and what the simulator proves — both actions in the
        // accessibility tree under their own names, and not merely under their
        // identifiers — is the claim that was broken. The Mac's bottom bar is
        // covered for layout by `mise run apple-shots` on a developer machine,
        // which is where those grants live.
        //
        // A cheaper macOS test hosting this view in an `NSHostingView` would
        // not close the gap: that materialises a different accessibility tree
        // from the windowed app the bug lived in, and would have been green
        // against the original defect.
        #if os(macOS)
        .safeAreaInset(edge: .bottom) {
            HStack(spacing: 4) {
                addButton(L10n.Browse.newStream, systemImage: "plus",
                          identifier: "sidebar.stream.new") { newStream = true }
                    .disabledUnlessEditable(.stream)
                addButton(L10n.Browse.newContext, systemImage: "at",
                          identifier: "sidebar.context.new") { newContext = true }
                    .disabledUnlessEditable(.context)
                Spacer()
            }
            .buttonStyle(.borderless)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
        }
        #else
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu(L10n.Action.add, systemImage: "plus") {
                    Button(L10n.Browse.newStream, systemImage: "plus") { newStream = true }
                        .accessibilityIdentifier("sidebar.stream.new")
                        .disabledUnlessEditable(.stream)
                    Button(L10n.Browse.newContext, systemImage: "at") { newContext = true }
                        .accessibilityIdentifier("sidebar.context.new")
                        .disabledUnlessEditable(.context)
                }
                .accessibilityLabel(L10n.Action.add)
                .accessibilityIdentifier("sidebar.add")
            }
        }
        #endif
        .contextMenu {
            Toggle(L10n.Browse.showArchived, isOn: Binding(
                get: { model.showsArchived },
                set: { model.showsArchived = $0 }
            ))
        }
        .task { await model.refresh() }
        .task { await model.follow() }
        .sheet(isPresented: $newStream) {
            StreamEditorView(stream: nil) { name, edit in
                await model.createStream(
                    name: name,
                    color: edit.color,
                    cadence: edit.reviewCadence
                )
            }
        }
        .sheet(isPresented: $newContext) {
            ContextEditorView(context: nil) { name, edit in
                await model.createContext(name: name, description: edit.setDescription)
            }
        }
        .sheet(item: $editingStream) { row in
            StreamEditorLoader(row: row, model: model) { edit in
                await model.updateStream(row, edit)
            }
        }
        .sheet(item: $editingContext) { row in
            ContextEditorView(context: row) { _, edit in
                await model.updateContext(row, edit)
            }
        }
        .sheet(item: $confirmingStreamDelete) { row in
            DeleteStreamSheet(row: row, destinations: model.destinations(besides: row)) { into in
                await model.deleteStream(row, into: into)
            }
        }
        .confirmationDialog(
            L10n.Browse.deleteContextTitle(name: confirmingContextDelete?.name ?? ""),
            isPresented: Binding(
                get: { confirmingContextDelete != nil },
                set: { if !$0 { confirmingContextDelete = nil } }
            ),
            titleVisibility: .visible
        ) {
            Button(L10n.Action.delete, role: .destructive) {
                guard let row = confirmingContextDelete else { return }
                confirmingContextDelete = nil
                Task { await model.deleteContext(row) }
            }
        } message: {
            Text(L10n.Browse.deleteContextMessage(name: confirmingContextDelete?.name ?? ""))
        }
    }

    /// One of the two add buttons under the sidebar.
    ///
    /// `.labelStyle(.iconOnly)` sits *inside* `.accessibilityLabel` rather
    /// than on the enclosing `HStack`, which is the natural place to put it.
    /// An icon-only label leaves nothing on screen to read, so the label has
    /// to be stated for accessibility explicitly, and stating it outside the
    /// style is the order that survives.
    ///
    /// `SidebarAddButtonTests` asserts the labels reach the accessibility tree
    /// by looking them up by name rather than by identifier — the two are
    /// separate attributes, and a control findable only by identifier is
    /// findable by a test and silent to VoiceOver.
    private func addButton(
        _ title: String,
        systemImage: String,
        identifier: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(title, systemImage: systemImage, action: action)
            .labelStyle(.iconOnly)
            .accessibilityLabel(title)
            .accessibilityIdentifier(identifier)
    }

    /// A section title.
    ///
    /// It holds no button, and that is the fix rather than a simplification.
    /// A `Button` inside a `List` section header on macOS 26 is **absent from
    /// the accessibility tree entirely** — measured against the running app,
    /// not assumed. The `+` rendered and worked under a mouse, and the row it
    /// lived in exposed exactly one element: an `AXHeading`. No `AXButton`,
    /// at any button style, with or without
    /// `.accessibilityElement(children: .contain)`. Both were tried and both
    /// changed nothing. That is why `testCreatingAStreamFromTheSidebar` was
    /// red: there was no button to find.
    ///
    /// The add controls moved to the bottom bar, which is where macOS puts
    /// them anyway — Mail, Reminders and Finder's tags all carry a `+` under
    /// the sidebar rather than in it.
    ///
    /// The heading the row does expose carries no name of its own. That is a
    /// smaller problem than an unreachable control — a heading with no name is
    /// skipped, not mis-actioned — and it is recorded in #38 rather than
    /// worked around with a fake row.
    ///
    /// Drawn in the palette's muted colour: the system's header grey is the
    /// label colour at 60%, under the 4.5:1 the accessibility spec asks for.
    private func header(_ title: String) -> some View {
        Text(title)
            .foregroundStyle(.muted)
            #if os(iOS)
            .font(.headline)
            #endif
    }

    private func streamRow(_ row: StreamListRow) -> some View {
        Label {
            HStack {
                Text(row.name)
                    .foregroundStyle(row.archived ? AnyShapeStyle(.muted) : AnyShapeStyle(.primary))
                if row.paused {
                    Image(systemName: "pause.circle").foregroundStyle(.muted)
                }
                Spacer()
                if row.openTaskCount > 0 {
                    Text("\(row.openTaskCount)")
                        .foregroundStyle(.muted)
                        .monospacedDigit()
                }
            }
        } icon: {
            // The stream's colour, which is never the only thing naming it
            // (accessibility.md §Color and contrast), so VoiceOver skips it
            // rather than reading "Circle" before every stream.
            Image(systemName: "circle.fill")
                .foregroundStyle(row.color.tint)
                .font(.caption)
                .accessibilityHidden(true)
        }
        .tag(Destination.list(.stream(id: row.id, name: row.name)))
        .accessibilityIdentifier("sidebar.stream.\(row.name.lowercased())")
        .selectableOnTouch(
            Destination.list(.stream(id: row.id, name: row.name)),
            selection: $selection
        )
        // **Task → Stream.** `interaction-patterns.md` §Promote names this
        // gesture beside the `m` key, and it runs the same command the `M`
        // sheet does.
        .dropDestination(for: String.self) { items, _ in
            Task { await model.fileTasks(items, intoStream: row.id) }
            return !DropPayload.taskIDs(items).isEmpty
        } isTargeted: { isTargeted = $0 ? row.id : (isTargeted == row.id ? nil : isTargeted) }
        .dropHighlight(isActive: isTargeted == row.id)
        .contextMenu {
            if row.id == BrowseModel.inboxID {
                // The Inbox is synthetic: there is no stream entity behind it,
                // so every one of these would be rejected by the core.
                Text(L10n.Browse.inboxNotEditable)
            } else {
                // Edit… stays open so a locked stream can still be read; its
                // sheet's Save is gated instead.
                Button(L10n.Browse.editEllipsis) { editingStream = row }
                Group {
                    Button(row.paused ? L10n.Browse.resume : L10n.Browse.pause) {
                        Task { await model.setStreamPaused(row, !row.paused) }
                    }
                    Button(row.archived ? L10n.Browse.unarchive : L10n.Browse.archive) {
                        Task { await model.setStreamArchived(row, !row.archived) }
                    }
                    Divider()
                    Button(L10n.Browse.deleteEllipsis, role: .destructive) { confirmingStreamDelete = row }
                }
                .disabledUnlessEditable(.stream)
            }
        }
    }

    private func contextRow(_ row: ContextListRow) -> some View {
        HStack {
            Text("@\(row.name)")
                .foregroundStyle(row.archived ? AnyShapeStyle(.muted) : AnyShapeStyle(.primary))
            Spacer()
            if row.taskCount > 0 {
                Text("\(row.taskCount)")
                    .foregroundStyle(.muted)
                    .monospacedDigit()
            }
        }
        .tag(Destination.list(.context(id: row.id, name: row.name)))
        .selectableOnTouch(
            Destination.list(.context(id: row.id, name: row.name)),
            selection: $selection
        )
        // **Task → Context.** Adds rather than replaces: a task has one stream
        // and any number of contexts, so dropping `@home` on it must not take
        // `@errands` away.
        .dropDestination(for: String.self) { items, _ in
            Task { await model.fileTasks(items, intoContext: row.id) }
            return !DropPayload.taskIDs(items).isEmpty
        } isTargeted: { isTargeted = $0 ? row.id : (isTargeted == row.id ? nil : isTargeted) }
        .dropHighlight(isActive: isTargeted == row.id)
        .contextMenu {
            Button(L10n.Browse.editEllipsis) { editingContext = row }
            Group {
                Button(row.archived ? L10n.Browse.unarchive : L10n.Browse.archive) {
                    Task { await model.setContextArchived(row, !row.archived) }
                }
                Divider()
                Button(L10n.Browse.deleteEllipsis, role: .destructive) { confirmingContextDelete = row }
            }
            .disabledUnlessEditable(.context)
        }
    }
}

/// Deleting a stream, which asks where everything in it goes: another stream,
/// or none (ADR-0046 §4). A sheet rather than an alert, because the answer is
/// a choice from a list and an alert has only buttons.
private struct DeleteStreamSheet: View {
    let row: StreamListRow
    let destinations: [StreamListRow]
    /// Delete it, into the stream named, or into none.
    let commit: (EntityRef?) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var into: EntityRef?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Picker(L10n.Browse.deleteStreamInto, selection: $into) {
                        Text(L10n.Browse.deleteStreamIntoNone).tag(nil as EntityRef?)
                        ForEach(destinations) { Text($0.name).tag($0.id as EntityRef?) }
                    }
                    .accessibilityIdentifier("stream.delete.into")
                } footer: {
                    Text(L10n.Browse.deleteStreamMessage)
                        .foregroundStyle(.muted)
                }
            }
            .formStyle(.grouped)
            .navigationTitle(L10n.Browse.deleteStreamTitle(name: row.name))
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.Action.cancel) { dismiss() }
                }
                ToolbarItem(placement: .destructiveAction) {
                    Button(L10n.Action.delete, role: .destructive) {
                        Task {
                            await commit(into)
                            dismiss()
                        }
                    }
                    .accessibilityIdentifier("stream.delete.confirm")
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 380, minHeight: 250)
        #else
        .presentationDetents([.medium])
        #endif
    }
}

/// `sheet(item:)` and `ForEach` want an `Identifiable`; both rows already have
/// the id.
extension StreamListRow: Identifiable {}
extension ContextListRow: Identifiable {}

extension StreamColor {
    // `tint` moved to `Sunrise/Design/Tokens.swift`. It was eight system-colour
    // aliases plus one raw `Color(red:green:blue:)`, which made this the only
    // place in the Apple app that decided a stream's colour — and made it
    // decide a different palette from the one `packages/sunrise-ui` gave the
    // web app under the same eight names. It is now the generated token set.

    /// What the picker calls it.
    var label: String {
        switch self {
        case .slate: L10n.Browse.Color.slate
        case .rose: L10n.Browse.Color.rose
        case .amber: L10n.Browse.Color.amber
        case .emerald: L10n.Browse.Color.emerald
        case .sky: L10n.Browse.Color.sky
        case .indigo: L10n.Browse.Color.indigo
        case .violet: L10n.Browse.Color.violet
        case .pink: L10n.Browse.Color.pink
        // A colour a newer client wrote; it is kept, not renamed.
        case .unknown: L10n.Browse.Color.unknown
        }
    }

    static let all: [StreamColor] = [
        .slate, .rose, .amber, .emerald, .sky, .indigo, .violet, .pink
    ]

    /// The picker's choices: the palette, plus the colour a stream already
    /// holds when a newer client wrote one this build does not know — so
    /// saving the sheet without touching it keeps that colour.
    static func options(holding held: StreamColor?) -> [StreamColor] {
        if let held, case .unknown = held {
            return all + [held]
        }
        return all
    }
}
