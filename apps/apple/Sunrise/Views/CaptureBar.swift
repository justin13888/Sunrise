import SwiftUI

/// The capture field, with the parse shown as it is typed.
///
/// The preview is not decoration. `#stream @context ^when !priority ~duration`
/// is a language, and a language with no feedback is a language people stop
/// using — so the field shows what the shared parser made of the line, and
/// says out loud when it could not place a token.
struct CaptureBar: View {
    @Bindable var model: CaptureModel
    /// The window's focus, so ⌘N can put the keyboard here from a menu item —
    /// and so `Esc` can give it back to the list. A `@FocusState` of its own
    /// would be private to this view, which is exactly the thing a shortcut
    /// needs to reach.
    var focus: FocusState<PaneFocus?>.Binding
    /// Save a parsed line, and answer whether it was saved. One that was not
    /// goes back in the field.
    let commit: (TaskDraftIn) async -> Bool

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(RowKeyboard.self) private var keyboard: RowKeyboard?

    /// The field and Add side by side, and at the accessibility text sizes
    /// Add below the field: beside it, the field was left a sliver and Add
    /// broke its own word across two lines.
    private var barLayout: AnyLayout {
        dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .trailing, spacing: 8))
            : AnyLayout(HStackLayout(spacing: 8))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            barLayout {
                HStack(spacing: 8) {
                    Image(systemName: "plus.circle")
                        .foregroundStyle(.muted)
                        .accessibilityHidden(true)
                    TextField(
                        L10n.Capture.field,
                        text: $model.text,
                        prompt: Text(L10n.Capture.prompt)
                    )
                    .textFieldStyle(.plain)
                    // The grammar in the placeholder is the reason. Left to the
                    // iOS defaults this field autocapitalises the first word and
                    // offers to correct `#travel`, and what the parser then reads
                    // is not what was typed. See `docs/08-features/keyboard.md`
                    // §Mobile keyboards.
                    .textInput(.syntax)
                    .focused(focus, equals: .capture)
                    .onSubmit(submit)
                    .accessibilityIdentifier("capture.field")
                    // The field's name, which iOS otherwise leaves empty and
                    // reads the example line in its place.
                    .accessibilityLabel(L10n.Capture.field)
                    // Escape out of the field and onto the rows, so somebody who
                    // hit ⌘N by mistake is one key from the list again rather than
                    // reaching for the mouse.
                    .onKeyPress(.escape) {
                        focus.handToRows(by: keyboard)
                        return .handled
                    }
                    .modifier(CommandPeriod(isLive: focus.wrappedValue == .capture) {
                        focus.handToRows(by: keyboard)
                    })
                }
                Button(L10n.Action.add, action: submit)
                    .accessibilityIdentifier("capture.add")
                    .accentProminentButton()
                    .fixedSize()
                    .disabled(!model.canCommit)
                    .keyboardShortcut(Keymap.fixed(.submitCapture))
            }
            .padding(10)
            .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 8))
            // Capture writes a task; a vault that locks tasks on this build
            // shows the read-only banner instead (ADR-0045 §8).
            .disabledUnlessEditable(.task)

            if let preview = model.preview {
                previewLine(preview)
            }
            ForEach(Array(model.issues.enumerated()), id: \.offset) { _, issue in
                Label(issue.explanation, systemImage: "info.circle")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }
            if let failure = model.failure {
                Label(failure, systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("capture.failure")
            }
        }
        .padding(.horizontal, 12)
        .padding(.top, 10)
        #if os(iOS)
        // The touch analogue of the Escape binding above, and not a nicety.
        // `submit` puts focus straight back in the field so a burst of three
        // thoughts is three lines — right on a Mac, where the panel is the
        // only thing on screen that moves. On a phone the software keyboard
        // then covers the tab bar and most of the list, and until this there
        // was no affordance anywhere to put it away: no Done, no tap-outside,
        // and a hardware Escape key an iPhone does not have.
        //
        // `nil` rather than `.rows`, which is what the Escape binding above
        // uses. Escape is handing the *keyboard* to the list so that `j`, `k`
        // and `x` start meaning something, and the list has to be focused for
        // that. Here there is no cursor to hand anywhere and the whole request
        // is "put this away" — and moving focus onto a `List` does not resign
        // the field's first responder, so `.rows` left the keyboard exactly
        // where it was.
        .toolbar {
            ToolbarItemGroup(placement: .keyboard) {
                Spacer()
                Button(L10n.Action.done) { focus.wrappedValue = nil }
                    .accessibilityIdentifier("capture.done")
            }
        }
        #endif
    }

    private func submit() {
        guard let line = model.takeLine() else { return }
        Task {
            await model.send(line, to: commit)
            focus.wrappedValue = .capture
        }
    }

    @ViewBuilder
    private func previewLine(_ preview: CapturePreview) -> some View {
        let draft = preview.draft
        HStack(spacing: 8) {
            Text(draft.title.isEmpty ? "—" : draft.title)
                .font(.caption.weight(.medium))
            if let priority = draft.priority {
                Text("!\(priority)").font(.caption).foregroundStyle(.muted)
            }
            if let seconds = draft.estimatedDurationS {
                Text(shortDuration(secs: seconds)).font(.caption).foregroundStyle(.muted)
            }
            if let energy = draft.energy {
                Text(energyLabel(energy: energy)).font(.caption).foregroundStyle(.muted)
            }
            if draft.streamId != nil || !draft.contexts.isEmpty {
                Text(L10n.Capture.tags(count: draft.contexts.count + (draft.streamId == nil ? 0 : 1)))
                    .font(.caption)
                    .foregroundStyle(.muted)
            }
        }
        .padding(.leading, 4)
    }
}
