import SwiftUI

/// A save from a sheet. The sheet closes once it is made; refused, it stays
/// open with what was typed and says why (`refusal(of:)`).
@MainActor
@Observable
final class SheetSave {
    /// Why the last save was refused.
    private(set) var refusal: String?
    /// Whether a save is being written, or was and the sheet is on its way out.
    /// Its button is off meanwhile, and a press that came first does nothing.
    private(set) var isBusy = false

    /// `write` returns why it was refused, or `nil` once it is made. With no
    /// `close` the sheet stays open either way and can save again.
    func run(_ write: () async -> String?, close: (() -> Void)?) async {
        guard !isBusy else { return }
        isBusy = true
        refusal = nil
        refusal = await write()
        guard refusal == nil, let close else {
            isBusy = false
            return
        }
        close()
    }

    func dismissRefusal() { refusal = nil }
}

extension View {
    /// Why `save` was refused, under this and above what it scrolls, so it is on
    /// screen wherever the form is scrolled to; and said to VoiceOver.
    func refusal(of save: SheetSave) -> some View {
        safeAreaInset(edge: .bottom, spacing: 0) {
            if let refusal = save.refusal {
                NoteBanner(text: refusal) { save.dismissRefusal() }
                    .background(.background)
                    .accessibilityIdentifier("block.refusal")
            }
        }
        .onChange(of: save.refusal) { _, refusal in
            if let refusal { AccessibilityNotification.Announcement(refusal).post() }
        }
    }
}

/// Confirm a block drawn on the grid.
///
/// The times come from the drag and are shown, not re-derived: a sheet that
/// seeded its pickers with `Date()` would move a 14:00 block to now the moment
/// someone opened it to type a title. That exact bug shipped twice in this app
/// before self-audit caught it, so the seeding is the first thing to read here.
struct BlockDraftSheetView: View {
    let model: CalendarModel
    let draft: BlockDraftSheet

    @Environment(\.dismiss) private var dismiss
    @State private var title = ""
    @State private var kind: BlockTimeKind = .zoned
    @State private var saving = SheetSave()
    @State private var startsAt: Date
    @State private var endsAt: Date

    init(model: CalendarModel, draft: BlockDraftSheet) {
        self.model = model
        self.draft = draft
        _startsAt = State(initialValue: Date(timeIntervalSince1970: Double(draft.fromMs) / 1000))
        _endsAt = State(initialValue: Date(timeIntervalSince1970: Double(draft.toMs) / 1000))
    }

    var body: some View {
        Form {
            TextField(L10n.BlockEditor.titleField, text: $title)
                .accessibilityIdentifier("block-title")
            DatePicker(L10n.BlockEditor.starts, selection: $startsAt)
            DatePicker(L10n.BlockEditor.ends, selection: $endsAt)
            TimeKindPicker(kind: $kind)
        }
        .formStyle(.grouped)
        .refusal(of: saving)
        .macSheetFrame(width: 420)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button(L10n.Action.cancel) { dismiss() }
                    .accessibilityIdentifier("block.cancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                Button(L10n.BlockEditor.addBlock) {
                    Task {
                        await saving.run({
                            await model.createBlock(
                                fromMs: ms(startsAt), toMs: ms(endsAt), title: title, kind: kind
                            )
                        }, close: { dismiss() })
                    }
                }
                .disabled(endsAt <= startsAt || saving.isBusy)
                .disabledUnlessEditable(.block)
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("block.add")
            }
        }
        .padding(.bottom, 8)
        // Applied *after* `.toolbar`, so the items are declared on the content
        // that ends up inside the stack. See `sheetCommitBar` for why a phone
        // showed none of them.
        .sheetCommitBar(title: L10n.BlockEditor.newBlock)
    }

    private func ms(_ date: Date) -> Int64 { Int64(date.timeIntervalSince1970 * 1000) }
}

/// Edit one block.
///
/// Everything on screen is seeded from `row`, and Save hands the core the whole
/// form, which compares it with the block and writes only the fields that
/// changed (`blockEditorEdit`, `seriesEditorEdit`). A form that posted every
/// field it renders would happily rewrite a value it never showed the user —
/// which is how a stream's review cadence was silently reset by a rename in
/// this app's own history.
struct BlockEditorView: View {
    let model: CalendarModel
    let row: BlockGridRow

    @Environment(\.dismiss) private var dismiss

    @State private var title: String
    @State private var startsAt: Date
    @State private var endsAt: Date
    @State private var trackTask: Bool
    @State private var kind: BlockTimeKind
    @State private var saving: SheetSave
    @State private var pendingReach: PendingBlockReach?

    /// The zone the times were read in, which the core compares them in too.
    private let timeZone = TimeZone.current.identifier

