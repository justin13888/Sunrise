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

    var body: some View {
        VStack(spacing: 0) {
            field
            Divider()
            rows
        }
        .macSheetFrame(width: 460, height: 380)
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
                #if os(iOS)
                // A hardware Return on an iPad does not submit a field with
                // no form around it, so the press is taken here. A software
                // Return is no key press, and still submits.
                .onKeyPress(.return) {
                    commit()
                    return .handled
                }
                #endif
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
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(results.enumerated()), id: \.element.id) { index, entry in
                            row(entry, isHighlighted: index == model.highlighted)
                                .id(entry.id)
                        }
                    }
                    .padding(6)
                }
                .onChange(of: model.highlighted) { _, index in
                    guard results.indices.contains(index) else { return }
                    // `fast`: the user moved the highlight and is watching it.
                    // `nil` under Reduce Motion, so the list jumps instead.
                    withAnimation(Motion.fast(reduceMotion: reduceMotion)) {
                        proxy.scrollTo(results[index].id, anchor: .center)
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
                    .frame(width: 18)
                    .foregroundStyle(entry.isEnabled ? .primary : .tertiary)
                Text(entry.title)
                    .lineLimit(1)
                    .foregroundStyle(entry.isEnabled ? .primary : .tertiary)
                Spacer(minLength: 12)
                if !note.isEmpty {
                    Text(note)
                        .font(entry.action == nil ? .callout : .callout.monospaced())
                        .foregroundStyle(.muted)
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
