import SwiftUI

/// ⇧⌘P: type a command's name, press Return.
///
/// Also the app's shortcut reference-of-record. Every row prints its binding,
/// which is what `docs/08-features/keyboard.md` asks the palette to do and what
/// makes the keymap discoverable without a manual.
struct CommandPaletteView: View {
    @Bindable var model: CommandPaletteModel
    /// The open tasks a query finds, best first.
    let search: (String) async -> [TaskItem]
    let run: (PaletteTarget) -> Void

    @FocusState private var focused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.keymap) private var keymap
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    /// Grows with the symbols, so that none reaches into its title.
    @ScaledMetric private var symbolWidth = 18

    var body: some View {
        VStack(spacing: 0) {
            field
            Divider()
            rows
        }
        .macSheetFrame(width: 460, height: 380)
        .plainSheetBackground()
        .task { focused = true }
        // One search per pause in the typing. A query typed over cancels this
        // one's wait, and a slow answer to it is refused by the model.
        .task(id: model.query.trimmed) {
            let query = model.query.trimmed
            guard !query.isEmpty, (try? await Task.sleep(for: .milliseconds(120))) != nil else { return }
            model.found(await search(query), for: query)
        }
    }

    private var field: some View {
        HStack(spacing: 8) {
            Image(systemName: "command")
                .foregroundStyle(.muted)
            TextField(L10n.Palette.field, text: $model.query, prompt: Text(L10n.Palette.prompt))
                .textFieldStyle(.plain)
                .font(.title3)
                .focused($focused)
                .accessibilityIdentifier("palette.field")
                .accessibilityLabel(L10n.Palette.prompt)
                .onSubmit(commit)
                // Arrow keys belong to the result list even while the field has
                // the keyboard — which it always does, because the field is the
                // only thing anybody types into here.
                .onKeyPress(.upArrow) {
                    model.moveHighlight(.up)
                    return .handled
                }
                .onKeyPress(.downArrow) {
                    model.moveHighlight(.down)
                    return .handled
                }
        }
        .padding(12)
    }

    @ViewBuilder
    private var rows: some View {
        let results = model.results
        if results.isEmpty {
            ContentUnavailableView(
                L10n.Palette.emptyTitle,
                systemImage: "magnifyingglass",
                description: Text(L10n.Palette.emptyMessage)
            )
        } else {
            ScrollViewReader { proxy in
                let start = model.highlighted
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(results.enumerated()), id: \.element.id) { index, entry in
                            row(entry, isHighlighted: index == model.highlighted)
                                .id(entry.id)
                        }
                    }
                    .padding(6)
                }
                .task(id: reduceMotion) {
                    await model.followHighlight(from: start) { row in
                        // `fast`: the user moved the highlight and is watching it.
                        // `nil` under Reduce Motion, so the list jumps instead.
                        withAnimation(Motion.fast(reduceMotion: reduceMotion)) {
                            proxy.scrollTo(row, anchor: .center)
                        }
                    }
                }
            }
        }
    }

    /// What sits at a row's trailing edge: a command's key, or what the row is.
    private func note(on entry: PaletteEntry) -> String {
        entry.action.map(keymap.shortcutLabel(for:)) ?? entry.kind ?? ""
    }

    private func row(_ entry: PaletteEntry, isHighlighted: Bool) -> some View {
        let note = note(on: entry)
        return Button {
            guard entry.isEnabled else { return }
            run(entry.target)
        } label: {
            HStack(spacing: 10) {
                Image(systemName: entry.symbol)
                    .frame(width: symbolWidth)
                    .foregroundStyle(entry.isEnabled ? .primary : .tertiary)
                TrailingRow {
                    Text(entry.title)
                        .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                        .foregroundStyle(entry.isEnabled ? .primary : .tertiary)
                } trailing: {
                    if !note.isEmpty {
                        Text(note)
                            .font(entry.action == nil ? .callout : .callout.monospaced())
                            // Muted text has too little contrast on the
                            // highlight's tint.
                            .foregroundStyle(isHighlighted ? AnyShapeStyle(.primary) : AnyShapeStyle(.muted))
                    }
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .contentShape(.rect)
            .background(
                isHighlighted ? Color.accentColor.opacity(0.18) : .clear,
                in: .rect(cornerRadius: 6)
            )
        }
        .buttonStyle(.plain)
        .disabled(!entry.isEnabled)
        // VoiceOver reads the binding as part of the row rather than as a
        // second, unlabelled string beside it.
        .accessibilityLabel(
            note.isEmpty ? entry.title : "\(entry.title), \(note)"
        )
        .accessibilityAddTraits(isHighlighted ? [.isSelected] : [])
        .accessibilityHint(entry.isEnabled ? "" : L10n.Palette.needsSelection)
    }

    private func commit() {
        guard let target = model.chosen else { return }
        run(target)
    }
}