    /// `saving` is a test's own, to see what the editor says of a refusal.
    init(model: CalendarModel, row: BlockGridRow, saving: SheetSave? = nil) {
        self.model = model
        self.row = row
        _saving = State(initialValue: saving ?? SheetSave())
        // The **stored** title, not the resolved one. `BlockGridRow.title` is
        // what the grid renders and may be a bound task's live title; writing
        // that back would turn a tracking block into one with a hard-coded
        // copy of a name it was deliberately following.
        let startMs = timeValueMs(value: row.block.startsAt, tz: timeZone)
        let endMs = timeValueMs(value: row.block.endsAt, tz: timeZone)
        _title = State(initialValue: row.block.title ?? "")
        _startsAt = State(initialValue: Date(timeIntervalSince1970: Double(startMs) / 1000))
        _endsAt = State(initialValue: Date(timeIntervalSince1970: Double(endMs) / 1000))
        _trackTask = State(initialValue: row.block.titleTrackTask)
        _kind = State(initialValue: BlockTimeKind(row.block.startsAt))
    }

    var body: some View {
        Form {
            Section {
                TextField(L10n.BlockEditor.titleField, text: $title)
                    .accessibilityIdentifier("block-title")
                Toggle(L10n.BlockEditor.followTaskTitle, isOn: $trackTask)
                    .disabled(row.block.tasks.count != 1)
                    .help(
                        row.block.tasks.count == 1
                            ? L10n.BlockEditor.followHelpOn
                            : L10n.BlockEditor.followHelpOff
                    )
            }
            Section {
                DatePicker(L10n.BlockEditor.starts, selection: $startsAt)
                DatePicker(L10n.BlockEditor.ends, selection: $endsAt)
                TimeKindPicker(kind: $kind)
            }
            if !row.taskTitles.isEmpty {
                Section(L10n.BlockEditor.tasks) {
                    ForEach(Array(zip(row.block.tasks, row.taskTitles)), id: \.0) { task, name in
                        HStack {
                            Text(name)
                            Spacer()
                            Button(L10n.BlockEditor.unbind, systemImage: "minus.circle") {
                                Task { await model.unbind(task: task, from: row) }
                            }
                            .labelStyle(.iconOnly)
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
        .formStyle(.grouped)
        .refusal(of: saving)
        .macSheetFrame(width: 460)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button(L10n.Action.cancel) { dismiss() }
                    .accessibilityIdentifier("block.cancel")
            }
            ToolbarItem(placement: .destructiveAction) {
                Button(L10n.Action.delete, role: .destructive) {
                    reaching(.delete) { reach in
                        Task {
                            await model.delete(row, reach: reach)
                            dismiss()
                        }
                    }
                }
                .disabledUnlessEditable(.block)
                .accessibilityIdentifier("block.delete")
            }
            ToolbarItem(placement: .confirmationAction) {
                Button(L10n.Action.save) {
                    // Read when Save is pressed, not when the question is
                    // answered: the edit is what the form held then.
                    let saved = form
                    reaching(.edit) { reach in
                        Task {
                            await saving.run({
                                await model.apply(saved, to: row, reach: reach, timeZone: timeZone)
                            }, close: { dismiss() })
                        }
                    }
                }
                .disabled(endsAt <= startsAt || saving.isBusy)
                .disabledUnlessEditable(.block)
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("block.save")
            }
        }
        .padding(.bottom, 8)
        .sheetCommitBar(title: L10n.BlockEditor.editBlock)
        .askingBlockReach($pendingReach)
    }

    /// Make `change` now for a block that does not recur, or once the person
    /// has said how far a change to this event of a repeating block reaches.
    private func reaching(_ action: BlockReachAction, _ change: @escaping (BlockEditReach?) -> Void) {
        guard row.recurs else {
            change(nil)
            return
        }
        let times = action == .edit ? row.seriesTimes(after: form, timeZone: timeZone) : nil
        pendingReach = PendingBlockReach(action: action, times: times) { change($0) }
    }

    /// What is on screen, for the core to compare with the block.
    private var form: BlockEditorForm {
        BlockEditorForm(
            title: title,
            titleTrackTask: trackTask,
            startsAtMs: ms(startsAt),
            endsAtMs: ms(endsAt),
            kind: kind.timeKind
        )
    }

    private func ms(_ date: Date) -> Int64 { Int64((date.timeIntervalSince1970 * 1000).rounded()) }
}

/// The "what kind of commitment is this" picker.
///
/// On screen because the distinction is real and invisible otherwise:
/// `docs/02-domain/time-blocks.md` opens by saying a 09:00 block and a block
/// at a fixed instant are different commitments, and that flying to another
/// timezone must move one and not the other.
struct TimeKindPicker: View {
    @Binding var kind: BlockTimeKind

    var body: some View {
        Picker(L10n.BlockEditor.time, selection: $kind) {
            ForEach(BlockTimeKind.allCases) { Text($0.title).tag($0) }
        }
        Text(kind.explanation)
            .font(.caption)
            .foregroundStyle(.muted)
    }
}

extension BlockTimeKind {
    /// Which kind a stored value already is.
    ///
    /// All-day has no picker entry — a block is a range within a day, and the
    /// core has never produced an all-day one — so it reads as the local-time
    /// case, which is what saving it would then make it.
    init(_ value: TimeValue) {
        switch value {
        case .instant: self = .instant
        case .zoned: self = .zoned
        case .floating: self = .floating
        case .allDay: self = .zoned
        // A kind a newer build wrote reads as local time too. Saving without
        // touching the time or the kind sends neither, so the stored value
        // is kept as it arrived.
        case .unknown: self = .zoned
        }
    }

    /// The kind as the core names it.
    var timeKind: TimeKind {
        switch self {
        case .zoned: .zoned
        case .floating: .floating
        case .instant: .instant
        }
    }
}

/// The Resolve menu's **Adjust times** action: both blocks, side by side.
///
/// A sheet showing one of them would be the ordinary editor; the point of this
/// action is that the user is deciding between two overlapping commitments and
/// needs to see both while doing it.
struct AdjustBlocksView: View {
    let model: CalendarModel
    let conflict: BlockConflict

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(L10n.BlockEditor.overlapTitle)
                .font(.headline)
            Text(shared)
                .font(.callout)
                .foregroundStyle(.muted)
            HStack(alignment: .top, spacing: 16) {
                ForEach([conflict.a, conflict.b], id: \.self) { id in
                    if let row = model.row(id, in: conflict) {
                        AdjustableBlock(model: model, row: row)
                    }
                }
            }
            HStack {
                Spacer()
                Button(L10n.Action.done) { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(16)
        .macSheetFrame(width: 620)
    }

    private var shared: String {
        let formatter = DateFormatter()
        formatter.timeZone = TimeZone(identifier: model.timeZone)
        formatter.dateFormat = "HH:mm"
        let from = Date(timeIntervalSince1970: Double(conflict.fromMs) / 1000)
        let to = Date(timeIntervalSince1970: Double(conflict.toMs) / 1000)
        return L10n.BlockEditor.sharedRange(
            from: formatter.string(from: from),
            to: formatter.string(from: to)
        )
    }
}

/// One half of the side-by-side adjuster.
private struct AdjustableBlock: View {
    let model: CalendarModel
    let row: BlockGridRow

    @State private var startsAt: Date
    @State private var endsAt: Date
    @State private var pendingReach: PendingBlockReach?
    @State private var saving = SheetSave()

    init(model: CalendarModel, row: BlockGridRow) {
        self.model = model
        self.row = row
        let tz = TimeZone.current.identifier
        _startsAt = State(
            initialValue: Date(
                timeIntervalSince1970: Double(timeValueMs(value: row.block.startsAt, tz: tz)) / 1000
            )
        )
        _endsAt = State(
            initialValue: Date(
                timeIntervalSince1970: Double(timeValueMs(value: row.block.endsAt, tz: tz)) / 1000
            )
        )
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(row.title ?? L10n.Calendar.untitledBlock).font(.subheadline.weight(.semibold))
            DatePicker(L10n.BlockEditor.starts, selection: $startsAt)
            DatePicker(L10n.BlockEditor.ends, selection: $endsAt)
            Button(L10n.BlockEditor.apply) {
                // Rounded, so that a time left alone reads as it was shown.
                let from = Int64((startsAt.timeIntervalSince1970 * 1000).rounded())
                let to = Int64((endsAt.timeIntervalSince1970 * 1000).rounded())
                guard row.recurs else {
                    move(from, to)
                    return
                }
                pendingReach = PendingBlockReach(
                    action: .move, times: model.seriesTimes(moving: row, toStartMs: from, toEndMs: to)
                ) { reach in
                    move(from, to, reach)
                }
            }
            .disabled(endsAt <= startsAt || saving.isBusy)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .refusal(of: saving)
        .askingBlockReach($pendingReach)
    }

    /// The sheet holds the other block too, so it stays open either way.
    private func move(_ from: Int64, _ to: Int64, _ reach: BlockEditReach? = nil) {
        Task {
            await saving.run({
                await model.moveBlock(row, toStartMs: from, toEndMs: to, reach: reach)
            }, close: nil)
        }
    }
}

// The generated bindings are compiled into this module, so these conformances
// are ours to add and need no `@retroactive`.
extension BlockGridRow: Identifiable {
    public var id: String { gridKey }
}

extension BlockConflict: Identifiable {
    public var id: String { "\(a)|\(b)" }
}
