import SwiftUI

/// Create or edit a stream.
///
/// One sheet for both, because the fields are the same and a second sheet
/// would be a second place for them to drift apart. `stream == nil` is a
/// creation.
///
/// It takes the **whole** `StreamItem`, not the sidebar's `StreamListRow`.
/// The row carries only what a sidebar shows — no review cadence — and a form
/// that submitted a field it had never read would quietly reset it every time
/// someone renamed a stream. One query is cheaper than that bug.
struct StreamEditorView: View {
    let stream: StreamItem?
    /// The name, and the edit that carries everything else. A creation reads
    /// the name, the colour and the cadence off it; an edit submits it whole.
    let commit: (String, StreamEdit) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var name: String
    @State private var color: StreamColor
    @State private var cadence: StreamReviewCadence

    init(stream: StreamItem?, commit: @escaping (String, StreamEdit) async -> Void) {
        self.stream = stream
        self.commit = commit
        _name = State(initialValue: stream?.name ?? "")
        _color = State(initialValue: stream?.color ?? .slate)
        _cadence = State(initialValue: stream?.reviewCadence ?? .none)
    }

    private var isCreating: Bool { stream == nil }

    var body: some View {
        Form {
            // Identified because it is not the only text field on screen when
            // this sheet opens: the list behind it has a capture bar, and a UI
            // test reaching for "the first text field" was as likely to type
            // the stream's name into a task.
            TextField(L10n.StreamEditor.name, text: $name)
                .textInput(.identifier)
                .accessibilityIdentifier("stream.name")

            Picker(L10n.StreamEditor.colour, selection: $color) {
                ForEach(StreamColor.options(holding: stream?.color), id: \.self) { option in
                    Label {
                        Text(option.label)
                    } icon: {
                        Image(systemName: "circle.fill").foregroundStyle(option.tint)
                    }
                    .tag(option)
                }
            }

            Picker(L10n.StreamEditor.reviewCadence, selection: $cadence) {
                Text(L10n.StreamEditor.cadenceNone).tag(StreamReviewCadence.none)
                Text(L10n.StreamEditor.cadenceWeekly).tag(StreamReviewCadence.weekly)
                Text(L10n.StreamEditor.cadenceBiweekly).tag(StreamReviewCadence.biweekly)
                Text(L10n.StreamEditor.cadenceMonthly).tag(StreamReviewCadence.monthly)
                // A cadence a newer client wrote: offered as itself, so saving
                // the sheet without touching it keeps it.
                if let held = stream?.reviewCadence, case .unknown = held {
                    Text(L10n.StreamEditor.cadenceUnknown).tag(held)
                }
            }

            Section {
                HStack {
                    Spacer()
                    Button(L10n.Action.cancel) { dismiss() }
                    Button(isCreating ? L10n.StreamEditor.create : L10n.Action.save) {
                        Task {
                            await commit(name.trimmed, edit)
                            dismiss()
                        }
                    }
                    .keyboardShortcut(.defaultAction)
                    .disabled(name.trimmed.isEmpty)
                    .disabledUnlessEditable(.stream)
                }
            }
        }
        .formStyle(.grouped)
        .padding(.vertical, 8)
        .sheetTitle(isCreating ? L10n.StreamEditor.newStream : L10n.StreamEditor.editStream)
        .macSheetFrame(width: 380)
    }

    private var edit: StreamEdit {
        var edit = StreamEdit()
        edit.name = name.trimmed
        edit.color = color
        edit.reviewCadence = cadence
        return edit
    }
}

/// Loads the whole stream, then edits it.
///
/// The sheet is presented from a sidebar row, which is not enough to edit
/// with; this waits for the read rather than opening a form pre-filled with
/// defaults the user never chose.
struct StreamEditorLoader: View {
    let row: StreamListRow
    let model: BrowseModel
    let commit: (StreamEdit) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var stream: StreamItem?
    @State private var failed = false

    var body: some View {
        Group {
            if let stream {
                StreamEditorView(stream: stream) { _, edit in await commit(edit) }
            } else if failed {
                VStack(spacing: 12) {
                    Text(L10n.StreamEditor.unreadable(name: row.name))
                    Button(L10n.Action.close) { dismiss() }
                }
                .padding(24)
                .macSheetFrame(width: 320)
            } else {
                ProgressView().padding(40).macSheetFrame(width: 320)
            }
        }
        .task {
            stream = await model.stream(row.id)
            failed = stream == nil
        }
    }
}

/// Create or edit a context.
struct ContextEditorView: View {
    let context: ContextListRow?
    let commit: (String, ContextEdit) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var name: String
    @State private var description: String

    init(context: ContextListRow?, commit: @escaping (String, ContextEdit) async -> Void) {
        self.context = context
        self.commit = commit
        _name = State(initialValue: context?.name ?? "")
        _description = State(initialValue: context?.description ?? "")
    }

    private var isCreating: Bool { context == nil }

    var body: some View {
        Form {
            TextField(
                L10n.StreamEditor.name,
                text: $name,
                prompt: Text(L10n.StreamEditor.contextNamePrompt)
            )
            .textInput(.identifier)
            TextField(
                L10n.StreamEditor.contextDescription,
                text: $description,
                prompt: Text(L10n.StreamEditor.contextDescriptionPrompt)
            )

            Section {
                HStack {
                    Spacer()
                    Button(L10n.Action.cancel) { dismiss() }
                    Button(isCreating ? L10n.StreamEditor.create : L10n.Action.save) {
                        Task {
                            await commit(name.trimmed, edit)
                            dismiss()
                        }
                    }
                    .keyboardShortcut(.defaultAction)
                    .disabled(name.trimmed.isEmpty)
                    .disabledUnlessEditable(.context)
                }
            }
        }
        .formStyle(.grouped)
        .padding(.vertical, 8)
        .sheetTitle(isCreating ? L10n.StreamEditor.newContext : L10n.StreamEditor.editContext)
        .macSheetFrame(width: 380)
    }

    /// Split-optional: an emptied description asks for the field to be
    /// cleared, which is a different request from leaving it alone.
    private var edit: ContextEdit {
        var edit = ContextEdit()
        edit.name = name.trimmed
        if let text = description.nilIfBlank {
            edit.setDescription = text
        } else {
            edit.clearDescription = true
        }
        return edit
    }
}
